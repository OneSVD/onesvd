//! A disposable per-vault index. The live directory walk is always authoritative.
use crate::tree::{Node, Snapshot};
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) type Index = HashMap<String, Entry>;

pub(crate) struct Entry {
    pub size: u64,
    pub modified: i128,
    pub identity: String,
    pub digest: String,
    // Only supplied by the in-process uploader, never loaded from SQLite.
    pub published: bool,
}

pub(crate) fn timestamp(t: SystemTime) -> i128 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

// Detect accidental corruption even when the damaged row is still valid SQLite.
// This is not authentication against someone able to rewrite the database.
fn checksum(path: &str, size: u64, modified: i128, identity: &str, digest: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update((path.len() as u64).to_le_bytes());
    h.update(path.as_bytes());
    h.update(size.to_le_bytes());
    h.update(modified.to_le_bytes());
    h.update(identity.as_bytes());
    h.update(digest);
    h.finalize().into()
}

fn directory() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("ONESVD_CACHE_DIR") {
        return Some(dir.into());
    }
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|d| PathBuf::from(d).join(".cache")));
    base.map(|base| base.join("OneSVD").join("cache"))
}

fn outside(dir: &Path, root: &Path) -> io::Result<()> {
    if dir.starts_with(root) {
        return Err(io::Error::other(
            "cache directory must be outside the vault",
        ));
    }
    Ok(())
}

fn database_path(root: &Path, dir: &Path) -> io::Result<PathBuf> {
    let root = root.canonicalize()?;
    if !dir.is_absolute() || dir.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other(
            "use an absolute cache directory without '..'",
        ));
    }
    // Check before creating anything. This also catches aliases through a link
    // or junction to an existing directory inside the served tree.
    for parent in dir.ancestors() {
        if parent.try_exists()? {
            outside(&parent.canonicalize()?, &root)?;
            break;
        }
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    let dir = dir.canonicalize()?;
    outside(&dir, &root)?;
    Ok(dir.join(database_name(&root)))
}

pub(crate) fn database_name(root: &Path) -> String {
    let id = hex::encode(Sha256::digest(root.as_os_str().as_encoded_bytes()));
    format!("v1-{id}.sqlite3")
}

pub(crate) fn history_path(root: &Path) -> io::Result<PathBuf> {
    let dir = directory().ok_or_else(|| io::Error::other("no cache location"))?;
    database_path(root, &dir.join("history"))
}

pub(crate) struct Cache {
    db: Connection,
    // Discarded after the startup scan. Subsequent diffs borrow the last tree.
    pub index: Index,
    reset: bool,
}

impl Cache {
    pub fn open(root: &Path, verify: bool) -> Option<Self> {
        let result = directory()
            .ok_or_else(|| io::Error::other("no per-user cache directory"))
            .and_then(|dir| database_path(root, &dir))
            .map_err(Into::into)
            .and_then(|path| {
                let err = match Self::connect(&path, verify) {
                    Ok(cache) => return Ok(cache),
                    Err(err) => err,
                };
                // Do not move a locked database or a file with an unknown schema.
                // Keep the damaged file for inspection if SQLite itself reports corruption.
                let code = err
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(rusqlite::Error::sqlite_error_code);
                if !matches!(
                    code,
                    Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
                ) || !path.symlink_metadata()?.is_file()
                {
                    return Err(err);
                }
                let damaged = path.with_extension(format!("damaged-{}", uuid::Uuid::new_v4()));
                fs::rename(&path, &damaged)?;
                eprintln!(
                    "Invalid cache preserved at {}. Rebuilding.",
                    damaged.display()
                );
                Self::connect(&path, true)
            });
        match result {
            Ok(cache) => Some(cache),
            Err(e) => {
                eprintln!("Persistent cache unavailable, scanning files: {e}");
                None
            }
        }
    }

    fn connect(path: &Path, verify: bool) -> Result<Self> {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(500))?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
            CREATE TABLE IF NOT EXISTS files (
                path TEXT PRIMARY KEY, size INTEGER NOT NULL, modified TEXT NOT NULL,
                identity TEXT NOT NULL, digest BLOB NOT NULL CHECK(length(digest)=32),
                checksum BLOB NOT NULL
            ) WITHOUT ROWID;",
        )?;
        let mut index = HashMap::new();
        if !verify {
            let mut stmt =
                db.prepare("SELECT path,size,modified,identity,digest,checksum FROM files")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                // A malformed record is a miss. Rebuild it from the actual file.
                let (Ok(path), Ok(size), Ok(modified), Ok(identity), Ok(digest), Ok(saved)) = (
                    row.get::<_, String>(0),
                    row.get::<_, u64>(1),
                    row.get::<_, String>(2),
                    row.get::<_, String>(3),
                    row.get::<_, [u8; 32]>(4),
                    row.get::<_, [u8; 32]>(5),
                ) else {
                    continue;
                };
                let Ok(modified) = modified.parse::<i128>() else {
                    continue;
                };
                if saved == checksum(&path, size, modified, &identity, &digest) {
                    index.insert(
                        path,
                        Entry {
                            size,
                            modified,
                            identity,
                            digest: hex::encode(digest),
                            published: false,
                        },
                    );
                }
            }
        }
        Ok(Self {
            db,
            index,
            reset: verify,
        })
    }

    pub fn needs_sync(&self) -> bool {
        self.reset
    }

    // Never publish half a generation. Dirty files, new files and deletions
    // are applied in one transaction, and idle scans never call this method.
    pub fn publish(&mut self, previous: Option<&Snapshot>, next: &Snapshot) -> bool {
        if let Err(err) = self.save(previous, next) {
            eprintln!("Persistent cache update failed: {err}");
            self.reset = true;
        } else {
            self.reset = false;
        }
        self.index = Index::new();
        !self.reset
    }

    fn save(&mut self, previous: Option<&Snapshot>, next: &Snapshot) -> Result<()> {
        let mut old = HashMap::new();
        if !self.reset {
            if let Some(snapshot) = previous {
                collect(&snapshot.root, &mut old);
            }
        }
        let mut now = HashMap::new();
        collect(&next.root, &mut now);
        let tx = self.db.transaction()?;
        if self.reset {
            tx.execute("DELETE FROM files", [])?;
        }
        {
            let mut upsert = tx.prepare(
                "INSERT OR REPLACE INTO files(path,size,modified,identity,digest,checksum)
                VALUES(?1,?2,?3,?4,?5,?6)",
            )?;
            for (&path, &node) in &now {
                let id = node.identity.as_deref().unwrap();
                let mtime = timestamp(node.modified.unwrap());
                if !self.reset
                    && (old.get(path).is_some_and(|&prior| prior == node)
                        || self.index.get(path).is_some_and(|prior| {
                            prior.size == node.size
                                && prior.modified == mtime
                                && prior.identity == id
                                && prior.digest == node.sha256
                        }))
                {
                    continue;
                }
                let digest = hex::decode(&node.sha256)?;
                let saved = checksum(path, node.size, mtime, id, &digest);
                upsert.execute(params![
                    path,
                    node.size,
                    mtime.to_string(),
                    id,
                    digest,
                    saved
                ])?;
            }
            let mut delete = tx.prepare("DELETE FROM files WHERE path=?1")?;
            for path in old
                .keys()
                .copied()
                .chain(self.index.keys().map(String::as_str))
            {
                if !now.contains_key(path) {
                    delete.execute([path])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

// Unsupported identities are intentionally absent, including from the deletion diff.
fn collect<'a>(node: &'a Node, files: &mut HashMap<&'a str, &'a Node>) {
    if node.identity.is_some() && node.modified.is_some() {
        files.insert(&node.path, node);
    }
    for child in &node.children {
        collect(child, files);
    }
}

#[test]
fn nested_cache_location_is_rejected_before_creation() {
    let temp = tempfile::tempdir().unwrap();
    let nested = temp.path().join("nested/cache");
    assert!(database_path(temp.path(), &nested).is_err());
    assert!(!temp.path().join("nested").exists());
}
