// SPDX-License-Identifier: GPL-3.0-or-later
//! Native controls on their own message thread, like the existing settings editor.
use super::{Action, Snapshot};
use crate::platform::{home, settings};
thread_local! {static COLORS:settings::Palette=settings::palette(home::recording_dark());}
use crate::{app::Event, tiny::LANGUAGES};
use std::{
    ptr::{null, null_mut},
    sync::{Mutex, mpsc::Sender},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};

const REFRESH: u32 = WM_APP + 12;
const ENABLE: usize = 10;
const KEY: usize = 11;
const FROM: usize = 12;
const TO: usize = 13;
const FAVORITE: usize = 14;
const GET: usize = 15;
const REMOVE: usize = 16;
const STOP: usize = 17;
const INFO: usize = 18;
const PAIR: usize = 19;
const SUMMARY: usize = 20;
const STATUS: usize = 21;
const SAVE: usize = 1;
const RECORD: usize = 22;
const DEFAULT: usize = 23;
const TARGET: usize = 24;
const TITLE: usize = 25;
const CAPTURED: u32 = WM_APP + 18;
static WINDOW: Mutex<(isize, Option<Snapshot>)> = Mutex::new((0, None));

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(super) fn update(v: Snapshot) {
    let mut slot = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    if slot.0 > 0 {
        slot.1 = Some(v);
        unsafe {
            PostMessageW(slot.0 as HWND, REFRESH, 0, 0);
        }
    }
}

pub(super) fn open(v: Snapshot, tx: Sender<Event>) {
    let mut slot = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    if slot.0 != 0 {
        let hwnd = slot.0;
        drop(slot);
        if hwnd > 0 {
            update(v);
            unsafe {
                SetForegroundWindow(hwnd as HWND);
            }
        }
        return;
    }
    slot.0 = -1;
    if std::thread::Builder::new()
        .name("walkie-offline-settings".into())
        .spawn(move || {
            run(v, tx);
            *WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = (0, None);
        })
        .is_err()
    {
        slot.0 = 0;
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Queue control notifications so the message loop owns all mutable state.
    unsafe {
        match msg {
            WM_DRAWITEM | WM_ERASEBKGND | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT
            | WM_CTLCOLORLISTBOX => COLORS.with(|p| settings::offline_control(hwnd, msg, w, l, *p)),
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PostMessageW(hwnd, REFRESH + 2, w, 0);
                0
            }
            WM_COMMAND => {
                PostMessageW(hwnd, REFRESH + 1, w, 0);
                0
            }
            WM_ACTIVATE if w & 0xffff == 0 => {
                settings::cancel_chord_capture(hwnd);
                PostMessageW(hwnd, CAPTURED, 0, 0);
                0
            }
            WM_DESTROY => {
                settings::cancel_chord_capture(hwnd);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

fn index(code: &str) -> usize {
    LANGUAGES
        .iter()
        .position(|k| k.0 == code)
        .unwrap_or_default()
}
fn run(mut view: Snapshot, tx: Sender<Event>) {
    unsafe {
        let class = wide("Walkie.OfflineSettings");
        let instance = GetModuleHandleW(null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: crate::platform::icon::app_icon(),
            hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
            ..Default::default()
        });
        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Walkie  ·  Offline Translation").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            540,
            470,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        COLORS.with(|p| settings::apply_dwm_frame(hwnd, *p));
        let dpi = GetDpiForWindow(hwnd).max(96);
        let px = |n: i32| (n * dpi as i32 + 48) / 96;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: px(608),
            bottom: px(546),
        };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        SetWindowPos(
            hwnd,
            null_mut(),
            (GetSystemMetrics(SM_CXSCREEN) - w) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - h) / 2,
            w,
            h,
            SWP_NOZORDER,
        );
        let font = |size: i32, weight, scale: u32| {
            CreateFontW(
                -(size * scale as i32 / 96),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            )
        };
        let mut body = font(15, 400, dpi);
        let mut title = font(24, 600, dpi);
        let mut heading = font(18, 600, dpi);
        let layout = std::cell::RefCell::new(Vec::new());
        let ctrl = |id: usize, class: &str, label: &str, flags: u32, x, y, w, h| {
            let window = CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | flags,
                px(x),
                px(y),
                px(w),
                px(h),
                hwnd,
                id as HMENU,
                instance,
                null(),
            );
            layout.borrow_mut().push((window, id, x, y, w, h));
            SendMessageW(
                window,
                WM_SETFONT,
                if id == TITLE {
                    title
                } else if id == 0 {
                    heading
                } else {
                    body
                } as usize,
                1,
            );
            window
        };
        let button = |id, label, x, y, w| {
            ctrl(
                id,
                "BUTTON",
                label,
                WS_TABSTOP | BS_OWNERDRAW as u32,
                x,
                y,
                w,
                32,
            )
        };
        ctrl(TITLE, "STATIC", "Offline Translation", 0, 26, 18, 535, 35);
        ctrl(INFO, "STATIC", "", 0, 27, 52, 558, 39);
        ctrl(0, "STATIC", "Translate selected text", 0, 42, 110, 282, 27);
        let enabled = ctrl(
            ENABLE,
            "BUTTON",
            "&Enable shortcut",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            427,
            110,
            136,
            25,
        );
        SendMessageW(enabled, BM_SETCHECK, view.prefs.enabled as usize, 0);
        let key = ctrl(
            KEY,
            "EDIT",
            &view.prefs.shortcut,
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            54,
            154,
            199,
            22,
        );
        button(RECORD, "&Record shortcut", 278, 147, 165);
        button(SAVE, "&Save", 453, 147, 113);
        ctrl(26, "STATIC", "", 0, 42, 192, 526, 25);

        ctrl(0, "STATIC", "Language packs", 0, 42, 262, 220, 28);
        ctrl(
            TARGET, "STATIC", "", 2, /* SS_RIGHT */
            261, 265, 305, 23,
        );
        ctrl(SUMMARY, "STATIC", "", 0, 42, 293, 524, 21);
        let combo = |id, x| {
            ctrl(
                id,
                "COMBOBOX",
                "",
                CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL,
                x,
                349,
                252,
                310,
            )
        };
        ctrl(30, "STATIC", "&From", 0, 42, 326, 240, 20);
        let from = combo(FROM, 42);
        ctrl(31, "STATIC", "&To", 0, 314, 326, 240, 20);
        let to = combo(TO, 314);
        ctrl(PAIR, "STATIC", "", 0, 42, 385, 524, 22);
        button(GET, "&Download", 42, 419, 121);
        button(DEFAULT, "Set de&fault", 173, 419, 123);
        button(FAVORITE, "", 306, 419, 127);
        button(REMOVE, "Re&move", 443, 419, 123);
        ctrl(STATUS, "STATIC", "", 0, 27, 490, 316, 52);
        button(STOP, "Cancel &task", 354, 489, 116);
        button(2, "Close", 480, 489, 104);
        let mut capturing = false;
        let child = |id: usize| GetDlgItem(hwnd, id as i32);
        let label = |id, text: &str| {
            SetWindowTextW(child(id), wide(text).as_ptr());
        };
        let selected = |window| SendMessageW(window, CB_GETCURSEL, 0, 0) as usize;
        let mut labels = Vec::new();
        let preferred = |v: &Snapshot| {
            v.prefs
                .favorites
                .iter()
                .chain(&v.prefs.recent)
                .find_map(|k| crate::tiny::normalize(k))
                .unwrap_or("en")
        };
        let mut render = |v: &Snapshot| {
            let next = v.labels();
            if labels != next {
                let target = preferred(v);
                for (window, default) in [
                    (from, if target == "en" { "fa" } else { "en" }),
                    (to, target),
                ] {
                    let n = selected(window);
                    SendMessageW(window, WM_SETREDRAW, 0, 0);
                    SendMessageW(window, CB_RESETCONTENT, 0, 0);
                    for name in &next {
                        SendMessageW(window, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                    }
                    SendMessageW(
                        window,
                        CB_SETCURSEL,
                        if n < next.len() { n } else { index(default) },
                        0,
                    );
                    SendMessageW(window, WM_SETREDRAW, 1, 0);
                    InvalidateRect(window, null(), 1);
                }
                labels = next;
            }
            let (a, b) = (selected(from), selected(to));
            if a >= LANGUAGES.len() || b >= LANGUAGES.len() {
                return;
            }
            label(INFO, &v.compatibility);
            label(
                26,
                if v.prefs.enabled {
                    "Record a new shortcut or type a combination, then choose Save."
                } else {
                    "Select text first. Double-tap the last key to pick a language."
                },
            );
            let default = index(preferred(v));
            label(TARGET, &format!("Default: {}", LANGUAGES[default].1));
            EnableWindow(
                child(DEFAULT),
                (b != default || v.prefs.favorites.is_empty()) as i32,
            );
            label(SUMMARY, &v.summary());
            label(PAIR, &v.pair(a, b));
            label(STATUS, &v.status);
            label(
                FAVORITE,
                if v.prefs.favorites.iter().any(|k| k == LANGUAGES[b].0) {
                    "Unfa&vorite"
                } else {
                    "Fa&vorite"
                },
            );
            ShowWindow(child(STOP), if v.busy { SW_SHOWNA } else { SW_HIDE });
            EnableWindow(child(GET), (!v.busy && a != b) as i32);
            EnableWindow(
                child(REMOVE),
                (!v.busy && v.packs[b] != (false, false)) as i32,
            );
        };
        render(&view);
        WINDOW.lock().unwrap_or_else(|e| e.into_inner()).0 = hwnd as isize;
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(enabled);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == CAPTURED {
                if capturing {
                    capturing = false;
                    label(RECORD, "&Record shortcut");
                    match settings::finish_chord_capture(hwnd) {
                        Some(settings::Captured::Chord(chord))
                            if !chord.modifier_only
                                && !crate::platform::hotkey::is_mouse(chord.vk) =>
                        {
                            label(KEY, &chord.describe());
                            label(STATUS, "Choose Save to use this shortcut.");
                            SetFocus(child(SAVE));
                        }
                        Some(settings::Captured::Chord(_)) => {
                            label(STATUS, "Use a keyboard combination or a function key.")
                        }
                        _ => label(STATUS, "Shortcut unchanged."),
                    }
                }
            } else if msg.message == REFRESH + 2 {
                let dpi = GetDpiForWindow(hwnd).max(96);
                let px = |n: i32| (n * dpi as i32 + 48) / 96;
                let old = (body, heading, title);
                title = font(24, 600, dpi);
                body = font(15, 400, dpi);
                heading = font(18, 600, dpi);
                for &(control, id, x, y, w, h) in layout.borrow().iter() {
                    SendMessageW(
                        control,
                        WM_SETFONT,
                        if id == TITLE {
                            title
                        } else if id == 0 {
                            heading
                        } else {
                            body
                        } as usize,
                        0,
                    );
                    MoveWindow(control, px(x), px(y), px(w), px(h), 1);
                }
                DeleteObject(old.0);
                DeleteObject(old.1);
                DeleteObject(old.2);
                InvalidateRect(hwnd, null(), 1);
            } else if msg.message == REFRESH {
                let next = WINDOW.lock().unwrap_or_else(|e| e.into_inner()).1.take();
                if let Some(v) = next {
                    view = v;
                    render(&view);
                }
            } else if msg.message == REFRESH + 1 {
                let (a, b) = (selected(from), selected(to));
                let id = msg.wParam & 0xffff;
                if id == 2 {
                    DestroyWindow(hwnd);
                    continue;
                }
                if a >= LANGUAGES.len() || b >= LANGUAGES.len() {
                    continue;
                }
                let code = LANGUAGES[b].0.to_owned();
                if capturing
                    && matches!(
                        id,
                        RECORD | SAVE | GET | FAVORITE | REMOVE | DEFAULT | STOP | FROM | TO
                    )
                {
                    settings::cancel_chord_capture(hwnd);
                    label(RECORD, "&Record shortcut");
                    label(STATUS, "Shortcut unchanged.");
                    capturing = false;
                    if id == RECORD {
                        continue;
                    }
                }
                let action = match id {
                    RECORD => {
                        match settings::start_chord_capture(hwnd, CAPTURED) {
                            Ok(()) => {
                                capturing = true;
                                label(RECORD, "Listening…");
                                label(STATUS, "Press your shortcut now. Esc cancels.");
                            }
                            Err(e) => label(STATUS, &e),
                        }
                        continue;
                    }
                    DEFAULT => Action::Preferred(code),
                    SAVE => {
                        let mut buf = [0; 128];
                        let n = GetWindowTextW(key, buf.as_mut_ptr(), 128);
                        Action::Save(
                            SendMessageW(enabled, BM_GETCHECK, 0, 0) == 1,
                            String::from_utf16_lossy(&buf[..n as usize]),
                        )
                    }
                    FROM | TO if msg.wParam >> 16 == 1 => {
                        render(&view);
                        continue;
                    }
                    GET => Action::Download(LANGUAGES[a].0.into(), code),
                    REMOVE => Action::Remove(code),
                    FAVORITE => Action::Favorite(code),
                    STOP => Action::Cancel,
                    _ => continue,
                };
                let _ = tx.send(Event::Offline(action));
            } else if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        DeleteObject(body);
        DeleteObject(heading);
        DeleteObject(title);
    }
}

#[test]
#[ignore = "opens a temporary native settings window on the interactive desktop"]
fn offline_settings_routes_actions_without_saving_or_downloading() {
    use std::time::{Duration, Instant};
    let (tx, rx) = std::sync::mpsc::channel();
    open(
        Snapshot {
            prefs: Default::default(),
            status: String::new(),
            compatibility: "Enable the shortcut to translate selected text.".into(),
            busy: false,
            packs: vec![(false, false); LANGUAGES.len()],
            bytes: 0,
        },
        tx,
    );
    let start = Instant::now();
    let hwnd = loop {
        let value = WINDOW.lock().unwrap().0;
        if value > 0 {
            break value as HWND;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    };
    let click = |id: usize| unsafe { SendMessageW(GetDlgItem(hwnd, id as i32), BM_CLICK, 0, 0) };
    click(ENABLE);
    click(RECORD);
    let start = Instant::now();
    while !settings::test_record_shortcut(hwnd) {
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(10));
    }
    click(SAVE);
    click(GET);
    click(DEFAULT);
    click(FAVORITE);
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
    let closing = Instant::now();
    while WINDOW.lock().unwrap().0 != 0 {
        assert!(closing.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
    // Let Windows restore the previous foreground before the next desktop test.
    std::thread::sleep(Duration::from_millis(120));
    let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(next(), Event::Offline(Action::Save(true,key)) if key=="Ctrl+Shift+F9"));
    assert!(matches!(next(), Event::Offline(Action::Download(a,b)) if a=="fa" && b=="en"));
    assert!(matches!(next(), Event::Offline(Action::Preferred(code)) if code=="en"));
    assert!(matches!(next(), Event::Offline(Action::Favorite(code)) if code=="en"));
}
