// SPDX-License-Identifier: GPL-3.0-or-later
//
// The tray icon and its menu (§10.3).
//
// The icon owns a hidden top-level window on its own thread with its own message
// pump, because the main loop is busy decoding during an utterance and must not be
// the thread that answers tray clicks. Menu choices are posted back on the same
// channel the keyboard hook uses, so the tray can never touch application state
// directly.
//
// The menu is short on purpose. The language is detected, not picked, so the only
// language entry opens the window's language list; everything else is the window,
// the two switches and quit.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    TPM_RIGHTBUTTON, TPM_RETURNCMD, TrackPopupMenu, TranslateMessage, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
};

use crate::app::{Cmd, Event};
use crate::platform::autostart;
use crate::platform::icon;

/// Our messages on the hidden window.
const WM_TRAY: u32 = 0x8000 + 1;
const WM_TRAY_QUIT: u32 = 0x8000 + 2;
/// The icon must be swapped for the idle or the lit one.
const WM_TRAY_ICON: u32 = 0x8000 + 3;

const ID_HOME: usize = 1;
const ID_LANGS: usize = 2;
const ID_SETTINGS: usize = 3;
const ID_LIVE: usize = 4;
const ID_AUTOSTART: usize = 5;
const ID_QUIT: usize = 6;
const ID_COPY_LAST: usize = 7;
const ID_UPDATES: usize = 8;
const ID_HISTORY: usize = 9;

static TX: OnceLock<Sender<Event>> = OnceLock::new();
/// The mode the menu should show a tick against. The tray cannot read the config
/// from inside its menu without taking the application's state, so the main loop
/// mirrors the mode here whenever it changes.
static LIVE: AtomicBool = AtomicBool::new(true);
/// Whether the icon shows the app working: listening, or writing the words.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The tray window, so another thread can ask for the other icon.
static ICON_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static IN_MENU: AtomicBool = AtomicBool::new(false);
static QUIT_PENDING: AtomicBool = AtomicBool::new(false);
static TIP: OnceLock<String> = OnceLock::new();

/// Mirror the current mode into the tray, so the next menu shows it.
pub fn set_live(on: bool) {
    LIVE.store(on, Ordering::Relaxed);
}

/// Say that the app is working, so the icon lights up. Called on key-down and
/// again when the words are in; a repeat of the same state costs nothing.
pub fn set_active(on: bool) {
    if ACTIVE.swap(on, Ordering::Relaxed) == on {
        return;
    }
    let hwnd = ICON_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_TRAY_ICON, 0, 0) };
    }
}

pub struct Tray {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl Tray {
    /// Ask the tray thread to remove the icon and end its pump, then wait for it.
    pub fn quit(mut self) {
        unsafe { PostMessageW(self.hwnd, WM_TRAY_QUIT, 0, 0) };
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn copy_tip(dst: &mut [u16; 128], tip: &str) {
    dst.fill(0);
    let text = wide(tip);
    let max = dst.len().saturating_sub(1);
    let take = text.len().min(max);
    dst[..take].copy_from_slice(&text[..take]);
    dst[take] = 0;
}

unsafe fn build_nid(hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon::tray_icon(ACTIVE.load(Ordering::Relaxed));
    copy_tip(&mut nid.szTip, tip);
    nid
}

/// Start the tray. Returns once the icon is actually in the notification area, so
/// a failure is reported instead of a silently invisible app.
pub fn spawn(tx: Sender<Event>, tip: &str, live: bool) -> Result<Tray, String> {
    set_live(live);
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let tip = tip.to_owned();
    let handle = thread::Builder::new()
        .name(String::from("walkie-tray"))
        .spawn(move || run(tx, tip, ready_tx))
        .map_err(|e| format!("could not start the tray thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(hwnd)) => Ok(Tray { hwnd: hwnd as HWND, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the tray thread did not report back within 5 s")),
    }
}

fn run(tx: Sender<Event>, tip: String, ready: Sender<Result<isize, String>>) {
    if TX.set(tx).is_err() {
        let _ = ready.send(Err(String::from("the tray was already started")));
        return;
    }

    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class_name = wide("Walkie.Tray");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon::app_icon(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = wide("Walkie");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(String::from("could not create the tray window")));
            return;
        }

        let _ = TIP.set(tip.clone());
        let taskbar_msg = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);
        let nid = build_nid(hwnd, &tip);

        if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
            DestroyWindow(hwnd);
            let _ = ready.send(Err(String::from(
                "Shell_NotifyIcon(NIM_ADD) failed — the app runs, but without an icon",
            )));
            return;
        }
        ICON_HWND.store(hwnd as isize, Ordering::Release);
        let _ = ready.send(Ok(hwnd as isize));

        let mut msg = MSG::default();
        loop {
            let got = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if got == 0 || got == -1 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let mouse = (lparam & 0xffff) as u32;
            // A left click opens the window: it is what people try first, and the
            // window carries everything the menu does.
            if mouse == WM_LBUTTONUP {
                if let Some(tx) = TX.get() {
                    let _ = tx.send(Event::Cmd(Cmd::OpenHome));
                }
            }
            if mouse == WM_RBUTTONUP || mouse == WM_CONTEXTMENU {
                unsafe { menu(hwnd) };
            }
            0
        }
        WM_TRAY_ICON => {
            let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON;
            nid.hIcon = icon::tray_icon(ACTIVE.load(Ordering::Relaxed));
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
            0
        }
        WM_TRAY_QUIT => {
            if IN_MENU.load(Ordering::Relaxed) {
                QUIT_PENDING.store(true, Ordering::Relaxed);
                return 0;
            }
            ICON_HWND.store(0, Ordering::Release);
            let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            ICON_HWND.store(0, Ordering::Release);
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => {
            let created = TASKBAR_CREATED.load(Ordering::Relaxed);
            if created != 0 && msg == created {
                let tip = TIP.get().map(String::as_str).unwrap_or("Walkie");
                let nid = unsafe { build_nid(hwnd, tip) };
                unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Build the menu fresh every time (no resident menu object) and act on the choice
/// returned by `TPM_RETURNCMD`, which avoids a `WM_COMMAND` round trip.
unsafe fn menu(hwnd: HWND) {
    let Some(tx) = TX.get() else {
        return;
    };
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    let open = wide("Open Walkie");
    let history = wide("History…");
    let copy_last = wide("Copy Last Dictation");
    let langs = wide("Languages…");
    let settings = wide("Settings…");
    let live = wide("Live preview while speaking");
    let startup = wide("Start with Windows");
    let updates = wide("Check for Updates");
    let quit = wide("Quit Walkie");

    unsafe {
        AppendMenuW(menu, MF_STRING, ID_HOME, open.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_HISTORY, history.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_COPY_LAST, copy_last.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_LANGS, langs.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_SETTINGS, settings.as_ptr());
        let mode = if LIVE.load(Ordering::Relaxed) { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, mode, ID_LIVE, live.as_ptr());
        let flags = if autostart::is_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, flags, ID_AUTOSTART, startup.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_UPDATES, updates.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());

        // A popup menu dismissed by clicking elsewhere needs its owner in front.
        SetForegroundWindow(hwnd);
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        IN_MENU.store(true, Ordering::Relaxed);
        let choice = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        IN_MENU.store(false, Ordering::Relaxed);
        // Required by MSDN KB135788 so the next popup menu does not get stuck.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);

        let event = match choice {
            ID_HOME => Some(Cmd::OpenHome),
            ID_HISTORY => Some(Cmd::OpenHistory),
            ID_COPY_LAST => Some(Cmd::CopyLast),
            ID_LANGS => Some(Cmd::OpenLanguages),
            ID_SETTINGS => Some(Cmd::OpenSettings),
            ID_LIVE => Some(Cmd::ToggleLive),
            ID_AUTOSTART => Some(Cmd::ToggleAutostart),
            ID_UPDATES => Some(Cmd::CheckUpdates),
            ID_QUIT => Some(Cmd::Quit),
            _ => None,
        };
        if let Some(cmd) = event {
            let _ = tx.send(Event::Cmd(cmd));
        }
        if QUIT_PENDING.swap(false, Ordering::Relaxed) {
            PostMessageW(hwnd, WM_TRAY_QUIT, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_tip_always_nul_terminates() {
        let mut buf = [0xFFFFu16; 128];
        let long = "a".repeat(200);
        copy_tip(&mut buf, &long);
        assert_eq!(buf[127], 0);
        assert_eq!(buf[0], b'a' as u16);
    }
}
