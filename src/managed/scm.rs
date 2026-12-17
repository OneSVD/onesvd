//! Service Control Manager operations for a single local OneSVD port.
//! A familiar name alone is never enough to control or delete a service.
use std::{
    io,
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_CANNOT_ACCEPT_CTRL,
        ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
    },
    Storage::FileSystem::DELETE,
    System::Services::*,
};

const WAIT: Duration = Duration::from_secs(30);
const QUERY: u32 = SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS;

#[derive(Clone, Copy, Debug)]
pub(super) struct Status {
    pub(super) pid: u32,
    pub(super) running: bool,
}

pub(super) fn name(port: u16) -> String {
    format!("OneSVD-{port}")
}

fn account(port: u16) -> String {
    format!(r"NT SERVICE\{}", name(port))
}

fn command(port: u16, exe: &Path) -> io::Result<String> {
    let path = exe.to_str().unwrap_or_default();
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    // The SCM image path is expandable. Reject variables, quoting characters,
    // drive-relative paths and alternate streams, even for installer input.
    if port == 0
        || !matches!(path.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
        || path[3..].contains([':', '"', '%', '/', '\0', '\r', '\n'])
        || path[3..]
            .split('\\')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local absolute service executable path and a nonzero port",
        ));
    }
    Ok(format!("\"{path}\" __service {port}"))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: only valid, owned service or SCM handles are wrapped.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> io::Result<Handle> {
    // SAFETY: null selects the local computer's active service database.
    let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT | access) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(handle))
}

// QueryServiceConfigW accepts at most 8 KiB. Keep the variable-length strings
// immediately after the aligned header and read them only inside this buffer.
const CONFIG_WORDS: usize = (8192 - size_of::<QUERY_SERVICE_CONFIGW>()) / 2;

#[repr(C)]
struct Config {
    header: QUERY_SERVICE_CONFIGW,
    data: [u16; CONFIG_WORDS],
}

impl Config {
    fn new() -> Self {
        Self {
            header: QUERY_SERVICE_CONFIGW::default(),
            data: [0; CONFIG_WORDS],
        }
    }

    fn string(&self, ptr: *const u16) -> Option<String> {
        let offset = (ptr as usize).checked_sub(self.data.as_ptr() as usize)?;
        if offset % 2 != 0 {
            return None;
        }
        let words = self.data.get(offset / 2..)?;
        let end = words.iter().position(|&c| c == 0)?;
        String::from_utf16(&words[..end]).ok()
    }

    fn matches(&self, port: u16, image: &str) -> bool {
        let cfg = &self.header;
        cfg.dwServiceType == SERVICE_WIN32_OWN_PROCESS
            && cfg.dwStartType == SERVICE_AUTO_START
            && self.string(cfg.lpBinaryPathName).as_deref() == Some(image)
            && self
                .string(cfg.lpServiceStartName)
                .is_some_and(|value| value.eq_ignore_ascii_case(&account(port)))
    }
}

struct Service {
    handle: Handle,
    port: u16,
}

impl Service {
    fn open(port: u16, exe: &Path, access: u32) -> io::Result<Option<Self>> {
        let image = command(port, exe)?;
        let scm = manager(0)?;
        let key = wide(&name(port));
        // SAFETY: scm is live and key is a terminated UTF-16 string.
        let raw = unsafe { OpenServiceW(scm.0, key.as_ptr(), QUERY | access) };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let handle = Handle(raw);
        let mut config = Config::new();
        let mut needed = 0;
        // SAFETY: the repr(C) buffer starts with QUERY_SERVICE_CONFIGW. It
        // stays in place until the returned in-buffer strings are checked.
        let ok = unsafe {
            QueryServiceConfigW(
                handle.0,
                (&raw mut config).cast(),
                size_of::<Config>() as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if !config.matches(port, &image) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} has an unexpected executable, account or startup mode",
                    name(port)
                ),
            ));
        }
        Ok(Some(Self { handle, port }))
    }

    fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        // SAFETY: the writable buffer matches SC_STATUS_PROCESS_INFO exactly.
        let ok = unsafe {
            QueryServiceStatusEx(
                self.handle.0,
                SC_STATUS_PROCESS_INFO,
                (&raw mut status).cast(),
                size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }

    fn wait(&self, desired: Option<bool>) -> io::Result<Status> {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = self.status()?;
            let running = status.dwCurrentState == SERVICE_RUNNING;
            match status.dwCurrentState {
                SERVICE_STOPPED if desired == Some(true) => {
                    return Err(io::Error::other(format!(
                        "{} stopped during startup (Windows {}, service {}). See onesvd logs --port {}",
                        name(self.port), status.dwWin32ExitCode, status.dwServiceSpecificExitCode, self.port
                    )));
                }
                SERVICE_STOPPED | SERVICE_RUNNING if desired.is_none_or(|want| want == running) => {
                    return Ok(Status {
                        pid: if running { status.dwProcessId } else { 0 },
                        running,
                    });
                }
                SERVICE_START_PENDING | SERVICE_STOP_PENDING | SERVICE_RUNNING => {}
                state => {
                    return Err(io::Error::other(format!(
                        "{} is in unexpected service state {state}",
                        name(self.port)
                    )));
                }
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "timed out waiting for {} (state {})",
                        name(self.port),
                        status.dwCurrentState
                    ),
                ));
            }
            thread::sleep(Duration::from_millis(150));
        }
    }

    fn start(&self) -> io::Result<Status> {
        let current = self.wait(None)?;
        if current.running {
            return Ok(current);
        }
        // SAFETY: the verified service handle is live. No transient arguments.
        if unsafe { StartServiceW(self.handle.0, 0, ptr::null()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
                return Err(error);
            }
        }
        self.wait(Some(true))
    }

    fn stop(&self) -> io::Result<()> {
        if !self.wait(None)?.running {
            return Ok(());
        }
        let mut status = SERVICE_STATUS::default();
        // SAFETY: only the verified service is targeted, never its PID.
        if unsafe { ControlService(self.handle.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            let error = io::Error::last_os_error();
            // A second stop request can race us after the initial state read.
            if error.raw_os_error() != Some(ERROR_SERVICE_NOT_ACTIVE as i32)
                && !(error.raw_os_error() == Some(ERROR_SERVICE_CANNOT_ACCEPT_CTRL as i32)
                    && matches!(
                        self.status()?.dwCurrentState,
                        SERVICE_STOP_PENDING | SERVICE_STOPPED
                    ))
            {
                return Err(error);
            }
        }
        self.wait(Some(false)).map(|_| ())
    }
}

pub(super) fn query(port: u16, exe: &Path) -> io::Result<Option<Status>> {
    Service::open(port, exe, 0)?
        .map(|s| s.wait(None))
        .transpose()
}

pub(super) fn create(port: u16, exe: &Path) -> io::Result<()> {
    let image = wide(&command(port, exe)?);
    let key = wide(&name(port));
    let user = wide(&account(port));
    let scm = manager(SC_MANAGER_CREATE_SERVICE)?;
    // SAFETY: the handle and terminated strings remain live for the entire
    // call. A virtual service account requires a null password.
    let raw = unsafe {
        CreateServiceW(
            scm.0,
            key.as_ptr(),
            ptr::null(),
            QUERY,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            image.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            user.as_ptr(),
            ptr::null(),
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    drop(Handle(raw));
    Ok(())
}

pub(super) fn start(port: u16, exe: &Path) -> io::Result<Status> {
    Service::open(port, exe, SERVICE_START)?
        .ok_or_else(|| io::Error::from_raw_os_error(ERROR_SERVICE_DOES_NOT_EXIST as i32))?
        .start()
}

pub(super) fn stop(port: u16, exe: &Path) -> io::Result<()> {
    if let Some(service) = Service::open(port, exe, SERVICE_STOP)? {
        service.stop()?;
    }
    Ok(())
}

pub(super) fn restart(port: u16, exe: &Path) -> io::Result<Status> {
    let service = Service::open(port, exe, SERVICE_STOP | SERVICE_START)?
        .ok_or_else(|| io::Error::from_raw_os_error(ERROR_SERVICE_DOES_NOT_EXIST as i32))?;
    service.stop()?;
    service.start()
}

pub(super) fn delete(port: u16, exe: &Path) -> io::Result<()> {
    let Some(service) = Service::open(port, exe, DELETE)? else {
        return Ok(());
    };
    if service.status()?.dwCurrentState != SERVICE_STOPPED {
        return Err(io::Error::other(format!(
            "stop {} before deleting it",
            name(port)
        )));
    }
    // SAFETY: configuration and stopped status were checked on this handle.
    if unsafe { DeleteService(service.handle.0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_command_is_a_quoted_drive_path_with_only_the_port() {
        let path = Path::new(r"C:\Program Files\OneSVD\7777\onesvd.exe");
        let expected = r#""C:\Program Files\OneSVD\7777\onesvd.exe" __service 7777"#;
        assert_eq!(command(7777, path).unwrap(), expected);
        let verbatim = Path::new(r"\\?\C:\Program Files\OneSVD\7777\onesvd.exe");
        assert_eq!(command(7777, verbatim).unwrap(), expected);
        assert!(command(0, path).is_err());
        for path in [
            "onesvd.exe",
            r"C:onesvd.exe",
            r"\\server\share\onesvd.exe",
            r"C:\..\onesvd.exe",
            r"C:\%TEMP%\onesvd.exe",
            r#"C:\foo" --token bar"#,
            "C:\\foo\0bar",
        ] {
            assert!(command(7777, Path::new(path)).is_err());
        }
    }

    #[test]
    fn identity_requires_matching_image_account_type_and_start_mode() {
        let mut config = Config::new();
        assert_eq!(size_of::<Config>(), 8192);
        let image = command(7777, Path::new(r"C:\OneSVD\onesvd.exe")).unwrap();
        let user = wide(r"NT SERVICE\OneSVD-7777");
        let cmd = wide(&image);
        config.data[..cmd.len()].copy_from_slice(&cmd);
        config.data[cmd.len()..cmd.len() + user.len()].copy_from_slice(&user);
        config.header.lpBinaryPathName = config.data.as_mut_ptr();
        config.header.lpServiceStartName = config.data[cmd.len()..].as_mut_ptr();
        config.header.dwStartType = SERVICE_AUTO_START;
        config.header.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
        assert!(config.matches(7777, &image));
        assert!(!config.matches(7778, &image));
        assert!(!config.matches(7777, &format!("{image} --other")));
        config.header.dwStartType = SERVICE_DEMAND_START;
        assert!(!config.matches(7777, &image));
        config.header.dwStartType = SERVICE_AUTO_START;
        config.header.dwServiceType = SERVICE_WIN32_SHARE_PROCESS;
        assert!(!config.matches(7777, &image));
        config.header.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
        config.header.lpServiceStartName = ptr::null_mut();
        assert!(!config.matches(7777, &image));
    }
}
