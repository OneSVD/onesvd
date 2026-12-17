//! Each deleted item has a private directory outside the watched tree.
//! Persist the original path before moving the data. No expiration or
//! automatic cleanup can remove a payload from the recycle bin.
use super::*;
use serde::Serialize;
use tokio::io::AsyncWriteExt;

#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    path: String,
    directory: bool,
    deleted: u64,
}

fn valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

async fn directory(root: &Path, root_id: &str, create: bool) -> Result<PathBuf> {
    let base = root
        .parent()
        .ok_or_else(|| bad("recycle bin requires a parent directory"))?
        .join(format!(".onesvd-trash-{root_id}"));
    if create && !fs::try_exists(&base).await? {
        let result = {
            #[cfg(unix)]
            {
                fs::DirBuilder::new().mode(0o700).create(&base).await
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(&base).await
            }
        };
        if let Err(e) = result {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
        }
    }
    let meta = fs::symlink_metadata(&base).await?;
    if !meta.is_dir() || files::link(&meta) {
        return Err(bad("invalid recycle bin"));
    }
    Ok(base)
}

async fn read(base: &Path, id: &str) -> Result<(Entry, PathBuf)> {
    if !valid(id) {
        return Err(bad("invalid recycle bin ID"));
    }
    let slot = files::resolve(base, id, false).await?;
    let info = files::resolve(&slot, "info.json", false).await?;
    let data = files::resolve(&slot, "item", false).await?;
    let meta = fs::metadata(&info).await?;
    if !meta.is_file() || meta.len() > 256 * 1024 {
        return Err(bad("invalid recycle bin record"));
    }
    let entry: Entry = serde_json::from_slice(&fs::read(info).await?)
        .map_err(|_| bad("invalid recycle bin record"))?;
    if entry.id != id || entry.directory != fs::metadata(&data).await?.is_dir() {
        return Err(bad("inconsistent recycle bin record"));
    }
    Ok((entry, data))
}

async fn store(base: &Path, rel: String, src: &Path) -> Result<String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let slot = base.join(&id);
    let entry = Entry {
        id: id.clone(),
        path: rel,
        directory: fs::metadata(src).await?.is_dir(),
        deleted: now_ms(),
    };
    fs::create_dir(&slot).await?;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(slot.join("info.json"))
        .await?;
    file.write_all(&serde_json::to_vec(&entry).map_err(io::Error::other)?)
        .await?;
    file.sync_all().await?;
    drop(file);
    move_new(src, &slot.join("item")).await?;
    Ok(id)
}

pub(in crate::web) async fn recycle(app: &App, paths: &[String]) -> Result<Vec<String>> {
    recycle_checked(app, paths, None).await
}

fn stale() -> Error {
    Error(
        StatusCode::CONFLICT,
        "The copies changed. Review the group again.",
    )
}

// Recheck both the requested files and one unselected survivor. A cached
// identity includes the change timestamp; otherwise verify the bytes directly.
async fn check_copies(app: &App, items: &[(String, PathBuf)], digest: &str) -> Result<()> {
    let wanted = items
        .iter()
        .map(|(path, _)| path.as_str())
        .collect::<std::collections::HashSet<_>>();
    let snapshot = app.shared.snapshot();
    let mut checks = Vec::new();
    let mut survivor = None;
    visit(&snapshot.root, &mut |node| {
        if node.kind == "file" && node.sha256 == digest {
            if wanted.contains(node.path.as_str()) {
                checks.push(node);
            } else if survivor.is_none() {
                survivor = Some(node);
            }
        }
    });
    if checks.len() != items.len() {
        return Err(stale());
    }
    checks.push(survivor.ok_or_else(stale)?);
    let mut live = Vec::new();
    for node in checks {
        let path = files::resolve(&app.root, &node.path, false)
            .await
            .map_err(|_| stale())?;
        live.push((path, node.identity.clone(), node.size, node.modified));
    }
    let digest = digest.to_owned();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut buf = vec![0u8; 1 << 20];
        for (path, identity, size, modified) in live {
            let meta = std::fs::symlink_metadata(&path)?;
            if files::link(&meta)
                || !meta.is_file()
                || meta.len() != size
                || Some(meta.modified()?) != modified
            {
                return Err(stale());
            }
            let mut file = std::fs::File::open(path)?;
            if identity.is_some() {
                if crate::identity::opened(&file, &meta) != identity {
                    return Err(stale());
                }
            } else {
                let mut sha = Sha256::new();
                loop {
                    let n = std::io::Read::read(&mut file, &mut buf)?;
                    if n == 0 {
                        break;
                    }
                    sha.update(&buf[..n]);
                }
                if hex::encode(sha.finalize()) != digest {
                    return Err(stale());
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

async fn recycle_checked(app: &App, paths: &[String], digest: Option<&str>) -> Result<Vec<String>> {
    let _guard = app.uploads.publishing.lock().await;
    let items = selection(&app.root, paths).await?;
    if let Some(sha) = digest {
        check_copies(app, &items, sha).await?;
    }
    let base = directory(&app.root, &app.root_id, true).await?;
    let mut ids = Vec::new();
    for (rel, src) in items {
        ids.push(store(&base, rel.clone(), &src).await?);
        app.uploads.removed(&src);
        app.shared.refresh();
        app.event(format!("Recycled · {rel}"));
    }
    Ok(ids)
}

pub(super) async fn trash(
    State(app): State<App>,
    Json(items): Json<Selection>,
) -> Result<Json<Value>> {
    let ids = recycle_checked(&app, &items.paths, items.duplicate_sha.as_deref()).await?;
    Ok(Json(json!({"ok":true,"ids":ids})))
}

pub(super) async fn list(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let base = match directory(&app.root, &app.root_id, false).await {
        Ok(dir) => dir,
        Err(Error(StatusCode::NOT_FOUND, _)) => return Ok(Json(json!({"total":0,"items":[]}))),
        Err(err) => return Err(err),
    };
    let mut entries = Vec::new();
    let mut dirs = fs::read_dir(&base).await?;
    while let Some(slot) = dirs.next_entry().await? {
        let id = slot.file_name();
        if let Some(id) = id.to_str().filter(|s| valid(s)) {
            // Ignore a concurrently restored item or an incomplete metadata write.
            if let Ok((entry, _)) = read(&base, id).await {
                entries.push(entry);
            }
        }
    }
    entries.sort_unstable_by(|a, b| b.deleted.cmp(&a.deleted).then_with(|| a.id.cmp(&b.id)));
    let total = entries.len();
    let items = entries
        .into_iter()
        .skip(offset(&params))
        .take(PAGE)
        .collect::<Vec<_>>();
    Ok(Json(json!({"total":total,"items":items})))
}

#[derive(Deserialize)]
pub(super) struct Restore {
    id: String,
    to: Option<String>,
}

async fn clear_record(base: &Path, id: &str) {
    let slot = base.join(id);
    let _ = fs::remove_file(slot.join("info.json")).await;
    let _ = fs::remove_dir(slot).await;
}

pub(super) async fn restore(
    State(app): State<App>,
    Json(item): Json<Restore>,
) -> Result<Json<Value>> {
    let _guard = app.uploads.publishing.lock().await;
    let base = directory(&app.root, &app.root_id, false).await?;
    let (entry, src) = read(&base, &item.id).await?;
    let rel = item.to.unwrap_or(entry.path);
    let dest = files::resolve(&app.root, &rel, true).await?;
    if dest == app.root {
        return Err(bad("cannot restore over vault root"));
    }
    let reservation = uploads::check_restore(&app, &src).await?;
    fs::create_dir_all(dest.parent().unwrap()).await?;
    let dest = files::resolve(&app.root, &rel, true).await?;
    move_new(&src, &dest).await?;
    reservation.commit(&dest);
    app.shared.refresh();
    app.event(format!("Restored · {rel}"));
    clear_record(&base, &item.id).await;
    Ok(Json(json!({"ok":true,"path":rel})))
}

#[derive(Deserialize)]
pub(super) struct Purge {
    id: String,
    confirm: String,
}

pub(super) async fn purge(State(app): State<App>, Json(item): Json<Purge>) -> Result<Json<Value>> {
    if item.confirm != "delete permanently" {
        return Err(bad("permanent deletion requires confirmation"));
    }
    let _guard = app.uploads.publishing.lock().await;
    let base = directory(&app.root, &app.root_id, false).await?;
    let (entry, src) = read(&base, &item.id).await?;
    if entry.directory {
        fs::remove_dir_all(&src).await?;
    } else {
        fs::remove_file(&src).await?;
    }
    clear_record(&base, &item.id).await;
    app.event(format!("Permanently deleted · {}", entry.path));
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bin_survives_reopen_and_restore_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        fs::create_dir(&root).await.unwrap();
        let file = root.join("original");
        fs::write(&file, b"one").await.unwrap();
        let base = directory(&root, "test", true).await.unwrap();
        assert!(!base.starts_with(&root));
        let id = store(&base, "original".to_owned(), &file).await.unwrap();
        assert!(!file.exists());
        assert!(read(&base, "../escape").await.is_err());
        let reopened = directory(&root, "test", false).await.unwrap();
        let (entry, data) = read(&reopened, &id).await.unwrap();
        assert_eq!(entry.path, "original");
        fs::write(&file, b"two").await.unwrap();
        assert!(move_new(&data, &file).await.is_err());
        assert_eq!(fs::read(&file).await.unwrap(), b"two");
        let other = root.join("restored");
        move_new(&data, &other).await.unwrap();
        assert_eq!(fs::read(other).await.unwrap(), b"one");
        clear_record(&base, &id).await;
        assert!(!base.join(id).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bin_rejects_symlinked_storage() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        fs::create_dir(&root).await.unwrap();
        std::os::unix::fs::symlink(&root, tmp.path().join(".onesvd-trash-test")).unwrap();
        assert!(directory(&root, "test", true).await.is_err());
    }
}
