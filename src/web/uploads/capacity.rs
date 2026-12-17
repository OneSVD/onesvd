//! One admission ledger per vault. The transfer sidecars are its durable
//! source of truth. The OS free-space figure already excludes staged bytes.
use super::*;
use std::time::SystemTime;

#[derive(Serialize)]
pub(in crate::web) struct StorageStats {
    pub total: u64,
    pub used: u64,
    pub free: u64,
    pub available: u64,
    pub vault: u64,
    pub partial: u64,
    pub reserved: u64,
    pub uploads: u64,
    pub quota: bool,
    pub headroom: u64,
    pub ttl_secs: u64,
    pub upload_hashed_bytes: u64,
    pub resume_hashed_bytes: u64,
}

pub(super) struct Capacity {
    root: PathBuf,
    staging_volume: Option<PathBuf>,
    quota: Option<u64>,
    headroom: u64,
    pub(super) ttl: Duration,
    ledger: Mutex<Ledger>,
    pub(super) incoming: AtomicU64,
    pub(super) resumed: AtomicU64,
}

struct Reservation {
    size: u64,
    received: u64,
    touched: SystemTime,
}

#[derive(Default)]
struct Ledger {
    held: HashMap<String, Reservation>,
    // A publication must keep counting against quota until the async watcher
    // catches up. Otherwise two consecutive requests could spend the same bytes.
    pending: HashMap<PathBuf, u64>,
    checked_version: u64,
    restoring: u64,
}

fn setting(name: &str, default: u64) -> io::Result<u64> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(default),
        value => value
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| crate::invalid(format!("{name} must be a non-negative integer"))),
    }
}

fn tree_size(node: &crate::Node) -> u64 {
    node.children
        .iter()
        .fold(node.size, |n, child| n.saturating_add(tree_size(child)))
}

fn snapshot_size(snapshot: &crate::Snapshot, path: &Path) -> u64 {
    let mut node = &*snapshot.root;
    for component in path {
        let Some(child) = node
            .children
            .iter()
            .find(|n| std::ffi::OsStr::new(&n.name) == component)
        else {
            return 0;
        };
        node = child;
    }
    tree_size(node)
}

impl Ledger {
    fn vault(&mut self, root: &Path, shared: &Shared) -> u64 {
        let snapshot = shared.snapshot();
        let mut bytes = snapshot.bytes;
        let changed = self.checked_version != snapshot.version;
        self.checked_version = snapshot.version;
        self.pending.retain(|path, published| {
            let Ok(rel) = path.strip_prefix(root) else {
                return false;
            };
            let counted = snapshot_size(&snapshot, rel);
            // An external editor can replace/remove a just-published file
            // before the watcher ever sees its original size.
            if changed && counted != *published {
                match std::fs::symlink_metadata(path) {
                    Ok(meta) if files::link(&meta) => *published = 0,
                    Ok(meta) if meta.is_file() => *published = meta.len(),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => *published = 0,
                    _ => {}
                }
            }
            if counted == *published {
                return false;
            }
            bytes = bytes.saturating_sub(counted).saturating_add(*published);
            true
        });
        bytes
    }

    fn amounts(&self, exclude: Option<&str>) -> (u64, u64) {
        self.held
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != exclude)
            .fold((0u64, 0u64), |(partial, reserved), (_, entry)| {
                (
                    partial.saturating_add(entry.received),
                    reserved.saturating_add(entry.size.saturating_sub(entry.received)),
                )
            })
    }
}

fn quota_full() -> Error {
    Error(
        StatusCode::INSUFFICIENT_STORAGE,
        "Not enough space in the vault quota",
    )
}

impl Capacity {
    pub(super) fn new(root: &Path, stage: Option<&Path>) -> io::Result<Self> {
        Ok(Self {
            root: root.to_owned(),
            staging_volume: stage
                .filter(|path| path.is_dir())
                .or_else(|| root.parent())
                .map(Path::to_owned),
            quota: Some(setting("ONESVD_QUOTA_BYTES", 0)?).filter(|q| *q > 0),
            headroom: setting("ONESVD_MIN_FREE_BYTES", 64 << 20)?,
            ttl: Duration::from_secs(setting("ONESVD_UPLOAD_TTL_SECS", 7 * 86400)?),
            ledger: Mutex::default(),
            incoming: AtomicU64::new(0),
            resumed: AtomicU64::new(0),
        })
    }

    pub(super) async fn ready(&self, shared: &Shared) -> Result<()> {
        if self.quota.is_some() && shared.snapshot().version == 0 {
            let mut feed = shared.subscribe();
            if !matches!(
                tokio::time::timeout(Duration::from_secs(10), feed.wait_for(|s| s.version > 0))
                    .await,
                Ok(Ok(_))
            ) {
                return Err(Error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Still counting vault usage",
                ));
            }
        }
        Ok(())
    }

    fn available(&self) -> io::Result<u64> {
        let free = fs2::available_space(&self.root)?;
        // Staging lives in a sibling. A mount point can put it on another volume.
        match self.staging_volume.as_deref() {
            Some(parent) => Ok(free.min(fs2::available_space(parent)?)),
            None => Ok(free),
        }
    }

    // The admission check and reservation must be a single critical section.
    // Rechecking an existing ID replaces its own claim instead of doubling it.
    pub(super) fn admit(&self, shared: &Shared, id: &str, size: u64, received: u64) -> Result<()> {
        let mut ledger = self.ledger.lock().unwrap();
        let (partial, reserved) = ledger.amounts(Some(id));
        let need = size.saturating_sub(received);
        if self
            .available()?
            .saturating_sub(self.headroom)
            .saturating_sub(reserved)
            < need
        {
            return Err(Error(
                StatusCode::INSUFFICIENT_STORAGE,
                "Not enough disk space for this upload",
            ));
        }
        if let Some(quota) = self.quota {
            let vault = ledger.vault(&self.root, shared);
            let committed = vault
                .saturating_add(ledger.restoring)
                .saturating_add(partial)
                .saturating_add(reserved);
            if size > quota.saturating_sub(committed) {
                return Err(quota_full());
            }
        }
        ledger.held.insert(
            id.to_owned(),
            Reservation {
                size,
                received,
                touched: SystemTime::now(),
            },
        );
        Ok(())
    }

    pub(super) fn recover(&self, id: &str, size: u64, received: u64, touched: SystemTime) {
        self.ledger.lock().unwrap().held.insert(
            id.to_owned(),
            Reservation {
                size,
                received,
                touched,
            },
        );
    }

    pub(super) fn progress(&self, id: &str, received: u64) {
        if let Some(entry) = self.ledger.lock().unwrap().held.get_mut(id) {
            entry.received = received;
            entry.touched = SystemTime::now();
        }
    }

    pub(super) fn recent(&self, id: &str) -> bool {
        self.ledger
            .lock()
            .unwrap()
            .held
            .get(id)
            .is_some_and(|r| r.touched.elapsed().unwrap_or_default() < self.ttl)
    }

    pub(super) fn release(&self, id: &str) {
        self.ledger.lock().unwrap().held.remove(id);
    }

    pub(super) fn published(&self, id: &str, path: &Path, size: u64) {
        let mut ledger = self.ledger.lock().unwrap();
        ledger.held.remove(id);
        ledger.pending.insert(path.to_owned(), size);
    }
}

impl Uploads {
    pub(in crate::web) fn stats(&self, shared: &Shared) -> io::Result<StorageStats> {
        let cap = &self.capacity;
        let mut ledger = cap.ledger.lock().unwrap();
        let vault = ledger.vault(&cap.root, shared);
        let available = cap.available()?;
        let (partial, reserved) = ledger.amounts(None);
        let disk = fs2::total_space(&cap.root)?;
        let total = cap.quota.unwrap_or(disk);
        let used = if cap.quota.is_some() {
            vault.saturating_add(partial)
        } else {
            disk.saturating_sub(available)
        };
        let free = available
            .saturating_sub(cap.headroom)
            .saturating_sub(reserved)
            .min(
                total
                    .saturating_sub(used)
                    .saturating_sub(reserved)
                    .saturating_sub(ledger.restoring),
            );
        Ok(StorageStats {
            total,
            used,
            free,
            available,
            vault,
            partial,
            reserved,
            uploads: ledger.held.len() as u64,
            quota: cap.quota.is_some(),
            headroom: cap.headroom,
            ttl_secs: cap.ttl.as_secs(),
            upload_hashed_bytes: cap.incoming.load(Ordering::Relaxed),
            resume_hashed_bytes: cap.resumed.load(Ordering::Relaxed),
        })
    }

    pub(in crate::web) fn removed(&self, path: &Path) {
        let mut ledger = self.capacity.ledger.lock().unwrap();
        ledger.pending.retain(|item, _| !item.starts_with(path));
        ledger.pending.insert(path.to_owned(), 0);
    }

    pub(in crate::web) fn moved(&self, old: &Path, new: &Path) {
        let mut ledger = self.capacity.ledger.lock().unwrap();
        let moved = ledger
            .pending
            .iter()
            .filter_map(|(path, size)| {
                path.strip_prefix(old)
                    .ok()
                    .map(|tail| (new.join(tail), *size))
            })
            .collect::<Vec<_>>();
        ledger.pending.retain(|item, _| !item.starts_with(old));
        ledger.pending.extend(moved);
    }
}

fn restore_size(path: &Path) -> Result<u64> {
    let meta = std::fs::symlink_metadata(path)?;
    // Match the directory scanner. Never descend through links or junctions.
    if files::link(&meta) || !(meta.is_file() || meta.is_dir()) {
        return Ok(0);
    }
    if meta.is_file() {
        return Ok(meta.len());
    }
    let mut size = 0u64;
    for entry in std::fs::read_dir(path)? {
        size = size.saturating_add(restore_size(&entry?.path())?);
    }
    Ok(size)
}

pub(in crate::web) struct Restore<'a> {
    capacity: &'a Capacity,
    size: u64,
}

impl Restore<'_> {
    pub(in crate::web) fn commit(mut self, dest: &Path) {
        let mut ledger = self.capacity.ledger.lock().unwrap();
        ledger.restoring -= self.size;
        ledger.pending.insert(dest.to_owned(), self.size);
        self.size = 0;
    }
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if self.size != 0 {
            self.capacity.ledger.lock().unwrap().restoring -= self.size;
        }
    }
}

pub(in crate::web) async fn check_restore<'a>(app: &'a App, source: &Path) -> Result<Restore<'a>> {
    let cap = &app.uploads.capacity;
    cap.ready(&app.shared).await?;
    let path = source.to_owned();
    let size = tokio::task::spawn_blocking(move || restore_size(&path))
        .await
        .map_err(io::Error::other)??;
    let mut ledger = cap.ledger.lock().unwrap();
    if let Some(quota) = cap.quota {
        let (partial, reserved) = ledger.amounts(None);
        let vault = ledger.vault(&cap.root, &app.shared);
        if size
            > quota
                .saturating_sub(vault)
                .saturating_sub(ledger.restoring)
                .saturating_sub(partial)
                .saturating_sub(reserved)
        {
            return Err(quota_full());
        }
    }
    ledger.restoring = ledger.restoring.checked_add(size).ok_or_else(quota_full)?;
    Ok(Restore {
        capacity: cap,
        size,
    })
}
