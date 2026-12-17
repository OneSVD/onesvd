use super::*;
use crate::{Node, Snapshot};
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use serde::Serialize;
use std::{sync::OnceLock, time::Duration};

pub(super) struct Frame {
    snapshot: Arc<Snapshot>,
    patch: Option<(u64, Utf8Bytes)>,
    full: OnceLock<Utf8Bytes>,
}

impl Frame {
    // Encode once for all clients, and only when a client actually needs a snapshot.
    async fn message(self: Arc<Self>, previous: Option<u64>) -> Option<Message> {
        if let Some((from, patch)) = &self.patch {
            if Some(*from) == previous {
                return Some(Message::Text(patch.clone()));
            }
        }
        #[derive(Serialize)]
        struct Full<'a> {
            kind: &'static str,
            version: u64,
            tree: &'a Node,
        }
        tokio::task::spawn_blocking(move || {
            let body = self.full.get_or_init(|| {
                serde_json::to_string(&Full {
                    kind: "snapshot",
                    version: self.snapshot.version,
                    tree: &self.snapshot.root,
                })
                .unwrap()
                .into()
            });
            Message::Text(body.clone())
        })
        .await
        .ok()
    }
}

const PATCH_LIMIT: usize = 1024;

fn diff(old: Option<&Node>, new: &Node, changes: &mut Vec<Value>) {
    if changes.len() > PATCH_LIMIT {
        return;
    }
    let old = old.filter(|prev| {
        if prev.kind != new.kind {
            changes.push(json!({"op":"delete","path":prev.path}));
            false
        } else {
            true
        }
    });
    if old.is_none_or(|n| (n.size, n.mtime, &n.sha256) != (new.size, new.mtime, &new.sha256)) {
        changes.push(json!({"op":"upsert","path":new.path,"type":new.kind,
                            "sha256":new.sha256,"size":new.size,"mtime":new.mtime}));
    }
    if new.kind != "directory" {
        return;
    }
    // Renames preserve a content-only Merkle digest, so a matching digest
    // alone cannot prove that the names in this subtree are still current.
    let mut before = HashMap::new();
    if let Some(previous) = old {
        for child in &previous.children {
            before.insert(child.name.as_str(), child);
        }
    }
    for child in &new.children {
        diff(before.remove(child.name.as_str()), child, changes);
        if changes.len() > PATCH_LIMIT {
            return;
        }
    }
    for child in before.values() {
        changes.push(json!({"op":"delete","path":child.path}));
        if changes.len() > PATCH_LIMIT {
            return;
        }
    }
}

pub(super) fn frames(shared: &Shared) -> watch::Receiver<Arc<Frame>> {
    let mut feed = shared.subscribe();
    let first = Frame {
        snapshot: feed.borrow_and_update().clone(),
        patch: None,
        full: OnceLock::new(),
    };
    let (tx, rx) = watch::channel(Arc::new(first));
    tokio::spawn(async move {
        while feed.changed().await.is_ok() {
            let latest = feed.borrow_and_update().clone();
            let prev = tx.borrow().snapshot.clone();
            // No unbounded per-browser queue. A client that skips a version
            // gets a fresh full snapshot instead of a patch it can't apply.
            let patch = if prev.version > 0 && tx.receiver_count() > 1 {
                let next = latest.clone();
                tokio::task::spawn_blocking(move || {
                    let mut changes = Vec::new();
                    diff(Some(&prev.root), &next.root, &mut changes);
                    (changes.len() <= PATCH_LIMIT).then(|| {
                        let msg = json!({"kind":"patch","version":next.version,"changes":changes});
                        (prev.version, msg.to_string().into())
                    })
                })
                .await
                .unwrap_or_default()
            } else {
                None
            };
            tx.send_replace(Arc::new(Frame {
                snapshot: latest,
                patch,
                full: OnceLock::new(),
            }));
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_still_emits_changes_with_same_root_digest() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old.txt");
        std::fs::write(&old, "hello").unwrap();
        let before = crate::tree::scan(root.path(), 1, None, &Default::default(), None).unwrap();
        std::fs::rename(old, root.path().join("new.txt")).unwrap();
        let after =
            crate::tree::scan(root.path(), 1, Some(&before), &Default::default(), None).unwrap();
        assert_eq!(before.root.sha256, after.root.sha256);
        let mut changes = Vec::new();
        diff(Some(&before.root), &after.root, &mut changes);
        assert_eq!(changes.len(), 2);
        assert!(changes
            .iter()
            .any(|c| c["op"] == "delete" && c["path"] == "old.txt"));
        assert!(changes
            .iter()
            .any(|c| c["op"] == "upsert" && c["path"] == "new.txt"));
    }
}

pub(super) fn disk(app: &Server) -> Option<Value> {
    let disk = app.uploads.stats(&app.shared).ok()?;
    Some(json!({"kind":"disk","disk":disk}))
}

// The Rust-rendered file list only needs a revision notification. Avoid sending
// a full (potentially very large) Merkle tree whenever a browser reconnects.
fn revision(app: &Server) -> Value {
    let current = app.shared.snapshot();
    json!({"kind":"revision","version":current.version,"root":app.root_id,"hash":current.root.sha256})
}

pub(super) async fn status(State(app): State<App>) -> Json<Value> {
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
    Json(json!([
        revision(&app),
        disk(&app),
        app.shared.integrity().summary(),
        parse(&app.shared.status().borrow()),
        parse(&app.log_tx.borrow()),
        parse(&app.uploads.subscribe().borrow())
    ]))
}

pub(super) async fn events(State(app): State<App>, headers: HeaderMap) -> Response {
    use axum::response::sse::{Event, Sse};
    use std::convert::Infallible;
    // Revalidate the cookie on each update, including the periodic disk heartbeat.
    if !actions::authenticated(&app, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let state = (
        app.shared.subscribe(),
        app.shared.status(),
        app.log_tx.subscribe(),
        app.uploads.subscribe(),
        app.auth.changes(),
        tokio::time::interval(Duration::from_secs(10)),
        app,
        headers,
    );
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        let (tree, watcher, log, uploads, lock, interval, app, headers) = &mut state;
        let msg = tokio::select! {
            result = tree.changed() => {
                result.ok()?;
                revision(app).to_string()
            }
            result = watcher.changed() => {
                result.ok()?;
                let state=watcher.borrow_and_update().clone();
                format!("[{state},{}]",app.shared.integrity().summary())
            }
            result = uploads.changed() => { result.ok()?; uploads.borrow_and_update().clone() }
            result = log.changed() => { result.ok()?; log.borrow_and_update().clone() }
            result = lock.changed() => {
                result.ok()?;
                // A browser may have a new session cookie since opening this stream.
                // Let it fetch its own permissions rather than sharing a grant.
                r#"{"kind":"lock-changed"}"#.to_string()
            }
            _ = interval.tick() => {
                app.uploads.prune();
                status(State(app.clone())).await.0.to_string()
            }
        };
        if !actions::authenticated(app, headers) {
            return None;
        }
        Some((Ok::<_, Infallible>(Event::default().data(msg)), state))
    });
    Sse::new(stream).into_response()
}

pub(super) async fn socket(mut ws: WebSocket, app: App, authed: bool) {
    if !authed {
        let _ = ws
            .send(Message::Close(Some(CloseFrame {
                code: 4401,
                reason: "auth required".into(),
            })))
            .await;
        return;
    }

    let mut frames = app.frames.clone();
    let mut log = app.log_tx.subscribe();
    let mut uploads = app.uploads.subscribe();
    let mut lock = app.auth.changes();
    let mut watcher = app.shared.status();
    let hello = [
        json!({"kind":"root","id":app.root_id}).to_string(),
        json!({"kind":"lock","locked":app.auth.locked()}).to_string(),
        uploads.borrow_and_update().clone(),
        log.borrow_and_update().clone(),
        watcher.borrow_and_update().clone(),
    ];
    for line in hello {
        if ws.send(Message::Text(line.into())).await.is_err() {
            return;
        }
    }

    let mut interval = tokio::time::interval(Duration::from_secs(10));
    let mut previous = None;
    loop {
        let frame = frames.borrow_and_update().clone();
        let version = frame.snapshot.version;
        if version > 0 {
            let Some(message) = frame.message(previous).await else {
                return;
            };
            if ws.send(message).await.is_err() {
                return;
            }
            previous = Some(version);
        }

        loop {
            let line = tokio::select! {
                change = frames.changed() => {
                    if change.is_err() { return; }
                    break;
                }
                change = uploads.changed() => {
                    if change.is_err() { return; }
                    uploads.borrow_and_update().clone()
                }
                change = lock.changed() => {
                    if change.is_err() { return; }
                    json!({"kind":"lock","locked":app.auth.locked()}).to_string()
                }
                change = watcher.changed() => {
                    if change.is_err() { return; }
                    watcher.borrow_and_update().clone()
                }
                change = log.changed() => {
                    if change.is_err() { return; }
                    log.borrow_and_update().clone()
                }
                _ = interval.tick() => {
                    app.uploads.prune();
                    let Some(disk) = disk(&app) else { continue };
                    disk.to_string()
                }
                message = ws.recv() => match message {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                    _ => continue,
                },
            };
            if ws.send(Message::Text(line.into())).await.is_err() {
                return;
            }
        }
    }
}
