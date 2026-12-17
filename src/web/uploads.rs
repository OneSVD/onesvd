mod capacity;
mod digest;
mod recovery;

use super::*;
use axum::{body::Bytes, extract::Multipart};
pub(super) use capacity::check_restore;
use capacity::Capacity;
use digest::{Digests, Verified};
use serde::{Deserialize, Serialize};
use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::{
    fs::{self, File},
    io::AsyncWriteExt,
    sync::Mutex as AsyncMutex,
};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Upload {
    name: String,
    size: u64,
    #[serde(default)]
    dir: String,
    #[serde(default)]
    key: String,
}

impl Upload {
    fn id(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| bad("invalid upload metadata"))?;
        Ok(hex::encode(&Sha256::digest(bytes)[..16]))
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    name: String,
    sha256: String,
}

// Older sidecars contain just the upload fields. Their .part length is the
// only available checkpoint until the first write with this version.
#[derive(Serialize, Deserialize)]
struct Transfer {
    #[serde(flatten)]
    meta: Upload,
    received: Option<u64>,
    published: Option<Receipt>,
    prefix: Option<String>,
    #[serde(default)]
    managed: bool,
}

#[derive(Default, Deserialize)]
struct Finish {
    #[serde(rename = "expectedSha")]
    expected_sha: Option<String>,
    name: Option<String>,
    replace: Option<String>,
}

#[derive(Serialize)]
struct Progress {
    id: String,
    name: String,
    dir: String,
    size: u64,
    received: u64,
    status: &'static str,
    updated: u64,
}

pub(super) struct Uploads {
    stage: Option<PathBuf>,
    active: Mutex<HashMap<String, Progress>>,
    tx: watch::Sender<String>,
    // Serializing retries of a single upload prevents concurrent duplicate
    // appends after two requests have both observed the same offset.
    locks: Vec<AsyncMutex<()>>,
    // Separate transfer IDs can publish to the same path. Only serialize
    // the final revision check and rename, never the upload or hashing.
    pub(super) publishing: AsyncMutex<()>,
    capacity: Capacity,
    digests: Digests,
}

impl Uploads {
    pub(super) fn new(root: &Path, root_id: &str) -> io::Result<Self> {
        let stage = root
            .parent()
            .map(|dir| dir.join(format!(".onesvd-uploads-{root_id}")));
        let uploads = Self {
            capacity: Capacity::new(root, stage.as_deref())?,
            stage,
            active: Mutex::new(HashMap::new()),
            tx: watch::channel(json!({"kind":"uploads","uploads":[]}).to_string()).0,
            locks: (0..256).map(|_| AsyncMutex::new(())).collect(),
            publishing: AsyncMutex::new(()),
            digests: Digests::default(),
        };
        uploads.sweep(true)?;
        Ok(uploads)
    }

    fn forget(&self, id: &str) {
        self.capacity.release(id);
        self.digests.remove(id);
        self.remove(id);
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<String> {
        self.tx.subscribe()
    }

    fn publish(&self, active: &HashMap<String, Progress>) {
        let uploads = active.values().collect::<Vec<_>>();
        self.tx
            .send_replace(json!({"kind":"uploads","uploads":uploads}).to_string());
    }

    fn progress(&self, id: &str, meta: &Upload, received: u64, status: &'static str) {
        let mut active = self.active.lock().unwrap();
        active.insert(
            id.into(),
            Progress {
                id: id.into(),
                name: meta.name.clone(),
                dir: meta.dir.clone(),
                size: meta.size,
                received,
                status,
                updated: now_ms(),
            },
        );
        self.publish(&active);
    }

    fn remove(&self, id: &str) {
        let mut active = self.active.lock().unwrap();
        if active.remove(id).is_some() {
            self.publish(&active);
        }
    }

    pub(super) fn prune(&self) {
        let mut active = self.active.lock().unwrap();
        let before = active.len();
        let cutoff = now_ms().saturating_sub(120_000);
        active.retain(|_, u| u.updated >= cutoff);
        if before != active.len() {
            self.publish(&active);
        }
    }

    fn stripe(&self, id: &str) -> Result<&AsyncMutex<()>> {
        if id.len() != 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(bad("invalid upload id"));
        }
        let stripe = usize::from_str_radix(&id[..2], 16).unwrap();
        Ok(&self.locks[stripe])
    }

    async fn lock(&self, id: &str) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        Ok(self.stripe(id)?.lock().await)
    }

    pub(super) async fn directory(&self) -> Result<&Path> {
        let dir = self
            .stage
            .as_deref()
            .ok_or_else(|| bad("upload root needs a parent directory"))?;
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        if !fs::try_exists(dir).await? {
            match builder.create(dir).await {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let meta = fs::symlink_metadata(dir).await?;
        if !meta.is_dir() || files::link(&meta) {
            return Err(bad("invalid upload staging directory"));
        }
        Ok(dir)
    }

    async fn paths(&self, id: &str) -> Result<(PathBuf, PathBuf)> {
        let dir = self.directory().await?;
        let part = files::resolve(dir, &format!("{id}.part"), true).await?;
        let info = files::resolve(dir, &format!("{id}.json"), true).await?;
        Ok((part, info))
    }
}

async fn destination(root: &Path, dir: &str, name: &str) -> Result<PathBuf> {
    files::component(name)?;
    let path = files::resolve(root, dir, true).await?;
    fs::create_dir_all(&path).await?;
    files::resolve(&path, name, true).await
}

pub(super) async fn multipart(
    State(app): State<App>,
    Query(params): Query<Params>,
    body: Multipart,
) -> Result<Json<Value>> {
    let dir = params.get("dir").map_or(".", String::as_str);
    let count = store(&app, dir, body).await?;
    Ok(Json(json!({"ok":true,"count":count})))
}

// A dropped multipart request must relinquish its provisional bytes too.
struct MultipartReservation<'a>(&'a Capacity, String);

impl Drop for MultipartReservation<'_> {
    fn drop(&mut self) {
        self.0.release(&self.1);
    }
}

pub(super) async fn store(app: &App, dir: &str, mut body: Multipart) -> Result<usize> {
    let cap = &app.uploads.capacity;
    cap.ready(&app.shared).await?;
    let stage = app.uploads.directory().await?;
    let mut count = 0usize;
    while let Some(mut field) = body
        .next_field()
        .await
        .map_err(|_| bad("invalid multipart upload"))?
    {
        let Some(name) = field.file_name().map(str::to_owned) else {
            continue;
        };
        files::component(&name)?;
        files::resolve(&app.root, dir, true).await?;
        let (file, temp) = tempfile::NamedTempFile::new_in(stage)?.into_parts();
        let reader = std::fs::File::open(&temp)?;
        let mut file = File::from_std(file);
        let reservation = MultipartReservation(cap, uuid::Uuid::new_v4().to_string());
        let mut size = 0u64;
        let mut digest = Sha256::new();
        while let Some(data) = field
            .chunk()
            .await
            .map_err(|_| bad("invalid multipart field"))?
        {
            let next = size
                .checked_add(data.len() as u64)
                .ok_or_else(|| bad("invalid file size"))?;
            cap.admit(&app.shared, &reservation.1, next, size)?;
            file.write_all(&data).await?;
            file.flush().await?;
            digest.update(&data);
            size = next;
            cap.incoming.fetch_add(data.len() as u64, Ordering::Relaxed);
            cap.progress(&reservation.1, size);
        }
        file.sync_data().await?;
        drop(file);
        let verified = Verified::multipart(reader, size, digest)?;
        let _publish = app.uploads.publishing.lock().await;
        let target = destination(&app.root, dir, &name).await?;
        verified.check(&temp)?;
        temp.persist(&target).map_err(|e| e.error)?;
        verified.publish(app, &reservation.1, target);
        count += 1;
    }
    if count == 0 {
        return Err(bad("no files provided"));
    }
    app.event(format!("Uploaded {count} file(s) · {dir}"));
    Ok(count)
}

fn id(params: &Params) -> Result<&str> {
    params
        .get("id")
        .map(String::as_str)
        .ok_or_else(|| bad("missing upload id"))
}

// A client may disconnect while a file operation is in flight. Keep the
// per-transfer lock until the operation (including its checkpoint) settles.
async fn commit<T: Send + 'static>(
    op: impl std::future::Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(op).await.map_err(io::Error::other)?
}

impl Transfer {
    async fn load(id: &str, info: &Path, part: &Path, before_append: bool) -> Result<Self> {
        let bytes = fs::read(info).await?;
        let mut t: Self =
            serde_json::from_slice(&bytes).map_err(|_| bad("invalid upload metadata"))?;
        if t.meta.id()? != id {
            return Err(bad("upload metadata does not match id"));
        }
        match fs::metadata(part).await {
            Ok(meta) => {
                // Any bytes after the checkpoint belong to a torn write and
                // will be overwritten by the next chunk. Never acknowledge them.
                let legacy = t.received.is_none();
                let received = *t.received.get_or_insert(meta.len());
                if !meta.is_file() || received > t.meta.size || meta.len() < received {
                    return Err(bad("damaged partial upload; cancel and restart"));
                }
                // A prepared receipt is committed only by moving the .part.
                t.published = None;
                if legacy && before_append {
                    t.save(info)?;
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && t.published.is_some()
                    && t.received == Some(t.meta.size) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(t)
    }

    fn save(&self, info: &Path) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(info.parent().unwrap())?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(info).map_err(|e| e.error)?;
        Ok(())
    }

    // A reconnect can happen just before a restart. Persist its activity
    // without touching the part file (which would invalidate the digest).
    fn touch(&self, info: &Path, cap: &Capacity, id: &str) {
        if self.published.is_none() {
            cap.progress(id, self.received.unwrap());
            if self.managed && !cap.ttl.is_zero() {
                let _ = std::fs::File::options()
                    .write(true)
                    .open(info)
                    .and_then(|file| file.set_modified(std::time::SystemTime::now()));
            }
        }
    }

    fn response(&self, id: &str) -> Json<Value> {
        let done = self.published.as_ref();
        Json(json!({
            "id":id, "received":self.received, "size":self.meta.size, "dir":self.meta.dir,
            "name":done.map_or(&self.meta.name, |p| &p.name), "complete":done.is_some(),
            "sha256":done.map(|p| &p.sha256), "ok":true,
        }))
    }
}

pub(super) async fn init(
    State(app): State<App>,
    Json(mut meta): Json<Upload>,
) -> Result<Json<Value>> {
    files::component(&meta.name)?;
    files::resolve(&app.root, &meta.dir, true).await?;
    if meta.size > i64::MAX as u64 {
        return Err(bad("invalid file size"));
    }
    // A client with no stable key cannot identify an earlier transfer safely.
    if meta.key.is_empty() {
        meta.key = uuid::Uuid::new_v4().simple().to_string();
    }
    let id = meta.id()?;
    commit(async move {
        let _lock = app.uploads.lock(&id).await?;
        let (part, info) = app.uploads.paths(&id).await?;
        let cap = &app.uploads.capacity;
        cap.ready(&app.shared).await?;
        let transfer = if fs::try_exists(&info).await? {
            let transfer = Transfer::load(&id, &info, &part, false).await?;
            if transfer.meta != meta {
                return Err(bad("upload metadata collision"));
            }
            if transfer.published.is_none() {
                cap.admit(
                    &app.shared,
                    &id,
                    transfer.meta.size,
                    transfer.received.unwrap(),
                )?;
                transfer.touch(&info, cap, &id);
            }
            transfer
        } else {
            cap.admit(&app.shared, &id, meta.size, 0)?;
            let result = tokio::task::spawn_blocking(move || -> Result<Transfer> {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(part)?;
                if file.metadata()?.len() != 0 {
                    return Err(bad("partial upload has no metadata; cancel and restart"));
                }
                let transfer = Transfer {
                    meta,
                    received: Some(0),
                    published: None,
                    prefix: None,
                    managed: true,
                };
                transfer.save(&info)?;
                Ok(transfer)
            })
            .await
            .map_err(io::Error::other)
            .map_err(Error::from)
            .and_then(|r| r);
            if result.is_err() {
                cap.release(&id);
            }
            result?
        };
        if transfer.published.is_none() {
            app.uploads
                .progress(&id, &transfer.meta, transfer.received.unwrap(), "uploading");
            app.event(format!("Upload started · {}", transfer.meta.name));
        }
        Ok(transfer.response(&id))
    })
    .await
}

pub(super) async fn chunk(
    State(app): State<App>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let id = id(&params)?.to_owned();
    let offset: u64 = params
        .get("offset")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("invalid offset"))?;
    commit(async move {
        let _lock = app.uploads.lock(&id).await?;
        let (part, info) = app.uploads.paths(&id).await?;
        let mut transfer = Transfer::load(&id, &info, &part, true).await?;
        let received = transfer.received.unwrap();
        if transfer.published.is_some() || offset != received {
            return Ok((StatusCode::CONFLICT, transfer.response(&id)).into_response());
        }
        if body.is_empty() || body.len() as u64 > transfer.meta.size - received {
            return Err(bad("invalid chunk size"));
        }
        let next = received + body.len() as u64;
        let cap = &app.uploads.capacity;
        cap.ready(&app.shared).await?;
        cap.admit(&app.shared, &id, transfer.meta.size, received)?;
        transfer.managed = true;
        let owner = app.clone();
        let key = id.clone();
        let transfer = tokio::task::spawn_blocking(move || {
            let uploads = &owner.uploads;
            uploads.digests.append(
                &uploads.capacity,
                &key,
                transfer,
                (&part, &info),
                &body,
                &headers,
            )
        })
        .await
        .map_err(io::Error::other)??;
        app.uploads.progress(&id, &transfer.meta, next, "uploading");
        Ok(Json(json!({"received":next})).into_response())
    })
    .await
}

pub(super) async fn status(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let id = id(&params)?;
    let _lock = app.uploads.lock(id).await?;
    let (part, info) = app.uploads.paths(id).await?;
    let transfer = Transfer::load(id, &info, &part, false).await?;
    transfer.touch(&info, &app.uploads.capacity, id);
    Ok(transfer.response(id))
}

pub(super) async fn cancel(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let id = id(&params)?.to_owned();
    commit(async move {
        let _lock = app.uploads.lock(&id).await?;
        let (part, info) = app.uploads.paths(&id).await?;
        for path in [part, info] {
            if let Err(e) = fs::remove_file(path).await {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
        }
        app.uploads.forget(&id);
        app.event("Upload cancelled".into());
        Ok(Json(json!({"ok":true})))
    })
    .await
}

// An overwrite confirmation is specific to this transfer, filename and target
// revision. Filesystems without reliable revision information only offer rename.
enum Publication {
    Create,
    Replace,
    Conflict(Response),
}

fn check_target(path: &Path, id: &str, name: &str, replace: Option<&str>) -> Result<Publication> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Publication::Create),
        Err(e) => return Err(e.into()),
    };
    let revision = if meta.is_file() && !files::link(&meta) {
        std::fs::File::open(path)
            .ok()
            .and_then(|file| crate::identity::opened(&file, &meta))
            .map(|key| hex::encode(Sha256::digest(format!("{id}\0{name}\0{key}"))))
    } else {
        None
    };
    if revision.is_some() && replace == revision.as_deref() {
        return Ok(Publication::Replace);
    }
    Ok(Publication::Conflict(
        (
            StatusCode::CONFLICT,
            Json(json!({"error":"destination already exists","name":name,"revision":revision})),
        )
            .into_response(),
    ))
}

fn check_hash(expected: Option<&str>, actual: &str) -> Result<()> {
    if expected.is_some_and(|s| !s.eq_ignore_ascii_case(actual)) {
        return Err(Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "file hash mismatch",
        ));
    }
    Ok(())
}

pub(super) async fn finish(
    State(app): State<App>,
    Query(params): Query<Params>,
    body: Bytes,
) -> Result<Response> {
    let id = id(&params)?.to_owned();
    let options = if body.is_empty() {
        Finish::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| bad("invalid finish request"))?
    };
    commit(async move {
        let _lock = app.uploads.lock(&id).await?;
        let (part, info) = app.uploads.paths(&id).await?;
        let transfer = Transfer::load(&id, &info, &part, false).await?;
        if let Some(done) = &transfer.published {
            check_hash(options.expected_sha.as_deref(), &done.sha256)?;
            return Ok(transfer.response(&id).into_response());
        }
        let size = transfer.meta.size;
        if transfer.received != Some(size) {
            return Err(Error(StatusCode::UNPROCESSABLE_ENTITY, "incomplete upload"));
        }
        let name = options.name.unwrap_or_else(|| transfer.meta.name.clone());
        files::component(&name)?;
        let dest = destination(&app.root, &transfer.meta.dir, &name).await?;
        if let Publication::Conflict(conflict) =
            check_target(&dest, &id, &name, options.replace.as_deref())?
        {
            transfer.touch(&info, &app.uploads.capacity, &id);
            app.uploads.remove(&id);
            return Ok(conflict);
        }
        app.uploads
            .progress(&id, &transfer.meta, size, "processing");
        let source = part.clone();
        let owner = app.clone();
        let key = id.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<_> {
            let uploads = &owner.uploads;
            let verified = uploads
                .digests
                .finish(&uploads.capacity, &key, &transfer, &source)?;
            Ok((transfer, verified))
        })
        .await;
        app.uploads.remove(&id);
        let (mut transfer, verified) = result.map_err(io::Error::other)??;
        let sha256 = verified.sha256.clone();
        check_hash(options.expected_sha.as_deref(), &sha256)?;

        // Write the receipt before publication. After a crash, the presence
        // of the part file tells retries exactly which side of the move won.
        transfer.published = Some(Receipt {
            name: name.clone(),
            sha256,
        });
        let transfer = tokio::task::spawn_blocking(move || -> Result<Transfer> {
            transfer.save(&info)?;
            Ok(transfer)
        })
        .await
        .map_err(io::Error::other)??;
        let _publish = app.uploads.publishing.lock().await;
        let dest = destination(&app.root, &transfer.meta.dir, &name).await?;
        verified.check(&part)?;
        let mut source = tempfile::TempPath::try_from_path(part)?;
        source.disable_cleanup(true);
        match check_target(&dest, &id, &name, options.replace.as_deref())? {
            Publication::Conflict(conflict) => return Ok(conflict),
            Publication::Replace => source.persist(&dest).map_err(|e| e.error)?,
            Publication::Create => source.persist_noclobber(&dest).map_err(|e| e.error)?,
        }
        verified.publish(&app, &id, dest);
        app.event(format!("Upload complete · {name}"));
        Ok(transfer.response(&id).into_response())
    })
    .await
}
