//! Win32 notification area. All HWNDs and GDI objects live on this thread.
use std::{
    io::{self, Read, Write},
    net::{SocketAddrV4, TcpStream, UdpSocket},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tokio::task::JoinHandle;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{
        Console::{GetConsoleProcessList, GetConsoleWindow},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Shell::{
            ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
            NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const NOTIFY: u32 = WM_APP + 1;
const ACTION: u32 = WM_APP + 2;
const RESTORE: u32 = WM_APP + 3;
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// The shell can dispatch synchronously. Post actions back to the owned message
// loop rather than borrowing Rust state across a reentrant window procedure.
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            PostQuitMessage(0);
        }
        WM_ENDSESSION if w != 0 => {
            PostQuitMessage(0);
        }
        NOTIFY => {
            PostMessageW(hwnd, ACTION, w, l);
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            PostMessageW(hwnd, RESTORE, 0, 0);
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}

// Mint Merkle tree on a dark tile. Win32 CreateIcon takes bottom-up BGRA.
fn icon() -> HICON {
    let mut pixels = [0u8; 32 * 32 * 4];
    let mut mask = [0xffu8; 32 * 4];
    for y in 0_i32..32 {
        for x in 0_i32..32 {
            let dx = (x - 15).abs();
            let dy = (y - 15).abs();
            if dx.max(dy) > 14 || dx + dy > 25 {
                continue;
            }
            let i = ((31 - y) * 32 + x) as usize;
            let branch = (dx <= 1 && (10..=15).contains(&y))
                || (dx <= 8 && (14..=16).contains(&y))
                || ((dx - 8).abs() <= 1 && (16..=21).contains(&y));
            let node =
                (x - 15).pow(2) + (y - 8).pow(2) <= 13 || (dx - 8).pow(2) + (y - 23).pow(2) <= 13;
            mask[i / 8] &= !(0x80 >> (i % 8));
            pixels[4 * i..4 * i + 4].copy_from_slice(if node || branch {
                &[0xa0, 0xe1, 0x16, 0xff]
            } else {
                &[0x14, 0x15, 0x0c, 0xff]
            });
        }
    }
    // Both bitmaps have 32 complete rows and remain alive throughout this call.
    unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            32,
            32,
            1,
            32,
            mask.as_ptr(),
            pixels.as_ptr(),
        )
    }
}

struct Tray {
    hwnd: HWND,
    data: NOTIFYICONDATAW,
    menu: HMENU,
    class: Vec<u16>,
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Remove the shell's reference before releasing this thread's icon.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data);
            if !self.menu.is_null() {
                DestroyMenu(self.menu);
            }
            if !self.data.hIcon.is_null() {
                DestroyIcon(self.data.hIcon);
            }
            DestroyWindow(self.hwnd);
            UnregisterClassW(self.class.as_ptr(), GetModuleHandleW(null()));
        }
    }
}

impl Tray {
    fn create(address: SocketAddrV4, serving: bool) -> io::Result<Self> {
        let class = wide("OneSVD.Tray");
        // This process may have its own console when started by Task Scheduler.
        // Never hide a terminal shared with the user's shell.
        unsafe {
            let mut ids = [0u32; 2];
            if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
                let window = GetConsoleWindow();
                if !window.is_null() {
                    ShowWindow(window, SW_HIDE);
                }
            }
            let instance = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                lpfnWndProc: Some(window_proc),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(io::Error::last_os_error());
            }
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::Relaxed,
            );
            // A message-only HWND cannot receive Explorer's TaskbarCreated broadcast.
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let tip = wide(&format!("OneSVD · {address}"));
            let mut sz_tip = [0u16; 128];
            sz_tip[..tip.len()].copy_from_slice(&tip);
            let tray = Self {
                hwnd,
                class,
                data: NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
                    uCallbackMessage: NOTIFY,
                    hIcon: icon(),
                    szTip: sz_tip,
                    ..Default::default()
                },
                menu: CreatePopupMenu(),
            };
            if tray.data.hIcon.is_null() || tray.menu.is_null() {
                return Err(io::Error::last_os_error());
            }
            let exit = if serving {
                "Stop OneSVD…"
            } else {
                "Quit tray only"
            };
            for (id, name) in [
                (1, "Open OneSVD"),
                (2, "Open vault folder"),
                (3, "Server status…"),
                (4, "Integrity report"),
                (0, ""),
                (5, exit),
            ] {
                let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING };
                if AppendMenuW(tray.menu, flags, id, wide(name).as_ptr()) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if SetTimer(hwnd, 1, 1000, None) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(tray)
        }
    }

    fn menu(&self) -> i32 {
        let mut pos = POINT::default();
        unsafe {
            GetCursorPos(&mut pos);
            SetForegroundWindow(self.hwnd);
            let choice = TrackPopupMenu(
                self.menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pos.x,
                pos.y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            choice
        }
    }

    fn message(&self, text: &str, flags: u32) -> i32 {
        unsafe {
            MessageBoxW(
                self.hwnd,
                wide(text).as_ptr(),
                wide("OneSVD").as_ptr(),
                flags,
            )
        }
    }

    fn open(&self, target: &str) {
        // Only a generated HTTP URL or the selected local directory is opened.
        let result = unsafe {
            ShellExecuteW(
                self.hwnd,
                wide("open").as_ptr(),
                wide(target).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as usize <= 32 {
            self.message("Windows could not open this location.", MB_ICONERROR);
        }
    }
}

fn healthy(address: SocketAddrV4) -> io::Result<bool> {
    // Never probe a stale LAN address now assigned to a different machine.
    UdpSocket::bind((*address.ip(), 0))?;
    let timeout = Duration::from_millis(800);
    let mut conn = TcpStream::connect_timeout(&address.into(), timeout)?;
    conn.set_read_timeout(Some(timeout))?;
    conn.set_write_timeout(Some(timeout))?;
    write!(
        conn,
        "GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut status = [0; 12];
    conn.read_exact(&mut status)?;
    Ok(&status == b"HTTP/1.1 200")
}

pub(super) fn show(
    address: SocketAddrV4,
    root: PathBuf,
    task: Option<&JoinHandle<io::Result<()>>>,
) -> io::Result<()> {
    let tray = Tray::create(address, task.is_some())?;
    let url = format!("http://{address}/");
    let full = root.to_string_lossy();
    let folder = full.strip_prefix(r"\\?\").unwrap_or(&full);
    let mut visible = false;
    loop {
        if task.is_some_and(|t| t.is_finished()) {
            break;
        }
        // Retry on a timer if the user logs in before Explorer is ready.
        if !visible {
            visible = unsafe { Shell_NotifyIconW(NIM_ADD, &tray.data) != 0 };
        }
        let mut msg = MSG::default();
        let result = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        if result == 0 {
            break;
        }
        if msg.message == RESTORE {
            visible = false;
            continue;
        }
        if msg.message != ACTION {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            continue;
        }
        let choice = match msg.lParam as u32 {
            WM_LBUTTONUP => 1,
            WM_RBUTTONUP | WM_CONTEXTMENU => tray.menu(),
            _ => continue,
        };
        match choice {
            1 | 4 if UdpSocket::bind((*address.ip(), 0)).is_err() => {
                tray.message(
                    "The configured address is unavailable on this computer.",
                    MB_ICONERROR,
                );
            }
            1 => tray.open(&url),
            2 if root.is_dir() => tray.open(folder),
            2 => {
                tray.message("The vault folder is unavailable.", MB_ICONERROR);
            }
            3 => {
                let status = if healthy(address).unwrap_or(false) {
                    "Online"
                } else {
                    "Unavailable"
                };
                tray.message(
                    &format!("Server: {status}\n{url}\n\nVault: {folder}"),
                    MB_ICONINFORMATION,
                );
            }
            4 => tray.open(&format!("{url}#integrity")),
            5 if task.is_none()
                || tray.message(
                    "Stop OneSVD and interrupt active transfers?",
                    MB_YESNO | MB_DEFBUTTON2,
                ) == IDYES =>
            {
                break
            }
            _ => {}
        }
    }
    Ok(())
}
