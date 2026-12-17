use crate::{cache, integrity::Monitor, tree, Snapshot};
use notify::{
    event::{AccessKind, AccessMode},
    EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use std::sync::OnceLock;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

const RECONCILE: Duration = Duration::from_secs(15);
const RETRY: Duration = Duration::from_secs(2);
const DEBOUNCE: Duration = Duration::from_millis(150);

fn status(state: &str, detail: &str) -> String {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    serde_json::json!({"kind":"watcher", "state":state, "detail":detail, "at":at}).to_string()
}

// Coalesce event bursts into one wakeup. If the OS drops an event or the
// pending set grows too large, invalidate the entire cache on the next sweep.
#[derive(Clone)]
struct Wake {
    signal: mpsc::SyncSender<()>,
    paths: Arc<Mutex<HashSet<PathBuf>>>,
    uploaded: Arc<Mutex<cache::Index>>,
}

impl Wake {
    fn record(&self, root: &Path, event: notify::Result<notify::Event>) {
        let mut paths = self.paths.lock().unwrap();
        match event {
            Ok(event) if !event.need_rescan() => {
                match event.kind {
                    EventKind::Access(AccessKind::Close(AccessMode::Write)) => {}
                    EventKind::Access(_) => return, // includes our own reads
                    _ => {}
                }
                if !paths.contains(root) {
                    paths.extend(event.paths);
                }
                if paths.len() > 8192 {
                    paths.clear();
                    paths.insert(root.to_owned());
                }
            }
            _ => {
                paths.clear();
                paths.insert(root.to_owned());
            }
        }
        let _ = self.signal.try_send(());
    }
}

#[derive(Clone)]
pub struct Shared {
    root: Arc<PathBuf>,
    monitor: Arc<Monitor>,
    startup: Arc<OnceLock<Startup>>,
    rx: watch::Receiver<Arc<Snapshot>>,
    state: watch::Receiver<String>,
    wake: Wake,
    // Dropping the last handle releases the OS watch and the wakeup sender,
    // allowing the scan thread to exit.
    _watcher: Option<Arc<Mutex<RecommendedWatcher>>>,
}

#[derive(serde::Serialize)]
pub(crate) struct Startup {
    pub persistent: bool,
    pub hashed_files: u64,
    pub reused_files: u64,
    pub hashed_bytes: u64,
    pub elapsed_ms: u128,
}

impl Shared {
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.rx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.rx.clone()
    }

    pub fn status(&self) -> watch::Receiver<String> {
        self.state.clone()
    }

    pub fn refresh(&self) {
        let _ = self.wake.signal.try_send(());
    }

    pub(crate) fn integrity(&self) -> &Monitor {
        &self.monitor
    }

    pub(crate) fn verify_now(&self) {
        self.monitor.requested.store(true, Ordering::Release);
        self.refresh();
    }

    // Reuse a digest only for the same open file incarnation that the uploader
    // published. A replacement, metadata change or unsupported file ID is a miss.
    pub(crate) fn uploaded(
        &self,
        path: PathBuf,
        sha256: String,
        size: u64,
        modified: SystemTime,
        identity: String,
    ) {
        if let Ok(rel) = path.strip_prefix(self.root.as_path()) {
            if let Some(rel) = rel.to_str() {
                let mut dirty = self.wake.paths.lock().unwrap();
                let mut hints = self.wake.uploaded.lock().unwrap();
                if hints.len() < 8192 {
                    hints.insert(
                        rel.replace('\\', "/"),
                        cache::Entry {
                            digest: sha256,
                            size,
                            modified: cache::timestamp(modified),
                            identity,
                            published: true,
                        },
                    );
                }
                dirty.insert(path);
            }
        }
        self.refresh();
    }

    pub(crate) fn startup(&self) -> Option<&Startup> {
        self.startup.get()
    }

    #[cfg(test)]
    pub fn start(root: PathBuf, jobs: usize) -> io::Result<Self> {
        Self::spawn(root, jobs, None)
    }

    pub fn start_persistent(root: PathBuf, jobs: usize, verify: bool) -> io::Result<Self> {
        Self::spawn(root, jobs, Some(verify))
    }

    fn spawn(root: PathBuf, jobs: usize, persistent: Option<bool>) -> io::Result<Self> {
        let (signal, requests) = mpsc::sync_channel(1);
        let wake = Wake {
            signal,
            paths: Arc::default(),
            uploaded: Arc::default(),
        };
        let events = wake.clone();
        let watched = root.clone();
        let watcher = notify::recommended_watcher(move |event| events.record(&watched, event))
            .and_then(|mut watcher| {
                watcher.watch(&root, RecursiveMode::Recursive)?;
                Ok(Arc::new(Mutex::new(watcher)))
            })
            .map_err(|e| eprintln!("Filesystem events unavailable ({e}), polling instead"))
            .ok();
        let interval = if watcher.is_some() { RECONCILE } else { RETRY };

        // Start listening before the first scan so no write is lost during it.
        let (tx, rx) = watch::channel(Arc::new(Snapshot::starting()));
        let (state_tx, state) = watch::channel(status("scanning", ""));
        let paths = wake.paths.clone();
        let pending = wake.uploaded.clone();
        let vault = Arc::new(root.clone());
        let monitor = Arc::new(Monitor::new(&root, persistent.is_some())?);
        let history = monitor.clone();
        let startup = Arc::new(OnceLock::new());
        let report = startup.clone();
        thread::Builder::new().name("scan".into()).spawn(move || {
            let started = Instant::now();
            let mut cache = persistent.and_then(|verify| cache::Cache::open(&root, verify));
            let mut delay = Duration::ZERO;
            let mut retry = HashSet::new();
            let mut uploads = cache::Index::new();
            loop {
                match requests.recv_timeout(delay) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(()) => {
                        thread::sleep(DEBOUNCE);
                        let _ = requests.try_recv();
                    }
                }
                let mut dirty = {
                    let mut paths = paths.lock().unwrap();
                    uploads.extend(pending.lock().unwrap().drain());
                    std::mem::take(&mut *paths)
                };
                dirty.extend(retry.drain());
                let old = tx.borrow().clone();
                let checking = history.requested.swap(false, Ordering::AcqRel)
                    || history.due()
                    || (old.version == 0 && persistent == Some(true));
                if checking {
                    history.begin();
                    dirty.insert(root.clone());
                }
                let empty = cache::Index::new();
                let index = if checking {
                    Some(&empty)
                } else if old.version == 0 {
                    cache.as_ref().map(|c| &c.index)
                } else {
                    Some(&uploads)
                };
                state_tx.send_replace(status(if checking { "verifying" } else { "scanning" }, ""));
                let done = AtomicU64::new(0);
                let last = Mutex::new(Instant::now());
                let progress = |bytes, total| {
                    let n = done.fetch_add(bytes, Ordering::Relaxed) + bytes;
                    if let Ok(mut last) = last.try_lock() {
                        if bytes == 0 || last.elapsed() >= Duration::from_millis(250) {
                            state_tx
                                .send_replace(status("hashing", &format!("{n} / {total} bytes")));
                            *last = Instant::now();
                        }
                    }
                };
                match tree::scan_with_index(&root, jobs, Some(&old), &dirty, Some(&progress), index)
                {
                    Ok(next) => {
                        let changed = next.root != old.root;
                        if changed || checking || history.needs_sync() {
                            let full =
                                checking || (old.version == 0 && next.hashed_files == next.files);
                            history.record(
                                (old.version > 0).then_some(&old),
                                &next,
                                &uploads,
                                full,
                            );
                        }
                        uploads.clear();
                        if changed || cache.as_ref().is_some_and(|c| c.needs_sync()) {
                            let persisted = cache.as_mut().is_some_and(|c| {
                                c.publish((old.version > 0).then_some(&old), &next)
                            });
                            if old.version == 0 {
                                let summary = Startup {
                                    persistent: persisted,
                                    hashed_files: next.hashed_files,
                                    reused_files: next.files - next.hashed_files,
                                    hashed_bytes: next.hashed_bytes,
                                    elapsed_ms: started.elapsed().as_millis(),
                                };
                                eprintln!("Startup: {}", serde_json::to_string(&summary).unwrap());
                                let _ = report.set(summary);
                            }
                        }
                        let detail = format!(
                            "{} files · {} folders · {:.1} ms",
                            next.files,
                            next.dirs,
                            next.elapsed_ns as f64 / 1e6
                        );
                        // Renames and time changes can leave the root hash unchanged.
                        if changed && tx.send(Arc::new(next)).is_err() {
                            break;
                        }
                        state_tx.send_replace(status("idle", &detail));
                        delay = history.delay(interval);
                    }
                    Err(e) => {
                        eprintln!("Keeping previous snapshot, retrying: {e}");
                        if checking {
                            history.failed();
                        }
                        state_tx.send_replace(status("error", "Scan failed, retrying"));
                        retry = dirty;
                        delay = RETRY;
                    }
                }
            }
        })?;
        Ok(Self {
            monitor,
            root: vault,
            startup,
            rx,
            state,
            wake,
            _watcher: watcher,
        })
    }
}
