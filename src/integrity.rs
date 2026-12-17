//! The last observed content and its history are independent of the disposable
//! speed cache. Verification is serialized with normal scans on the watcher.
use crate::{cache, Node, Snapshot};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default)]
struct State {
    verified: u64,
    first_scan: u64,
    custom_interval: Option<u64>,
    alert_count: u64,
    latest: u64,
    running: bool,
    persistent: bool,
    resync: bool,
    error: Option<&'static str>,
}

pub(crate) struct Monitor {
    db: Mutex<Option<Connection>>,
    state: Mutex<State>,
    pub requested: AtomicBool,
    default_interval: u64,
}

pub(crate) const MAX_INTERVAL: u64 = 365 * 86400;

fn open(root: &Path) -> io::Result<Connection> {
    let path = cache::history_path(root)?;
    Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(io::Error::other)
}

fn initialize(db: &Connection) -> rusqlite::Result<State> {
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
         CREATE TABLE IF NOT EXISTS baseline (
           path TEXT PRIMARY KEY, digest TEXT NOT NULL, size INTEGER NOT NULL, modified TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS history (
           id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, path TEXT NOT NULL,
           kind TEXT NOT NULL, before TEXT, after TEXT, alert INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS by_path ON history(path,id);
         CREATE INDEX IF NOT EXISTS alerts ON history(alert,id);
         CREATE TABLE IF NOT EXISTS checks (
           id INTEGER PRIMARY KEY, at INTEGER NOT NULL, root TEXT NOT NULL, files INTEGER NOT NULL,
           bytes INTEGER NOT NULL, full INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS verify_schedule (
           id INTEGER PRIMARY KEY CHECK(id=1), interval_secs INTEGER NOT NULL CHECK(interval_secs>=0)
         );"
    )?;
    Ok(State {
        custom_interval: db
            .query_row(
                "SELECT interval_secs FROM verify_schedule WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?,
        first_scan: db.query_row("SELECT coalesce(min(at),?1) FROM checks", [now()], |r| {
            r.get(0)
        })?,
        verified: db.query_row(
            "SELECT coalesce(max(at),0) FROM checks WHERE full=1",
            [],
            |r| r.get(0),
        )?,
        latest: db.query_row("SELECT coalesce(max(id),0) FROM history", [], |r| r.get(0))?,
        alert_count: db.query_row("SELECT count(*) FROM history WHERE alert=1", [], |r| {
            r.get(0)
        })?,
        ..Default::default()
    })
}

impl Monitor {
    pub fn new(root: &Path, persistent: bool) -> io::Result<Self> {
        let default_interval = match std::env::var("ONESVD_VERIFY_INTERVAL_SECS") {
            Ok(s) if persistent => s
                .parse::<u64>()
                .map_err(|_| crate::invalid("invalid ONESVD_VERIFY_INTERVAL_SECS"))?,
            _ => 86400,
        };
        let durable = persistent
            .then(|| open(root))
            .transpose()
            .unwrap_or_else(|e| {
                eprintln!("Integrity history unavailable on disk: {e}");
                None
            });
        let saved = durable.is_some();
        let mut db = durable.or_else(|| Connection::open_in_memory().ok());
        let mut state = match db.as_ref().map(initialize) {
            Some(Ok(state)) => state,
            _ => {
                eprintln!("Cannot initialize integrity history, continuing without it");
                db = None;
                State {
                    first_scan: now(),
                    error: Some("History unavailable"),
                    ..Default::default()
                }
            }
        };
        state.persistent = saved && db.is_some();
        Ok(Self {
            db: Mutex::new(db),
            state: Mutex::new(state),
            requested: AtomicBool::new(false),
            default_interval,
        })
    }

    // Changing the cadence or restarting must not postpone an overdue check.
    // Before the first full verification, use the initial scan as the anchor.
    fn next(&self, s: &State) -> u64 {
        match s.custom_interval.unwrap_or(self.default_interval) {
            0 => 0,
            seconds => {
                let anchor = if s.verified == 0 {
                    s.first_scan
                } else {
                    s.verified
                };
                anchor.saturating_add(seconds)
            }
        }
    }

    pub fn set_schedule(&self, interval: Option<u64>) -> io::Result<()> {
        let lock = self.db.lock().unwrap();
        let db = lock
            .as_ref()
            .filter(|_| self.state.lock().unwrap().persistent)
            .ok_or_else(|| io::Error::other("persistent integrity history unavailable"))?;
        // One atomic write per vault. A missing row follows the server default,
        // whereas a stored zero explicitly disables the automatic check.
        match interval {
            Some(seconds) => db.execute(
                "INSERT OR REPLACE INTO verify_schedule(id,interval_secs) VALUES(1,?1)",
                [seconds],
            ),
            None => db.execute("DELETE FROM verify_schedule WHERE id=1", []),
        }
        .map_err(io::Error::other)?;
        self.state.lock().unwrap().custom_interval = interval;
        Ok(())
    }

    pub fn summary(&self) -> Value {
        let s = self.state.lock().unwrap();
        json!({"kind":"integrity","running":s.running,"queued":self.requested.load(Ordering::Relaxed),
            "persistent":s.persistent,"interval":s.custom_interval.unwrap_or(self.default_interval),
            "default_interval":self.default_interval,"customized":s.custom_interval.is_some(),
            "verified":s.verified,"next":self.next(&s),
            "alerts":s.alert_count,"latest":s.latest,"error":s.error})
    }

    pub fn due(&self) -> bool {
        let next = self.next(&self.state.lock().unwrap());
        next > 0 && next <= now()
    }

    pub fn delay(&self, normal: Duration) -> Duration {
        let next = self.next(&self.state.lock().unwrap());
        if next == 0 {
            normal
        } else {
            normal.min(Duration::from_secs(next.saturating_sub(now())))
        }
    }

    pub fn begin(&self) {
        self.state.lock().unwrap().running = true;
    }

    pub fn needs_sync(&self) -> bool {
        self.state.lock().unwrap().resync
    }

    pub fn failed(&self) {
        let mut s = self.state.lock().unwrap();
        s.running = false;
        s.error = Some("Verification interrupted. Retrying.");
        self.requested.store(true, Ordering::Release);
    }

    pub fn record(
        &self,
        old: Option<&Snapshot>,
        next: &Snapshot,
        uploads: &cache::Index,
        full: bool,
    ) {
        let at = now();
        let mut guard = self.db.lock().unwrap();
        // If a transaction failed, the previous in-memory tree is newer than
        // the saved baseline. Compare all paths on the next successful scan.
        let old = if self.needs_sync() { None } else { old };
        let result = guard
            .as_mut()
            .map(|db| save(db, old, next, uploads, full, at));
        let mut s = self.state.lock().unwrap();
        s.running = false;
        if full {
            s.verified = at;
        }
        match result {
            Some(Ok((latest, count))) => {
                s.resync = false;
                s.latest = latest;
                s.alert_count = count;
                s.error = None;
            }
            Some(Err(e)) => {
                s.resync = true;
                eprintln!("Integrity history could not be saved: {e}");
                s.error = Some("Could not save integrity history");
            }
            None => s.error = Some("History unavailable"),
        }
    }

    pub fn acknowledge(&self, through: u64) -> io::Result<()> {
        let lock = self.db.lock().unwrap();
        let db = lock
            .as_ref()
            .ok_or_else(|| io::Error::other("history unavailable"))?;
        db.execute(
            "UPDATE history SET alert=0 WHERE alert=1 AND id<=?1",
            [through],
        )
        .map_err(io::Error::other)?;
        let count = db
            .query_row("SELECT count(*) FROM history WHERE alert=1", [], |r| {
                r.get(0)
            })
            .map_err(io::Error::other)?;
        self.state.lock().unwrap().alert_count = count;
        Ok(())
    }

    pub fn report(&self, query: &str, alerts: bool, before: u64) -> io::Result<Value> {
        let lock = self.db.lock().unwrap();
        let Some(db) = lock.as_ref() else {
            return Ok(json!({"summary":self.summary(),"changes":[],"checks":[]}));
        };
        let read = || -> rusqlite::Result<Value> {
            let mut history = db.prepare(
                "SELECT id,at,path,kind,before,after,alert FROM history
               WHERE (?1=0 OR alert=1) AND (?2='' OR instr(lower(path),lower(?2))>0)
                 AND (?3=0 OR id<?3) ORDER BY id DESC LIMIT 101",
            )?;
            let mut changes=history.query_map(params![alerts,query,before],|r|Ok(json!({
                "id":r.get::<_,u64>(0)?,"at":r.get::<_,u64>(1)?,"path":r.get::<_,String>(2)?,
                "kind":r.get::<_,String>(3)?,"before":r.get::<_,Option<String>>(4)?,
                "after":r.get::<_,Option<String>>(5)?,"alert":r.get::<_,bool>(6)?
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let more = changes.len() > 100;
            changes.truncate(100);
            let mut checks = db
                .prepare("SELECT at,root,files,bytes,full FROM checks ORDER BY id DESC LIMIT 25")?;
            let checks=checks.query_map([],|r|Ok(json!({
                "at":r.get::<_,u64>(0)?,"root":r.get::<_,String>(1)?,"files":r.get::<_,u64>(2)?,
                "bytes":r.get::<_,u64>(3)?,"full":r.get::<_,bool>(4)?
            })))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"summary":self.summary(),"changes":changes,"more":more,"checks":checks}))
        };
        read().map_err(io::Error::other)
    }
}

struct Prior {
    digest: String,
    size: u64,
    modified: String,
}
fn collect<'a>(node: &'a Node, map: &mut HashMap<&'a str, &'a Node>) {
    if node.kind == "file" {
        map.insert(&node.path, node);
    }
    for child in &node.children {
        collect(child, map);
    }
}

fn save(
    db: &mut Connection,
    old: Option<&Snapshot>,
    next: &Snapshot,
    uploads: &cache::Index,
    full: bool,
    at: u64,
) -> rusqlite::Result<(u64, u64)> {
    let mut current = HashMap::new();
    collect(&next.root, &mut current);
    let mut previous = HashMap::new();
    if let Some(old) = old {
        collect(&old.root, &mut previous);
    }
    let tx = db.transaction()?;
    let initial: bool =
        tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM checks)", [], |r| r.get(0))?;
    {
        let mut event = tx.prepare(
            "INSERT INTO history(at,path,kind,before,after,alert) VALUES(?1,?2,?3,?4,?5,?6)",
        )?;
        let mut put = tx.prepare(
            "INSERT OR REPLACE INTO baseline(path,digest,size,modified) VALUES(?1,?2,?3,?4)",
        )?;
        let mut read = tx.prepare("SELECT digest,size,modified FROM baseline WHERE path=?1")?;
        for (path, n) in &current {
            if previous.remove(path).is_some_and(|prior| prior == *n) {
                continue;
            }
            let modified = n
                .modified
                .map(cache::timestamp)
                .unwrap_or_default()
                .to_string();
            let prior = read
                .query_row([path], |row| {
                    Ok(Prior {
                        digest: row.get(0)?,
                        size: row.get(1)?,
                        modified: row.get(2)?,
                    })
                })
                .optional()?;
            let mut alert = false;
            let known = uploads
                .get(*path)
                .is_some_and(|h| h.digest == n.sha256 && n.identity.as_ref() == Some(&h.identity));
            let kind = match &prior {
                None if initial => None,
                None => Some(if known { "Uploaded" } else { "Added" }),
                Some(p) if p.digest == n.sha256 => {
                    if p.size == n.size && p.modified == modified {
                        continue;
                    }
                    None
                }
                Some(_) if known => Some("Replaced by upload"),
                Some(p) => {
                    alert = true;
                    Some(if p.size == n.size && p.modified == modified {
                        "Hash mismatch"
                    } else {
                        "Content changed"
                    })
                }
            };
            if let Some(kind) = kind {
                event.execute(params![
                    at,
                    path,
                    kind,
                    prior.as_ref().map(|p| &p.digest),
                    n.sha256,
                    alert
                ])?;
            }
            put.execute(params![path, n.sha256, n.size, modified])?;
        }
        let removed = if old.is_some() {
            previous.keys().map(|p| p.to_string()).collect::<Vec<_>>()
        } else {
            let mut list = tx.prepare("SELECT path FROM baseline")?;
            let paths = list
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            paths
                .into_iter()
                .filter(|p| !current.contains_key(p.as_str()))
                .collect()
        };
        for path in removed {
            tx.execute("INSERT INTO history(at,path,kind,before,alert) SELECT ?1,path,'Removed',digest,0 FROM baseline WHERE path=?2",params![at,path])?;
            tx.execute("DELETE FROM baseline WHERE path=?1", [path])?;
        }
    }
    tx.execute(
        "INSERT INTO checks(at,root,files,bytes,full) VALUES(?1,?2,?3,?4,?5)",
        params![at, next.root.sha256, next.files, next.bytes, full],
    )?;
    // Retain the most recent 10k changes plus all alerts awaiting review.
    tx.execute(
        "DELETE FROM history WHERE alert=0 AND id <= (SELECT max(id)-10000 FROM history)",
        [],
    )?;
    // Keep the initial baseline and last full scan even if daily checks are off.
    tx.execute(
        "DELETE FROM checks WHERE id <= (SELECT max(id)-1000 FROM checks)
           AND id <> (SELECT min(id) FROM checks)
           AND id <> (SELECT coalesce(max(id),0) FROM checks WHERE full=1)",
        [],
    )?;
    let counts = tx.query_row(
        "SELECT coalesce(max(id),0),(SELECT count(*) FROM history WHERE alert=1) FROM history",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    tx.commit()?;
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_works_before_and_after_first_full_check() {
        let mut db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let tree = Snapshot::starting();
        let uploads = cache::Index::new();
        for at in [1, 2, 3] {
            save(&mut db, None, &tree, &uploads, false, at).unwrap();
        }
        // A large gap in scan IDs exercises retention without a thousand scans.
        db.execute("UPDATE checks SET id=1003 WHERE id=3", [])
            .unwrap();
        save(&mut db, None, &tree, &uploads, false, 4).unwrap();
        let ids = |db: &Connection| {
            db.query_row(
                "SELECT group_concat(id,',') FROM (SELECT id FROM checks ORDER BY id)",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
        };
        assert_eq!(ids(&db), "1,1003,1004");
        save(&mut db, None, &tree, &uploads, true, 5).unwrap();
        save(&mut db, None, &tree, &uploads, false, 6).unwrap();
        db.execute("UPDATE checks SET id=2006 WHERE id=1006", [])
            .unwrap();
        save(&mut db, None, &tree, &uploads, false, 7).unwrap();
        assert_eq!(ids(&db), "1,1005,2006,2007");
    }
}
