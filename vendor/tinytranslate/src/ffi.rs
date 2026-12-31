//! C ABI (`include/tinytranslate.h`) matching `tinyasr`'s zero-dependency C API design.

use alloc::boxed::Box;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void, CStr};

use crate::{SharedCore, StreamSession, TranslateOptions, Translator, DEFAULT_BEAM, DEFAULT_LENGTH_PENALTY};

pub struct CCore(Arc<SharedCore>);

/// Reference-counted C handle wrapping `Translator` so active `CStream` sessions stay sound even if
/// `tinytranslate_free` is called before `tinytranslate_stream_free` (P0-9).
pub struct CTranslator(Arc<Translator>);

pub struct CStream {
    // Field order matters: `sess` MUST be dropped BEFORE `_owner`!
    sess: StreamSession<'static>,
    _owner: Arc<Translator>,
    out: Vec<u8>,
}

unsafe fn bytes<'a>(p: *const u8, n: usize) -> Option<&'a [u8]> {
    if p.is_null() || n > (isize::MAX as usize) {
        None
    } else {
        Some(core::slice::from_raw_parts(p, n))
    }
}

#[cfg(feature = "std")]
#[inline(always)]
fn guard_ffi<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

#[cfg(not(feature = "std"))]
#[inline(always)]
fn guard_ffi<T>(_fallback: T, f: impl FnOnce() -> T) -> T {
    f()
}

unsafe fn cstr_to_str<'a>(p: *const c_char) -> &'a str {
    if p.is_null() { "" } else { CStr::from_ptr(p).to_str().unwrap_or("") }
}

unsafe fn write_err(err: *mut c_char, err_len: usize, msg: &str) {
    if !err.is_null() && err_len > 0 {
        let n = msg.len().min(err_len - 1);
        core::ptr::copy_nonoverlapping(msg.as_ptr(), err as *mut u8, n);
        *err.add(n) = 0;
    }
}

#[no_mangle]
pub extern "C" fn tinytranslate_version() -> u32 {
    crate::version()
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_core_load(
    data: *const u8,
    len: usize,
    err: *mut c_char,
    err_len: usize,
) -> *mut CCore {
    guard_ffi(core::ptr::null_mut(), || {
        let r = (|| {
            let b = bytes(data, len).ok_or_else(|| "invalid shared core buffer".to_string())?;
            SharedCore::from_bytes(b).map(Arc::new)
        })();
        match r {
            Ok(c) => Box::into_raw(Box::new(CCore(c))),
            Err(e) => {
                write_err(err, err_len, &e);
                core::ptr::null_mut()
            }
        }
    })
}

#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
#[no_mangle]
pub unsafe extern "C" fn tinytranslate_core_load_file(
    path: *const c_char,
    err: *mut c_char,
    err_len: usize,
) -> *mut CCore {
    guard_ffi(core::ptr::null_mut(), || {
        if path.is_null() {
            write_err(err, err_len, "empty shared core path");
            return core::ptr::null_mut();
        }
        #[cfg(feature = "std")]
        let res = {
            let p = cstr_to_str(path);
            if p.is_empty() {
                Err("empty shared core path".to_string())
            } else {
                SharedCore::from_file(p).map(Arc::new)
            }
        };
        #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
        let res = {
            let cstr = CStr::from_ptr(path);
            if cstr.to_bytes().is_empty() {
                Err("empty shared core path".to_string())
            } else {
                SharedCore::from_cfile(cstr).map(Arc::new)
            }
        };
        match res {
            Ok(c) => Box::into_raw(Box::new(CCore(c))),
            Err(e) => {
                write_err(err, err_len, &e);
                core::ptr::null_mut()
            }
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_core_free(c: *mut CCore) {
    guard_ffi((), || {
        if !c.is_null() {
            drop(Box::from_raw(c));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_load(
    core: *const CCore,
    src_emb: *const u8,
    src_emb_len: usize,
    src_in: *const u8,
    src_in_len: usize,
    tgt_emb: *const u8,
    tgt_emb_len: usize,
    tgt_out: *const u8,
    tgt_out_len: usize,
    err: *mut c_char,
    err_len: usize,
) -> *mut CTranslator {
    guard_ffi(core::ptr::null_mut(), || {
        let r = (|| {
            let c = core.as_ref().ok_or_else(|| "null core".to_string())?.0.clone();
            let seb = bytes(src_emb, src_emb_len).ok_or_else(|| "invalid source lang buffer".to_string())?;
            let sib = bytes(src_in, src_in_len).ok_or_else(|| "invalid source in buffer".to_string())?;
            let teb = bytes(tgt_emb, tgt_emb_len).ok_or_else(|| "invalid target lang buffer".to_string())?;
            let tob = bytes(tgt_out, tgt_out_len).ok_or_else(|| "invalid target out buffer".to_string())?;
            Translator::from_shared_and_bytes(c, seb, sib, teb, tob)
        })();
        match r {
            Ok(tr) => Box::into_raw(Box::new(CTranslator(Arc::new(tr)))),
            Err(e) => {
                write_err(err, err_len, &e);
                core::ptr::null_mut()
            }
        }
    })
}

#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
#[no_mangle]
pub unsafe extern "C" fn tinytranslate_load_file(
    core: *const CCore,
    src_emb_path: *const c_char,
    src_in_path: *const c_char,
    tgt_emb_path: *const c_char,
    tgt_out_path: *const c_char,
    err: *mut c_char,
    err_len: usize,
) -> *mut CTranslator {
    guard_ffi(core::ptr::null_mut(), || {
        let r = (|| {
            let c = core.as_ref().ok_or_else(|| "null core".to_string())?.0.clone();
            if src_emb_path.is_null() || src_in_path.is_null() || tgt_emb_path.is_null() || tgt_out_path.is_null() {
                return Err("empty pack path".to_string());
            }
            #[cfg(feature = "std")]
            {
                let sep = cstr_to_str(src_emb_path);
                let sip = cstr_to_str(src_in_path);
                let tep = cstr_to_str(tgt_emb_path);
                let top = cstr_to_str(tgt_out_path);
                if sep.is_empty() || sip.is_empty() || tep.is_empty() || top.is_empty() {
                    return Err("empty pack path".to_string());
                }
                Translator::load_with_core(c, sep, sip, tep, top)
            }
            #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
            {
                let sep = CStr::from_ptr(src_emb_path);
                let sip = CStr::from_ptr(src_in_path);
                let tep = CStr::from_ptr(tgt_emb_path);
                let top = CStr::from_ptr(tgt_out_path);
                if sep.to_bytes().is_empty()
                    || sip.to_bytes().is_empty()
                    || tep.to_bytes().is_empty()
                    || top.to_bytes().is_empty()
                {
                    return Err("empty pack path".to_string());
                }
                Translator::load_with_core_cstr(c, sep, sip, tep, top)
            }
        })();
        match r {
            Ok(tr) => Box::into_raw(Box::new(CTranslator(Arc::new(tr)))),
            Err(e) => {
                write_err(err, err_len, &e);
                core::ptr::null_mut()
            }
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_free(tr: *mut CTranslator) {
    guard_ffi((), || {
        if !tr.is_null() {
            drop(Box::from_raw(tr));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_set_threads(tr: *mut CTranslator, threads: u32) {
    guard_ffi((), || {
        #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
        if let Some(tr) = tr.as_mut() {
            if let Some(inner) = Arc::get_mut(&mut tr.0) {
                inner.set_threads((threads as usize).clamp(1, 16));
            }
        }
        #[cfg(not(any(feature = "std", target_os = "android", target_os = "linux")))]
        let _ = (tr, threads);
    });
}

pub type CTask = unsafe extern "C" fn(ctx: *mut c_void, i: usize);
pub type CParallelFor = unsafe extern "C" fn(user: *mut c_void, n: usize, task: CTask, ctx: *mut c_void);

#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
struct User(*mut c_void);
#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
unsafe impl Send for User {}
#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
unsafe impl Sync for User {}
#[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
impl User {
    fn get(&self) -> *mut c_void {
        self.0
    }
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_set_parallel_for(
    tr: *mut CTranslator,
    f: Option<CParallelFor>,
    user: *mut c_void,
    threads: u32,
) {
    guard_ffi((), || {
        #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
        if let Some(tr) = tr.as_mut() {
            let Some(inner) = Arc::get_mut(&mut tr.0) else {
                return;
            };
            let Some(f) = f else {
                inner.set_threads(1);
                return;
            };
            let user = User(user);
            inner.set_parallel_for((threads as usize).clamp(1, 16), move |n, task: &(dyn Fn(usize) + Sync)| {
                unsafe extern "C" fn tramp(ctx: *mut c_void, i: usize) {
                    let task = &*(ctx as *const &(dyn Fn(usize) + Sync));
                    task(i);
                }
                let ctx = &task as *const &(dyn Fn(usize) + Sync) as *mut c_void;
                f(user.get(), n, tramp, ctx);
            });
        }
        #[cfg(not(any(feature = "std", target_os = "android", target_os = "linux")))]
        let _ = (tr, f, user, threads);
    });
}

/// Translate UTF-8 text. Returns a newly allocated NUL-terminated UTF-8 string (free with `tinytranslate_string_free`).
#[no_mangle]
pub unsafe extern "C" fn tinytranslate_translate(
    tr: *const CTranslator,
    text: *const c_char,
    text_len: usize,
    is_html: i32,
    beam: u32,
    ctrl_mask: u16,
    out_len: *mut usize,
) -> *mut c_char {
    guard_ffi(core::ptr::null_mut(), || {
        let Some(tr) = tr.as_ref().map(|h| h.0.as_ref()) else {
            return core::ptr::null_mut();
        };
        let s = if text.is_null() {
            ""
        } else if text_len == 0 {
            cstr_to_str(text)
        } else {
            if text_len > (isize::MAX as usize) {
                return core::ptr::null_mut();
            }
            match core::str::from_utf8(core::slice::from_raw_parts(text as *const u8, text_len)) {
                Ok(v) => v,
                Err(_) => return core::ptr::null_mut(),
            }
        };
        let opt = TranslateOptions {
            is_html: is_html != 0,
            beam: if beam == 0 { DEFAULT_BEAM } else { (beam as usize).min(8) },
            length_penalty: DEFAULT_LENGTH_PENALTY,
            max_tokens_per_chunk: 0,
            ctrl_mask,
        };
        let res = tr.translate_with_options(s, opt);
        // Strip any interior NUL bytes so CStr length in `tinytranslate_string_free` ALWAYS matches capacity!
        let mut buf: Vec<u8> = if res.as_bytes().contains(&0) {
            let mut v = Vec::with_capacity(res.len() + 1);
            for &b in res.as_bytes() {
                if b != 0 {
                    v.push(b);
                }
            }
            v
        } else {
            let mut v = Vec::with_capacity(res.len() + 1);
            v.extend_from_slice(res.as_bytes());
            v
        };
        let len = buf.len();
        buf.push(0);
        let boxed = buf.into_boxed_slice();
        if !out_len.is_null() {
            *out_len = len;
        }
        Box::into_raw(boxed) as *mut u8 as *mut c_char
    })
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_string_free(s: *mut c_char) {
    guard_ffi((), || {
        if !s.is_null() {
            let len = CStr::from_ptr(s).to_bytes().len();
            let slice = core::ptr::slice_from_raw_parts_mut(s as *mut u8, len + 1);
            drop(Box::from_raw(slice));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_stream_new(
    tr: *const CTranslator,
    text: *const c_char,
    text_len: usize,
    is_html: i32,
    beam: u32,
    ctrl_mask: u16,
) -> *mut CStream {
    guard_ffi(core::ptr::null_mut(), || {
        let Some(owner) = tr.as_ref().map(|h| h.0.clone()) else {
            return core::ptr::null_mut();
        };
        let s = if text.is_null() {
            ""
        } else if text_len == 0 {
            cstr_to_str(text)
        } else {
            if text_len > (isize::MAX as usize) {
                return core::ptr::null_mut();
            }
            match core::str::from_utf8(core::slice::from_raw_parts(text as *const u8, text_len)) {
                Ok(v) => v,
                Err(_) => return core::ptr::null_mut(),
            }
        };
        let opt = TranslateOptions {
            is_html: is_html != 0,
            beam: if beam == 0 { DEFAULT_BEAM } else { (beam as usize).min(8) },
            length_penalty: DEFAULT_LENGTH_PENALTY,
            max_tokens_per_chunk: 0,
            ctrl_mask,
        };
        // Sound: `_owner: Arc<Translator>` keeps the heap-allocated `Translator` pinned and alive
        // for at least as long as `sess`, and Rust drops `sess` BEFORE `_owner` (declaration order).
        let tr_ref: &'static Translator = &*(Arc::as_ptr(&owner));
        let sess = tr_ref.start_stream(s, opt);
        Box::into_raw(Box::new(CStream {
            sess,
            _owner: owner,
            out: Vec::new(),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_stream_next(s: *mut CStream) -> *const c_char {
    guard_ffi(core::ptr::null(), || {
        let Some(s) = s.as_mut() else {
            return core::ptr::null();
        };
        match s.sess.next_step() {
            Some(txt) => {
                s.out.clear();
                for &b in txt.as_bytes() {
                    if b != 0 {
                        s.out.push(b);
                    }
                }
                s.out.push(0);
                s.out.as_ptr() as *const c_char
            }
            None => core::ptr::null(),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn tinytranslate_stream_free(s: *mut CStream) {
    guard_ffi((), || {
        if !s.is_null() {
            drop(Box::from_raw(s));
        }
    });
}
