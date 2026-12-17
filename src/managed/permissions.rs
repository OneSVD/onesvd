//! Service control rights for the user who installs a managed instance.
use std::{
    io,
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    slice,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_SUCCESS},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo,
            EXPLICIT_ACCESS_W, GRANT_ACCESS, SE_SERVICE, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
            TRUSTEE_W,
        },
        CheckTokenMembership, CreateWellKnownSid, GetTokenInformation, TokenUser,
        WinBuiltinAdministratorsSid, DACL_SECURITY_INFORMATION, NO_INHERITANCE, PSID,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{READ_CONTROL, WRITE_DAC},
    System::{
        Services::{
            CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
            SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STOP,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

struct ServiceHandle(SC_HANDLE);

impl ServiceHandle {
    fn new(handle: SC_HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one successfully opened SCM or service handle.
        unsafe { CloseServiceHandle(self.0) };
    }
}

struct Local<T>(*mut T);

impl<T> Drop for Local<T> {
    fn drop(&mut self) {
        // SAFETY: only used for API outputs whose ownership transfers to LocalFree.
        unsafe { LocalFree(self.0.cast()) };
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn with_user_sid<T>(f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    // TOKEN_USER contains a pointer into the trailing bytes of this buffer.
    #[repr(C)]
    struct UserInfo(TOKEN_USER, [u8; SECURITY_MAX_SID_SIZE as usize]);
    let mut info = UserInfo(TOKEN_USER::default(), [0; SECURITY_MAX_SID_SIZE as usize]);
    let mut token = null_mut();
    let mut returned = 0;
    // SAFETY: the output is aligned for TOKEN_USER, and stays in place until f returns.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut info).cast(),
            size_of::<UserInfo>() as u32,
            &mut returned,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    f(info.0.User.Sid)
}

pub(super) fn current_sid() -> io::Result<String> {
    // SAFETY: the SID stays live for this callback. A successful conversion returns
    // a NUL-terminated string which is copied before the allocation is freed.
    with_user_sid(|sid| unsafe {
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let text = Local(text);
        let mut len = 0;
        while *text.0.add(len) != 0 {
            len += 1;
        }
        Ok(String::from_utf16_lossy(slice::from_raw_parts(text.0, len)))
    })
}

pub(super) fn is_admin() -> io::Result<bool> {
    let mut sid = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u32>())];
    let mut bytes = size_of_val(&sid) as u32;
    let mut member = 0;
    // SAFETY: the SID buffer is DWORD-aligned. A null token checks enabled group
    // membership in the effective token, including the effect of UAC filtering.
    unsafe {
        let admins = sid.as_mut_ptr().cast();
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), admins, &mut bytes) == 0
            || CheckTokenMembership(null_mut(), admins, &mut member) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(member != 0)
}

/// The caller must first verify that this is the intended OneSVD service.
pub(super) fn grant_control(name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid service name",
        ));
    }
    let name: Vec<_> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated. The old ACL borrows the descriptor.
    // Both that descriptor and the installer SID outlive the DACL merge.
    with_user_sid(|sid| unsafe {
        let manager = ServiceHandle::new(OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT))?;
        let service = ServiceHandle::new(OpenServiceW(
            manager.0,
            name.as_ptr(),
            READ_CONTROL | WRITE_DAC,
        ))?;
        let mut old = null_mut();
        let mut descriptor = null_mut();
        check(GetSecurityInfo(
            service.0,
            SE_SERVICE,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        ))?;
        let _descriptor = Local(descriptor);
        if old.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "service has no DACL to merge",
            ));
        }
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: SERVICE_START
                | SERVICE_STOP
                | SERVICE_QUERY_CONFIG
                | SERVICE_QUERY_STATUS,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: sid.cast(),
                ..Default::default()
            },
        };
        let mut merged = null_mut();
        check(SetEntriesInAclW(1, &entry, old, &mut merged))?;
        // Passing a null ACL to SetSecurityInfo would grant unrestricted access.
        if merged.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing merged service DACL",
            ));
        }
        let merged = Local(merged);
        check(SetSecurityInfo(
            service.0,
            SE_SERVICE,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            merged.0,
            null(),
        ))
    })
}
