//! Continue one SHA-256 stream per transfer. Hash state remains in memory,
//! while the durable prefix digest lets us validate a resumed read once.
use super::*;
use std::fs::File as Handle;
use std::io::Read;
use std::time::SystemTime;

#[derive(PartialEq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    identity: Option<String>,
}

impl Stamp {
    fn read(file: &Handle) -> Result<Self> {
        let meta = file.metadata()?;
        if !meta.is_file() || files::link(&meta) {
            return Err(bad("invalid staged file"));
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified()?,
            identity: crate::identity::opened(file, &meta),
        })
    }
}

#[derive(Default)]
pub(super) struct Digests(Mutex<HashMap<String, (Stamp, Sha256)>>);

impl Digests {
    pub(super) fn remove(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    fn prefix(
        &self,
        cap: &Capacity,
        id: &str,
        transfer: &Transfer,
        file: &mut Handle,
    ) -> Result<Sha256> {
        let count = transfer.received.unwrap_or_default();
        let stamp = Stamp::read(file)?;
        if stamp.size != count {
            return Err(bad("invalid partial upload size"));
        }
        if let Some((_, hash)) = self
            .0
            .lock()
            .unwrap()
            .get(id)
            // Without a stable identity, still keep a running digest between
            // chunks. Verify it against the entire file once at finish.
            .filter(|(previous, _)| {
                *previous == stamp && (stamp.identity.is_some() || count < transfer.meta.size)
            })
        {
            return Ok(hash.clone());
        }
        let mut digest = Sha256::new();
        if count != 0 {
            let mut buf = vec![0; 1 << 20];
            let mut read = 0u64;
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
                read += n as u64;
            }
            cap.resumed.fetch_add(read, Ordering::Relaxed);
            if read != count || Stamp::read(file)? != stamp {
                return Err(bad("partial upload changed during resume"));
            }
        }
        if let Some(expected) = &transfer.prefix {
            if hex::encode(digest.clone().finalize()) != *expected {
                return Err(Error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Staged file changed. Cancel this transfer and restart it.",
                ));
            }
        }
        self.0
            .lock()
            .unwrap()
            .insert(id.to_owned(), (stamp, digest.clone()));
        Ok(digest)
    }

    pub(super) fn append(
        &self,
        cap: &Capacity,
        id: &str,
        mut transfer: Transfer,
        paths: (&Path, &Path),
        body: &[u8],
        headers: &HeaderMap,
    ) -> Result<Transfer> {
        let (part, info) = paths;
        let received = transfer.received.unwrap();
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(part)?;
        match file.metadata()?.len().cmp(&received) {
            std::cmp::Ordering::Less => return Err(bad("truncated partial upload")),
            std::cmp::Ordering::Greater => file.set_len(received)?,
            std::cmp::Ordering::Equal => {}
        }
        let mut digest = self.prefix(cap, id, &transfer, &mut file)?;
        digest.update(body);
        let prefix = hex::encode(digest.clone().finalize());
        if let Some(expected) = headers.get("x-chunk-sha256") {
            // A per-chunk checksum is optional and differs from the running file
            // digest after chunk one. Both use the same in-memory request bytes.
            let chunk = if received == 0 {
                prefix.clone()
            } else {
                hex::encode(Sha256::digest(body))
            };
            if !expected.as_bytes().eq_ignore_ascii_case(chunk.as_bytes()) {
                return Err(Error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "chunk hash mismatch",
                ));
            }
        }
        // Retain a reader across the write. Reopening by name afterwards
        // could attach the new digest to an unrelated replacement file.
        let guard = Handle::open(part)?;
        if Stamp::read(&guard)? != Stamp::read(&file)? {
            return Err(bad("staged file changed before write"));
        }
        file.seek(SeekFrom::Start(received))?;
        file.write_all(body)?;
        file.sync_data()?;
        // Windows finalizes write times after the writer handle closes.
        drop(file);
        let stamp = Stamp::read(&guard)?;
        let next = received + body.len() as u64;
        if stamp.size != next {
            return Err(bad("staged file changed during write"));
        }
        transfer.received = Some(next);
        transfer.prefix = Some(prefix);
        transfer.save(info)?;
        self.0
            .lock()
            .unwrap()
            .insert(id.to_owned(), (stamp, digest));
        cap.incoming.fetch_add(body.len() as u64, Ordering::Relaxed);
        cap.progress(id, next);
        Ok(transfer)
    }

    pub(super) fn finish(
        &self,
        cap: &Capacity,
        id: &str,
        transfer: &Transfer,
        part: &Path,
    ) -> Result<Verified> {
        let mut file = Handle::open(part)?;
        let stamp = Stamp::read(&file)?;
        let digest = self.prefix(cap, id, transfer, &mut file)?;
        Ok(Verified {
            file,
            stamp,
            sha256: hex::encode(digest.finalize()),
        })
    }
}

// Keep the verified file open through the rename so a different inode that
// appears at the same name cannot inherit its digest in the watcher.
pub(super) struct Verified {
    file: Handle,
    stamp: Stamp,
    pub(super) sha256: String,
}

impl Verified {
    pub(super) fn multipart(file: Handle, size: u64, digest: Sha256) -> Result<Self> {
        let stamp = Stamp::read(&file)?;
        if stamp.size != size {
            return Err(bad("staged file changed during upload"));
        }
        Ok(Self {
            file,
            stamp,
            sha256: hex::encode(digest.finalize()),
        })
    }

    pub(super) fn check(&self, path: &Path) -> Result<()> {
        if self.stamp != Stamp::read(&Handle::open(path)?)? {
            return Err(bad("staged file changed before publication"));
        }
        Ok(())
    }

    pub(super) fn publish(self, app: &App, id: &str, dest: PathBuf) {
        // Renaming changes ctime. Read the new identity from the original
        // handle and let the watcher compare it against the destination.
        let after = Stamp::read(&self.file);
        app.uploads.capacity.published(id, &dest, self.stamp.size);
        app.uploads.digests.remove(id);
        if let Ok(Stamp {
            size,
            modified,
            identity: Some(identity),
        }) = after
        {
            if size == self.stamp.size && modified == self.stamp.modified {
                app.shared
                    .uploaded(dest, self.sha256, size, modified, identity);
                return;
            }
        }
        app.shared.refresh();
    }
}
