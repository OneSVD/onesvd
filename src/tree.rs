use crate::{cache, identity};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const BUFFER_SIZE: usize = 1024 * 1024;

// Keep timestamps in seconds on the wire. The private timestamp preserves
// subsecond precision for cache validation even though the UI uses seconds.
#[derive(Debug, PartialEq, Serialize)]
pub struct Node {
    pub name: String,
    pub path: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub sha256: String,
    #[serde(skip_serializing_if = "zero")]
    pub size: u64,
    #[serde(skip_serializing_if = "zero")]
    pub mtime: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    #[serde(skip)]
    pub(crate) modified: Option<SystemTime>,
    #[serde(skip)]
    pub(crate) identity: Option<String>,
}

fn zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

pub struct Snapshot {
    pub root: Arc<Node>,
    pub version: u64,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub elapsed_ns: u64,
    pub hashed_files: u64,
    pub hashed_bytes: u64,
}

impl Snapshot {
    // Version zero is private to the watcher while the first scan is pending.
    pub(crate) fn starting() -> Self {
        Self {
            root: Arc::new(Node {
                name: ".".into(),
                path: ".".into(),
                kind: "directory",
                sha256: String::new(),
                size: 0,
                mtime: 0,
                children: Vec::new(),
                modified: None,
                identity: None,
            }),
            version: 0,
            files: 0,
            dirs: 0,
            bytes: 0,
            elapsed_ns: 0,
            hashed_files: 0,
            hashed_bytes: 0,
        }
    }
}

#[derive(Default)]
struct Scan<'a> {
    previous: HashMap<&'a str, &'a Node>,
    files: u64,
    dirs: u64,
    bytes: u64,
}

fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

impl<'a> Scan<'a> {
    fn remember(&mut self, node: &'a Node) {
        if node.kind == "file" {
            self.previous.insert(&node.path, node);
        }
        for child in &node.children {
            self.remember(child);
        }
    }

    fn directory(
        &mut self,
        path: &Path,
        name: String,
        rel: String,
        dirty: &HashSet<PathBuf>,
        invalidate: bool,
    ) -> io::Result<Node> {
        self.dirs += 1;
        let mut children = Vec::new();
        for entry in fs::read_dir(path).map_err(|err| at(path, err))? {
            let entry = entry.map_err(|err| at(path, err))?;
            let full = entry.path();
            let ty = entry.file_type().map_err(|err| at(&full, err))?;
            // Never descend into links or try to read pipes and devices.
            if ty.is_symlink() || !(ty.is_file() || ty.is_dir()) {
                continue;
            }
            let name = entry.file_name().into_string().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("non-UTF-8 path: {}", full.display()),
                )
            })?;
            let child = if rel == "." {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let changed = invalidate || dirty.contains(&full);
            if ty.is_dir() {
                children.push(self.directory(&full, name, child, dirty, changed)?);
                continue;
            }

            let meta = entry.metadata().map_err(|err| at(&full, err))?;
            let size = meta.len();
            let modified = meta.modified().map_err(|err| at(&full, err))?;
            let mtime = match modified.duration_since(UNIX_EPOCH) {
                Ok(d) => d.as_secs() as i64,
                Err(e) => {
                    -(e.duration().as_secs() as i64) - i64::from(e.duration().subsec_nanos() != 0)
                }
            };
            self.files += 1;
            self.bytes += size;
            let prior = self
                .previous
                .get(child.as_str())
                .filter(|n| !changed && n.size == size && n.modified == Some(modified));
            children.push(Node {
                name,
                path: child,
                kind: "file",
                sha256: prior.map(|n| n.sha256.clone()).unwrap_or_default(),
                identity: prior.and_then(|n| n.identity.clone()),
                size,
                mtime,
                children: Vec::new(),
                modified: Some(modified),
            });
        }
        Ok(Node {
            name,
            path: rel,
            kind: "directory",
            sha256: String::new(),
            size: 0,
            mtime: 0,
            children,
            modified: None,
            identity: None,
        })
    }
}

type Progress<'a> = Option<&'a (dyn Fn(u64, u64) + Sync)>;

fn hash_file(
    path: &Path,
    node: &mut Node,
    buf: &mut [u8],
    progress: Progress<'_>,
    total: u64,
    disk: Option<&cache::Index>,
    dirty: &HashSet<PathBuf>,
) -> io::Result<bool> {
    let mut file = File::open(path)?;
    if let Some(index) = disk {
        // Check the opened file, not just its directory entry. A cache hit
        // opens a handle for metadata but never reads the payload.
        let meta = file.metadata()?;
        let modified = meta.modified()?;
        if !meta.is_file() || meta.len() != node.size || Some(modified) != node.modified {
            return Err(io::Error::other("file changed before hashing"));
        }
        node.identity = identity::opened(&file, &meta);
        if let (Some(id), Some(hit)) = (&node.identity, index.get(&node.path)) {
            if hit.size == node.size
                && hit.modified == cache::timestamp(modified)
                && hit.identity == *id
                && (hit.published
                    || dirty.is_empty()
                    || !path.ancestors().any(|p| dirty.contains(p)))
            {
                node.sha256.clone_from(&hit.digest);
                return Ok(false);
            }
        }
    }
    let mut digest = Sha256::new();
    let mut bytes = 0;
    loop {
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                digest.update(&buf[..n]);
                bytes += n as u64;
                if let Some(report) = progress {
                    report(n as u64, total);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    let after = file.metadata()?;
    if bytes != node.size
        || after.len() != node.size
        || Some(after.modified()?) != node.modified
        || (node.identity.is_some() && identity::opened(&file, &after) != node.identity)
    {
        return Err(io::Error::other("file changed during hashing"));
    }
    node.sha256 = hex::encode(digest.finalize());
    Ok(true)
}

fn pending<'a>(node: &'a mut Node, out: &mut Vec<&'a mut Node>) {
    if node.kind == "file" {
        if node.sha256.is_empty() {
            out.push(node);
        }
        return;
    }
    for child in &mut node.children {
        pending(child, out);
    }
}

fn fill(
    root: &Path,
    tree: &mut Node,
    jobs: usize,
    progress: Progress<'_>,
    disk: Option<&cache::Index>,
    dirty: &HashSet<PathBuf>,
) -> io::Result<(u64, u64)> {
    // Each scoped worker owns a scratch buffer and exclusive access to one
    // file node at a time. The queue lock is released before any I/O or SHA.
    let mut files = Vec::new();
    pending(tree, &mut files);
    files.sort_unstable_by_key(|n| Reverse(n.size));
    let workers = jobs.min(files.len());
    if workers == 0 {
        return Ok((0, 0));
    }
    let total = if let Some(report) = progress {
        let bytes = files.iter().map(|n| n.size).sum();
        report(0, bytes);
        bytes
    } else {
        0
    };
    let queue = Mutex::new(files.into_iter());
    let work = || -> io::Result<(u64, u64)> {
        let mut buf = vec![0; BUFFER_SIZE];
        let (mut count, mut bytes) = (0, 0);
        loop {
            let next = queue.lock().unwrap().next();
            let Some(node) = next else {
                return Ok((count, bytes));
            };
            let path = root.join(&node.path);
            if hash_file(&path, node, &mut buf, progress, total, disk, dirty)
                .map_err(|err| at(&path, err))?
            {
                count += 1;
                bytes += node.size;
            }
        }
    };
    thread::scope(|scope| {
        let handles: Vec<_> = (1..workers).map(|_| scope.spawn(&work)).collect();
        let (mut count, mut bytes) = work()?;
        for handle in handles {
            let (files, n) = handle.join().expect("hash worker panicked")?;
            count += files;
            bytes += n;
        }
        Ok((count, bytes))
    })
}

fn fold(node: &mut Node) {
    if node.kind == "file" {
        return;
    }
    for child in &mut node.children {
        fold(child);
    }
    // The display order also gives the Merkle preimage order. Names break
    // ties for the UI only. Hash every duplicate and feed ASCII hex, not bytes.
    node.children
        .sort_unstable_by(|a, b| a.sha256.cmp(&b.sha256).then_with(|| a.name.cmp(&b.name)));
    let mut digest = Sha256::new();
    for child in &node.children {
        digest.update(child.sha256.as_bytes());
    }
    node.sha256 = hex::encode(digest.finalize());
}

pub fn scan(
    root: &Path,
    jobs: usize,
    previous: Option<&Snapshot>,
    dirty: &HashSet<PathBuf>,
    progress: Progress<'_>,
) -> io::Result<Snapshot> {
    scan_with_index(root, jobs, previous, dirty, progress, None)
}

pub(crate) fn scan_with_index(
    root: &Path,
    jobs: usize,
    previous: Option<&Snapshot>,
    dirty: &HashSet<PathBuf>,
    progress: Progress<'_>,
    disk: Option<&cache::Index>,
) -> io::Result<Snapshot> {
    let start = Instant::now();
    let mut scan = Scan::default();
    if let Some(old) = previous {
        scan.remember(&old.root);
    }
    let mut tree = scan.directory(
        root,
        ".".into(),
        ".".into(),
        dirty,
        previous.is_none() || dirty.contains(root),
    )?;
    let (hashed_files, hashed_bytes) = fill(root, &mut tree, jobs, progress, disk, dirty)?;
    fold(&mut tree);
    Ok(Snapshot {
        root: Arc::new(tree),
        version: previous.map_or(1, |old| old.version + 1),
        files: scan.files,
        dirs: scan.dirs,
        bytes: scan.bytes,
        elapsed_ns: start.elapsed().as_nanos() as u64,
        hashed_files,
        hashed_bytes,
    })
}
