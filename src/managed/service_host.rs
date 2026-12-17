//! One SCM service per process. Windows invokes ServiceMain on a separate
//! thread and delivers control codes on the dispatcher thread.
use std::{
    ffi::c_void,
    io::{self, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
    sync::{Mutex, OnceLock},
};
use tokio::sync::Notify;
use windows_sys::Win32::{
    Foundation::{ERROR_CALL_NOT_IMPLEMENTED, ERROR_EXCEPTION_IN_SERVICE, NO_ERROR},
    System::Services::{
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
        SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING,
        SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    },
};

type Run = Box<dyn FnOnce(&Service) -> io::Result<()> + Send>;

// ServiceMain has no caller-supplied context argument. The dispatcher may be
// started only once per process, so all callbacks can share this stable entry.
static HOST: OnceLock<Host> = OnceLock::new();

struct Host {
    name: Vec<u16>,
    run: Mutex<Option<Run>>,
    result: Mutex<Option<io::Result<()>>>,
    service: OnceLock<Service>,
}

pub(super) struct Service {
    status: Mutex<Status>,
    stop: Notify,
}

struct Status {
    handle: SERVICE_STATUS_HANDLE,
    state: u32,
}

// SAFETY: Windows permits SetServiceStatus on any thread in the process.
// The mutex serializes all uses, including the final call that retires the handle.
unsafe impl Send for Status {}

fn report(state: u32, exit: u32) -> SERVICE_STATUS {
    let pending = matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: u32::from(pending),
        dwWaitHint: if pending { 30_000 } else { 0 },
    }
}

impl Service {
    fn publish(&self, state: u32, exit: u32) -> io::Result<()> {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if status.state == SERVICE_STOPPED
            || (state == SERVICE_STOP_PENDING && status.state != SERVICE_RUNNING)
        {
            return Ok(());
        }
        if state == SERVICE_RUNNING && status.state != SERVICE_START_PENDING {
            return Err(io::Error::other("unexpected service readiness callback"));
        }
        status.state = state;
        // SAFETY: the handle comes from RegisterServiceCtrlHandlerExW. After
        // SERVICE_STOPPED the guard above prevents any further calls with it.
        if unsafe { SetServiceStatus(status.handle, &report(state, exit)) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Call from the web server's readiness callback after the listener binds.
    pub(super) fn ready(&self) -> io::Result<()> {
        self.publish(SERVICE_RUNNING, NO_ERROR)
    }

    pub(super) async fn stopped(&self) {
        self.stop.notified().await;
    }
}

unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    handle_control(code, HOST.get().and_then(|host| host.service.get()))
}

fn handle_control(code: u32, service: Option<&Service>) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(service) = service {
                // Never wait for the web server here. Notify retains a permit
                // even if the request arrived before the first async poll.
                let _ = service.publish(SERVICE_STOP_PENDING, NO_ERROR);
                service.stop.notify_one();
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let Some(host) = HOST.get() else { return };
    // SAFETY: the NUL-terminated name and the handler live for the whole process.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(host.name.as_ptr(), Some(control), ptr::null()) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        *host.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(error));
        return;
    }
    let service = host.service.get_or_init(|| Service {
        status: Mutex::new(Status { handle, state: 0 }),
        stop: Notify::new(),
    });
    // Never unwind through the Windows callback boundary. Startup and runtime
    // errors are logged before STOPPED because the process may then exit.
    let result = catch_unwind(AssertUnwindSafe(|| {
        service.publish(SERVICE_START_PENDING, NO_ERROR)?;
        let run = host
            .run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| io::Error::other("service already started"))?;
        run(service)
    }))
    .unwrap_or_else(|_| Err(io::Error::other("OneSVD service panicked")));
    let exit = match &result {
        Ok(()) => NO_ERROR,
        Err(error) => {
            let _ = writeln!(io::stderr(), "OneSVD service: {error}");
            error
                .raw_os_error()
                .filter(|code| *code > 0)
                .map_or(ERROR_EXCEPTION_IN_SERVICE, |code| code as u32)
        }
    };
    let mut outcome = host.result.lock().unwrap_or_else(|e| e.into_inner());
    let stopped = service.publish(SERVICE_STOPPED, exit);
    *outcome = Some(result.and(stopped));
}

pub(super) fn dispatch(
    name: &str,
    run: impl FnOnce(&Service) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    if name.is_empty() || name.contains('\0') {
        return Err(io::Error::other("invalid Windows service name"));
    }
    let mut name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    HOST.set(Host {
        name: name.clone(),
        run: Mutex::new(Some(Box::new(run))),
        result: Mutex::new(None),
        service: OnceLock::new(),
    })
    .map_err(|_| io::Error::other("service dispatcher already started"))?;
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: table and name live until the dispatcher returns. The final
    // null entry terminates the table and both callbacks use the system ABI.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    HOST.get()
        .and_then(|host| host.result.lock().unwrap_or_else(|e| e.into_inner()).take())
        .unwrap_or_else(|| Err(io::Error::other("service exited without a result")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_before_first_poll_wakes_server_without_reusing_status_handle() {
        // Simulate a duplicate stop while shutdown is already pending. This
        // must not publish another status or rely on a live SCM connection.
        let service = Service {
            status: Mutex::new(Status {
                handle: ptr::null_mut(),
                state: SERVICE_STOP_PENDING,
            }),
            stop: Notify::new(),
        };
        for code in [SERVICE_CONTROL_STOP, SERVICE_CONTROL_SHUTDOWN] {
            assert_eq!(handle_control(code, Some(&service)), NO_ERROR);
            tokio::time::timeout(std::time::Duration::from_secs(1), service.stopped())
                .await
                .expect("early stop must be retained");
        }
    }

    #[test]
    fn only_running_services_accept_controls() {
        for state in [SERVICE_START_PENDING, SERVICE_STOP_PENDING] {
            let status = report(state, NO_ERROR);
            assert_eq!(status.dwControlsAccepted, 0);
            assert!(status.dwCheckPoint > 0 && status.dwWaitHint > 0);
        }
        let running = report(SERVICE_RUNNING, NO_ERROR);
        assert_eq!(
            running.dwControlsAccepted,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        );
        assert_eq!((running.dwCheckPoint, running.dwWaitHint), (0, 0));
        let stopped = report(SERVICE_STOPPED, 5);
        assert_eq!(stopped.dwControlsAccepted, 0);
        assert_eq!(stopped.dwWin32ExitCode, 5);
        assert_eq!((stopped.dwCheckPoint, stopped.dwWaitHint), (0, 0));
    }
}
