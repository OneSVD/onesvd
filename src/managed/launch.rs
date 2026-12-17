//! Start without inheriting *any* handles from the invoking process. Some
//! Windows shells retain additional copies of their stdout/stderr pipes.
use std::{
    collections::BTreeMap,
    env,
    fs::OpenOptions,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE},
        Threading::{
            CreateProcessW, TerminateProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP,
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
        },
    },
};

pub(super) struct Child {
    pub id: u32,
    handle: OwnedHandle,
}

impl Child {
    pub fn exited(&self) -> io::Result<bool> {
        // SAFETY: the owned handle stays valid throughout the wait.
        match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn abort(&self) -> io::Result<()> {
        // SAFETY: only the original process handle can reach this path.
        unsafe {
            if TerminateProcess(self.handle.as_raw_handle(), 1) == 0 && !self.exited()? {
                return Err(io::Error::last_os_error());
            }
            match WaitForSingleObject(self.handle.as_raw_handle(), 5000) {
                WAIT_OBJECT_0 => Ok(()),
                WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}

pub(super) fn spawn(
    exe: &Path,
    port: u16,
    launch: &str,
    root: &Path,
    token: Option<String>,
    upload_lock: Option<String>,
) -> io::Result<Child> {
    let mut vars = BTreeMap::new();
    for key in [
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "ONESVD_CACHE_DIR",
        "ONESVD_VERIFY_INTERVAL_SECS",
        "ONESVD_UPLOAD_TTL_SECS",
        "ONESVD_MIN_FREE_BYTES",
        "ONESVD_QUOTA_BYTES",
    ] {
        if let Some(value) = env::var_os(key) {
            vars.insert(key, value);
        }
    }
    if let Some(value) = token {
        vars.insert("ONESVD_TOKEN_SHA256", value.into());
    }
    if let Some(value) = upload_lock {
        vars.insert("ONESVD_UPLOAD_LOCK", value.into());
    }
    // A native UTF-16 environment value avoids quoting arbitrary path data.
    vars.insert("ONESVD_MANAGED_FOLDER", root.as_os_str().to_owned());
    let mut block = Vec::new();
    for (name, value) in vars {
        block.extend(name.encode_utf16());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let cwd = wide(exe.parent().unwrap());
    let image = wide(exe);
    let mut args: Vec<u16> = format!("onesvd __instance {port} {launch}\0")
        .encode_utf16()
        .collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: all buffers remain live during CreateProcessW. args is writable,
    // the environment is double-NUL terminated and no handles are inherited.
    unsafe {
        if CreateProcessW(
            image.as_ptr(),
            args.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
            block.as_ptr().cast(),
            cwd.as_ptr(),
            &startup,
            &mut child,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        // Both handles were newly allocated on successful creation.
        drop(OwnedHandle::from_raw_handle(child.hThread));
        Ok(Child {
            id: child.dwProcessId,
            handle: OwnedHandle::from_raw_handle(child.hProcess),
        })
    }
}

pub(super) fn redirect(path: &Path) -> io::Result<()> {
    let log = OpenOptions::new().create(true).append(true).open(path)?;
    for (stream, file) in [
        (STD_OUTPUT_HANDLE, log.try_clone()?),
        (STD_ERROR_HANDLE, log),
    ] {
        // SAFETY: transfer each file handle to the process's standard handle
        // table for its entire lifetime, including final startup diagnostics.
        if unsafe { SetStdHandle(stream, file.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = file.into_raw_handle();
    }
    Ok(())
}
