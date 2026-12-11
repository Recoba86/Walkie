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

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, ICON_BIG, ICON_SMALL, LoadIconW,
    SM_CXSMICON, SendMessageW, WM_SETICON,
};

use crate::platform::png;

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
static ACTIVE_ICON: OnceLock<isize> = OnceLock::new();

/// The tray icon for the current state: the quiet mark while Walkie waits, the
/// lit one while it listens or writes. Built once per state via `OnceLock` so
/// concurrent callers never leak duplicate `HICON` handles.
pub fn tray_icon(active: bool) -> HICON {
    let slot = if active { &ACTIVE_ICON } else { &IDLE_ICON };
    let raw = *slot.get_or_init(|| {
        let image = if active { png::active() } else { png::idle() };
        let built = image.and_then(|image| build(image, tray_size()));
        match built {
            Some(icon) => icon as isize,
            None => app_icon() as isize,
        }
    });
    raw as HICON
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
        for active in [false, true] {
            let icon = tray_icon(active);
            assert!(!icon.is_null(), "no icon for active = {active}");
        }
        // The two states must be different pictures, or the tray would never show
        // that Walkie is working.
        assert_ne!(IDLE_ICON.get().copied(), ACTIVE_ICON.get().copied());
    }
}
