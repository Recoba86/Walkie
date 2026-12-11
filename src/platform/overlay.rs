// SPDX-License-Identifier: GPL-3.0-or-later
//
// The live preview card: while the chord is held, the words the engine has heard
// so far are drawn in a small always-on-top card near the bottom of the screen.
//
// Why a card and not typing into the application as you speak: a `Partial`
// legitimately rewrites the open sentence, so typing it would mean backspacing
// inside the user's document to keep up. The preview is therefore a window of its
// own, created with `WS_EX_NOACTIVATE` so it never takes focus from the window the
// text will be typed into; the committed text still goes in only on release.
//
// Layout is Uniscribe (usp10). `ScriptItemize` splits the paragraph into bidi runs
// and records each one's embedding level, `ScriptLayout` turns those levels into
// visual order, and `ScriptStringAnalyse`/`ScriptStringOut` shape each run (so
// Persian letters join) and draw it. That is why a Persian sentence reads
// right-to-left here as it will in the target application, and why a mixed line
// puts its Persian run on the correct side. A paragraph whose first strong
// character is Persian is also aligned to the right, as the target will show it.
//
// Long text wraps onto up to four lines and the card grows to fit, so no word is
// cut off at the right edge; only past those lines does the card drop its oldest
// words, keeping the end — the words just spoken — on screen.
//
// The card goes as soon as the chord is released: by then the same words are in
// the application, and a card that lingered would sit over the line it was typed
// into.
//
// The window owns a thread with a message pump, like the tray: the thread that
// decodes an utterance must not also be the thread that answers painting.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Globalization::{
    SCRIPT_ITEM, SCRIPT_STATE, SSA_FALLBACK, SSA_GLYPHS, SSA_LINK, SSA_RTL, ScriptItemize,
    ScriptLayout, ScriptStringAnalyse, ScriptStringFree, ScriptStringOut, ScriptString_pSize,
};
use windows_sys::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW,
    CreateRoundRectRgn, CreateSolidBrush, DEFAULT_CHARSET, DeleteObject, DrawTextW, EndPaint,
    FW_NORMAL, FillRect, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, GetDC, GetDeviceCaps,
    GetTextExtentPoint32W, HBRUSH, HDC, HFONT, InvalidateRect, LOGPIXELSY, OUT_TT_PRECIS,
    PAINTSTRUCT, ReleaseDC, RemoveFontMemResourceEx, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    HWND_TOPMOST, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WM_DESTROY, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const CLASS_NAME: &str = "Walkie.Preview";

/// Our messages on the card's window.
const WM_OVERLAY_QUIT: u32 = 0x8000 + 4;
const WM_OVERLAY_SHOW: u32 = 0x8000 + 5;
const WM_OVERLAY_HIDE: u32 = 0x8000 + 6;

/// The card's dimensions in device-independent pixels (scaled by screen DPI).
const WIDTH: i32 = 900;
const LINE_H: i32 = 34;
const PAD_X: i32 = 24;
const PAD_TOP: i32 = 14;
const PAD_BOTTOM: i32 = 14;
/// Lines the card grows to before it starts dropping the oldest words.
const MAX_LINES: usize = 4;
/// Clear of the taskbar and the indicator pill below it.
const BOTTOM_GAP: i32 = 112;

const BG: u32 = 0x0023_2020; // COLORREF 0x00BBGGRR: warm near-black
const FG: u32 = 0x00F5_F2EE;

static TEXT: OnceLock<Mutex<String>> = OnceLock::new();
/// Whether the card is currently on screen, so an update in the middle of a hold
/// does not call `ShowWindow` again 30 times a second.
static VISIBLE: AtomicBool = AtomicBool::new(false);
static FONT: AtomicIsize = AtomicIsize::new(0);
static PERSIAN_FONT: AtomicIsize = AtomicIsize::new(0);
static MEM_FONT: AtomicIsize = AtomicIsize::new(0);
static BRUSH: AtomicIsize = AtomicIsize::new(0);
static DPI: AtomicI32 = AtomicI32::new(96);

fn font_for_text(text: &str) -> HFONT {
    if crate::polish::has_persian(text) {
        let p = PERSIAN_FONT.load(Ordering::Relaxed) as HFONT;
        if !p.is_null() {
            return p;
        }
    }
    FONT.load(Ordering::Relaxed) as HFONT
}

fn px(value: i32, dpi: i32) -> i32 {
    ((value as f64) * (dpi as f64) / 96.0).round() as i32
}

pub struct Overlay {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl Overlay {
    /// Lay out `text` and show it, growing the card to fit. All Win32 window and
    /// font work executes on the owning preview thread via `WM_OVERLAY_SHOW`.
    pub fn show(&self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if let Some(state) = TEXT.get()
            && let Ok(mut stored) = state.lock()
        {
            *stored = text.to_owned();
        }
        unsafe { PostMessageW(self.hwnd, WM_OVERLAY_SHOW, 0, 0) };
    }

    /// Take the card down. Called when the chord is released, before the text is
    /// typed: a card over the caret's line would hide the very text being checked.
    pub fn hide(&self) {
        if let Some(state) = TEXT.get()
            && let Ok(mut stored) = state.lock()
        {
            stored.clear();
        }
        unsafe { PostMessageW(self.hwnd, WM_OVERLAY_HIDE, 0, 0) };
    }

    pub fn quit(mut self) {
        unsafe { PostMessageW(self.hwnd, WM_OVERLAY_QUIT, 0, 0) };
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Text: direction, measuring, shaping
// ---------------------------------------------------------------------------

/// Is the first strong character of `text` a right-to-left letter? That is what
/// decides the paragraph's base direction, as it is in the target application.
/// Digits (including Persian/Arabic-Indic digits) and punctuation are skipped.
fn is_rtl(text: &str) -> bool {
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

/// `text` split into units that may not be broken across lines: a word, or one
/// space.
fn units(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
                word = String::new();
            }
            // One space per run of whitespace, so the layout treats the whole run
            // as one unit and does not put a space on its own line.
            if out.last().map_or(true, |last| last != " ") {
                out.push(String::from(" "));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn measure_text(hdc: HDC, text: &str) -> i32 {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    if utf16.is_empty() {
        return 0;
    }
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe { GetTextExtentPoint32W(hdc, utf16.as_ptr(), utf16.len() as i32, &mut size) };
    size.cx
}

/// One shaped run of a line: Uniscribe's string and where its left edge sits,
/// measured from the line's starting edge.
struct Piece {
    ssa: *mut core::ffi::c_void,
    x: i32,
}

struct Line {
    pieces: Vec<Piece>,
    /// Width of the shaped line, or `-1` when Uniscribe refused to shape it.
    width: i32,
    /// The line's own text: what the GDI fallback draws, and what the tests read.
    text: String,
}

impl Drop for Line {
    fn drop(&mut self) {
        for p in &mut self.pieces {
            if !p.ssa.is_null() {
                let mut ssa = p.ssa;
                unsafe { ScriptStringFree(&mut ssa) };
            }
        }
    }
}

/// Shape and bidi-order one line using paragraph base direction `rtl`.
fn shape(hdc: HDC, text: &str, rtl: bool) -> Line {
    // Uniscribe refused this line: `-1` tells the painter to use GDI instead.
    let refused = || Line { pieces: Vec::new(), width: -1, text: text.to_owned() };
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let cch = utf16.len() as i32;
    if cch == 0 {
        return Line { pieces: Vec::new(), width: 0, text: String::new() };
    }

    let mut base_state: SCRIPT_STATE = unsafe { std::mem::zeroed() };
    if rtl {
        // uBidiLevel is the low 5 bits of SCRIPT_STATE._bitfield (1 = RTL paragraph base).
        base_state._bitfield = 1;
    }

    // Microsoft docs require `pItems` to hold at least `cMaxItems + 1` elements
    // so Uniscribe can write the terminal sentinel item with `iCharPos == cch`.
    let max_items = (cch + 1).max(2);
    let mut items: Vec<SCRIPT_ITEM> = Vec::with_capacity((max_items + 1) as usize);
    let mut count = 0i32;
    let hr = unsafe {
        ScriptItemize(
            utf16.as_ptr(),
            cch,
            max_items,
            std::ptr::null(),
            &base_state,
            items.as_mut_ptr(),
            &mut count,
        )
    };
    if hr < 0 || count <= 0 || (count as usize) > max_items as usize {
        return refused();
    }
    unsafe { items.set_len(count as usize) };

    // Read `uBidiLevel` from `SCRIPT_ANALYSIS.s` (SCRIPT_STATE), not `eScript`.
    let levels: Vec<u8> = items.iter().map(|it| (it.a.s._bitfield & 0x1F) as u8).collect();
    let mut visual: Vec<i32> = vec![0; levels.len()];
    let mut _logical: Vec<i32> = vec![0; levels.len()];
    let hr = unsafe { ScriptLayout(levels.len() as i32, levels.as_ptr(), visual.as_mut_ptr(), _logical.as_mut_ptr()) };
    if hr < 0 {
        return refused();
    }

    let mut line = Line { pieces: Vec::new(), width: 0, text: text.to_owned() };
    let mut x = 0;
    for &v in &visual {
        let idx = v as usize;
        if idx >= items.len() {
            return refused();
        }
        let start: usize = items[idx].iCharPos as usize;
        let end: usize = if (idx + 1) < items.len() {
            items[idx + 1].iCharPos as usize
        } else {
            utf16.len()
        };
        if start > end || end > utf16.len() {
            return refused();
        }
        let run = &utf16[start..end];
        if run.is_empty() {
            continue;
        }
        let run_rtl = (levels[idx] & 1) == 1;
        let mut run_state: SCRIPT_STATE = unsafe { std::mem::zeroed() };
        run_state._bitfield = levels[idx] as u16;
        let flags = SSA_GLYPHS | SSA_LINK | SSA_FALLBACK | if run_rtl { SSA_RTL } else { 0 };
        let mut ssa: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe {
            ScriptStringAnalyse(
                hdc,
                run.as_ptr() as *const core::ffi::c_void,
                run.len() as i32,
                run.len() as i32 * 3 / 2 + 16,
                -1,
                flags,
                0,
                std::ptr::null(),
                &run_state,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                &mut ssa,
            )
        };
        if hr < 0 || ssa.is_null() {
            // One refused run falls the whole line back to GDI. Dropping `line`
            // here frees the runs already shaped.
            return refused();
        }
        let mut width = 0;
        let size = unsafe { ScriptString_pSize(ssa) };
        if !size.is_null() {
            width = unsafe { (*size).cx };
        }
        line.pieces.push(Piece { ssa, x });
        x += width;
    }
    line.width = x;
    line
}

/// Break `text` into lines no wider than `width`, then shape each one.
///
/// The newest words are what matters, so when it does not fit in `max_lines` the
/// head is dropped, and a `…` marks the cut. Both the height and the paint go
/// through here, so the card always matches its contents.
fn layout(hdc: HDC, text: &str, width: i32, max_lines: usize) -> Vec<Line> {
    let rtl = is_rtl(text);
    let all = units(text);
    // A line may not start with a space, so leading spaces are skipped.
    let mut start = 0usize;
    while start < all.len() && all[start] == " " {
        start += 1;
    }
    loop {
        if start >= all.len() {
            return Vec::new();
        }
        let mut rest = all[start..].to_vec();
        if start > 0 {
            // The mark rides on the first word, so it cannot be orphaned on a line
            // of its own, and it is measured with that word.
            rest[0].insert(0, '…');
        }

        let mut lines: Vec<Line> = Vec::with_capacity(max_lines);
        let mut i = 0;
        while i < rest.len() && lines.len() < max_lines {
            let mut line = String::new();
            let mut j = i;
            while j < rest.len() {
                let candidate_width = measure_text(hdc, &format!("{line}{}", rest[j]));
                // A single over-wide word is taken anyway: breaking inside a word
                // would be worse than letting it touch the edge.
                if candidate_width > width && !line.trim().is_empty() {
                    break;
                }
                line.push_str(&rest[j]);
                j += 1;
            }
            if line.trim().is_empty() {
                // Only spaces left on this line: skip them.
                i = j.max(i + 1);
                continue;
            }
            lines.push(shape(hdc, line.trim(), rtl));
            i = j;
        }

        if i >= rest.len() {
            return lines;
        }
        // Too much text for the card: drop exactly the units that did not fit. The
        // same tail is then one cardful shorter, so this converges at once.
        start += (rest.len() - i).max(1);
        while start < all.len() && all[start] == " " {
            start += 1;
        }
    }
}

/// The usable desktop, without the taskbar.
fn work_area() -> RECT {
    let mut work = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work) as *mut RECT as *mut core::ffi::c_void, 0)
    };
    if ok == 0 {
        return RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    }
    work
}

/// `WIDTH`, scaled by DPI, never wider than the screen allows for.
fn card_width(work: &RECT, dpi: i32) -> i32 {
    let avail = work.right - work.left;
    px(WIDTH, dpi).min(avail - px(80, dpi)).max(px(320, dpi))
}

fn measure(text: &str, dpi: i32) -> i32 {
    let pad_x = px(PAD_X, dpi);
    let pad_top = px(PAD_TOP, dpi);
    let pad_bottom = px(PAD_BOTTOM, dpi);
    let line_h = px(LINE_H, dpi);
    let width = card_width(&work_area(), dpi) - 2 * pad_x;
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return pad_top + line_h + pad_bottom;
    }
    let font = font_for_text(text);
    let old = if font.is_null() { std::ptr::null_mut() } else { unsafe { SelectObject(hdc, font) } };
    let lines = layout(hdc, text, width.max(1), MAX_LINES).len().max(1) as i32;
    if !font.is_null() {
        unsafe { SelectObject(hdc, old) };
    }
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    pad_top + lines * line_h + pad_bottom
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

pub fn spawn() -> Result<Overlay, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-preview"))
        .spawn(move || run(ready_tx))
        .map_err(|e| format!("could not start the preview thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(hwnd)) => Ok(Overlay { hwnd: hwnd as HWND, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the preview thread did not report back within 5 s")),
    }
}

fn screen_dpi() -> i32 {
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDeviceCaps(hdc, LOGPIXELSY as i32) };
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
}

/// 17 DIP at the screen's DPI, so the card matches the text it holds.
fn font_height(dpi: i32) -> i32 {
    -px(17, dpi)
}

fn run(ready: mpsc::Sender<Result<isize, String>>) {
    let _ = TEXT.set(Mutex::new(String::new()));
    let dpi = screen_dpi();
    DPI.store(dpi, Ordering::Relaxed);

    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: crate::platform::icon::app_icon(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = wide("Walkie preview");
        // WS_EX_NOACTIVATE is the load-bearing one: without it the card would take
        // focus on show and the text would be typed into nothing.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            px(WIDTH, dpi),
            px(PAD_TOP + LINE_H + PAD_BOTTOM, dpi),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(String::from("could not create the preview window")));
            return;
        }

        let mut num_fonts: u32 = 0;
        let mem_font = AddFontMemResourceEx(
            crate::platform::VAZIRMATN_TTF.as_ptr() as *const core::ffi::c_void,
            crate::platform::VAZIRMATN_TTF.len() as u32,
            std::ptr::null(),
            &mut num_fonts,
        );
        if !mem_font.is_null() {
            MEM_FONT.store(mem_font as isize, Ordering::Relaxed);
        }
        let face = wide("Segoe UI");
        let font = CreateFontW(
            font_height(dpi),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        if !font.is_null() {
            FONT.store(font as isize, Ordering::Relaxed);
        }
        let persian_face = wide("Vazirmatn");
        let persian_font = CreateFontW(
            font_height(dpi),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            0,
            persian_face.as_ptr(),
        );
        if !persian_font.is_null() {
            PERSIAN_FONT.store(persian_font as isize, Ordering::Relaxed);
        }
        let brush = CreateSolidBrush(BG);
        if !brush.is_null() {
            BRUSH.store(brush as isize, Ordering::Relaxed);
        }

        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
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

/// Bottom centre of the work area, so the card never sits over a menu bar or the
/// taskbar, sized to the text it holds.
unsafe fn place(hwnd: HWND, height: i32, dpi: i32) {
    let work = work_area();
    let avail = work.right - work.left;
    let width = card_width(&work, dpi);
    let x = work.left + (avail - width) / 2;
    let y = (work.bottom - height - px(BOTTOM_GAP, dpi)).max(work.top);
    unsafe {
        if !VISIBLE.load(Ordering::Relaxed) {
            // Put it back on top once per hold, not on every word.
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
        } else {
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, width, height, SWP_NOACTIVATE);
        }
        // A rounded card rather than a hard rectangle. A window region does not
        // scale with its window, so it is rebuilt whenever the card changes size.
        let radius = height.min(px(28, dpi));
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
        if !rgn.is_null() && SetWindowRgn(hwnd, rgn, 1) == 0 {
            DeleteObject(rgn);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe { paint(hwnd) };
            0
        }
        WM_OVERLAY_SHOW => {
            let text = match TEXT.get().and_then(|state| state.lock().ok().map(|s| s.clone())) {
                Some(t) if !t.is_empty() => t,
                _ => return 0,
            };
            let dpi = DPI.load(Ordering::Relaxed);
            let height = measure(&text, dpi);
            unsafe {
                place(hwnd, height, dpi);
                if !VISIBLE.swap(true, Ordering::Relaxed) {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_OVERLAY_HIDE => {
            if VISIBLE.swap(false, Ordering::Relaxed) {
                unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            0
        }
        WM_OVERLAY_QUIT => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            let font = FONT.swap(0, Ordering::Relaxed) as HFONT;
            if !font.is_null() {
                unsafe { DeleteObject(font) };
            }
            let pfont = PERSIAN_FONT.swap(0, Ordering::Relaxed) as HFONT;
            if !pfont.is_null() {
                unsafe { DeleteObject(pfont) };
            }
            let mem = MEM_FONT.swap(0, Ordering::Relaxed) as *mut core::ffi::c_void;
            if !mem.is_null() {
                unsafe { RemoveFontMemResourceEx(mem) };
            }
            let brush = BRUSH.swap(0, Ordering::Relaxed) as HBRUSH;
            if !brush.is_null() {
                unsafe { DeleteObject(brush) };
            }
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(hwnd, &mut rc) };

    let brush = BRUSH.load(Ordering::Relaxed) as HBRUSH;
    if !brush.is_null() {
        unsafe { FillRect(hdc, &rc, brush) };
    }

    let text = match TEXT.get().and_then(|state| state.lock().ok().map(|s| s.clone())) {
        Some(t) if !t.is_empty() => t,
        _ => {
            unsafe { EndPaint(hwnd, &ps) };
            return;
        }
    };

    let font = font_for_text(&text);
    let old = if font.is_null() { std::ptr::null_mut() } else { unsafe { SelectObject(hdc, font) } };
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, FG);
    }

    let dpi = DPI.load(Ordering::Relaxed);
    let pad_x = px(PAD_X, dpi);
    let pad_top = px(PAD_TOP, dpi);
    let line_h = px(LINE_H, dpi);
    let inner = ((rc.right - pad_x) - (rc.left + pad_x)).max(1);
    let lines = layout(hdc, &text, inner, MAX_LINES);
    // The paragraph's own direction decides its alignment, as in the target
    // application: Persian hangs off the right edge, English sits on the left.
    let rtl = is_rtl(&text);
    for (i, line) in lines.iter().enumerate() {
        let top = rc.top + pad_top + i as i32 * line_h;
        if line.width < 0 {
            // Uniscribe refused this line — draw it with GDI as a fallback. Its own
            // text, not the paragraph: the other lines are drawn already, and the
            // whole paragraph here would paint them all on top of each other.
            let utf16: Vec<u16> = line.text.encode_utf16().collect();
            if utf16.is_empty() {
                continue;
            }
            let mut area = RECT {
                left: rc.left + pad_x,
                top,
                right: rc.right - pad_x,
                bottom: top + line_h.min(rc.bottom - top),
            };
            unsafe {
                DrawTextW(
                    hdc,
                    utf16.as_ptr(),
                    utf16.len() as i32,
                    &mut area,
                    DT_SINGLELINE | DT_NOPREFIX | if rtl { DT_RIGHT } else { DT_LEFT },
                )
            };
            continue;
        }
        let left = if rtl {
            rc.right - pad_x - line.width
        } else {
            rc.left + pad_x
        };
        for p in &line.pieces {
            if p.ssa.is_null() {
                continue;
            }
            let mut area = RECT {
                left: rc.left + 2,
                top,
                right: rc.right - 2,
                bottom: top + line_h.min(rc.bottom - top),
            };
            unsafe { ScriptStringOut(p.ssa, left + p.x, top, 0, &mut area, 0, 0, 0) };
        }
    }
    if !font.is_null() {
        unsafe { SelectObject(hdc, old) };
    }
    unsafe { EndPaint(hwnd, &ps) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persian_paragraphs_read_right_to_left_and_latin_ones_do_not() {
        assert!(is_rtl("سلام دنیا"));
        assert!(!is_rtl("hello دنیا"));
        // Neutral characters and digits do not decide the direction.
        assert!(is_rtl("۱۲۳ سلام"));
        assert!(!is_rtl("۱۲۳ hello"));
        assert!(!is_rtl("، hello"));
        assert!(!is_rtl("récit"));
    }

    #[test]
    fn text_becomes_words_and_single_spaces() {
        assert_eq!(units("a  b"), vec!["a", " ", "b"]);
        assert_eq!(units("سلام دنیا"), vec!["سلام", " ", "دنیا"]);
    }

    /// Text taller than `MAX_LINES` used to lay out to no lines at all, so a long
    /// utterance showed an empty card. It must keep the end of the sentence and
    /// mark that the head was dropped.
    #[test]
    fn a_text_too_tall_for_the_card_keeps_its_newest_words() {
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC};
        let hdc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if hdc.is_null() {
            return; // no GDI in this session, so widths cannot be measured
        }
        let face = wide("Segoe UI");
        let font = unsafe {
            CreateFontW(
                -17,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        let old = if font.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { SelectObject(hdc, font) }
        };
        let text = (1..=200).map(|i| format!("w{i} ")).collect::<String>();
        let lines = layout(hdc, &text, 200, 2);
        if !font.is_null() {
            unsafe { SelectObject(hdc, old) };
            unsafe { DeleteObject(font) };
        }
        unsafe { DeleteDC(hdc) };

        assert_eq!(lines.len(), 2, "a long text must still fill the card");
        assert!(lines[0].text.starts_with('…'), "the cut must be marked: {:?}", lines[0].text);
        assert!(lines[1].text.contains("w200"), "the newest words must stay: {:?}", lines[1].text);
        assert!(lines.iter().all(|l| l.width > 0), "every line must be shaped");
    }
}
