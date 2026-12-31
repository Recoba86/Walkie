// SPDX-License-Identifier: GPL-3.0-or-later
use super::{ACTIVE, Action, COUNT, Ordering, View, send};
use crate::platform::surface::{Align, Canvas, Families};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicIsize;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static POPUP: AtomicIsize = AtomicIsize::new(0);
static ORIGIN: AtomicIsize = AtomicIsize::new(0);

pub(super) fn inside(x: i32, y: i32) -> bool {
    let hwnd = POPUP.load(Ordering::Acquire);
    hwnd != 0
        && unsafe {
            WindowFromPoint(windows_sys::Win32::Foundation::POINT { x, y }) as isize == hwnd
        }
}
pub(super) fn receives_keys() -> bool {
    let origin = ORIGIN.load(Ordering::Acquire);
    origin != 0 && unsafe { GetForegroundWindow() as isize == origin }
}

pub(super) fn copy_key(code: u16) -> bool {
    code == b'C' as u16
        && [0x11, 0x12, 0x10]
            .iter()
            .all(|vk| unsafe { GetAsyncKeyState(*vk) < 0 })
}

fn copy_button(x: i32, y: i32) -> bool {
    (12..252).contains(&x) && (160..192).contains(&y)
}

pub(super) fn key(code: u16) -> Option<Action> {
    if code == 0x1b {
        return Some(Action::Cancel);
    }
    if [0x11, 0x12, 0x5b, 0x5c]
        .iter()
        .any(|vk| unsafe { GetAsyncKeyState(*vk) < 0 })
    {
        return None;
    }
    Some(match code {
        0x25 | 0x21 => Action::Previous,
        0x27 | 0x22 => Action::Next,
        0x26 => Action::Up,
        0x28 | 9 => Action::Down,
        13 => Action::Enter,
        8 | 0x2e => Action::Erase,
        65..=90 | 48..=57 | 32 | 0xbd => Action::Type(if code == 0xbd {
            '-'
        } else {
            (code as u8 as char).to_ascii_lowercase()
        }),
        _ => return None,
    })
}

pub(super) struct Window {
    hwnd: HWND,
    origin: HWND,
    id: u64,
    families: Families,
    work: RECT,
    dpi: i32,
    status: bool,
    copy: bool,
    copy_pressed: bool,
    dark: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

impl Window {
    pub(super) fn new(id: u64) -> Option<Self> {
        let families = Families::new()?;
        unsafe {
            let origin = GetForegroundWindow();
            let monitor = MonitorFromWindow(origin, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let class = wide("Walkie.OfflinePicker");
            let hinst = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: hinst,
                lpszClassName: class.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let work = info.rcWork;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                wide("Walkie Offline Translation").as_ptr(),
                WS_POPUP,
                work.left,
                work.top,
                1,
                1,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let dpi = (GetDpiForWindow(hwnd) as i32).max(96);
            Some(Self {
                hwnd,
                origin,
                id,
                families,
                work,
                dpi,
                status: false,
                copy: false,
                copy_pressed: false,
                dark: crate::platform::home::recording_dark(),
            })
        }
    }

    pub(super) fn focused(&self) -> bool {
        unsafe { GetForegroundWindow() == self.origin }
    }

    pub(super) const TICK_MS: u64 = 24;
    pub(super) fn pump(&mut self) {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if self.id != ACTIVE.load(Ordering::Acquire) {
                    return;
                }
                match msg.message {
                    WM_LBUTTONDOWN | WM_LBUTTONUP => {
                        let x = msg.lParam as i16 as i32 * 96 / self.dpi;
                        let y = (msg.lParam >> 16) as i16 as i32 * 96 / self.dpi;
                        if msg.message == WM_LBUTTONDOWN {
                            self.copy_pressed = self.copy && copy_button(x, y);
                        } else if self.copy {
                            if std::mem::take(&mut self.copy_pressed) && copy_button(x, y) {
                                send(Action::Copy(self.id));
                            } else if (126..160).contains(&y) {
                                send(if x < 168 {
                                    Action::Previous
                                } else {
                                    Action::Next
                                });
                            } else if (252..326).contains(&x) && (160..192).contains(&y) {
                                send(Action::Cancel);
                            }
                        } else if self.status || y >= 264 {
                            send(Action::Cancel);
                        } else if y < 54 && x >= 246 {
                            send(if x < 284 {
                                Action::Previous
                            } else {
                                Action::Next
                            });
                        } else if (54..264).contains(&y) {
                            send(Action::Click(((y - 54) / 35) as usize));
                        }
                    }
                    WM_MOUSEWHEEL if !self.status => send(if (msg.wParam >> 16) as i16 > 0 {
                        Action::Up
                    } else {
                        Action::Down
                    }),
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }

    pub(super) fn draw(&mut self, view: View) {
        if ACTIVE.load(Ordering::Acquire) != self.id {
            return;
        }
        ORIGIN.store(self.origin as isize, Ordering::Release);
        POPUP.store(self.hwnd as isize, Ordering::Release);
        self.status = view.status;
        self.copy = view.copy;
        self.copy_pressed = false;
        let px = |n: i32| (n * self.dpi + 48) / 96;
        let scale = self.dpi as f32 / 96.;
        let rect = |l, t, r, b| RECT {
            left: px(l),
            top: px(t),
            right: px(r),
            bottom: px(b),
        };
        let height = if view.copy {
            200
        } else if view.status {
            128
        } else {
            302
        };
        let Some(c) = Canvas::new(px(334), px(height)) else {
            send(Action::Cancel);
            return;
        };
        let font = self.families.font(14. * scale, false, false);
        let small = self.families.font(12. * scale, false, false);
        let title = self.families.font(15. * scale, true, false);
        c.clear();
        let color = |dark, light| if self.dark { dark } else { light };
        c.round(
            &rect(1, 1, 333, height - 1),
            17. * scale,
            Some(color(0x211912, 0xffffff)),
            Some((color(0x483e33, 0xe4dfda), scale)),
        );
        if view.status {
            c.text_wrap(
                &view.heading,
                &rect(18, 10, 316, if view.copy { 126 } else { 86 }),
                font.as_ref(),
                color(0xf8f5f2, 0x211b0f),
                Align::Center,
            );
        } else {
            c.round(
                &rect(12, 11, 322, 47),
                9. * scale,
                Some(color(0x30271f, 0xf2f1ed)),
                Some((color(0x99aa16, 0x667009), scale)),
            );
            c.text(
                "\u{25c0}",
                &rect(246, 11, 284, 47),
                small.as_ref(),
                color(0xdaf780, 0x5b6408),
                Align::Center,
            );
            c.text(
                "\u{25b6}",
                &rect(284, 11, 322, 47),
                small.as_ref(),
                color(0xdaf780, 0x5b6408),
                Align::Center,
            );
            c.text(
                &view.heading,
                &rect(25, 11, 242, 47),
                title.as_ref(),
                color(0xf8f5f2, 0x211b0f),
                Align::Left,
            );
            for (i, row) in view.rows.iter().take(COUNT).enumerate() {
                let y = 54 + i as i32 * 35;
                if i == view.selected {
                    c.round(
                        &rect(12, y, 322, y + 34),
                        8. * scale,
                        Some(color(0x51421a, 0xf0f4e6)),
                        None,
                    );
                }
                c.text(
                    row,
                    &rect(24, y, 310, y + 34),
                    font.as_ref(),
                    if i == view.selected {
                        color(0xdaf780, 0x5b6408)
                    } else {
                        color(0xf6f1ed, 0x211b0f)
                    },
                    Align::Left,
                );
            }
        }
        if view.copy {
            if view.paged {
                for (x, label) in [(12, "◀ Previous"), (168, "Next ▶")] {
                    c.text(
                        label,
                        &rect(x, 126, x + 154, 159),
                        small.as_ref(),
                        color(0xdaf780, 0x5b6408),
                        Align::Center,
                    );
                }
            }
            let button = rect(12, 160, 252, 192);
            c.round(&button, 8. * scale, Some(color(0x51421a, 0xf0f4e6)), None);
            c.text(
                "Copy translation   ·   Ctrl+Alt+Shift+C",
                &button,
                small.as_ref(),
                color(0xdaf780, 0x5b6408),
                Align::Center,
            );
        }
        c.text(
            view.footer(),
            &rect(
                if view.copy { 252 } else { 8 },
                height - 36,
                326,
                height - 3,
            ),
            small.as_ref(),
            color(0xd3c5b9, 0x6c6555),
            Align::Center,
        );
        let x = (self.work.left + self.work.right - px(334)) / 2;
        let y = (self.work.bottom - px(height + 38)).max(self.work.top);
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                c.width,
                c.height,
                SWP_NOACTIVATE,
            );
            if c.present(self.hwnd) {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            } else {
                send(Action::Cancel);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        POPUP
            .compare_exchange(self.hwnd as isize, 0, Ordering::AcqRel, Ordering::Relaxed)
            .ok();
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
