//! A machine-wide SCM service has its own protected executable and settings.
//! Only its data directory and the selected vault need write access at runtime.
use super::{
    access_token, digest, invalid, launch, logs, permissions, save, scm, service_host, Instance,
    Slot,
};
use crate::{web, Shared};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs, io,
    net::{Ipv4Addr, TcpListener},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr, thread,
    time::Duration,
};
use windows_sys::Win32::{
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    UI::Shell::{SHGetFolderPathW, CSIDL_PROGRAM_FILES, CSIDL_PROGRAM_FILESX86, CSIDL_SYSTEM},
};

const LIMITS: [&str; 4] = [
    "ONESVD_VERIFY_INTERVAL_SECS",
    "ONESVD_UPLOAD_TTL_SECS",
    "ONESVD_MIN_FREE_BYTES",
    "ONESVD_QUOTA_BYTES",
];

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Config {
    root: PathBuf,
    owner: String,
    token_sha256: Option<String>,
    upload_lock: Option<String>,
    limits: BTreeMap<String, u64>,
}

impl Config {
    fn new(
        root: PathBuf,
        owner: String,
        old: Option<&Config>,
        session: Option<&Instance>,
    ) -> io::Result<Self> {
        let old = old.filter(|c| c.root == root);
        let session = session.filter(|s| s.root == root && old.is_none());
        let mut limits = old.map(|c| c.limits.clone()).unwrap_or_default();
        for key in LIMITS {
            if let Some(value) = super::setting(key)? {
                limits.insert(key.to_owned(), crate::parse(key, Some(value))?);
            }
        }
        Ok(Self {
            owner,
            root,
            token_sha256: access_token()?
                .or_else(|| old.and_then(|c| c.token_sha256.clone()))
                .or_else(|| session.and_then(|s| s.token_sha256.clone())),
            upload_lock: digest("ONESVD_UPLOAD_LOCK")?
                .or_else(|| old.and_then(|c| c.upload_lock.clone()))
                .or_else(|| session.and_then(|s| s.upload_lock.clone())),
            limits,
        })
    }

    fn apply(&self, data: &Path) {
        // This is the dedicated service process, before the watcher and Tokio start.
        for key in ["ONESVD_TOKEN", "ONESVD_TOKEN_SHA256", "ONESVD_UPLOAD_LOCK"] {
            env::remove_var(key);
        }
        if let Some(token) = &self.token_sha256 {
            env::set_var("ONESVD_TOKEN_SHA256", token);
        }
        if let Some(lock) = &self.upload_lock {
            env::set_var("ONESVD_UPLOAD_LOCK", lock);
        }
        for key in LIMITS {
            if let Some(value) = self.limits.get(key) {
                env::set_var(key, value.to_string());
            }
        }
        env::set_var("ONESVD_CACHE_DIR", data.join("cache"));
    }
}

fn known_folder(id: u32) -> io::Result<PathBuf> {
    let mut path = [0u16; 260];
    // SAFETY: Windows writes at most MAX_PATH UTF-16 units including the terminator.
    let result = unsafe {
        SHGetFolderPathW(
            ptr::null_mut(),
            id as i32,
            ptr::null_mut(),
            0,
            path.as_mut_ptr(),
        )
    };
    if result < 0 {
        return Err(io::Error::other(format!(
            "Windows folder lookup failed ({result:#x})"
        )));
    }
    let len = path.iter().position(|&c| c == 0).unwrap_or(0);
    let dir = PathBuf::from(OsString::from_wide(&path[..len]));
    if !dir.is_absolute() {
        return Err(invalid("missing Windows system folder"));
    }
    Ok(dir)
}

fn base() -> io::Result<PathBuf> {
    Ok(known_folder(CSIDL_PROGRAM_FILES)?
        .join("OneSVD")
        .join("services"))
}

fn direct(path: &Path) -> io::Result<()> {
    for part in path.ancestors() {
        match fs::symlink_metadata(part) {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(invalid(format!(
                    "service paths cannot traverse links: {}",
                    part.display()
                )))
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

fn drive_path(path: &Path) -> io::Result<&str> {
    let text = path
        .to_str()
        .ok_or_else(|| invalid("invalid Windows path"))?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    if !matches!(text.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
        return Err(invalid("a service needs a local drive path"));
    }
    Ok(text)
}

fn check_root(root: &Path) -> io::Result<()> {
    let text = drive_path(root)?;
    if text.len() <= 3 || !root.is_dir() || root.canonicalize()? != root {
        return Err(invalid("choose an existing local folder available at boot"));
    }
    // The service can traverse the parent without permission to inspect it.
    // The installer checks all ancestors before granting access.
    if fs::symlink_metadata(root)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid(
            "service vault cannot be a link or cloud placeholder",
        ));
    }
    let programs = known_folder(CSIDL_PROGRAM_FILES)?.canonicalize()?;
    let programs_x86 = known_folder(CSIDL_PROGRAM_FILESX86)?.canonicalize()?;
    let system = known_folder(CSIDL_SYSTEM)?.canonicalize()?;
    if root.starts_with(&programs)
        || root.starts_with(&programs_x86)
        || root.starts_with(system.parent().unwrap_or(&system))
    {
        return Err(invalid(
            "choose a dedicated data folder outside Windows and Program Files",
        ));
    }
    Ok(())
}

fn acl(path: &Path, arguments: &[&str]) -> io::Result<()> {
    direct(path)?;
    let result = Command::new(known_folder(CSIDL_SYSTEM)?.join("icacls.exe"))
        .arg(drive_path(path)?)
        .args(arguments)
        .args(["/L", "/Q"])
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "could not set service permissions on {}: {}",
            path.display(),
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}

struct Installation {
    port: u16,
    dir: PathBuf,
    exe: PathBuf,
    config: PathBuf,
    data: PathBuf,
}

impl Installation {
    fn new(port: u16) -> io::Result<Self> {
        let dir = base()?.join(port.to_string());
        Ok(Self {
            port,
            exe: dir.join("onesvd.exe"),
            config: dir.join("service.json"),
            data: dir.join("data"),
            dir,
        })
    }

    fn read(&self) -> io::Result<Option<Config>> {
        direct(&self.config)?;
        match fs::read(&self.config) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn show(&self, config: &Config, status: scm::Status) -> io::Result<()> {
        let state = if status.running {
            format!("running (PID {})", status.pid)
        } else {
            "stopped".to_owned()
        };
        println!(
            "{} service {state} at http://127.0.0.1:{}/ for {} (automatic startup)",
            scm::name(self.port),
            self.port,
            drive_path(&config.root)?
        );
        Ok(())
    }

    fn protect(&self, config: &Config) -> io::Result<()> {
        let account = format!(r"NT SERVICE\{}", scm::name(self.port));
        let owner = format!("*{}", config.owner);
        // The account can read its image and configuration but cannot replace them.
        acl(
            &self.dir,
            &[
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
                &format!("{owner}:(OI)(CI)RX"),
                &format!("{account}:(OI)(CI)RX"),
            ],
        )?;
        let modify = format!("{account}:(OI)(CI)M");
        acl(&self.data, &["/grant:r", &modify])?;
        let [stage, trash, lock] = siblings(&config.root)?;
        for path in [&stage, &trash] {
            direct(path)?;
            fs::create_dir_all(path)?;
            acl(path, &["/grant:r", &modify, &format!("{owner}:(OI)(CI)M")])?;
        }
        if lock.try_exists()? {
            if !lock.is_file() {
                return Err(invalid("invalid saved vault lock"));
            }
            acl(&lock, &["/grant:r", &format!("{account}:R")])?;
        }
        acl(&config.root, &["/grant:r", &modify])?;
        permissions::grant_control(&scm::name(self.port))
    }

    fn revoke(&self, config: &Config) -> io::Result<()> {
        let account = format!(r"NT SERVICE\{}", scm::name(self.port));
        for path in siblings(&config.root)?.iter().chain([&config.root]) {
            if path.try_exists()? {
                acl(path, &["/remove:g", &account])?;
            }
        }
        Ok(())
    }

    fn run(self, service: &service_host::Service) -> io::Result<()> {
        direct(&self.data)?;
        launch::redirect(&self.data.join("service.log"))?;
        let config = self
            .read()?
            .ok_or_else(|| invalid("service configuration missing"))?;
        check_root(&config.root)?;
        config.apply(&self.data);
        let network = web::network::Network::new(
            Ipv4Addr::LOCALHOST,
            self.port,
            None,
            config.token_sha256.is_some(),
        )?;
        let shared = Shared::start_persistent(config.root.clone(), 4, false)?;
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(async {
            tokio::select! {
                result = web::serve_ready(network, config.root, shared, || service.ready()) => result,
                _ = service.stopped() => Ok(()),
            }
        })
    }
}

pub(super) fn dispatch(port: u16) -> io::Result<()> {
    service_host::dispatch(&scm::name(port), move |service| {
        Installation::new(port)?.run(service)
    })
}

fn siblings(root: &Path) -> io::Result<[PathBuf; 3]> {
    let parent = root
        .parent()
        .ok_or_else(|| invalid("service vault needs a parent directory"))?;
    let id = web::vault_id(root);
    Ok(["uploads", "trash", "lock"].map(|kind| parent.join(format!(".onesvd-{kind}-{id}"))))
}

fn replace_image(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // SCM can report STOPPED slightly before Windows unmaps the old image.
    for _ in 0..20 {
        match save(path, bytes) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => {
                thread::sleep(Duration::from_millis(100))
            }
            other => return other,
        }
    }
    save(path, bytes)
}

fn migrate_cache(slot: &Slot, root: &Path, data: &Path) -> io::Result<()> {
    let source = env::var_os("ONESVD_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| slot.dir.parent().unwrap().join("cache"));
    copy_databases(&source, root, data)
}

fn copy_databases(source: &Path, root: &Path, data: &Path) -> io::Result<()> {
    let name = crate::cache::database_name(root);
    for subdir in ["", "history"] {
        let from = source.join(subdir).join(&name);
        let dir = data.join("cache").join(subdir);
        let to = dir.join(&name);
        if !from.is_file() || to.try_exists()? {
            continue;
        }
        direct(&from)?;
        direct(&dir)?;
        if ["-wal", "-journal"]
            .iter()
            .any(|ext| from.with_file_name(format!("{name}{ext}")).exists())
        {
            eprintln!("Skipping a busy SQLite database at {}", from.display());
            continue;
        }
        fs::create_dir_all(&dir)?;
        let mut input = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&from)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        io::copy(&mut input, &mut tmp)?;
        tmp.persist_noclobber(&to).map_err(|e| e.error)?;
    }
    Ok(())
}

fn check_owner(config: &Config, owner: &str) -> io::Result<()> {
    if config.owner != owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "this service belongs to a different Windows account",
        ));
    }
    Ok(())
}

pub(super) fn install(slot: &Slot, root: PathBuf) -> io::Result<()> {
    direct(&root)?;
    check_root(&root)?;
    let port = slot.port;
    let app = Installation::new(port)?;
    direct(&app.exe)?;
    direct(&app.data)?;
    let owner = permissions::current_sid()?;
    let status = scm::query(port, &app.exe)?;
    let old = app.read()?;
    if let Some(config) = &old {
        check_owner(config, &owner)?;
        if status.is_some() && config.root != root {
            return Err(invalid(format!("a different folder is registered on port {port}. Choose another port or run onesvd remove-service --port {port} first")));
        }
    } else if status.is_some() {
        return Err(invalid("existing service is missing its configuration"));
    }
    let session = slot.state()?;
    let live = slot.running()?;
    if live && (status.is_some() || session.as_ref().is_none_or(|s| s.root != root)) {
        return Err(invalid(format!(
            "port {port} already has a different session"
        )));
    }
    let config = Config::new(root, owner, old.as_ref(), session.as_ref())?;
    let bytes = fs::read(env::current_exe()?)?;
    let previous = if app.exe.try_exists()? {
        Some(fs::read(&app.exe)?)
    } else {
        None
    };
    let changed = previous.as_ref() != Some(&bytes);
    if let Some(running) = status.filter(|s| s.running && !changed && old.as_ref() == Some(&config))
    {
        return app.show(&config, running);
    }
    fs::create_dir_all(&app.data)?;
    let mut created = false;
    let mut stopped_session = false;
    let mut apply = || -> io::Result<scm::Status> {
        if status.is_some() {
            scm::stop(port, &app.exe)?;
        }
        if changed {
            replace_image(&app.exe, &bytes)?;
        }
        if status.is_none() {
            scm::create(port, &app.exe)?;
            created = true;
        }
        app.protect(&config)?;
        if live {
            slot.stop(session.as_ref().unwrap())?;
            stopped_session = true;
        }
        drop(
            TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .map_err(|e| io::Error::new(e.kind(), format!("cannot bind port {port}: {e}")))?,
        );
        if created {
            migrate_cache(slot, &config.root, &app.data)?;
        }
        save(&app.config, &serde_json::to_vec(&config)?)?;
        scm::start(port, &app.exe)
    };
    match apply() {
        Ok(state) => app.show(&config, state),
        Err(error) => {
            // Only undo changes to the verified registration we touched.
            let rollback = || -> io::Result<()> {
                if created {
                    scm::stop(port, &app.exe)?;
                    if let Err(e) = app.revoke(&config) {
                        eprintln!("Permission cleanup failed: {e}");
                    }
                    scm::delete(port, &app.exe)?;
                } else if status.is_some() {
                    scm::stop(port, &app.exe)?;
                    if let Some(prior) = previous.filter(|_| changed) {
                        replace_image(&app.exe, &prior)?;
                    }
                    save(&app.config, &serde_json::to_vec(old.as_ref().unwrap())?)?;
                    if status.unwrap().running {
                        scm::start(port, &app.exe)?;
                    }
                }
                if stopped_session {
                    slot.start(session.as_ref(), config.root.clone(), false)?;
                }
                Ok(())
            };
            if let Err(e) = rollback() {
                eprintln!("Could not restore previous state: {e}");
            }
            Err(io::Error::new(
                error.kind(),
                format!(
                    "service installation failed: {error}. Check {}",
                    app.data.join("service.log").display()
                ),
            ))
        }
    }
}

pub(super) fn manage(action: &str, port: u16, folder: Option<&Path>) -> io::Result<bool> {
    let app = Installation::new(port)?;
    if !app.dir.try_exists()? {
        return Ok(false);
    }
    direct(&app.exe)?;
    let Some(status) = scm::query(port, &app.exe)? else {
        return Ok(false);
    };
    let config = app
        .read()?
        .ok_or_else(|| invalid("service configuration missing"))?;
    check_owner(&config, &permissions::current_sid()?)?;
    if folder.is_some_and(|p| p != config.root) {
        return Err(invalid(format!(
            "port {port} is registered for another folder"
        )));
    }
    match action {
        "status" => app.show(&config, status)?,
        "start" => app.show(&config, scm::start(port, &app.exe)?)?,
        "restart" => app.show(&config, scm::restart(port, &app.exe)?)?,
        "stop" => {
            scm::stop(port, &app.exe)?;
            println!("{} service stopped", scm::name(port));
        }
        "logs" => logs(&app.data.join("service.log"))?,
        "remove-service" => {
            scm::stop(port, &app.exe)?;
            app.revoke(&config)?;
            scm::delete(port, &app.exe)?;
            println!(
                "Removed {}. Files, settings and history retained.",
                scm::name(port)
            );
        }
        _ => return Err(invalid("unknown service command")),
    }
    Ok(true)
}

pub(super) fn list() -> io::Result<BTreeSet<u16>> {
    let mut services = BTreeSet::new();
    let base = base()?;
    if !base.try_exists()? {
        return Ok(services);
    }
    direct(&base)?;
    for entry in fs::read_dir(base)? {
        let Ok(port) = super::port_number(&entry?.file_name().to_string_lossy()) else {
            continue;
        };
        match manage("status", port, None) {
            Ok(true) => {
                services.insert(port);
            }
            Ok(false) => {}
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
            Err(e) => return Err(e),
        }
    }
    Ok(services)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_keeps_existing_cache_and_copies_only_finished_databases() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("old");
        let data = tmp.path().join("new");
        let root = tmp.path().join("vault");
        let name = crate::cache::database_name(&root);
        let history = source.join("history");
        fs::create_dir_all(&history).unwrap();
        fs::write(source.join(&name), b"cache").unwrap();
        fs::write(history.join(&name), b"history").unwrap();
        let journal = history.join(format!("{name}-journal"));
        fs::write(&journal, b"busy").unwrap();
        copy_databases(&source, &root, &data).unwrap();
        let dest = data.join("cache");
        assert!(!dest.join("history").join(&name).exists());
        fs::remove_file(journal).unwrap();
        fs::write(source.join(&name), b"changed").unwrap();
        copy_databases(&source, &root, &data).unwrap();
        assert_eq!(fs::read(dest.join(&name)).unwrap(), b"cache");
        assert_eq!(
            fs::read(dest.join("history").join(&name)).unwrap(),
            b"history"
        );
        assert_eq!(fs::read(source.join(&name)).unwrap(), b"changed");
    }

    #[test]
    fn service_layout_separates_data_executable_and_vault() {
        let app = Installation::new(50777).unwrap();
        assert!(app.dir.ends_with(r"OneSVD\services\50777"));
        assert!(!app.exe.starts_with(&app.data));
        assert!(!app.config.starts_with(&app.data));
        let root = Path::new(r"\\?\C:\Shared Folder\資料");
        assert_eq!(drive_path(root).unwrap(), r"C:\Shared Folder\資料");
        for path in siblings(root).unwrap() {
            assert_eq!(path.parent(), root.parent());
            assert!(!path.starts_with(root));
        }
        assert!(drive_path(Path::new(r"\\server\share")).is_err());
    }

    #[test]
    fn service_settings_round_trip_and_reject_another_owner() {
        let config = Config {
            root: PathBuf::from(r"\\?\C:\My Files"),
            owner: permissions::current_sid().unwrap(),
            token_sha256: Some("ab".repeat(32)),
            upload_lock: Some("cd".repeat(32)),
            limits: BTreeMap::from([("ONESVD_QUOTA_BYTES".into(), 250)]),
        };
        let saved: Config = serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(config == saved);
        check_owner(&saved, &config.owner).unwrap();
        assert!(check_owner(&saved, "another").is_err());
    }
}
