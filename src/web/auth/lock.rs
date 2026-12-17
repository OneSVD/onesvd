//! The write lock belongs to the vault, independently of the disposable hash cache.
//! A configured legacy verifier takes precedence over browser setup.
use super::*;
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use std::{fs, io::Write, sync::OnceLock};
use tokio::sync::Semaphore;

// Bound memory-intensive password checks without blocking async runtime threads.
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);

pub(super) enum Verifier {
    Configured([u8; 32]),
    Saved(String),
}

pub(super) struct WebLock {
    path: Option<PathBuf>,
    verifier: OnceLock<Verifier>,
}

impl WebLock {
    pub(super) fn load(root: &Path, id: &str, configured: Option<[u8; 32]>) -> io::Result<Self> {
        let path = root.parent().map(|p| p.join(format!(".onesvd-lock-{id}")));
        // A Windows service can write to the staging directory without having
        // permission to create arbitrary files in the vault's parent.
        #[cfg(windows)]
        let path = match path {
            Some(legacy) if !legacy.try_exists()? => {
                let stage = legacy
                    .parent()
                    .unwrap()
                    .join(format!(".onesvd-uploads-{id}"));
                // Uploads::new has already rejected links and non-directories.
                Some(if stage.is_dir() {
                    stage.join("web.lock")
                } else {
                    legacy
                })
            }
            path => path,
        };
        let verifier = OnceLock::new();
        if let Some(key) = configured {
            verifier.get_or_init(|| Verifier::Configured(key));
        } else if let Some(p) = &path {
            match fs::symlink_metadata(p) {
                Ok(meta) => {
                    if !meta.is_file() || files::link(&meta) || meta.len() > 1024 {
                        return Err(io::Error::other("invalid web lock file"));
                    }
                    let saved = fs::read_to_string(p)?;
                    let hash = PasswordHash::new(&saved)
                        .map_err(|_| io::Error::other("invalid saved web lock"))?;
                    if hash.algorithm.as_str() != "argon2id"
                        || hash.salt.is_none()
                        || hash.hash.is_none()
                    {
                        return Err(io::Error::other("invalid saved web lock"));
                    }
                    verifier.get_or_init(|| Verifier::Saved(saved));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self { path, verifier })
    }

    pub(super) fn active(&self) -> bool {
        self.verifier.get().is_some()
    }

    pub(super) async fn allows(&self, key: &[u8]) -> bool {
        match self.verifier.get() {
            None => true,
            Some(Verifier::Configured(hash)) => matches(hash, key),
            Some(Verifier::Saved(saved)) => {
                if key.is_empty() || key.len() > 4096 {
                    return false;
                }
                let Ok(permit) = HASH_SLOTS.acquire().await else {
                    return false;
                };
                let saved = saved.clone();
                let key = key.to_vec();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    PasswordHash::new(&saved)
                        .is_ok_and(|hash| Argon2::default().verify_password(&key, &hash).is_ok())
                })
                .await
                .unwrap_or(false)
            }
        }
    }

    fn create(&self, password: &str) -> Result<()> {
        let conflict = || Error(StatusCode::CONFLICT, "A web password is already set.");
        if self.active() {
            return Err(conflict());
        }
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| bad("The vault needs a writable parent directory."))?;
        let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes())
            .map_err(|_| io::Error::other("cannot generate web lock salt"))?;
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|_| io::Error::other("cannot save web lock"))?
            .to_string();
        // Never replace a verifier created by another simultaneous request.
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        tmp.write_all(hash.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|err| {
            if err.error.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                Error::from(err.error)
            }
        })?;
        self.verifier
            .set(Verifier::Saved(hash))
            .map_err(|_| conflict())
    }
}

#[derive(serde::Deserialize)]
pub(in crate::web) struct Password {
    password: String,
}

pub(in crate::web) async fn state(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    Json(app.auth.state(&headers))
}

pub(in crate::web) async fn configure(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<Password>,
) -> Result<Json<Value>> {
    if form.password.trim().is_empty() || form.password.len() > 4096 {
        return Err(bad("Enter a nonblank password up to 4096 bytes."));
    }
    let permit = HASH_SLOTS.acquire().await.map_err(io::Error::other)?;
    let owner = app.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        owner.auth.upload_lock.create(&form.password)?;
        owner.auth.changed();
        Ok::<_, Error>(())
    })
    .await
    .map_err(io::Error::other)??;
    Ok(Json(app.auth.state(&headers)))
}

pub(in crate::web) async fn unlock(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<Password>,
) -> Result<Response> {
    if !app.auth.locked() || !app.auth.write_allowed(form.password.as_bytes()).await {
        return Err(Error(StatusCode::FORBIDDEN, "Check your upload password."));
    }
    let id = app.auth.issue_session(&headers, true);
    let mut response = Json(json!({"locked": true, "unlocked":true})).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie(&id, SESSION_TTL));
    app.auth.changed();
    Ok(response)
}

pub(in crate::web) async fn relock(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    if let Some(session) = app
        .auth
        .sessions
        .lock()
        .unwrap()
        .get_mut(session_id(&headers))
    {
        session.writable = false;
    }
    app.auth.changed();
    Json(app.auth.state(&headers))
}
