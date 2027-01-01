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
// The menu is short on purpose: open Home, switch voice profile when enabled,
// jump to Translate, History, Settings -> Speech languages or Settings, plus
// the quick toggles and quit.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};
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
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, MF_POPUP,
    DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    KillTimer, SetTimer, WM_TIMER, TPM_RIGHTBUTTON, TPM_RETURNCMD, TrackPopupMenu, TranslateMessage, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
};

use crate::app::{Cmd, Event};
use crate::platform::autostart;
use crate::platform::icon;
use crate::translation::{Switch, TranslationConfig};

/// Our messages on the hidden window.
const WM_TRAY: u32 = 0x8000 + 1;
const WM_TRAY_QUIT: u32 = 0x8000 + 2;
/// The icon must be swapped for the idle or the lit one.
const WM_TRAY_ICON: u32 = 0x8000 + 3;

/// Runs only while the icon is missing from the notification area.
const TIMER_ADD: usize = 1;
const ADD_RETRY_MS: u32 = 2000;

const ID_HOME: usize = 1;
const ID_LANGS: usize = 2;
const ID_SETTINGS: usize = 3;
const ID_LIVE: usize = 4;
const ID_AUTOSTART: usize = 5;
const ID_QUIT: usize = 6;
const ID_COPY_LAST: usize = 7;
const ID_UPDATES: usize = 8;
const ID_HISTORY: usize = 9;
const ID_RETRY: usize = 10;
const ID_TRANSLATE: usize = 11;
const ID_PROFILE_BASE: usize = 100;

struct Profiles {
    entries: Vec<(String, Switch, bool)>,
    label: String,
    badge: Option<String>,
}

static PROFILES: Mutex<Option<Profiles>> = Mutex::new(None);

pub fn set_profiles(config: &TranslationConfig) {
    let entries = config.menu();
    let profiles = (!entries.is_empty()).then(|| Profiles {
        entries,
        label: config.label(),
        badge: config.active_index().map(|_| config.badge()),
    });
    *PROFILES.lock().unwrap_or_else(|error| error.into_inner()) = profiles;
    refresh_icon();
}

static TX: OnceLock<Sender<Event>> = OnceLock::new();
static RETRY_AVAILABLE: AtomicBool = AtomicBool::new(false);

pub fn set_retry(available: bool) {
    RETRY_AVAILABLE.store(available, Ordering::Release);
}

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
static TIP: Mutex<String> = Mutex::new(String::new());

pub fn set_tooltip(tip: String) {
    *TIP.lock().unwrap_or_else(|error| error.into_inner()) = tip;
    refresh_icon();
}

/// Mirror the current mode into the tray, so the next menu shows it.
pub fn set_live(on: bool) {
    LIVE.store(on, Ordering::Relaxed);
}

pub fn set_active_color(color: &str) {
    icon::set_active_color(color);
    refresh_icon();
}

/// Say that the app is working, so the icon lights up. Called on key-down and
/// again when the words are in; a repeat of the same state costs nothing.
pub fn set_active(on: bool) {
    if ACTIVE.swap(on, Ordering::Relaxed) == on {
        return;
    }
    refresh_icon();
}

fn refresh_icon() {
    let hwnd = ICON_HWND.load(Ordering::Acquire);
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

fn notify_icon(hwnd: HWND, action: u32) -> bool {
    let tip = TIP.lock().unwrap_or_else(|error| error.into_inner()).clone();
    let active = ACTIVE.load(Ordering::Relaxed);
    let (tip, badge) = PROFILES.lock().unwrap_or_else(|error| error.into_inner()).as_ref()
        .map(|profiles| (format!("{} · {tip}", profiles.label), profiles.badge.clone()))
        .unwrap_or_else(|| (tip.to_owned(), None));
    let tray_icon = badge
        .as_deref()
        .and_then(|text| icon::profile_icon(text, active))
        .unwrap_or_else(|| icon::tray_icon(active));
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = tray_icon;
    copy_tip(&mut nid.szTip, &tip);
    unsafe { Shell_NotifyIconW(action, &nid) != 0 }
}

/// Put the icon in the notification area, or keep trying: Explorer may still be
/// starting when the app runs at login. An add that timed out can have worked all
/// the same, and then only a modify succeeds.
fn add_icon(hwnd: HWND) {
    if notify_icon(hwnd, NIM_ADD) || notify_icon(hwnd, NIM_MODIFY) {
        unsafe { KillTimer(hwnd, TIMER_ADD) };
    } else {
        unsafe { SetTimer(hwnd, TIMER_ADD, ADD_RETRY_MS, None) };
    }
}

/// Start the tray. Returns once its window exists; the icon follows as soon as
/// Explorer takes it.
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

        set_tooltip(tip);
        let taskbar_msg = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);
        ICON_HWND.store(hwnd as isize, Ordering::Release);
        // Before the first add, which can block for seconds on a busy Explorer.
        let _ = ready.send(Ok(hwnd as isize));
        add_icon(hwnd);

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
            notify_icon(hwnd, NIM_MODIFY);
            0
        }
        WM_TIMER if wparam == TIMER_ADD => {
            add_icon(hwnd);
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
                add_icon(hwnd);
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
    let translate = wide("Translate…");
    let history = wide("History…");
    let copy_last = wide("Copy Last Dictation");
    let langs = wide("Speech Languages…");
    let settings = wide("Settings…");
    let live = wide("Live preview while speaking");
    let startup = wide("Start with Windows");
    let updates = wide("Check for Updates");
    let quit = wide("Quit Walkie");
    let entries = PROFILES.lock().unwrap_or_else(|error| error.into_inner()).as_ref()
        .map(|profiles| profiles.entries.clone()).unwrap_or_default();

    unsafe {
        AppendMenuW(menu, MF_STRING, ID_HOME, open.as_ptr());
        if !entries.is_empty() {
            let submenu = CreatePopupMenu();
            if !submenu.is_null() {
                for (index, (name, _, selected)) in entries.iter().enumerate() {
                    let flags = if *selected { MF_CHECKED } else { MF_STRING };
                    AppendMenuW(submenu, flags, ID_PROFILE_BASE + index, wide(&name.replace('&', "&&")).as_ptr());
                }
                if AppendMenuW(menu, MF_POPUP, submenu as usize, wide("Profile").as_ptr()) == 0 {
                    DestroyMenu(submenu);
                }
            }
        }
        AppendMenuW(menu, MF_STRING, ID_COPY_LAST, copy_last.as_ptr());
        if RETRY_AVAILABLE.load(Ordering::Acquire) {
            AppendMenuW(menu, MF_STRING, ID_RETRY, wide("Retry Translation").as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_TRANSLATE, translate.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_HISTORY, history.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_LANGS, langs.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_SETTINGS, settings.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let mode = if LIVE.load(Ordering::Relaxed) { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, mode, ID_LIVE, live.as_ptr());
        let flags = if autostart::is_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, flags, ID_AUTOSTART, startup.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_UPDATES, updates.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());

        // A popup menu dismissed by clicking elsewhere needs its owner in front.
        let previous = GetForegroundWindow();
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
            ID_PROFILE_BASE.. => {
                if let Some((_, request, _)) = entries.get(choice - ID_PROFILE_BASE) {
                    if !previous.is_null() && GetForegroundWindow() == hwnd { SetForegroundWindow(previous); }
                    let _ = tx.send(Event::SelectProfile(*request));
                }
                None
            }
            ID_HOME => Some(Cmd::OpenHome),
            ID_TRANSLATE => Some(Cmd::OpenTranslations),
            ID_HISTORY => Some(Cmd::OpenHistory),
            ID_COPY_LAST => Some(Cmd::CopyLast),
            ID_RETRY => {
                if !previous.is_null() && !super::inject::is_retry_surface(previous as isize)
                    && GetForegroundWindow() == hwnd
                {
                    SetForegroundWindow(previous);
                }
                Some(Cmd::RetryTranslation)
            }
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
