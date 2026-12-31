//! Float math shim for `no_std` (backed by host C libm) and lightweight string builders
//! that avoid pulling `core::fmt` into `no_std` static libraries.

use alloc::string::String;

#[cfg(not(feature = "std"))]
pub(crate) use libm_shim::{F32Ext, F64Ext};

#[cfg(not(feature = "std"))]
mod libm_shim {
    extern "C" {
        fn sqrtf(x: f32) -> f32;
        fn expf(x: f32) -> f32;
        fn logf(x: f32) -> f32;
        fn roundf(x: f32) -> f32;
        fn floorf(x: f32) -> f32;
        fn sinf(x: f32) -> f32;
        fn cosf(x: f32) -> f32;
        fn powf(x: f32, y: f32) -> f32;
        fn exp(x: f64) -> f64;
        fn log(x: f64) -> f64;
        fn pow(x: f64, y: f64) -> f64;
        fn sin(x: f64) -> f64;
        fn cos(x: f64) -> f64;
    }

    #[allow(dead_code)]
    pub(crate) trait F32Ext: Sized {
        fn sqrt(self) -> Self;
        fn exp(self) -> Self;
        fn ln(self) -> Self;
        fn round(self) -> Self;
        fn floor(self) -> Self;
        fn sin(self) -> Self;
        fn cos(self) -> Self;
        fn sin_cos(self) -> (f32, f32);
        fn powf(self, y: Self) -> Self;
    }

    impl F32Ext for f32 {
        #[inline(always)]
        fn sqrt(self) -> Self { unsafe { sqrtf(self) } }
        #[inline(always)]
        fn exp(self) -> Self { unsafe { expf(self) } }
        #[inline(always)]
        fn ln(self) -> Self { unsafe { logf(self) } }
        #[inline(always)]
        fn round(self) -> Self { unsafe { roundf(self) } }
        #[inline(always)]
        fn floor(self) -> Self { unsafe { floorf(self) } }
        #[inline(always)]
        fn sin(self) -> Self { unsafe { sinf(self) } }
        #[inline(always)]
        fn cos(self) -> Self { unsafe { cosf(self) } }
        #[inline(always)]
        fn sin_cos(self) -> (f32, f32) { unsafe { (sinf(self), cosf(self)) } }
        #[inline(always)]
        fn powf(self, y: Self) -> Self { unsafe { powf(self, y) } }
    }

    #[allow(dead_code)]
    pub(crate) trait F64Ext: Sized {
        fn exp(self) -> Self;
        fn ln(self) -> Self;
        fn powf(self, y: Self) -> Self;
        fn sin(self) -> Self;
        fn cos(self) -> Self;
    }

    impl F64Ext for f64 {
        #[inline(always)]
        fn exp(self) -> Self { unsafe { exp(self) } }
        #[inline(always)]
        fn ln(self) -> Self { unsafe { log(self) } }
        #[inline(always)]
        fn powf(self, y: Self) -> Self { unsafe { pow(self, y) } }
        #[inline(always)]
        fn sin(self) -> Self { unsafe { sin(self) } }
        #[inline(always)]
        fn cos(self) -> Self { unsafe { cos(self) } }
    }
}

#[inline(never)]
pub(crate) fn push_usize(s: &mut String, mut n: usize) {
    let mut buf = [0u8; 20];
    let mut i = 20;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        s.push(b as char);
    }
}

#[inline(never)]
pub(crate) fn cat2(a: &str, b: &str) -> String {
    let mut s = String::with_capacity(a.len() + b.len());
    s.push_str(a);
    s.push_str(b);
    s
}

#[allow(dead_code)]
#[inline(never)]
pub(crate) fn cat3(a: &str, b: &str, c: &str) -> String {
    let mut s = String::with_capacity(a.len() + b.len() + c.len());
    s.push_str(a);
    s.push_str(b);
    s.push_str(c);
    s
}

/// Build `"prefix{idx}suffix"` without `core::fmt`.
#[inline(never)]
pub(crate) fn cat_idx(prefix: &str, idx: usize, suffix: &str) -> String {
    let mut s = String::with_capacity(prefix.len() + 6 + suffix.len());
    s.push_str(prefix);
    push_usize(&mut s, idx);
    s.push_str(suffix);
    s
}

/// Build `"<ch{idx}>"` or `"</ch{idx}>"` without `core::fmt` (for Telegram HTML slot tokens).
#[inline(never)]
pub(crate) fn tag_tok(close: bool, ch: char, idx: usize) -> String {
    let mut s = String::with_capacity(8);
    s.push('<');
    if close {
        s.push('/');
    }
    s.push(ch);
    push_usize(&mut s, idx);
    s.push('>');
    s
}
