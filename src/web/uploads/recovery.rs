//! The staging directory is outside the watched tree. Only recognized
//! transfer sidecars authorize cleanup of their matching part file.
use super::*;
use std::fs;
use std::time::SystemTime;

fn regular(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || files::link(&meta) {
        return Err(io::Error::other("unsafe staging file"));
    }
    Ok(meta)
}

impl Uploads {
    pub(in crate::web) fn start_cleanup(app: &App) {
        let weak = Arc::downgrade(app);
        let ttl = app.uploads.capacity.ttl.as_secs();
        let interval = Duration::from_secs(if ttl == 0 { 3600 } else { ttl.clamp(1, 3600) });
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(app) = weak.upgrade() else { break };
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(error) = app.uploads.sweep(false) {
                        eprintln!("Upload cleanup deferred: {error}");
                    }
                })
                .await;
            }
        });
    }

    pub(super) fn sweep(&self, startup: bool) -> io::Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let dir = match fs::symlink_metadata(stage) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if !dir.is_dir() || files::link(&dir) {
            return Err(io::Error::other("invalid upload staging directory"));
        }
        for entry in fs::read_dir(stage)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
                continue;
            };
            let Ok(stripe) = self.stripe(id) else {
                continue;
            };
            let Ok(_guard) = stripe.try_lock() else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = regular(&path) else { continue };
            if meta.len() > 4 << 20 {
                continue;
            }
            let part = path.with_extension("part");
            let staged = match regular(&part) {
                Ok(file) => Some(file),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(_) => continue,
            };
            let touched = meta.modified().unwrap_or_else(|_| SystemTime::now());
            if staged.is_none()
                && touched.elapsed().unwrap_or_default() < Duration::from_secs(7 * 86400)
            {
                continue;
            }
            if !startup
                && staged.is_some()
                && (self.capacity.ttl.is_zero() || self.capacity.recent(id))
            {
                continue;
            }
            let bytes = fs::read(&path)?;
            let Ok(mut transfer) = serde_json::from_slice::<Transfer>(&bytes) else {
                continue;
            };
            if transfer.meta.id().as_deref().ok() != Some(id) {
                continue;
            }
            let Some(staged) = staged else {
                // Retain a week of terminal responses for lost acknowledgements.
                if transfer.published.is_some() && transfer.received == Some(transfer.meta.size) {
                    let _ = fs::remove_file(path);
                }
                continue;
            };
            let touched = touched.max(staged.modified().unwrap_or_else(|_| SystemTime::now()));
            let committed = transfer.received.unwrap_or(staged.len());
            if committed > transfer.meta.size || staged.len() < committed {
                continue;
            }
            // Never auto-delete a legacy partial. It opts into managed retention
            // only once a client continues it with this version.
            if transfer.managed
                && !self.capacity.ttl.is_zero()
                && touched.elapsed().unwrap_or_default() >= self.capacity.ttl
            {
                // Do not orphan a busy part by deleting its sidecar first.
                // A prepared receipt must not look committed if interrupted.
                let cleared = transfer.published.take().is_none() || transfer.save(&path).is_ok();
                if cleared && fs::remove_file(&part).is_ok() {
                    let _ = fs::remove_file(&path);
                    self.forget(id);
                    continue;
                }
            }
            if startup {
                self.capacity
                    .recover(id, transfer.meta.size, committed, touched);
            }
        }
        Ok(())
    }
}
