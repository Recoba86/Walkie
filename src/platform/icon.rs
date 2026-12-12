// SPDX-License-Identifier: GPL-3.0-or-later
//
// The application icon and the two tray icons.
//
// `build.rs` compiles `res/walkie.ico` into every binary as resource id 1, so the
// file already carries the logo in Explorer and the taskbar. The windows this
// process creates take the same icon from the same resource, rather than each
// asking for a file at run time: one image, one place it comes from.
//
// The tray icon is the exception, because it carries state: `TrayIdle.png` while
// Walkie waits, `TrayActive.png` while it is listening or writing. Both are PNGs
// in the project folder, compiled in, and turned into a Windows icon at the size
// the notification area asks for once per state.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, ICON_BIG, ICON_SMALL, LoadIconW,
    SM_CXSMICON, SendMessageW, WM_SETICON,
};

use crate::config;
use crate::platform::png;
use crate::platform::surface::{Align, Canvas, Families};

/// The icon id in `res/walkie.rc`.
const ICON_ID: usize = 1;

/// The icon resource of this executable. Null if it is missing, which leaves a
/// window with the default icon instead of failing to create.
pub fn app_icon() -> HICON {
    // SAFETY: the id is a `MAKEINTRESOURCE` value, not a string pointer, and the
    // module handle of this process is always valid.
    unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), ICON_ID as *const u16) }
}

/// Put the icon on a window that has a caption, so the title bar and the taskbar
/// button both show it.
pub(crate) fn set_window_icon(hwnd: HWND) {
    let icon = app_icon();
    if icon.is_null() {
        return;
    }
    // SAFETY: WM_SETICON only stores the handle; it is owned by the module and
    // must not be destroyed here.
    unsafe {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
    }
}

static IDLE_ICON: OnceLock<isize> = OnceLock::new();
static ACTIVE_COLOR: Mutex<String> = Mutex::new(String::new());
static TINTED_ICONS: OnceLock<Mutex<HashMap<((u8, u8, u8), i32), isize>>> = OnceLock::new();

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

/// Read the Windows Accent Color (`HKCU\Software\Microsoft\Windows\DWM\AccentColor`,
/// stored as `0xAABBGGRR`) with clean fallback to Studio Blue if unavailable.
pub fn system_accent_rgb() -> (u8, u8, u8) {
    let subkey = wide("Software\\Microsoft\\Windows\\DWM");
    let value = wide("AccentColor");
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 && data != 0 {
        let r = (data & 0xFF) as u8;
        let g = ((data >> 8) & 0xFF) as u8;
        let b = ((data >> 16) & 0xFF) as u8;
        return (r, g, b);
    }
    (0x25, 0x63, 0xEB)
}

pub fn set_active_color(color: &str) {
    let norm = config::normalize_active_icon_color(color);
    *ACTIVE_COLOR.lock().unwrap_or_else(|e| e.into_inner()) = norm;
}

pub fn resolved_active_rgb() -> (u8, u8, u8) {
    let setting = ACTIVE_COLOR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let norm = config::normalize_active_icon_color(&setting);
    if norm == "system" {
        system_accent_rgb()
    } else {
        config::parse_hex_rgb(&norm).unwrap_or_else(system_accent_rgb)
    }
}

fn rgb_to_colorref((r, g, b): (u8, u8, u8)) -> u32 {
    ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
}

fn contrast_text_colorref((r, g, b): (u8, u8, u8)) -> u32 {
    // Relative luminance approximation: dark ink on bright fills (e.g. White/Amber), white otherwise.
    let lum = (r as u32) * 299 + (g as u32) * 587 + (b as u32) * 114;
    if lum > 175_000 { 0x1B130E } else { 0xFFFFFF }
}

/// The tray icon for the current state: Walkie Teal while waiting, dynamically
/// tinted with the OS accent or user-selected color while listening or writing.
pub fn tray_icon(active: bool) -> HICON {
    if !active {
        let raw = *IDLE_ICON.get_or_init(|| {
            let built = png::idle().and_then(|image| build(image, tray_size()));
            match built {
                Some(icon) => icon as isize,
                None => app_icon() as isize,
            }
        });
        return raw as HICON;
    }
    let size = tray_size();
    let rgb = resolved_active_rgb();
    let cache = TINTED_ICONS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&icon) = guard.get(&(rgb, size)) {
        return icon as HICON;
    }
    let built = png::idle()
        .and_then(|image| build_pixels(size, &image.scaled_tinted_bgra(size as usize, rgb)))
        .or_else(|| png::active().and_then(|image| build(image, size)));
    match built {
        Some(icon) => {
            guard.insert((rgb, size), icon as isize);
            icon
        }
        None => app_icon(),
    }
}

/// The size Windows draws a notification-area icon at: 16 px at 100 %, 20 or 24
/// when the screen is scaled.
fn tray_size() -> i32 {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    if size <= 0 { 16 } else { size }
}

/// Turn a decoded PNG into a Windows icon of `size` pixels.
///
/// The picture is 32-bit premultiplied BGRA, which is what Windows reads as an
/// icon with per-pixel transparency: the alpha channel decides, so the mark keeps
/// its soft edge on any colour of taskbar and no mask is needed.
fn build(image: &png::Rgba, size: i32) -> Option<HICON> {
    if size <= 0 {
        return None;
    }
    let pixels = image.scaled_bgra(size as usize);
    build_pixels(size, &pixels)
}

pub(super) fn profile_icon(badge: &str, active: bool) -> Option<HICON> {
    let size = tray_size();
    let rgb = if active { resolved_active_rgb() } else { config::WALKIE_TEAL_RGB };
    static PROFILE_ICONS: OnceLock<Mutex<HashMap<(String, (u8, u8, u8), i32), isize>>> = OnceLock::new();
    let cache = PROFILE_ICONS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (badge.to_owned(), rgb, size);
    if let Some(icon) = cache.lock().unwrap_or_else(|error| error.into_inner()).get(&key) {
        return Some(*icon as HICON);
    }
    let canvas = Canvas::new(size, size)?;
    let bounds = RECT { left: 0, top: 0, right: size, bottom: size };
    canvas.clear();
    let fill = rgb_to_colorref(rgb);
    let ink = contrast_text_colorref(rgb);
    canvas.round(&bounds, size as f32 * 0.24, Some(fill), None);
    let families = Families::new()?;
    let scale = match badge.len() { 1 => 0.79, 2 => 0.59, _ => 0.41 };
    let font = families.font(size as f32 * scale, true, false)?;
    let text = RECT { left: -size / 2, right: size + size / 2, ..bounds };
    canvas.text(badge, &text, Some(&font), ink, Align::Center);
    let icon = build_pixels(size, &canvas.into_bgra())?;
    cache.lock().unwrap_or_else(|error| error.into_inner()).insert(key, icon as isize);
    Some(icon)
}

fn build_pixels(size: i32, pixels: &[u8]) -> Option<HICON> {
    if pixels.len() != size as usize * size as usize * 4 { return None; }
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: 0, // BI_RGB
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: the header describes the bitmap exactly, and `bits` receives the
    // address of its pixels, which are written immediately below.
    unsafe {
        let colour = CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if colour.is_null() || bits.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());

        // A mask is still part of the structure; all-zero makes it transparent
        // where the colour bitmap's alpha says so.
        let mask_bytes = (((size as usize) + 15) / 16 * 2) * size as usize;
        let mask_bits = vec![0u8; mask_bytes];
        let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr() as *const core::ffi::c_void);
        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: colour,
        };
        let icon = CreateIconIndirect(&icon_info);
        DeleteObject(colour);
        if !mask.is_null() {
            DeleteObject(mask);
        }
        if icon.is_null() { None } else { Some(icon) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both tray images must become real icons: a handle of zero would leave the
    /// notification area empty, which looks like the app is not running.
    #[test]
    #[ignore = "creates real Windows icons; run with --ignored"]
    fn both_tray_images_become_icons() {
        let idle = tray_icon(false);
        let active = tray_icon(true);
        assert!(!idle.is_null(), "no icon for active = false");
        assert!(!active.is_null(), "no icon for active = true");
        // The two states must be different pictures, or the tray would never show
        // that Walkie is working.
        assert_ne!(idle, active);
    }
}
