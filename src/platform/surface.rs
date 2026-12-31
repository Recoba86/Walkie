// SPDX-License-Identifier: GPL-3.0-or-later
//
// The drawing surface every Walkie window paints on.
//
// GDI has no anti-aliasing: `RoundRect` and `Ellipse` step along the curve one
// pixel at a time, which is exactly the "ragged corner" a person sees on a card.
// GDI+ does have it, and because a window here is drawn whole rather than as a
// tree of controls, one small wrapper is enough: a rounded rectangle, a circle, a
// line, a picture, and text.
//
// The window is drawn into a 32-bit premultiplied bitmap and handed to Windows in
// one `UpdateLayeredWindow`. That buys two things a normal window cannot give:
// the corners of the window itself are as smooth as the corners inside it, and a
// soft shadow is part of the picture instead of a frame the system draws around a
// rectangle.
//
// Nothing here reads application state: a painter receives a `Canvas` and draws.

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    CombineModeIntersect, FillModeAlternate, GdiplusStartup, GdiplusStartupInput,
    GdiplusStartupOutput, GdipAddPathArc, GdipAddPathRectangle, GdipClosePathFigure, GdipCreateBitmapFromScan0,
    GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeletePrivateFontCollection, GdipDeleteStringFormat, GdipDisposeImage, GdipDrawImageRectI,
    GdipDrawPath, GdipDrawString, GdipFillPath, GdipGetImageGraphicsContext,
    GdipNewPrivateFontCollection, GdipPrivateAddMemoryFont, GdipRestoreGraphics, GdipSaveGraphics,
    GdipSetClipRectI, GdipSetInterpolationMode, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatFlags, GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming, GdipSetTextRenderingHint, GpBitmap,
    GpBrush, GpFont, GpFontCollection, GpFontFamily, GpGraphics, GpImage, GpPath, GpSolidFill,
    GpStringFormat, InterpolationModeHighQualityBicubic, RectF, SmoothingModeAntiAlias,
    StringAlignmentCenter, StringAlignmentFar, StringAlignmentNear, StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter,
    TextRenderingHintAntiAliasGridFit, UnitPixel,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

/// `PixelFormat32bppPARGB`: blue, green, red, alpha, each multiplied by alpha.
/// It is the one layout `UpdateLayeredWindow` blends correctly.
const PREMULTIPLIED: i32 = 0x000E_200B;

/// Near-black, the colour every shadow is made of.
const BLACK: u32 = 0x0000_0000;

/// GDI+'s "bold" font style. Regular is 0.
const FONT_BOLD: i32 = 1;

/// GDI+ `StringFormatFlagsDirectionRightToLeft` (0x0001).
const STRING_FORMAT_RTL: i32 = 0x0000_0001;

/// Is the first strong character of `text` a right-to-left letter? That is what
/// decides the paragraph's base direction, as it is in the target application.
/// Digits (including Persian/Arabic-Indic digits) and punctuation are skipped.
pub(super) fn is_rtl(text: &str) -> bool {
    for c in text.chars() {
        if !c.is_alphabetic() {
            continue;
        }
        let u = c as u32;
        // Hebrew, Arabic, Syriac, Thaana, NKo, and Arabic/Hebrew presentation forms.
        if (0x0590..=0x08FF).contains(&u)
            || (0xFB1D..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFC).contains(&u)
        {
            return true;
        }
        // Any other letter makes the paragraph left-to-right: Latin, Greek,
        // Cyrillic and CJK alike.
        return false;
    }
    false
}

/// Use the same physical monitor and effective DPI for both nonactivating
/// windows. A foreground window can be DPI-unaware, so query its monitor.
pub(super) fn recording_monitor() -> (RECT, i32) {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return (RECT { left: 0, top: 0, right: 1280, bottom: 800 }, 96);
        }
        let (mut x, mut y) = (0, 0);
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) == 0 && x > 0 {
            x as i32
        } else {
            96
        };
        (info.rcWork, dpi)
    }
}

/// Start GDI+ once. `false` means it is not available, and every window falls
/// back to plain GDI rather than showing nothing.
fn started() -> bool {
    static START: OnceLock<bool> = OnceLock::new();
    *START.get_or_init(|| {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        let mut output: GdiplusStartupOutput = unsafe { std::mem::zeroed() };
        // SAFETY: the three pointers are to live locals for the length of the call.
        unsafe { GdiplusStartup(&mut token, &input, &mut output) == 0 }
    })
}

/// `0x00BBGGRR` as the cards use it, to GDI+'s `0xAARRGGBB`.
pub fn argb(color: u32) -> u32 {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

/// The same colour at a fraction of its opacity.
pub fn fade(color: u32, alpha: u32) -> u32 {
    (argb(color) & 0x00FF_FFFF) | (alpha.min(255) << 24)
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    bitmap: *mut GpBitmap,
    g: *mut GpGraphics,
}

impl Canvas {
    /// A bitmap of `width` × `height` that is transparent until something is
    /// drawn on it.
    pub fn new(width: i32, height: i32) -> Option<Canvas> {
        if width <= 0 || height <= 0 || !started() {
            return None;
        }
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: rows top-down, the order both APIs read.
            biHeight: -height,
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
        // SAFETY: `info` is a full header for the format described above, and
        // `bits` receives the address of the pixel data.
        let dib = unsafe { CreateDIBSection(std::ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
        if dib.is_null() || bits.is_null() {
            return None;
        }
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if dc.is_null() {
            unsafe { DeleteObject(dib) };
            return None;
        }
        let old = unsafe { SelectObject(dc, dib) };
        let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
        let status = unsafe {
            GdipCreateBitmapFromScan0(width, height, width * 4, PREMULTIPLIED, bits as *const u8, &mut bitmap)
        };
        if status != 0 || bitmap.is_null() {
            unsafe {
                SelectObject(dc, old);
                DeleteDC(dc);
                DeleteObject(dib);
            }
            return None;
        }
        let mut g: *mut GpGraphics = std::ptr::null_mut();
        let status = unsafe { GdipGetImageGraphicsContext(bitmap as *mut GpImage, &mut g) };
        if status != 0 || g.is_null() {
            unsafe {
                GdipDisposeImage(bitmap as *mut GpImage);
                SelectObject(dc, old);
                DeleteDC(dc);
                DeleteObject(dib);
            }
            return None;
        }
        unsafe {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            // Snap stems to device pixels. Grayscale antialiasing works on the
            // premultiplied surface without the colour fringes of ClearType.
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
        }
        Some(Canvas { width, height, dc, dib, old, bits: bits as *mut u8, bitmap, g })
    }

    /// Back to fully transparent.
    pub fn clear(&self) {
        unsafe { std::ptr::write_bytes(self.bits, 0, (self.width * self.height * 4) as usize) }
    }

    pub(super) fn into_bgra(self) -> Vec<u8> {
        let length = self.width as usize * self.height as usize * 4;
        unsafe { std::slice::from_raw_parts(self.bits, length) }.to_vec()
    }

    /// A rounded rectangle, filled and optionally outlined. `radius` is clamped to
    /// half the shorter side, so a radius larger than the box makes a pill instead
    /// of a broken path.
    pub fn round(&self, rc: &RECT, radius: f32, fill: Option<u32>, border: Option<(u32, f32)>) {
        self.round_argb(
            rc,
            radius,
            fill.map(argb),
            border.map(|(color, width)| (argb(color), width)),
        );
    }

    fn round_argb(&self, rc: &RECT, radius: f32, fill: Option<u32>, border: Option<(u32, f32)>) {
        let path = self.path_round(rc, radius);
        let Some(path) = path else {
            return;
        };
        if let Some(color) = fill {
            let mut brush: *mut GpSolidFill = std::ptr::null_mut();
            if unsafe { GdipCreateSolidFill(color, &mut brush) } == 0 {
                unsafe { GdipFillPath(self.g, brush as *mut GpBrush, path) };
                unsafe { GdipDeleteBrush(brush as *mut GpBrush) };
            }
        }
        if let Some((color, width)) = border {
            let mut pen = std::ptr::null_mut();
            if unsafe { GdipCreatePen1(color, width, UnitPixel, &mut pen) } == 0 {
                unsafe { GdipDrawPath(self.g, pen, path) };
                unsafe { GdipDeletePen(pen) };
            }
        }
        unsafe { GdipDeletePath(path) };
    }

    /// A rounded rectangle with explicit ARGB fill/border (supports translucent tints
    /// such as semantic badge backgrounds or crisp top specular highlights).
    pub fn round_tinted(&self, rc: &RECT, radius: f32, fill_argb: Option<u32>, border_argb: Option<(u32, f32)>) {
        self.round_argb(rc, radius, fill_argb, border_argb);
    }

    /// A filled circle, for status dots and switch knobs.
    pub fn circle(&self, cx: i32, cy: i32, radius: i32, color: u32) {
        let rc = RECT { left: cx - radius, top: cy - radius, right: cx + radius, bottom: cy + radius };
        self.round(&rc, radius as f32, Some(color), None);
    }

    /// A soft shadow under a rounded rectangle: the same shape drawn eight times,
    /// each copy a little larger and each of them almost transparent, so the
    /// copies add up to a dark edge that fades out. Cheaper than a blur, and at the
    /// size a card casts a shadow, the two cannot be told apart.
    pub fn shadow(&self, rc: &RECT, radius: f32, spread: i32, alpha: u32) {
        if alpha == 0 || spread <= 0 {
            return;
        }
        let layers = 8;
        let per_layer = (alpha / layers as u32).max(1);
        for i in 0..layers {
            // Largest first, so the layers stack towards the card.
            let grow = spread * (layers - i) / layers;
            let shade = fade(BLACK, per_layer);
            let outer = RECT {
                left: rc.left - grow,
                top: rc.top - grow + spread / 3,
                right: rc.right + grow,
                bottom: rc.bottom + grow + spread / 3,
            };
            self.round_argb(&outer, radius + grow as f32, Some(shade), None);
        }
    }

    fn path_round(&self, rc: &RECT, radius: f32) -> Option<*mut GpPath> {
        let width = (rc.right - rc.left) as f32;
        let height = (rc.bottom - rc.top) as f32;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let r = radius.max(0.0).min(width / 2.0).min(height / 2.0);
        let (l, t) = (rc.left as f32, rc.top as f32);
        let (right, bottom) = (rc.right as f32, rc.bottom as f32);
        let mut path: *mut GpPath = std::ptr::null_mut();
        if unsafe { GdipCreatePath(FillModeAlternate, &mut path) } != 0 {
            return None;
        }
        unsafe {
            // Zero-size arcs are invalid in GDI+. Use a true rectangle for
            // separators, progress bars and other square-cornered fills.
            if r == 0.0 {
                GdipAddPathRectangle(path, l, t, width, height);
                return Some(path);
            }
            // Four quarter arcs, clockwise from the top-left corner.
            GdipAddPathArc(path, l, t, r * 2.0, r * 2.0, 180.0, 90.0);
            GdipAddPathArc(path, right - r * 2.0, t, r * 2.0, r * 2.0, 270.0, 90.0);
            GdipAddPathArc(path, right - r * 2.0, bottom - r * 2.0, r * 2.0, r * 2.0, 0.0, 90.0);
            GdipAddPathArc(path, l, bottom - r * 2.0, r * 2.0, r * 2.0, 90.0, 90.0);
            GdipClosePathFigure(path);
        }
        Some(path)
    }

    /// One run of text, vertically centred in `rc`. A missing font draws nothing,
    /// so a caller never needs to check for one.
    pub fn text(&self, body: &str, rc: &RECT, font: Option<&Font>, color: u32, align: Align) {
        self.text_with_flags(body, rc, font, color, align, false, true, false);
    }

    /// Automatic bidirectional text: detects Persian/Arabic RTL via first strong
    /// character and switches GDI+ reading order to RTL (right-aligned) when needed.
    /// When the text contains Persian/Arabic characters and `persian_font` is given,
    /// renders using the bundled Vazirmatn typeface.
    pub fn text_bidi(
        &self,
        body: &str,
        rc: &RECT,
        font: Option<&Font>,
        persian_font: Option<&Font>,
        color: u32,
    ) {
        let rtl = is_rtl(body);
        let chosen = if crate::polish::has_persian(body) {
            persian_font.or(font)
        } else {
            font
        };
        self.text_with_flags(body, rc, chosen, color, Align::Left, rtl, true, false);
    }

    /// Multi-line wrapped bidirectional text (top-aligned) for History Detail cards,
    /// formatting comparisons, and wrapped notes.
    pub fn text_wrap_bidi(
        &self,
        body: &str,
        rc: &RECT,
        font: Option<&Font>,
        persian_font: Option<&Font>,
        color: u32,
    ) {
        let rtl = is_rtl(body);
        let chosen = if crate::polish::has_persian(body) {
            persian_font.or(font)
        } else {
            font
        };
        self.text_with_flags(body, rc, chosen, color, Align::Left, rtl, false, true);
    }

    /// Multi-line wrapped LTR text (top-aligned).
    pub fn text_wrap(&self, body: &str, rc: &RECT, font: Option<&Font>, color: u32, align: Align) {
        self.text_with_flags(body, rc, font, color, align, false, false, true);
    }

    fn text_with_flags(
        &self,
        body: &str,
        rc: &RECT,
        font: Option<&Font>,
        color: u32,
        align: Align,
        rtl: bool,
        single_line: bool,
        top_align: bool,
    ) {
        let Some(font) = font else {
            return;
        };
        let utf16: Vec<u16> = body.encode_utf16().collect();
        if utf16.is_empty() || rc.right <= rc.left {
            return;
        }
        let mut format: *mut GpStringFormat = std::ptr::null_mut();
        if unsafe { GdipCreateStringFormat(0, 0, &mut format) } != 0 {
            return;
        }
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if unsafe { GdipCreateSolidFill(argb(color), &mut brush) } != 0 {
            unsafe { GdipDeleteStringFormat(format) };
            return;
        }
        let mut flags = 0i32;
        if single_line {
            flags |= StringFormatFlagsNoWrap;
        }
        if rtl {
            flags |= STRING_FORMAT_RTL;
        }
        unsafe {
            GdipSetStringFormatFlags(format, flags);
            GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
            GdipSetStringFormatLineAlign(
                format,
                if top_align { StringAlignmentNear } else { StringAlignmentCenter },
            );
            GdipSetStringFormatAlign(
                format,
                match align {
                    Align::Left => StringAlignmentNear,
                    Align::Center => StringAlignmentCenter,
                    Align::Right => StringAlignmentFar,
                },
            );
        }
        let area = RectF {
            X: rc.left as f32,
            Y: rc.top as f32,
            Width: (rc.right - rc.left) as f32,
            Height: (rc.bottom - rc.top) as f32,
        };
        unsafe {
            GdipDrawString(
                self.g,
                utf16.as_ptr(),
                utf16.len() as i32,
                font.raw,
                &area,
                format,
                brush as *mut GpBrush,
            );
            GdipDeleteBrush(brush as *mut GpBrush);
            GdipDeleteStringFormat(format);
        }
    }

    /// A picture in `rc`, scaled to it.
    pub fn image(&self, image: &Picture, rc: &RECT) {
        unsafe {
            GdipDrawImageRectI(
                self.g,
                image.raw as *mut GpImage,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
            )
        };
    }

    /// Draw only what falls inside `rc` until `unclip`. The state it returns is
    /// what `unclip` restores, so nested clips work without bookkeeping here.
    pub fn clip(&self, rc: &RECT) -> u32 {
        let mut state = 0u32;
        unsafe {
            GdipSaveGraphics(self.g, &mut state);
            GdipSetClipRectI(self.g, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, CombineModeIntersect);
        }
        state
    }

    pub fn unclip(&self, state: u32) {
        unsafe { GdipRestoreGraphics(self.g, state) };
    }

    /// Hand the whole picture to Windows. The position is left alone: passing the
    /// window's current place would pin it while it is being dragged.
    pub(crate) fn present(&self, hwnd: HWND) -> bool {
        self.present_alpha(hwnd, 255)
    }

    pub(super) fn present_alpha(&self, hwnd: HWND, opacity: u8) -> bool {
        let size = SIZE { cx: self.width, cy: self.height };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: every pointer is to a local that outlives the call, and the
        // bitmap in `self.dc` is this surface's own 32-bit premultiplied one.
        let ok = unsafe {
            UpdateLayeredWindow(
                hwnd,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
                self.dc,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if ok == 0 {
            // A layered window with no picture is an invisible window, so a failure
            // here is written down where it can be found.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            let path = std::env::temp_dir().join("walkie-present.log");
            let _ = std::fs::write(&path, format!("UpdateLayeredWindow failed: {code}\n"));
        }
        ok != 0
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.bitmap as *mut GpImage);
            SelectObject(self.dc, self.old);
            DeleteDC(self.dc);
            DeleteObject(self.dib);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The typefaces the window uses.
///
/// Always prefer classic static TrueType `"Segoe UI"` over Windows 11's
/// `"Segoe UI Variable"`: legacy GDI+ (`gdiplus.dll`) does not support OpenType
/// variable-font axes (`gvar`), so loading `"Segoe UI Variable"` renders regular
/// text at a broken ultra-thin weight with corrupted hinting and weak Persian
/// glyph fallback. Classic `"Segoe UI"` has proper Regular/Bold outlines and
/// crisp Persian/Arabic shaping on Windows 10 and 11.
pub struct Families {
    display: *mut GpFontFamily,
    text: *mut GpFontFamily,
    semibold: Option<*mut GpFontFamily>,
    persian: Option<*mut GpFontFamily>,
    private_fonts: *mut GpFontCollection,
}

impl Families {
    pub fn new() -> Option<Families> {
        if !started() {
            return None;
        }
        let display = first_family(&["Segoe UI", "Tahoma"])?;
        let text = first_family(&["Segoe UI", "Tahoma"])?;
        let (private_fonts, persian) = load_vazirmatn_family();
        let semibold = first_family(&["Segoe UI Semibold"]);
        Some(Families { display, text, semibold, persian, private_fonts })
    }

    /// A font at `px` pixels of em size, in the display or the text face.
    pub fn font(&self, px: f32, bold: bool, display: bool) -> Option<Font> {
        let (family, style) = match (display, bold, self.semibold) {
            (false, true, Some(face)) => (face, 0),
            _ => (if display { self.display } else { self.text }, if bold { FONT_BOLD } else { 0 }),
        };
        let mut raw: *mut GpFont = std::ptr::null_mut();
        if unsafe { GdipCreateFont(family, px.max(1.0), style, UnitPixel, &mut raw) } != 0 {
            return None;
        }
        Some(Font { raw })
    }

    /// Bundled Vazirmatn typeface at `px` pixels for Persian & mixed Persian-English
    /// dictation text; falls back gracefully to `Segoe UI` if loading ever fails.
    pub fn persian_font(&self, px: f32, bold: bool) -> Option<Font> {
        let Some(family) = self.persian else {
            return self.font(px, bold, false);
        };
        let style = if bold { FONT_BOLD } else { 0 };
        let mut raw: *mut GpFont = std::ptr::null_mut();
        if unsafe { GdipCreateFont(family, px.max(1.0), style, UnitPixel, &mut raw) } != 0 {
            return self.font(px, bold, false);
        }
        Some(Font { raw })
    }
}

impl Drop for Families {
    fn drop(&mut self) {
        unsafe {
            if let Some(p) = self.persian {
                GdipDeleteFontFamily(p);
            }
            if !self.private_fonts.is_null() {
                GdipDeletePrivateFontCollection(&mut self.private_fonts);
            }
            GdipDeleteFontFamily(self.display);
            GdipDeleteFontFamily(self.text);
            if let Some(face) = self.semibold {
                GdipDeleteFontFamily(face);
            }
        }
    }
}

fn load_vazirmatn_family() -> (*mut GpFontCollection, Option<*mut GpFontFamily>) {
    let mut collection: *mut GpFontCollection = std::ptr::null_mut();
    if unsafe { GdipNewPrivateFontCollection(&mut collection) } != 0 || collection.is_null() {
        return (std::ptr::null_mut(), None);
    }
    let bytes = crate::platform::VAZIRMATN_TTF;
    let status = unsafe {
        GdipPrivateAddMemoryFont(
            collection,
            bytes.as_ptr() as *const core::ffi::c_void,
            bytes.len() as i32,
        )
    };
    if status != 0 {
        unsafe { GdipDeletePrivateFontCollection(&mut collection) };
        return (std::ptr::null_mut(), None);
    }
    let wide: Vec<u16> = "Vazirmatn".encode_utf16().chain(std::iter::once(0)).collect();
    let mut family: *mut GpFontFamily = std::ptr::null_mut();
    if unsafe { GdipCreateFontFamilyFromName(wide.as_ptr(), collection, &mut family) } == 0
        && !family.is_null()
    {
        (collection, Some(family))
    } else {
        unsafe { GdipDeletePrivateFontCollection(&mut collection) };
        (std::ptr::null_mut(), None)
    }
}

fn first_family(names: &[&str]) -> Option<*mut GpFontFamily> {
    for name in names {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut family: *mut GpFontFamily = std::ptr::null_mut();
        if unsafe { GdipCreateFontFamilyFromName(wide.as_ptr(), std::ptr::null_mut(), &mut family) } == 0
            && !family.is_null()
        {
            return Some(family);
        }
    }
    None
}

pub struct Font {
    raw: *mut GpFont,
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.raw) };
    }
}

/// A decoded picture, ready to draw. The bytes come from `png`.
///
/// `GdipCreateBitmapFromScan0` retains a raw pointer into `_pixels` without
/// copying it, so `_pixels` is boxed (fixed heap address across moves) and
/// dropped *after* `Drop::drop` calls `GdipDisposeImage`.
pub struct Picture {
    raw: *mut GpBitmap,
    _pixels: Box<[u8]>,
}

impl Picture {
    /// `bgra` is premultiplied, `size` × `size`, top-down: the form both the
    /// layered window and GDI+ read without a conversion.
    pub fn from_bgra(bgra: Vec<u8>, size: i32) -> Option<Picture> {
        if !started() || size <= 0 {
            return None;
        }
        let stride = size.checked_mul(4)?;
        let needed = (size as usize).checked_mul(stride as usize)?;
        if bgra.len() < needed {
            return None;
        }
        let pixels = bgra.into_boxed_slice();
        let mut raw: *mut GpBitmap = std::ptr::null_mut();
        // SAFETY: `pixels` is heap-allocated, at least `needed` bytes long, and
        // stays alive at a stable address until after `GdipDisposeImage` runs.
        let status = unsafe {
            GdipCreateBitmapFromScan0(size, size, stride, PREMULTIPLIED, pixels.as_ptr(), &mut raw)
        };
        if status != 0 || raw.is_null() {
            return None;
        }
        Some(Picture { raw, _pixels: pixels })
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.raw as *mut GpImage) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GDI+ has to be there and has to paint: a canvas that draws nothing would
    /// leave every window invisible, which is exactly what a layered window looks
    /// like when its picture is empty.
    #[test]
    #[ignore = "needs a desktop GDI+ session; run with --ignored"]
    fn a_canvas_draws_visible_pixels_and_text() {
        let canvas = Canvas::new(120, 64).expect("a canvas is created");
        canvas.clear();
        let all = unsafe { std::slice::from_raw_parts(canvas.bits, 120 * 64 * 4) };
        assert!(all.iter().all(|b| *b == 0), "a new canvas must be transparent");

        canvas.round(
            &RECT { left: 4, top: 4, right: 116, bottom: 60 },
            12.0,
            Some(0x00FF_7A2F),
            Some((0x00FF_FFFF, 1.0)),
        );
        let painted = all.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(painted > 1000, "a rounded panel left {painted} pixels");

        let families = Families::new().expect("a typeface");
        let font = families.font(14.0, true, false).expect("a font");
        canvas.text(
            "Hello",
            &RECT { left: 8, top: 8, right: 112, bottom: 56 },
            Some(&font),
            0x00FF_FFFF,
            Align::Left,
        );
        // The entire text area is opaque already. Inspect the colour of the
        // glyphs inside the panel, excluding its white border.
        let white = |rgba: &[u8]| rgba.iter().all(|&channel| channel > 220);
        assert!(all.chunks_exact(4).enumerate().any(|(i, pixel)| {
            (12..108).contains(&(i % 120)) && (15..49).contains(&(i / 120)) && white(pixel)
        }), "text did not paint any glyphs");

        canvas.clear();
        canvas.round(&RECT { left: 4, top: 8, right: 116, bottom: 9 }, 0.0, Some(0xffffff), None);
        assert!(all.chunks_exact(4).filter(|p| p[3] > 0).count() >= 100,
                "a zero-radius separator disappeared");
    }

    #[test]
    fn picture_rejects_invalid_size_or_short_buffer() {
        assert!(Picture::from_bgra(Vec::new(), 0).is_none());
        assert!(Picture::from_bgra(vec![0; 16], -1).is_none());
        assert!(Picture::from_bgra(vec![0; 4], 4).is_none());
        assert!(Picture::from_bgra(Vec::new(), i32::MAX).is_none());
    }

    #[test]
    #[ignore = "needs a desktop GDI+ session; run with --ignored"]
    fn shadow_is_translucent_not_opaque_black() {
        let canvas = Canvas::new(100, 80).expect("canvas");
        canvas.clear();
        canvas.shadow(&RECT { left: 20, top: 20, right: 80, bottom: 60 }, 10.0, 12, 120);
        let all = unsafe { std::slice::from_raw_parts(canvas.bits, 100 * 80 * 4) };
        let halo_alpha = all[(14 * 100 + 50) * 4 + 3];
        assert!(halo_alpha > 0 && halo_alpha < 200, "expected translucent halo, got alpha {halo_alpha}");
        assert_eq!(all[3], 0, "corner outside shadow must stay transparent");
    }

    #[test]
    #[ignore = "needs a desktop GDI+ session; run with --ignored"]
    fn a_picture_keeps_its_pixels_alive_across_moves() {
        let mut buf = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            buf.extend_from_slice(&[0x2F, 0x7A, 0xFF, 0xFF]);
        }
        let pic = Box::new(Picture::from_bgra(buf, 16).expect("picture"));
        // Churn heap allocations of the same size to expose any use-after-free.
        for _ in 0..8 {
            let scratch = vec![0u8; 16 * 16 * 4];
            std::hint::black_box(&scratch);
        }
        let canvas = Canvas::new(16, 16).expect("canvas");
        canvas.clear();
        canvas.image(&pic, &RECT { left: 0, top: 0, right: 16, bottom: 16 });
        let all = unsafe { std::slice::from_raw_parts(canvas.bits, 16 * 16 * 4) };
        assert_eq!(&all[..4], &[0x2F, 0x7A, 0xFF, 0xFF]);
    }
}
