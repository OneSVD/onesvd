//! Windows service control and compatibility with per-user session processes.
//! A PID is for display only and is never used to stop a server.
use crate::{invalid, web, Shared};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{Ipv4Addr, TcpListener},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
mod lan;
mod launch;
mod machine;
mod permissions;
mod scm;
mod service_host;

const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(75);

#[derive(Serialize, Deserialize)]
struct Instance {
    root: PathBuf,
    pid: u32,
    launch: String,
    token_sha256: Option<String>,
    upload_lock: Option<String>,
}

impl Instance {
    fn show(&self, port: u16, running: bool, repeated: bool) {
        let state = if running {
            let prefix = if repeated { "already " } else { "" };
            format!("{prefix}running (PID {})", self.pid)
        } else {
            "stopped".to_owned()
        };
        let root = self.root.to_string_lossy();
        let path = root.strip_prefix(r"\\?\").unwrap_or(&root);
        println!("OneSVD {state} at http://127.0.0.1:{port}/ for {path}");
    }
}

struct Slot {
    dir: PathBuf,
    port: u16,
}

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

// Exclusive Windows handles close automatically even if the holder crashes.
fn lock(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(32) => Ok(None), // ERROR_SHARING_VIOLATION
        Err(e) => Err(e),
    }
}

// Windows cannot replace a running image. A copy named by its digest lets the
// installer upgrade the CLI without touching any active server.
fn server_image(dir: &Path) -> io::Result<PathBuf> {
    let bytes = fs::read(env::current_exe()?)?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let path = dir.join(format!("onesvd-{digest}.exe"));
    if !path.try_exists()? {
        save(&path, &bytes)?;
    }
    if !fs::symlink_metadata(&path)?.is_file() || fs::read(&path)? != bytes {
        return Err(invalid("managed server executable does not match this CLI"));
    }
    Ok(path)
}

fn setting(name: &str) -> io::Result<Option<String>> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .into_string()
                .map_err(|_| invalid(format!("invalid {name}")))
        })
        .transpose()
}

fn digest(name: &str) -> io::Result<Option<String>> {
    setting(name)?
        .map(|s| {
            let hex = s.trim();
            if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(hex.to_ascii_lowercase())
            } else {
                Err(invalid(format!("invalid {name} digest")))
            }
        })
        .transpose()
}

fn access_token() -> io::Result<Option<String>> {
    match (setting("ONESVD_TOKEN")?, digest("ONESVD_TOKEN_SHA256")?) {
        (Some(_), Some(_)) => Err(invalid("set only ONESVD_TOKEN or ONESVD_TOKEN_SHA256")),
        (Some(token), None) => Ok(Some(hex::encode(Sha256::digest(token.as_bytes())))),
        (None, sha) => Ok(sha),
    }
}

impl Slot {
    fn path(&self, extension: &str) -> PathBuf {
        self.dir.join(format!("{}.{extension}", self.port))
    }

    fn state(&self) -> io::Result<Option<Instance>> {
        match fs::read(self.path("json")) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn running(&self) -> io::Result<bool> {
        Ok(lock(&self.path("running"))?.is_none())
    }

    fn signal(&self, launch: &str) -> io::Result<PathBuf> {
        let id = Uuid::parse_str(launch).map_err(|_| invalid("invalid launch id"))?;
        Ok(self.path(&format!("{id}.stop")))
    }

    fn stop(&self, state: &Instance) -> io::Result<()> {
        if !self.running()? {
            return Ok(());
        }
        let marker = self.signal(&state.launch)?;
        // Never truncate a file or follow a link in place of a stop request.
        if let Err(e) = File::create_new(&marker) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
        let deadline = Instant::now() + WAIT;
        while self.running()? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "waiting for OneSVD to stop",
                ));
            }
            thread::sleep(POLL);
        }
        let _ = fs::remove_file(marker);
        Ok(())
    }

    fn start(&self, current: Option<&Instance>, root: PathBuf, restart: bool) -> io::Result<()> {
        let saved = current.filter(|state| state.root == root);
        let token = access_token()?.or_else(|| saved.and_then(|s| s.token_sha256.clone()));
        let upload_lock =
            digest("ONESVD_UPLOAD_LOCK")?.or_else(|| saved.and_then(|s| s.upload_lock.clone()));
        let running = self.running()?;
        if running {
            let state = saved.ok_or_else(|| {
                invalid(format!("port {} already serves another folder", self.port))
            })?;
            if !restart {
                if token != state.token_sha256 || upload_lock != state.upload_lock {
                    return Err(invalid(
                        "access settings changed; use onesvd restart to apply them",
                    ));
                }
                state.show(self.port, true, true);
                return Ok(());
            }
        }
        let exe = server_image(&self.dir)?;
        if running {
            self.stop(saved.unwrap())?;
        }
        // Catch unrelated listeners before starting the watcher. The server
        // itself still has to bind successfully before it publishes its ID.
        drop(
            TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).map_err(|e| {
                io::Error::new(e.kind(), format!("cannot bind port {}: {e}", self.port))
            })?,
        );
        let id = Uuid::new_v4().to_string();
        let child = launch::spawn(&exe, self.port, &id, &root, token, upload_lock)?;
        let deadline = Instant::now() + WAIT;
        loop {
            if child.exited()? {
                return Err(io::Error::other(format!(
                    "startup failed; see onesvd logs --port {}",
                    self.port
                )));
            }
            if let Some(state) = self.state()? {
                if state.launch == id && state.pid == child.id {
                    state.show(self.port, true, false);
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                // This is the original child handle, never a PID from disk.
                child.abort()?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "OneSVD startup timed out",
                ));
            }
            thread::sleep(POLL);
        }
    }

    fn serve(&self, launch: String, root: PathBuf) -> io::Result<()> {
        let _running =
            lock(&self.path("running"))?.ok_or_else(|| invalid("instance already running"))?;
        launch::redirect(&self.path("log"))?;
        let marker = self.signal(&launch)?;
        let state = Instance {
            root: root.clone(),
            pid: process::id(),
            launch,
            token_sha256: digest("ONESVD_TOKEN_SHA256")?,
            upload_lock: digest("ONESVD_UPLOAD_LOCK")?,
        };
        let network = web::network::Network::new(
            Ipv4Addr::LOCALHOST,
            self.port,
            None,
            state.token_sha256.is_some(),
        )?;
        let shared = Shared::start_persistent(root.clone(), 4, false)?;
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(async {
            let server = web::serve_ready(network, root, shared, || {
                save(&self.path("json"), &serde_json::to_vec(&state)?)
            });
            tokio::select! {
                result = server => result,
                _ = async {
                    while !marker.exists() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                } => Ok(()),
            }
        })
    }
}

fn logs(path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(
        file.metadata()?.len().saturating_sub(32768),
    ))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    print!("{}", String::from_utf8_lossy(&bytes));
    Ok(())
}

fn port_number(value: &str) -> io::Result<u16> {
    value
        .parse()
        .ok()
        .filter(|&n| n != 0)
        .ok_or_else(|| invalid("invalid port"))
}

fn validate_root(base: &Path, root: &Path) -> io::Result<()> {
    if !root.is_dir() || base.starts_with(root) || root.starts_with(base) {
        return Err(invalid(
            "choose an existing folder outside the OneSVD installation",
        ));
    }
    Ok(())
}

pub(crate) fn run(action: &str, mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    // A boot service has no interactive user's profile. Enter the dispatcher
    // before inspecting per-user state or creating any runtime threads.
    if action == "__service" {
        let port = port_number(&args.next().unwrap_or_default().to_string_lossy())?;
        if args.next().is_some() {
            return Err(invalid("invalid service arguments"));
        }
        return machine::dispatch(port);
    }
    if matches!(action, "install-service" | "remove-service") && !permissions::is_admin()? {
        return Err(invalid(
            "Run PowerShell as Administrator to install or remove a Windows service.",
        ));
    }
    let profile = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| invalid("LOCALAPPDATA must be an absolute path"))?;
    let base = profile.canonicalize()?.join("OneSVD");
    let dir = base.join("instances");
    for path in [&base, &dir] {
        if path.try_exists()? && path.canonicalize()? != *path {
            return Err(invalid(
                "the OneSVD installation must not use junctions or symlinks",
            ));
        }
    }
    if action == "__instance" {
        let port = port_number(&args.next().unwrap_or_default().to_string_lossy())?;
        let id = args
            .next()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let root = PathBuf::from(env::var_os("ONESVD_MANAGED_FOLDER").unwrap_or_default());
        validate_root(&base, &root)?;
        if !root.is_absolute() || root.canonicalize()? != root || args.next().is_some() {
            return Err(invalid("invalid managed vault"));
        }
        return Slot { dir, port }.serve(id, root);
    }

    let mut port = None;
    let mut folder = None;
    let mut lan_subnet = None;
    let mut clear_token = false;
    while let Some(arg) = args.next() {
        let arg_text = arg.to_string_lossy();
        match arg_text.as_ref() {
            "--clear-token" if action == "install-service" && !clear_token => {
                clear_token = true;
            }
            "--lan-subnet" if action == "install-service" && lan_subnet.is_none() => {
                let cidr = args
                    .next()
                    .and_then(|s| s.into_string().ok())
                    .ok_or_else(|| invalid("provide an IPv4 network for --lan-subnet"))?;
                lan::validate(&cidr)?;
                lan_subnet = Some(cidr);
            }
            "--port" if action != "list" && port.is_none() => {
                port = Some(port_number(
                    &args.next().unwrap_or_default().to_string_lossy(),
                )?)
            }
            "--help" | "-h" => {
                println!("{}", crate::USAGE);
                return Ok(());
            }
            "--" if matches!(action, "start" | "install-service") && folder.is_none() => {
                folder = Some(PathBuf::from(
                    args.next().ok_or_else(|| invalid("missing folder"))?,
                ));
                if args.next().is_some() {
                    return Err(invalid("choose one folder"));
                }
            }
            value
                if matches!(action, "start" | "install-service")
                    && !value.starts_with('-')
                    && folder.is_none() =>
            {
                folder = Some(PathBuf::from(arg))
            }
            _ => return Err(invalid("invalid management arguments (see onesvd --help)")),
        }
    }
    if let Some(root) = &mut folder {
        *root = root.canonicalize()?;
        validate_root(&base, root)?;
    }
    fs::create_dir_all(&dir)?;
    // Serialize starts and stops, including calls from concurrent installers.
    let deadline = Instant::now() + WAIT;
    let _control = loop {
        if let Some(file) = lock(&dir.join("control.lock"))? {
            break file;
        }
        if Instant::now() >= deadline {
            return Err(invalid("another management command is busy"));
        }
        thread::sleep(POLL);
    };
    if action == "list" {
        let services = machine::list()?;
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let port = port_number(&path.file_stem().unwrap().to_string_lossy())?;
                if services.contains(&port) {
                    continue;
                }
                let slot = Slot {
                    dir: dir.clone(),
                    port,
                };
                if let Some(state) = slot.state()? {
                    state.show(port, slot.running()?, false);
                }
            }
        }
        return Ok(());
    }
    let last = dir.join("last");
    let port = match port {
        Some(port) => port,
        None if action == "install-service" => 7777,
        None if last.try_exists()? => port_number(&fs::read_to_string(&last)?)?,
        None => 7777,
    };
    let slot = Slot { dir, port };
    if action == "install-service" {
        let root = folder.ok_or_else(|| invalid("provide a service folder"))?;
        machine::install(&slot, root, lan_subnet, clear_token)?;
        return save(&last, port.to_string().as_bytes());
    }
    if machine::manage(action, port, folder.as_deref())? {
        if action == "start" || action == "restart" {
            save(&last, port.to_string().as_bytes())?;
        }
        return Ok(());
    }
    if action == "remove-service" {
        return Err(invalid(format!(
            "no OneSVD service installed on port {port}"
        )));
    }
    if action == "logs" {
        return logs(&slot.path("log"));
    }
    let state = slot.state()?;
    if action == "start" || action == "restart" {
        let root = folder
            .or_else(|| state.as_ref().map(|s| s.root.clone()))
            .ok_or_else(|| invalid("no saved folder; use onesvd start -- PATH"))?;
        validate_root(&base, &root)?;
        if !root.is_absolute() || root.canonicalize()? != root {
            return Err(invalid("saved folder changed; choose an explicit folder"));
        }
        slot.start(state.as_ref(), root, action == "restart")?;
        return save(&last, port.to_string().as_bytes());
    }
    let state = state.ok_or_else(|| invalid(format!("no managed instance on port {port}")))?;
    if action == "stop" {
        slot.stop(&state)?;
    }
    state.show(port, slot.running()?, false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_pid_and_stop_files_cannot_control_the_next_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let slot = Slot {
            dir: tmp.path().into(),
            port: 7777,
        };
        let state = Instance {
            root: tmp.path().into(),
            pid: process::id(),
            launch: Uuid::new_v4().to_string(),
            token_sha256: None,
            upload_lock: None,
        };
        save(&slot.path("json"), &serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(!slot.running().unwrap());
        slot.stop(&state).unwrap();
        assert!(!slot.signal(&state.launch).unwrap().exists());
        assert!(slot.signal("../other").is_err());
        let guard = lock(&slot.path("running")).unwrap().unwrap();
        assert!(slot.running().unwrap());
        drop(guard);
        assert!(!slot.running().unwrap());
    }

    #[test]
    fn managed_vault_and_application_must_be_separate() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("OneSVD");
        let private = base.join("instances");
        let sibling = tmp.path().join("OneSVD data");
        fs::create_dir_all(&private).unwrap();
        fs::create_dir(&sibling).unwrap();
        assert!(validate_root(&base, tmp.path()).is_err());
        assert!(validate_root(&base, &private).is_err());
        assert!(validate_root(&base, &sibling).is_ok());
    }
}
