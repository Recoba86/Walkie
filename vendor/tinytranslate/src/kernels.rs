//! Ultra-optimized zero-dependency quantized GEMM/GEMV and SIMD activation kernels.
//!
//! Weight formats (all keeping FP16 scales in RAM — 50% scale RAM & bandwidth vs f32):
//!   - `Q4` (4-bit symmetric [-7..+7], per-group fp16 scale)
//!   - `Q3` (3-bit symmetric mid-riser {-3.5..+3.5} -> exact signed 4-bit {-7..+7} * 0.5*scale)
//!   - `Q2-LUT` (2-bit learned 4-level LUT {-1, -b, +b, +1}, kept at 2 bits/weight -> `vqtbl1q_s8` + `sdot`/`smmla`)
//!   - `Q8` (8-bit symmetric [-127..+127], per-group fp16 scale)
//!   - `DenseF16` (compact fp16 projections for `emb_in_proj` / `emb_out_proj`)
//!
//! Runtime dispatch (`Path`):
//!   - `aarch64`: ARMv8.6 `i8mm` (`smmla` for m>=2 + 4-panel `sdot` for m=1), ARMv8.2 `dotprod` (`sdot`), or ARMv8.0 NEON
//!   - `x86_64` with std: AVX2/F16C exact F32 by default, optional AVX2 or VNNI int8
//!   - Override with `TINYTRANSLATE_KERNEL=f32|scalar|int8|avx2|avxvnni|avx512|neon|dot|i8mm` for parity testing.

#[cfg(all(target_arch = "x86_64", feature = "std"))]
#[path = "x86.rs"]
mod x86;

use alloc::string::String;
use alloc::vec::Vec;
#[cfg(not(feature = "std"))]
use crate::compat::{F32Ext, F64Ext};
use crate::par;
use crate::pool;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Path {
    /// Exact dequantized f32 arithmetic (no activation quantization) for bit-exact PyTorch parity checks.
    F32,
    /// Portable integer arithmetic matching ARM64 `sdot`/`smmla` bit-for-bit.
    Scalar,
    /// x86-64 integer kernels selected at runtime.
    X86,
    /// aarch64 ARMv8.0 NEON without dotprod (`smull` + `sadalp`).
    Neon,
    /// aarch64 ARMv8.2 `sdot` + `vqtbl1q_s8` (4-panel GEMV for m=1, zero-spill R=4 for m>=2).
    Dot,
    /// aarch64 ARMv8.6 `i8mm` (`smmla` 2x8x2 = 32 MACs/instr for m>=2 + 4-panel `sdot` for m=1).
    I8mm,
    /// WebAssembly SIMD128 (`i32x4_dot_i16x8` + `i8x16_swizzle`, or `i32x4_relaxed_dot_i8x16_i7x16_add` on relaxed-simd).
    Wasm,
}

/// Runtime kernel path selection. Override via `TINYTRANSLATE_KERNEL=f32|scalar|int8|avx2|avxvnni|avx512|neon|dot|i8mm`.
pub fn path() -> Path {
    #[cfg(all(target_arch = "aarch64", feature = "std"))]
    {
        static P: std::sync::OnceLock<Path> = std::sync::OnceLock::new();
        *P.get_or_init(|| {
            let i8mm = std::arch::is_aarch64_feature_detected!("i8mm");
            let dot = std::arch::is_aarch64_feature_detected!("dotprod");
            match std::env::var("TINYTRANSLATE_KERNEL").as_deref() {
                Ok("f32") => return Path::F32,
                Ok("scalar") => return Path::Scalar,
                Ok("neon") => return Path::Neon,
                Ok("dot") if dot => return Path::Dot,
                Ok("i8mm") if i8mm && dot => return Path::I8mm,
                _ => {}
            }
            // Default to `I8mm` (`smmla`, 32 MACs/instr = 2x `sdot` with zero-vzip packed layout!) when available,
            // falling back to `Dot` (`sdot`) on ARMv8.2 and `Neon` on ARMv8.0.
            if i8mm && dot {
                Path::I8mm
            } else if dot {
                Path::Dot
            } else {
                Path::Neon
            }
        })
    }
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    {
        use core::sync::atomic::{AtomicU8, Ordering};
        static CACHED: AtomicU8 = AtomicU8::new(0);
        let v = CACHED.load(Ordering::Relaxed);
        if v != 0 {
            return match v {
                1 => Path::I8mm,
                2 => Path::Dot,
                _ => Path::Neon,
            };
        }
        let (i8mm, dot) = detect_aarch64_nostd();
        let p = if i8mm && dot {
            CACHED.store(1, Ordering::Relaxed);
            Path::I8mm
        } else if dot {
            CACHED.store(2, Ordering::Relaxed);
            Path::Dot
        } else {
            CACHED.store(3, Ordering::Relaxed);
            Path::Neon
        };
        p
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        {
            Path::Wasm
        }
        #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
        {
            #[cfg(feature = "std")]
            {
                static P: std::sync::OnceLock<Path> = std::sync::OnceLock::new();
                *P.get_or_init(|| match std::env::var("TINYTRANSLATE_KERNEL").as_deref() {
                    Ok("scalar") => Path::Scalar,
                    Ok("f32") => Path::F32,
                    #[cfg(target_arch = "x86_64")]
                    _ if x86::is_integer() => Path::X86,
                    _ => Path::F32,
                })
            }
            #[cfg(not(feature = "std"))]
            {
                Path::F32
            }
        }
    }
}

/// Runtime ARMv8.2-FHM (`fmlal`/`fmlal2`: FP16×FP16 → FP32) detection.
/// Disabled when `Path::F32` is explicitly selected for exact FP32 PyTorch parity checks.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn has_fhm() -> bool {
    #[cfg(feature = "std")]
    {
        static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *HAS.get_or_init(|| {
            if path() == Path::F32 {
                return false;
            }
            std::arch::is_aarch64_feature_detected!("fhm")
        })
    }
    #[cfg(not(feature = "std"))]
    {
        use core::sync::atomic::{AtomicU8, Ordering};
        static CACHED: AtomicU8 = AtomicU8::new(0);
        let v = CACHED.load(Ordering::Relaxed);
        if v != 0 {
            return v == 2;
        }
        let has = detect_aarch64_fhm_nostd();
        CACHED.store(if has { 2 } else { 1 }, Ordering::Relaxed);
        has
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn detect_aarch64_nostd() -> (bool, bool) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        extern "C" {
            fn getauxval(t: core::ffi::c_ulong) -> core::ffi::c_ulong;
        }
        const AT_HWCAP: core::ffi::c_ulong = 16;
        const AT_HWCAP2: core::ffi::c_ulong = 26;
        const HWCAP_ASIMDDP: core::ffi::c_ulong = 1 << 20;
        const HWCAP2_I8MM: core::ffi::c_ulong = 1 << 13;
        let (h1, h2) = unsafe { (getauxval(AT_HWCAP), getauxval(AT_HWCAP2)) };
        (cfg!(target_feature = "i8mm") || (h2 & HWCAP2_I8MM) != 0, cfg!(target_feature = "dotprod") || (h1 & HWCAP_ASIMDDP) != 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        (cfg!(target_feature = "i8mm"), cfg!(target_feature = "dotprod"))
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn detect_aarch64_fhm_nostd() -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        extern "C" {
            fn getauxval(t: core::ffi::c_ulong) -> core::ffi::c_ulong;
        }
        const AT_HWCAP: core::ffi::c_ulong = 16;
        const HWCAP_ASIMDFHM: core::ffi::c_ulong = 1 << 23;
        let h1 = unsafe { getauxval(AT_HWCAP) };
        cfg!(target_feature = "fhm") || (h1 & HWCAP_ASIMDFHM) != 0
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        cfg!(target_feature = "fhm")
    }
}

/// IEEE-754 binary16 -> f32 conversion (zero deps).
#[inline(always)]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e: i32 = -14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        let f_exp = ((e + 127) as u32) << 23;
        return f32::from_bits(sign | f_exp | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7F80_0000 | (mant << 13));
    }
    let f_exp = (exp + 112) << 23;
    f32::from_bits(sign | f_exp | (mant << 13))
}

/// IEEE-754 f32 -> binary16 conversion (round-to-nearest-even, zero deps).
#[inline(always)]
pub fn f32_to_f16(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 255 {
        return sign | 0x7C00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let e = exp - 112;
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - e);
        let round = (m + 0x0000_0FFF + ((m >> 13) & 1)) >> 13;
        return sign | (round as u16);
    }
    if e >= 31 {
        return sign | 0x7BFF; // saturate to max finite f16
    }
    let m = mant + 0x0000_0FFF + ((mant >> 13) & 1);
    if (m & 0x0080_0000) != 0 {
        if e + 1 >= 31 {
            return sign | 0x7BFF;
        }
        return sign | (((e + 1) as u16) << 10);
    }
    sign | ((e as u16) << 10) | ((m >> 13) as u16)
}

/// Convert `src: &[f32]` to `dst: &mut [u16]` (IEEE-754 FP16), using ARMv8.0 `fcvtn`/`fcvtn2` on aarch64.
#[inline(always)]
pub fn f32_slice_to_f16(src: &[f32], dst: &mut [u16]) {
    debug_assert_eq!(src.len(), dst.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = src.len();
        let n8 = n / 8 * 8;
        let mut sp = src.as_ptr();
        let mut dp = dst.as_mut_ptr();
        let end = sp.add(n8);
        while sp < end {
            let v0 = vld1q_f32(sp);
            let vec1 = vld1q_f32(sp.add(4));
            let h: uint16x8_t;
            core::arch::asm!(
                "fcvtn {h:v}.4h, {v0:v}.4s",
                "fcvtn2 {h:v}.8h, {vec1:v}.4s",
                h = out(vreg) h,
                v0 = in(vreg) v0,
                vec1 = in(vreg) vec1,
                options(pure, nomem, nostack)
            );
            vst1q_u16(dp, h);
            sp = sp.add(8);
            dp = dp.add(8);
        }
        for i in n8..n {
            dst[i] = f32_to_f16(src[i]);
        }
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = f32_to_f16(s);
        }
    }
}

/// Find integer `(m, b_int)` with `m in 64..=127` minimizing `|b_int / m - b|` for Q2-LUT `{-1, -b, +b, +1}`.
/// Achieves < 0.0005 relative error for every `b in [0.12, 0.60]`.
pub fn best_lut_i8(b: f32) -> (i8, i8) {
    let mut best_m = 127i32;
    let mut best_bi = (b * 127.0).round() as i32;
    let mut best_err = ((best_bi as f32 / best_m as f32) - b).abs();
    for m in 64..=127i32 {
        let bi = (b * m as f32).round() as i32;
        if bi >= 1 && bi < m {
            let err = ((bi as f32 / m as f32) - b).abs();
            if err < best_err {
                best_err = err;
                best_m = m;
                best_bi = bi;
            }
        }
    }
    (best_m as i8, best_bi as i8)
}

// ============================================================================
// Quantized Activations (reusable across Q/K/V and Gate/Up!)
// ============================================================================

/// Stack-inline (`<= 8192` bytes, covering all `beam<=4` decoder GEMMs incl. `d_ff=2048`!) or pooled `Vec<i8>`.
pub enum SmallI8 {
    Inline {
        buf: [i8; 8192],
        len: usize,
    },
    Heap(Vec<i8>),
}

impl SmallI8 {
    #[inline(always)]
    fn alloc_uninit(len: usize) -> Self {
        if len <= 8192 {
            SmallI8::Inline {
                buf: [0i8; 8192],
                len,
            }
        } else {
            SmallI8::Heap(pool::any_i8(len))
        }
    }

    #[inline(always)]
    fn as_mut_ptr_raw(&mut self) -> *mut i8 {
        match self {
            SmallI8::Inline { buf, .. } => buf.as_mut_ptr(),
            SmallI8::Heap(v) => v.as_mut_ptr(),
        }
    }
}

impl core::ops::Deref for SmallI8 {
    type Target = [i8];
    #[inline(always)]
    fn deref(&self) -> &[i8] {
        match self {
            SmallI8::Inline { buf, len } => &buf[..*len],
            SmallI8::Heap(v) => v,
        }
    }
}

/// Stack-inline (`<= 128` floats, covering all `beam<=4` decoder GEMMs!) or pooled `Vec<f32>`.
pub enum SmallF32 {
    Inline {
        buf: [f32; 128],
        len: usize,
    },
    Heap(Vec<f32>),
}

impl SmallF32 {
    #[inline(always)]
    fn alloc_uninit(len: usize) -> Self {
        if len <= 128 {
            SmallF32::Inline {
                buf: [0.0f32; 128],
                len,
            }
        } else {
            SmallF32::Heap(pool::any(len))
        }
    }

    #[inline(always)]
    fn as_mut_ptr_raw(&mut self) -> *mut f32 {
        match self {
            SmallF32::Inline { buf, .. } => buf.as_mut_ptr(),
            SmallF32::Heap(v) => v.as_mut_ptr(),
        }
    }
}

impl core::ops::Deref for SmallF32 {
    type Target = [f32];
    #[inline(always)]
    fn deref(&self) -> &[f32] {
        match self {
            SmallF32::Inline { buf, len } => &buf[..*len],
            SmallF32::Heap(v) => v,
        }
    }
}

/// Per-row, per-group symmetric int8 quantized activations (`m x k`, group size `g`).
/// Zero-allocation stack-inline for all `beam<=4` decoder GEMMs (`m*k <= 6400`, `m*ng <= 128`)!
pub struct ActRows {
    pub m: usize,
    pub k: usize,
    pub g: usize,
    pub i8mm_packed: bool,
    pub q: SmallI8,
    pub sa: SmallF32,
}

/// Whether `m` rows of width `k` and group `g` should be stored in 2-row interleaved `i8mm` layout
/// (`[row 2p: 8B | row 2p+1: 8B]`, trailing odd row unpacked) to eliminate all `vzip`s in `smmla` GEMMs!
#[inline(always)]
pub fn use_i8mm_packed(m: usize, k: usize, g: usize) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        path() == Path::I8mm && m >= 2 && k % 32 == 0 && g % 32 == 0
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (m, k, g);
        false
    }
}

#[inline(always)]
pub fn split_range(n: usize, tid: usize, eff: usize) -> (usize, usize) {
    let base = n / eff;
    let rem = n % eff;
    let i0 = tid * base + tid.min(rem);
    let i1 = i0 + base + usize::from(tid < rem);
    (i0, i1)
}

/// Partition `np` 8-row panels into `eff` disjoint static chunks aligned to 4 panels (32 floats = 128B
/// cache line!) whenever `np >= 4 * eff`, biggest first (e.g. `np=80, 6T -> [16,16,12,12,12,12]`,
/// matching Snapdragon 8 Elite Prime/Perf ratio with ZERO cross-thread cache-line false sharing!).
#[inline(always)]
pub fn split_aligned_panels(np: usize, tid: usize, eff: usize) -> (usize, usize) {
    if eff <= 1 {
        return (0, np);
    }
    if np >= 4 * eff && np % 4 == 0 {
        let quads = np / 4;
        let base = quads / eff;
        let rem = quads % eff;
        let p0 = (tid * base + tid.min(rem)) * 4;
        let p1 = p0 + (base + usize::from(tid < rem)) * 4;
        return (p0, p1);
    }
    split_even_panels(np, tid, eff)
}

/// Partition `np` 8-row panels into `eff` disjoint static chunks (biggest first, even panel counts
/// whenever `np` is even so 2-panel `smmla`/`sdot` micro-kernels run 100% of panels with zero scalar tail!).
#[inline(always)]
pub fn split_even_panels(np: usize, tid: usize, eff: usize) -> (usize, usize) {
    if eff <= 1 {
        return (0, np);
    }
    let pairs = np / 2;
    let tail = np & 1;
    let base = pairs / eff;
    let rem = pairs % eff;
    let p0 = (tid * base + tid.min(rem)) * 2;
    let mut p1 = p0 + (base + usize::from(tid < rem)) * 2;
    if tid + 1 == eff {
        p1 += tail;
    }
    (p0, p1)
}

#[inline(never)]
pub fn quantize_row(row: &[f32], g: usize, qr: &mut [i8], sar: &mut [f32]) {
    let k = row.len();
    let ng = k / g;
    for c in 0..ng {
        let x = &row[c * g..(c + 1) * g];
        let amax = absmax(x);
        if amax == 0.0 {
            sar[c] = 0.0;
            qr[c * g..(c + 1) * g].fill(0);
        } else {
            let inv = 127.0 / amax;
            sar[c] = amax / 127.0;
            quant8(x, inv, &mut qr[c * g..(c + 1) * g]);
        }
    }
}

/// Quantize a pair of rows `(row0, row1)` directly into 2-row interleaved `i8mm` layout (`2 * row.len()` bytes)!
#[inline(never)]
pub fn quantize_row_pair_packed(
    row0: &[f32],
    row1: &[f32],
    g: usize,
    q_pair: &mut [i8],
    sa0: &mut [f32],
    sa1: &mut [f32],
) {
    let k = row0.len();
    debug_assert_eq!(row1.len(), k);
    debug_assert_eq!(q_pair.len(), 2 * k);
    let ng = k / g;
    for c in 0..ng {
        let x0 = &row0[c * g..(c + 1) * g];
        let x1 = &row1[c * g..(c + 1) * g];
        let amax0 = absmax(x0);
        let amax1 = absmax(x1);
        let inv0 = if amax0 == 0.0 {
            sa0[c] = 0.0;
            0.0
        } else {
            sa0[c] = amax0 / 127.0;
            127.0 / amax0
        };
        let inv1 = if amax1 == 0.0 {
            sa1[c] = 0.0;
            0.0
        } else {
            sa1[c] = amax1 / 127.0;
            127.0 / amax1
        };
        let dst = &mut q_pair[c * 2 * g..(c + 1) * 2 * g];
        if amax0 == 0.0 && amax1 == 0.0 {
            dst.fill(0);
        } else {
            quant8_pair_i8mm(x0, inv0, x1, inv1, dst);
        }
    }
}

/// Fused 2-row `rms_norm` + pre-packed `i8mm` int8 quantization in ONE L1 pass!
#[inline(never)]
pub fn rms_norm_and_quantize_pair_packed(
    x0: &[f32],
    x1: &[f32],
    weight: &[f32],
    eps: f32,
    g: usize,
    q_pair: &mut [i8],
    sa0: &mut [f32],
    sa1: &mut [f32],
) {
    let k = x0.len();
    debug_assert!(g <= 64 && k % g == 0 && x1.len() == k && weight.len() == k && q_pair.len() == 2 * k);
    let inv_rms0 = 1.0 / (sum_sq_f32(x0) / (k as f32) + eps).sqrt();
    let inv_rms1 = 1.0 / (sum_sq_f32(x1) / (k as f32) + eps).sqrt();
    norm_quantize_group_pair_packed(x0, inv_rms0, x1, inv_rms1, weight, g, q_pair, sa0, sa1);
}

/// Normalize + quantize a slice of `ng` groups for a pair of rows using precomputed `(inv_rms0, inv_rms1)`
/// straight into 2-row interleaved `i8mm` layout (ZERO `sum_sq` pass, 128B cache-line disjoint across groups!).
#[inline(never)]
pub fn norm_quantize_group_pair_packed(
    x0: &[f32],
    inv_rms0: f32,
    x1: &[f32],
    inv_rms1: f32,
    weight: &[f32],
    g: usize,
    q_pair: &mut [i8],
    sa0: &mut [f32],
    sa1: &mut [f32],
) {
    let len = x0.len();
    if g == 0 || g > 64 || len % g != 0 || x1.len() != len || weight.len() != len || q_pair.len() != 2 * len {
        return;
    }
    let ng = len / g;
    let mut tmp0_arr = [0.0f32; 64];
    let mut tmp1_arr = [0.0f32; 64];
    let tmp0 = &mut tmp0_arr[..g];
    let tmp1 = &mut tmp1_arr[..g];
    for c in 0..ng {
        let base = c * g;
        let w = &weight[base..base + g];
        let amax0 = scale_mul_absmax(&x0[base..base + g], w, inv_rms0, tmp0);
        let amax1 = scale_mul_absmax(&x1[base..base + g], w, inv_rms1, tmp1);
        let inv0 = if amax0 == 0.0 {
            sa0[c] = 0.0;
            0.0
        } else {
            sa0[c] = amax0 / 127.0;
            127.0 / amax0
        };
        let inv1 = if amax1 == 0.0 {
            sa1[c] = 0.0;
            0.0
        } else {
            sa1[c] = amax1 / 127.0;
            127.0 / amax1
        };
        let dst = &mut q_pair[c * 2 * g..(c + 1) * 2 * g];
        if amax0 == 0.0 && amax1 == 0.0 {
            dst.fill(0);
        } else {
            quant8_pair_i8mm(tmp0, inv0, tmp1, inv1, dst);
        }
    }
}

/// Normalize + quantize a slice of `ng` groups for ONE row using precomputed `inv_rms` (unpacked layout).
#[inline(never)]
pub fn norm_quantize_group_row(
    x: &[f32],
    inv_rms: f32,
    weight: &[f32],
    g: usize,
    qr: &mut [i8],
    sar: &mut [f32],
) {
    let len = x.len();
    if g == 0 || g > 64 || len % g != 0 || weight.len() != len || qr.len() != len {
        return;
    }
    let ng = len / g;
    let mut tmp_arr = [0.0f32; 64];
    let tmp = &mut tmp_arr[..g];
    for c in 0..ng {
        let base = c * g;
        let amax = scale_mul_absmax(&x[base..base + g], &weight[base..base + g], inv_rms, tmp);
        if amax == 0.0 {
            sar[c] = 0.0;
            qr[base..base + g].fill(0);
        } else {
            let inv = 127.0 / amax;
            sar[c] = amax / 127.0;
            quant8(tmp, inv, &mut qr[base..base + g]);
        }
    }
}

/// Normalize + quantize ALL `0..dm` of `x` (`bsz x dm`) into a thread-local buffer (`q_out`, `sa_out`)
/// using precomputed `inv_rms[..bsz]` (pre-packed for `i8mm` when `use_i8mm_packed(bsz, dm, g)`).
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn norm_quant_all_local(
    x: *const f32,
    bsz: usize,
    dm: usize,
    inv_rms: &[f32; 8],
    norm_w: &[f32],
    g: usize,
    q_out: &mut [i8],
    sa_out: &mut [f32],
) {
    if g == 0 || dm % g != 0 {
        return;
    }
    let ng = dm / g;
    let w_sl = &norm_w[..dm];
    if use_i8mm_packed(bsz, dm, g) {
        let pairs = bsz / 2;
        for p in 0..pairs {
            let r0 = p * 2;
            unsafe {
                let x0 = core::slice::from_raw_parts(x.add(r0 * dm), dm);
                let x1 = core::slice::from_raw_parts(x.add((r0 + 1) * dm), dm);
                let qp = &mut q_out[r0 * dm..(r0 + 2) * dm];
                let (sa_lo, sa_hi) = sa_out[r0 * ng..(r0 + 2) * ng].split_at_mut(ng);
                norm_quantize_group_pair_packed(x0, inv_rms[r0], x1, inv_rms[r0 + 1], w_sl, g, qp, sa_lo, sa_hi);
            }
        }
        if bsz & 1 != 0 {
            let r = bsz - 1;
            unsafe {
                let xr = core::slice::from_raw_parts(x.add(r * dm), dm);
                let qr = &mut q_out[r * dm..(r + 1) * dm];
                let sr = &mut sa_out[r * ng..(r + 1) * ng];
                norm_quantize_group_row(xr, inv_rms[r], w_sl, g, qr, sr);
            }
        }
    } else {
        for b in 0..bsz {
            unsafe {
                let xb = core::slice::from_raw_parts(x.add(b * dm), dm);
                let qr = &mut q_out[b * dm..(b + 1) * dm];
                let sr = &mut sa_out[b * ng..(b + 1) * ng];
                norm_quantize_group_row(xb, inv_rms[b], w_sl, g, qr, sr);
            }
        }
    }
}

/// Normalize a slice `x[..n]` using precomputed `inv_rms` and convert directly to FP16 in `out_f16` (ZERO `h` round-trip!).
#[inline(always)]
pub fn norm_slice_to_f16(x: &[f32], inv_rms: f32, weight: &[f32], out_f16: &mut [u16]) {
    let n = x.len();
    debug_assert_eq!(weight.len(), n);
    debug_assert_eq!(out_f16.len(), n);
    let mut tmp = [0.0f32; 64];
    let mut i = 0;
    while i < n {
        let len = (n - i).min(64);
        let _ = scale_mul_absmax(&x[i..i + len], &weight[i..i + len], inv_rms, &mut tmp[..len]);
        f32_slice_to_f16(&tmp[..len], &mut out_f16[i..i + len]);
        i += len;
    }
}

/// Pack `m` unpacked int8 rows (`m * k` bytes) into 2-row interleaved `i8mm` layout in `dst` (`m * k` bytes).
/// For `m = 4, k = 640` (`2.5 KiB`), executes in ~20 ns in L1 using NEON `vzip1q_s64`/`vzip2q_s64`!
#[inline(always)]
pub fn pack_rows_i8mm(src: &[i8], m: usize, k: usize, dst: &mut [i8]) {
    let pairs = m / 2;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        for p in 0..pairs {
            let r0 = src.as_ptr().add((2 * p) * k);
            let r1 = src.as_ptr().add((2 * p + 1) * k);
            let dp = dst.as_mut_ptr().add((2 * p) * k);
            let mut off = 0usize;
            while off < k {
                let a0 = vreinterpretq_s64_s8(vld1q_s8(r0.add(off)));
                let a1 = vreinterpretq_s64_s8(vld1q_s8(r1.add(off)));
                vst1q_s8(dp.add(2 * off), vreinterpretq_s8_s64(vzip1q_s64(a0, a1)));
                vst1q_s8(dp.add(2 * off + 16), vreinterpretq_s8_s64(vzip2q_s64(a0, a1)));
                off += 16;
            }
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for p in 0..pairs {
            let r0 = &src[(2 * p) * k..(2 * p + 1) * k];
            let r1 = &src[(2 * p + 1) * k..(2 * p + 2) * k];
            let dp = &mut dst[(2 * p) * k..(2 * p + 2) * k];
            for t in 0..(k / 8) {
                dp[t * 16..t * 16 + 8].copy_from_slice(&r0[t * 8..t * 8 + 8]);
                dp[t * 16 + 8..t * 16 + 16].copy_from_slice(&r1[t * 8..t * 8 + 8]);
            }
        }
    }
    if m & 1 != 0 {
        let tail = (m - 1) * k;
        dst[tail..tail + k].copy_from_slice(&src[tail..tail + k]);
    }
}

/// Fused single-row `rms_norm` + symmetric int8 group quantization in ONE L1 pass (ZERO 4 KB stack memset!).
#[inline(never)]
pub fn rms_norm_and_quantize_row(x_row: &[f32], weight: &[f32], eps: f32, g: usize, qr: &mut [i8], sar: &mut [f32]) {
    let k = x_row.len();
    debug_assert!(g <= 64 && k % g == 0 && weight.len() == k);
    let ss = sum_sq_f32(x_row);
    let inv_rms = 1.0 / (ss / (k as f32) + eps).sqrt();
    norm_quantize_group_row(x_row, inv_rms, weight, g, qr, sar);
}

#[inline(always)]
pub fn sum_sq_f32(x: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let n16 = n / 16 * 16;
        let mut p = x.as_ptr();
        let end = p.add(n16);
        let mut s0 = vdupq_n_f32(0.0);
        let mut s1 = s0;
        let mut s2 = s0;
        let mut s3 = s0;
        while p < end {
            let a0 = vld1q_f32(p);
            let a1 = vld1q_f32(p.add(4));
            let a2 = vld1q_f32(p.add(8));
            let a3 = vld1q_f32(p.add(12));
            s0 = vfmaq_f32(s0, a0, a0);
            s1 = vfmaq_f32(s1, a1, a1);
            s2 = vfmaq_f32(s2, a2, a2);
            s3 = vfmaq_f32(s3, a3, a3);
            p = p.add(16);
        }
        let mut ss = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3)));
        for i in n16..n {
            let v = *x.get_unchecked(i);
            ss += v * v;
        }
        return ss;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::sum_sq_f32(x);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut ss = 0.0f32;
        for &v in x {
            ss += v * v;
        }
        ss
    }
}

#[inline(always)]
pub fn add_and_sum_sq_f32(x: &mut [f32], r: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let n16 = n / 16 * 16;
        let mut xp = x.as_mut_ptr();
        let mut rp = r.as_ptr();
        let end = xp.add(n16);
        let mut s0 = vdupq_n_f32(0.0);
        let mut s1 = s0;
        let mut s2 = s0;
        let mut s3 = s0;
        while xp < end {
            let v0 = vaddq_f32(vld1q_f32(xp), vld1q_f32(rp));
            let vec1 = vaddq_f32(vld1q_f32(xp.add(4)), vld1q_f32(rp.add(4)));
            let v2 = vaddq_f32(vld1q_f32(xp.add(8)), vld1q_f32(rp.add(8)));
            let v3 = vaddq_f32(vld1q_f32(xp.add(12)), vld1q_f32(rp.add(12)));
            vst1q_f32(xp, v0);
            vst1q_f32(xp.add(4), vec1);
            vst1q_f32(xp.add(8), v2);
            vst1q_f32(xp.add(12), v3);
            s0 = vfmaq_f32(s0, v0, v0);
            s1 = vfmaq_f32(s1, vec1, vec1);
            s2 = vfmaq_f32(s2, v2, v2);
            s3 = vfmaq_f32(s3, v3, v3);
            xp = xp.add(16);
            rp = rp.add(16);
        }
        let mut ss = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3)));
        for i in n16..n {
            let v = *x.get_unchecked(i) + *r.get_unchecked(i);
            *x.get_unchecked_mut(i) = v;
            ss += v * v;
        }
        return ss;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::add_and_sum_sq_f32(x, r);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut ss = 0.0f32;
        for (a, &b) in x.iter_mut().zip(r) {
            let v = *a + b;
            *a = v;
            ss += v * v;
        }
        ss
    }
}

/// Compute `dst[i] = x[i] * inv_rms * w[i]` and return `max_i |dst[i]|` in ONE NEON pass!
#[inline(always)]
fn scale_mul_absmax(x: &[f32], w: &[f32], inv_rms: f32, dst: &mut [f32]) -> f32 {
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    let n = x.len();
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n16 = n / 16 * 16;
        let vs = vdupq_n_f32(inv_rms);
        let mut xp = x.as_ptr();
        let mut wp = w.as_ptr();
        let mut dp = dst.as_mut_ptr();
        let end = xp.add(n16);
        let mut m0 = vdupq_n_f32(0.0);
        let mut m1 = m0;
        let mut m2 = m0;
        let mut m3 = m0;
        while xp < end {
            let y0 = vmulq_f32(vmulq_f32(vld1q_f32(xp), vs), vld1q_f32(wp));
            let y1 = vmulq_f32(vmulq_f32(vld1q_f32(xp.add(4)), vs), vld1q_f32(wp.add(4)));
            let y2 = vmulq_f32(vmulq_f32(vld1q_f32(xp.add(8)), vs), vld1q_f32(wp.add(8)));
            let y3 = vmulq_f32(vmulq_f32(vld1q_f32(xp.add(12)), vs), vld1q_f32(wp.add(12)));
            vst1q_f32(dp, y0);
            vst1q_f32(dp.add(4), y1);
            vst1q_f32(dp.add(8), y2);
            vst1q_f32(dp.add(12), y3);
            m0 = vmaxq_f32(m0, vabsq_f32(y0));
            m1 = vmaxq_f32(m1, vabsq_f32(y1));
            m2 = vmaxq_f32(m2, vabsq_f32(y2));
            m3 = vmaxq_f32(m3, vabsq_f32(y3));
            xp = xp.add(16);
            wp = wp.add(16);
            dp = dp.add(16);
        }
        let mut mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(m0, m1), vmaxq_f32(m2, m3)));
        for i in n16..n {
            let y = *x.get_unchecked(i) * inv_rms * *w.get_unchecked(i);
            *dst.get_unchecked_mut(i) = y;
            let ay = y.abs();
            if ay > mx {
                mx = ay;
            }
        }
        return mx;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::scale_mul_absmax(x, w, inv_rms, dst);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut mx = 0.0f32;
        for i in 0..n {
            let y = x[i] * inv_rms * w[i];
            dst[i] = y;
            let ay = y.abs();
            if ay > mx {
                mx = ay;
            }
        }
        mx
    }
}

#[inline(always)]
fn quantize_one_row(row: &[f32], k: usize, g: usize, qr: &mut [i8], sar: &mut [f32]) {
    debug_assert_eq!(row.len(), k);
    quantize_row(row, g, qr, sar);
}

impl ActRows {
    pub fn quantize(a: &[f32], m: usize, k: usize, g: usize) -> Self {
        Self::quantize_impl(a, m, k, g, use_i8mm_packed(m, k, g))
    }

    pub fn quantize_unpacked(a: &[f32], m: usize, k: usize, g: usize) -> Self {
        Self::quantize_impl(a, m, k, g, false)
    }

    fn quantize_impl(a: &[f32], m: usize, k: usize, g: usize, i8mm_packed: bool) -> Self {
        if m == 0 || k == 0 || g == 0 || g % 16 != 0 || k % g != 0 || a.len() < m.saturating_mul(k) {
            return Self { m: 0, k, g: g.max(16), i8mm_packed: false, q: SmallI8::Heap(Vec::new()), sa: SmallF32::Heap(Vec::new()) };
        }
        let ng = k / g;
        let mut q = SmallI8::alloc_uninit(m * k);
        let mut sa = SmallF32::alloc_uninit(m * ng);
        let qp = q.as_mut_ptr_raw();
        let sp = sa.as_mut_ptr_raw();

        if i8mm_packed {
            let pairs = m / 2;
            if pairs >= 8 && par::threads() > 1 {
                struct RawI8(*mut i8);
                unsafe impl Send for RawI8 {}
                unsafe impl Sync for RawI8 {}
                impl RawI8 { #[inline(always)] fn ptr(&self) -> *mut i8 { self.0 } }
                let eff = par::threads().min(pairs);
                let rq = RawI8(qp);
                let rs = OutPtr(sp);
                par::run_capped(eff, eff, &|ti| {
                    let (p0, p1) = split_range(pairs, ti, eff);
                    for p in p0..p1 {
                        let r0 = p * 2;
                        let q_pair = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r0 * k), 2 * k) };
                        let s0 = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r0 * ng), ng) };
                        let s1 = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add((r0 + 1) * ng), ng) };
                        quantize_row_pair_packed(&a[r0 * k..(r0 + 1) * k], &a[(r0 + 1) * k..(r0 + 2) * k], g, q_pair, s0, s1);
                    }
                    if ti + 1 == eff && (m & 1 != 0) {
                        let r = m - 1;
                        let qr = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r * k), k) };
                        let sar = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r * ng), ng) };
                        quantize_one_row(&a[r * k..(r + 1) * k], k, g, qr, sar);
                    }
                });
                return Self { m, k, g, i8mm_packed: true, q, sa };
            }
            for p in 0..pairs {
                let r0 = p * 2;
                let q_pair = unsafe { core::slice::from_raw_parts_mut(qp.add(r0 * k), 2 * k) };
                let s0 = unsafe { core::slice::from_raw_parts_mut(sp.add(r0 * ng), ng) };
                let s1 = unsafe { core::slice::from_raw_parts_mut(sp.add((r0 + 1) * ng), ng) };
                quantize_row_pair_packed(&a[r0 * k..(r0 + 1) * k], &a[(r0 + 1) * k..(r0 + 2) * k], g, q_pair, s0, s1);
            }
            if m & 1 != 0 {
                let r = m - 1;
                let qr = unsafe { core::slice::from_raw_parts_mut(qp.add(r * k), k) };
                let sar = unsafe { core::slice::from_raw_parts_mut(sp.add(r * ng), ng) };
                quantize_one_row(&a[r * k..(r + 1) * k], k, g, qr, sar);
            }
            return Self { m, k, g, i8mm_packed: true, q, sa };
        }

        if m >= 16 && par::threads() > 1 {
            struct RawI8(*mut i8);
            unsafe impl Send for RawI8 {}
            unsafe impl Sync for RawI8 {}
            impl RawI8 { #[inline(always)] fn ptr(&self) -> *mut i8 { self.0 } }
            let eff = par::threads().min(m);
            let rq = RawI8(qp);
            let rs = OutPtr(sp);
            par::run_capped(eff, eff, &|ti| {
                let (r0, r1) = split_range(m, ti, eff);
                for r in r0..r1 {
                    let row = &a[r * k..(r + 1) * k];
                    let qr = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r * k), k) };
                    let sar = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r * ng), ng) };
                    quantize_one_row(row, k, g, qr, sar);
                }
            });
            return Self { m, k, g, i8mm_packed: false, q, sa };
        }

        for r in 0..m {
            let row = &a[r * k..(r + 1) * k];
            let qr = unsafe { core::slice::from_raw_parts_mut(qp.add(r * k), k) };
            let sar = unsafe { core::slice::from_raw_parts_mut(sp.add(r * ng), ng) };
            quantize_one_row(row, k, g, qr, sar);
        }
        Self { m, k, g, i8mm_packed: false, q, sa }
    }

    /// Fused `rms_norm` + `ActRows::quantize` in ONE L1 pass per row (parallelized across rows for Encoder!).
    pub fn rms_norm_and_quantize(x: &[f32], weight: &[f32], eps: f32, m: usize, k: usize, g: usize) -> Self {
        if m == 0 || k == 0 || g == 0 || g > 64 || g % 16 != 0 || k % g != 0 || x.len() < m.saturating_mul(k) || weight.len() != k {
            return Self { m: 0, k, g: g.max(16), i8mm_packed: false, q: SmallI8::Heap(Vec::new()), sa: SmallF32::Heap(Vec::new()) };
        }
        let ng = k / g;
        let i8mm_packed = use_i8mm_packed(m, k, g);
        let mut q = SmallI8::alloc_uninit(m * k);
        let mut sa = SmallF32::alloc_uninit(m * ng);
        let qp = q.as_mut_ptr_raw();
        let sp = sa.as_mut_ptr_raw();

        if i8mm_packed {
            let pairs = m / 2;
            if pairs >= 8 && par::threads() > 1 {
                struct RawI8(*mut i8);
                unsafe impl Send for RawI8 {}
                unsafe impl Sync for RawI8 {}
                impl RawI8 { #[inline(always)] fn ptr(&self) -> *mut i8 { self.0 } }
                let eff = par::threads().min(pairs);
                let rq = RawI8(qp);
                let rs = OutPtr(sp);
                par::run_capped(eff, eff, &|ti| {
                    let (p0, p1) = split_range(pairs, ti, eff);
                    for p in p0..p1 {
                        let r0 = p * 2;
                        let q_pair = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r0 * k), 2 * k) };
                        let s0 = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r0 * ng), ng) };
                        let s1 = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add((r0 + 1) * ng), ng) };
                        rms_norm_and_quantize_pair_packed(
                            &x[r0 * k..(r0 + 1) * k],
                            &x[(r0 + 1) * k..(r0 + 2) * k],
                            weight, eps, g, q_pair, s0, s1,
                        );
                    }
                    if ti + 1 == eff && (m & 1 != 0) {
                        let r = m - 1;
                        let qr = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r * k), k) };
                        let sar = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r * ng), ng) };
                        rms_norm_and_quantize_row(&x[r * k..(r + 1) * k], weight, eps, g, qr, sar);
                    }
                });
                return Self { m, k, g, i8mm_packed: true, q, sa };
            }
            for p in 0..pairs {
                let r0 = p * 2;
                let q_pair = unsafe { core::slice::from_raw_parts_mut(qp.add(r0 * k), 2 * k) };
                let s0 = unsafe { core::slice::from_raw_parts_mut(sp.add(r0 * ng), ng) };
                let s1 = unsafe { core::slice::from_raw_parts_mut(sp.add((r0 + 1) * ng), ng) };
                rms_norm_and_quantize_pair_packed(
                    &x[r0 * k..(r0 + 1) * k],
                    &x[(r0 + 1) * k..(r0 + 2) * k],
                    weight, eps, g, q_pair, s0, s1,
                );
            }
            if m & 1 != 0 {
                let r = m - 1;
                let qr = unsafe { core::slice::from_raw_parts_mut(qp.add(r * k), k) };
                let sar = unsafe { core::slice::from_raw_parts_mut(sp.add(r * ng), ng) };
                rms_norm_and_quantize_row(&x[r * k..(r + 1) * k], weight, eps, g, qr, sar);
            }
            return Self { m, k, g, i8mm_packed: true, q, sa };
        }

        if m >= 16 && par::threads() > 1 {
            struct RawI8(*mut i8);
            unsafe impl Send for RawI8 {}
            unsafe impl Sync for RawI8 {}
            impl RawI8 { #[inline(always)] fn ptr(&self) -> *mut i8 { self.0 } }
            let eff = par::threads().min(m);
            let rq = RawI8(qp);
            let rs = OutPtr(sp);
            par::run_capped(eff, eff, &|ti| {
                let (r0, r1) = split_range(m, ti, eff);
                for r in r0..r1 {
                    let qr = unsafe { core::slice::from_raw_parts_mut(rq.ptr().add(r * k), k) };
                    let sar = unsafe { core::slice::from_raw_parts_mut(rs.ptr().add(r * ng), ng) };
                    rms_norm_and_quantize_row(&x[r * k..(r + 1) * k], weight, eps, g, qr, sar);
                }
            });
            return Self { m, k, g, i8mm_packed: false, q, sa };
        }

        for r in 0..m {
            let qr = unsafe { core::slice::from_raw_parts_mut(qp.add(r * k), k) };
            let sar = unsafe { core::slice::from_raw_parts_mut(sp.add(r * ng), ng) };
            rms_norm_and_quantize_row(&x[r * k..(r + 1) * k], weight, eps, g, qr, sar);
        }
        Self { m, k, g, i8mm_packed: false, q, sa }
    }

    pub fn release(self) {
        if let SmallI8::Heap(v) = self.q {
            pool::give_i8(v);
        }
        if let SmallF32::Heap(v) = self.sa {
            pool::give(v);
        }
    }
}

#[inline(always)]
fn absmax(x: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let n16 = n / 16 * 16;
        let mut p = x.as_ptr();
        let end = p.add(n16);
        let mut m0 = vdupq_n_f32(0.0);
        let mut m1 = m0;
        let mut m2 = m0;
        let mut m3 = m0;
        while p < end {
            m0 = vmaxq_f32(m0, vabsq_f32(vld1q_f32(p)));
            m1 = vmaxq_f32(m1, vabsq_f32(vld1q_f32(p.add(4))));
            m2 = vmaxq_f32(m2, vabsq_f32(vld1q_f32(p.add(8))));
            m3 = vmaxq_f32(m3, vabsq_f32(vld1q_f32(p.add(12))));
            p = p.add(16);
        }
        let mut mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(m0, m1), vmaxq_f32(m2, m3)));
        for &v in &x[n16..] {
            mx = mx.max(v.abs());
        }
        return mx;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::absmax(x);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut mx = 0.0f32;
        for &v in x {
            let a = v.abs();
            if a > mx {
                mx = a;
            }
        }
        mx
    }
}

#[inline(always)]
fn quant8(x: &[f32], inv: f32, out: &mut [i8]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let n16 = n / 16 * 16;
        let vinv = vdupq_n_f32(inv);
        let mut p = x.as_ptr();
        let mut op = out.as_mut_ptr();
        let end = p.add(n16);
        while p < end {
            let a0 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p), vinv));
            let a1 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p.add(4)), vinv));
            let a2 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p.add(8)), vinv));
            let a3 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p.add(12)), vinv));
            let b0 = vcombine_s16(vqmovn_s32(a0), vqmovn_s32(a1));
            let b1 = vcombine_s16(vqmovn_s32(a2), vqmovn_s32(a3));
            let c = vcombine_s8(vqmovn_s16(b0), vqmovn_s16(b1));
            vst1q_s8(op, c);
            p = p.add(16);
            op = op.add(16);
        }
        for i in n16..n {
            out[i] = (x[i] * inv).round().clamp(-127.0, 127.0) as i8;
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::quant8(x, inv, out);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for (o, &v) in out.iter_mut().zip(x) {
            *o = (v * inv).round().clamp(-127.0, 127.0) as i8;
        }
    }
}

/// Quantize a pair of 8-element-multiple slices `(x0, x1)` directly into 2-row interleaved `i8mm` layout:
/// chunk `t` (16 bytes) = `[q0[8t..8t+8] | q1[8t..8t+8]]`! Same instruction count as `quant8`!
#[inline(always)]
fn quant8_pair_i8mm(x0: &[f32], inv0: f32, x1: &[f32], inv1: f32, out_pair: &mut [i8]) {
    debug_assert_eq!(x0.len(), x1.len());
    debug_assert_eq!(out_pair.len(), x0.len() * 2);
    debug_assert_eq!(x0.len() % 8, 0);
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x0.len();
        let vi0 = vdupq_n_f32(inv0);
        let vi1 = vdupq_n_f32(inv1);
        let mut p0 = x0.as_ptr();
        let mut p1 = x1.as_ptr();
        let mut op = out_pair.as_mut_ptr();
        let end = p0.add(n);
        while p0 < end {
            let a0 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p0), vi0));
            let a1 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p0.add(4)), vi0));
            let b0 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p1), vi1));
            let b1 = vcvtnq_s32_f32(vmulq_f32(vld1q_f32(p1.add(4)), vi1));
            let q0 = vqmovn_s16(vcombine_s16(vqmovn_s32(a0), vqmovn_s32(a1)));
            let q1 = vqmovn_s16(vcombine_s16(vqmovn_s32(b0), vqmovn_s32(b1)));
            vst1q_s8(op, vcombine_s8(q0, q1));
            p0 = p0.add(8);
            p1 = p1.add(8);
            op = op.add(16);
        }
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for t in 0..(x0.len() / 8) {
            for j in 0..8 {
                out_pair[t * 16 + j] = (x0[t * 8 + j] * inv0).round().clamp(-127.0, 127.0) as i8;
                out_pair[t * 16 + 8 + j] = (x1[t * 8 + j] * inv1).round().clamp(-127.0, 127.0) as i8;
            }
        }
    }
}

// ============================================================================
// Packed Quantized Weight Matrices (Dot4 8-output panel layout, FP16 scales!)
// ============================================================================

#[inline(always)]
fn read_split_f16_u16(scales_b: &[u8], total_scales: usize, idx: usize) -> u16 {
    u16::from_le_bytes([scales_b[idx], scales_b[total_scales + idx]])
}

#[inline(always)]
fn read_split_f16(scales_b: &[u8], total_scales: usize, idx: usize) -> f32 {
    f16_to_f32(read_split_f16_u16(scales_b, total_scales, idx))
}

/// 4-bit signed weights (`[-7..+7]`) in `Dot4` 8-output panel layout with FP16 scales.
/// Holds BOTH `Q4` (`q = u - 7`, `scale_mul = 1/16`) AND `Q3` (`q = 2*u - 7`, `scale_mul = 1/32`) bit-exact!
pub struct Quant4 {
    pub n: usize,
    pub k: usize,
    pub group: usize,
    /// `1.0 / 16.0` for Q4, `1.0 / 32.0` for Q3.
    pub scale_mul: f32,
    /// True when packed in zero-`vzip` ARMv8.6 `I8mm` 2x8 layout (`[o_{2p}: k0..7 | o_{2p+1}: k0..7]`).
    pub i8mm_layout: bool,
    /// `np * (k * 4)` bytes.
    pub w: Vec<u8>,
    /// `np * (k / group) * 8` raw IEEE-754 FP16 scales (`2 bytes` each — halves scale RAM & bandwidth!).
    pub s: Vec<u16>,
}

const Q3_NIB: [u8; 8] = [
    (-1i8) as u8 & 0x0F, // sgn=0, mag=0 -> -1
    (-3i8) as u8 & 0x0F, // sgn=0, mag=1 -> -3
    (-5i8) as u8 & 0x0F, // sgn=0, mag=2 -> -5
    (-7i8) as u8 & 0x0F, // sgn=0, mag=3 -> -7
    1,                   // sgn=1, mag=0 -> +1
    3,                   // sgn=1, mag=1 -> +3
    5,                   // sgn=1, mag=2 -> +5
    7,                   // sgn=1, mag=3 -> +7
];

/// 128 panels = 1,024 vocab cols -> 24 chunks for 24,576 vocab (EXACTLY divisible by 1, 2, 3, 4, 6, 8 threads!).
pub const LM_CHUNK_NP: usize = 128;
pub const LM_MAX_TOP_K: usize = 8;

#[derive(Clone, Copy)]
pub struct LmChunkStat {
    pub mx: f32,
    pub sum_exp: f64,
    pub top_len: u8,
    pub top: [(f32, u32); LM_MAX_TOP_K],
}

impl LmChunkStat {
    pub const EMPTY: Self = Self {
        mx: f32::NEG_INFINITY,
        sum_exp: 0.0,
        top_len: 0,
        top: [(f32::NEG_INFINITY, 0); LM_MAX_TOP_K],
    };
}

/// Deterministic f64 fold across fixed `0..n_chunks` LM-head chunks (100% bit-identical across thread counts!).
pub fn lm_head_merge_stats(stats: &[LmChunkStat], m: usize, n_chunks: usize, k_top: usize) -> Vec<(f32, Vec<(f32, u32)>)> {
    let k_clamped = k_top.min(LM_MAX_TOP_K);
    let mut results = Vec::with_capacity(m);
    for r in 0..m {
        let mut g_mx = f32::NEG_INFINITY;
        for ci in 0..n_chunks {
            let mx = stats[ci * m + r].mx;
            if mx > g_mx {
                g_mx = mx;
            }
        }
        let mut g_sum = 0.0f64;
        let mut top: Vec<(f32, u32)> = Vec::with_capacity(k_clamped + 1);
        let mut min_top = f32::NEG_INFINITY;
        for ci in 0..n_chunks {
            let st = &stats[ci * m + r];
            if st.sum_exp > 0.0 {
                let diff = (st.mx - g_mx) as f64;
                if diff > -80.0 {
                    g_sum += st.sum_exp * diff.exp();
                }
            }
            for ti in 0..(st.top_len as usize) {
                let (val, idx) = st.top[ti];
                if top.len() < k_clamped || val > min_top {
                    top.push((val, idx));
                    top.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
                    if top.len() > k_clamped {
                        top.pop();
                    }
                    if top.len() == k_clamped {
                        min_top = top[k_clamped - 1].0;
                    }
                }
            }
        }
        results.push((g_mx + (g_sum.ln() as f32), top));
    }
    results
}

impl Quant4 {
    #[inline(always)]
    fn place(o: usize, kk: usize) -> (usize, bool) {
        ((kk / 8) * 32 + (o / 4) * 16 + (o % 4) * 4 + (kk % 4), (kk / 4) % 2 == 1)
    }

    /// Sequential panel-by-panel Q4 repacking (zero random RMWs, zero f16->f32 conversion!).
    pub fn from_q4_raw(n: usize, k: usize, group: usize, raw: &[u8]) -> Result<Self, String> {
        if n == 0 || k == 0 || group == 0 || group > 64 || group % 16 != 0 || k % group != 0 || k % 16 != 0 {
            return Err(String::from("invalid Q4 tensor shape or group size"));
        }
        let ng = k / group;
        let total_scales = n.checked_mul(ng).ok_or_else(|| String::from("Q4 scale count overflow"))?;
        let scales_len = total_scales.checked_mul(2).ok_or_else(|| String::from("Q4 scales len overflow"))?;
        let row_code_bytes = k / 2;
        let codes_len = n.checked_mul(row_code_bytes).ok_or_else(|| String::from("Q4 codes len overflow"))?;
        let expected = scales_len.checked_add(codes_len).ok_or_else(|| String::from("Q4 total len overflow"))?;
        if raw.len() != expected {
            return Err(String::from("Q4 raw byte length mismatch"));
        }
        let scales_b = &raw[..scales_len];
        let codes_b = &raw[scales_len..];

        let np = n.div_ceil(8);
        let pb = k * 4;
        let mut w = vec![0u8; np * pb];
        let mut s = vec![0u16; np * ng * 8];
        let i8mm_layout = path() == Path::I8mm && k % 32 == 0 && group % 32 == 0;
        let k8_cnt = k / 8;
        let k16_cnt = k / 16;

        let pack_range = |jp0: usize, wp_all: &mut [u8], sp_all: &mut [u16]| {
            let panels = wp_all.len() / pb;
            for local_jp in 0..panels {
                let jp = jp0 + local_jp;
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let wp = &mut wp_all[local_jp * pb..(local_jp + 1) * pb];
                let sp = &mut sp_all[local_jp * ng * 8..(local_jp + 1) * ng * 8];

                for o in 0..cols {
                    let j = j0 + o;
                    let crow = &codes_b[j * row_code_bytes..(j + 1) * row_code_bytes];
                    if i8mm_layout {
                        let o_off = (o / 2) * 16 + (o % 2) * 8;
                        for k16 in 0..k16_cnt {
                            let d = k16 * 64 + o_off;
                            let base = k16 * 8;
                            for i in 0..4 {
                                let lo_b = crow[base + i];
                                let hi_b = crow[base + 4 + i];
                                let q_lo0 = ((lo_b & 0x0F).wrapping_sub(7)) & 0x0F;
                                let q_lo1 = (((lo_b >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                                let q_hi0 = ((hi_b & 0x0F).wrapping_sub(7)) & 0x0F;
                                let q_hi1 = (((hi_b >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                                wp[d + 2 * i] = q_lo0 | (q_hi0 << 4);
                                wp[d + 2 * i + 1] = q_lo1 | (q_hi1 << 4);
                            }
                        }
                    } else {
                        let o_off = (o / 4) * 16 + (o % 4) * 4;
                        for k8 in 0..k8_cnt {
                            let b0 = crow[k8 * 4];
                            let b1 = crow[k8 * 4 + 1];
                            let b2 = crow[k8 * 4 + 2];
                            let b3 = crow[k8 * 4 + 3];
                            let q0 = ((b0 & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q1 = (((b0 >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q2 = ((b1 & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q3 = (((b1 >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q4 = ((b2 & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q5 = (((b2 >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q6 = ((b3 & 0x0F).wrapping_sub(7)) & 0x0F;
                            let q7 = (((b3 >> 4) & 0x0F).wrapping_sub(7)) & 0x0F;
                            let d = k8 * 32 + o_off;
                            wp[d] = q0 | (q4 << 4);
                            wp[d + 1] = q1 | (q5 << 4);
                            wp[d + 2] = q2 | (q6 << 4);
                            wp[d + 3] = q3 | (q7 << 4);
                        }
                    }
                    let s_base = j * ng;
                    for c in 0..ng {
                        sp[c * 8 + o] = read_split_f16_u16(scales_b, total_scales, s_base + c);
                    }
                }
            }
        };

        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if n * k >= 2_000_000 && np >= 64 {
            let nt = std::thread::available_parallelism().map(|v| v.get()).unwrap_or(4).min(4);
            let chunk_np = np.div_ceil(nt);
            std::thread::scope(|sc| {
                for (ti, (wc, s_c)) in w.chunks_mut(chunk_np * pb).zip(s.chunks_mut(chunk_np * ng * 8)).enumerate() {
                    let jp0 = ti * chunk_np;
                    let pack = &pack_range;
                    sc.spawn(move || pack(jp0, wc, s_c));
                }
            });
            return Ok(Self { n, k, group, scale_mul: 1.0 / 16.0, i8mm_layout, w, s });
        }
        pack_range(0, &mut w, &mut s);
        Ok(Self { n, k, group, scale_mul: 1.0 / 16.0, i8mm_layout, w, s })
    }

    /// Sequential panel-by-panel Q3 bitplane -> exact signed 4-bit repacking!
    pub fn from_q3_raw(n: usize, k: usize, group: usize, raw: &[u8]) -> Result<Self, String> {
        if n == 0 || k == 0 || group == 0 || group > 64 || group % 16 != 0 || k % group != 0 || k % 16 != 0 {
            return Err(String::from("invalid Q3 tensor shape or group size"));
        }
        let ng = k / group;
        let total_scales = n.checked_mul(ng).ok_or_else(|| String::from("Q3 scale count overflow"))?;
        let scales_len = total_scales.checked_mul(2).ok_or_else(|| String::from("Q3 scales len overflow"))?;
        let nk = n.checked_mul(k).ok_or_else(|| String::from("Q3 elem count overflow"))?;
        let plane_len = nk / 8;
        let planes_len = plane_len.checked_mul(3).ok_or_else(|| String::from("Q3 planes len overflow"))?;
        let expected = scales_len.checked_add(planes_len).ok_or_else(|| String::from("Q3 total len overflow"))?;
        if raw.len() != expected {
            return Err(String::from("Q3 raw byte length mismatch"));
        }
        let scales_b = &raw[..scales_len];
        let p_sgn = &raw[scales_len..scales_len + plane_len];
        let p_m0 = &raw[scales_len + plane_len..scales_len + 2 * plane_len];
        let p_m1 = &raw[scales_len + 2 * plane_len..scales_len + 3 * plane_len];

        let np = n.div_ceil(8);
        let pb = k * 4;
        let mut w = vec![0u8; np * pb];
        let mut s = vec![0u16; np * ng * 8];
        let i8mm_layout = path() == Path::I8mm && k % 32 == 0 && group % 32 == 0;
        let row_bytes = k / 8;
        let k16_cnt = k / 16;

        let pack_range = |jp0: usize, wp_all: &mut [u8], sp_all: &mut [u16]| {
            let panels = wp_all.len() / pb;
            for local_jp in 0..panels {
                let jp = jp0 + local_jp;
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let wp = &mut wp_all[local_jp * pb..(local_jp + 1) * pb];
                let sp = &mut sp_all[local_jp * ng * 8..(local_jp + 1) * ng * 8];

                for o in 0..cols {
                    let j = j0 + o;
                    let r0 = j * row_bytes;
                    if i8mm_layout {
                        let o_off = (o / 2) * 16 + (o % 2) * 8;
                        for k16 in 0..k16_cnt {
                            let idx_lo = r0 + k16 * 2;
                            let idx_hi = idx_lo + 1;
                            let sb_lo = p_sgn[idx_lo];
                            let m0_lo = p_m0[idx_lo];
                            let m1_lo = p_m1[idx_lo];
                            let sb_hi = p_sgn[idx_hi];
                            let m0_hi = p_m0[idx_hi];
                            let m1_hi = p_m1[idx_hi];
                            let d = k16 * 64 + o_off;
                            for m in 0..8 {
                                let lo_idx = (((sb_lo >> m) & 1) << 2) | (((m1_lo >> m) & 1) << 1) | ((m0_lo >> m) & 1);
                                let hi_idx = (((sb_hi >> m) & 1) << 2) | (((m1_hi >> m) & 1) << 1) | ((m0_hi >> m) & 1);
                                wp[d + m] = Q3_NIB[lo_idx as usize] | (Q3_NIB[hi_idx as usize] << 4);
                            }
                        }
                    } else {
                        let o_off = (o / 4) * 16 + (o % 4) * 4;
                        for blk in 0..row_bytes {
                            let sb = p_sgn[r0 + blk];
                            let m0b = p_m0[r0 + blk];
                            let m1b = p_m1[r0 + blk];
                            let d = blk * 32 + o_off;
                            for m in 0..4 {
                                let lo_idx = (((sb >> m) & 1) << 2) | (((m1b >> m) & 1) << 1) | ((m0b >> m) & 1);
                                let m4 = m + 4;
                                let hi_idx = (((sb >> m4) & 1) << 2) | (((m1b >> m4) & 1) << 1) | ((m0b >> m4) & 1);
                                wp[d + m] = Q3_NIB[lo_idx as usize] | (Q3_NIB[hi_idx as usize] << 4);
                            }
                        }
                    }
                    let s_base = j * ng;
                    for c in 0..ng {
                        sp[c * 8 + o] = read_split_f16_u16(scales_b, total_scales, s_base + c);
                    }
                }
            }
        };

        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if n * k >= 2_000_000 && np >= 64 {
            let nt = std::thread::available_parallelism().map(|v| v.get()).unwrap_or(4).min(4);
            let chunk_np = np.div_ceil(nt);
            std::thread::scope(|sc| {
                for (ti, (wc, s_c)) in w.chunks_mut(chunk_np * pb).zip(s.chunks_mut(chunk_np * ng * 8)).enumerate() {
                    let jp0 = ti * chunk_np;
                    let pack = &pack_range;
                    sc.spawn(move || pack(jp0, wc, s_c));
                }
            });
            return Ok(Self { n, k, group, scale_mul: 1.0 / 32.0, i8mm_layout, w, s });
        }
        pack_range(0, &mut w, &mut s);
        Ok(Self { n, k, group, scale_mul: 1.0 / 32.0, i8mm_layout, w, s })
    }

    /// Look up one row `j` directly from packed `Quant4` panels (zero duplicate embedding RAM!).
    pub fn lookup_row(&self, j: usize, out: &mut [f32]) {
        if self.n == 0 || out.len() < self.k {
            return;
        }
        let j = if j < self.n { j } else { 3.min(self.n - 1) };
        let (jp, o) = (j / 8, j % 8);
        let pb = self.k * 4;
        let ng = self.k / self.group;
        let wp = &self.w[jp * pb..(jp + 1) * pb];
        let sp = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
        if self.i8mm_layout {
            let o_off = (o / 2) * 16 + (o % 2) * 8;
            for c in 0..ng {
                let sc = f16_to_f32(sp[c * 8 + o]) * self.scale_mul;
                let k0 = c * self.group;
                let mut kk = k0;
                while kk < k0 + self.group {
                    let base = (kk / 16) * 64 + o_off;
                    for l in 0..8 {
                        let b = wp[base + l];
                        out[kk + l] = (((b << 4) as i8) as f32) * sc;
                        out[kk + 8 + l] = (((b & 0xF0) as i8) as f32) * sc;
                    }
                    kk += 16;
                }
            }
            return;
        }
        for c in 0..ng {
            let sc = f16_to_f32(sp[c * 8 + o]) * self.scale_mul;
            let k0 = c * self.group;
            for kk in k0..k0 + self.group {
                let (bi, hi) = Self::place(o, kk);
                let b = wp[bi];
                let v = (if hi { b & 0xF0 } else { b << 4 }) as i8; // signed * 16
                out[kk] = (v as f32) * sc;
            }
        }
    }

    /// Exact F32 matrix multiply `out (m x n) = a (m x k) * W^T`.
    fn gemm_f32(&self, a: &[f32], m: usize, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let ng = k / g;
        let np = n.div_ceil(8);
        let pb = k * 4;
        let smul = self.scale_mul;
        let work = m * n * k;

        let run_panel = |jp: usize, out_rows: &mut [f32], r0: usize, rows: usize, c0: usize, stride: usize| {
            let j0 = jp * 8;
            let cols = 8.min(n - j0);
            let wp = &self.w[jp * pb..(jp + 1) * pb];
            let sp = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
            #[cfg(all(target_arch = "x86_64", feature = "std"))]
            if cols == 8 && rows > 0 && x86::backend() == x86::Backend::Exact {
                let panel = x86::Panel {
                    w: wp,
                    scales: sp,
                    group: g,
                    mul: self.scale_mul,
                };
                panel.exact::<false>(
                    &a[r0 * k..(r0 + rows) * k],
                    k,
                    rows,
                    [0.; 4],
                    &mut out_rows[j0 - c0..],
                    stride,
                );
                return;
            }
            for r in 0..rows {
                let ar = &a[(r0 + r) * k..(r0 + r + 1) * k];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut gacc = [0.0f32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 8) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                let mut s0 = 0.0f32;
                                for l in 0..4 {
                                    let b = wp[p0 + l];
                                    let lo = ((b << 4) as i8) as f32;
                                    let hi = ((b & 0xF0) as i8) as f32;
                                    s0 += lo * ar[kk + l] + hi * ar[kk + 4 + l];
                                }
                                gacc[o] += s0;
                            }
                        }
                        kk += 8;
                    }
                    let sc = &sp[c * 8..c * 8 + 8];
                    for o in 0..8 {
                        acc[o] += gacc[o] * (f16_to_f32(sc[o]) * smul);
                    }
                }
                let oo = r * stride + j0 - c0;
                out_rows[oo..oo + cols].copy_from_slice(&acc[..cols]);
            }
        };

        let eff = par::active_threads(work);
        if eff > 1 && m < 2 * eff && np >= 2 * eff {
            let pg = np.div_ceil(2 * eff);
            let parts = par::map(np.div_ceil(pg), work, |grp| {
                let (jp0, jp1) = (grp * pg, (grp * pg + pg).min(np));
                let w_cols = (jp1 - jp0) * 8;
                let mut o = vec![0.0f32; m * w_cols];
                for jp in jp0..jp1 {
                    run_panel(jp, &mut o, 0, m, jp0 * 8, w_cols);
                }
                o
            });
            for (grp, o) in parts.iter().enumerate() {
                let j0 = grp * pg * 8;
                let w_cols = o.len() / m;
                let c = w_cols.min(n - j0);
                for r in 0..m {
                    out[r * n + j0..r * n + j0 + c].copy_from_slice(&o[r * w_cols..r * w_cols + c]);
                }
            }
            return;
        }
        let mb = par::block_rows(m, 32);
        par::chunks_mut(out, mb * n, work, |blk, out_c| {
            let r0 = blk * mb;
            let rows = out_c.len() / n;
            for jp in 0..np {
                run_panel(jp, out_c, r0, rows, 0, n);
            }
        });
    }

    #[inline(always)]
    pub fn lm_n_chunks(&self) -> usize {
        self.n.div_ceil(8).div_ceil(LM_CHUNK_NP)
    }

    /// Compute LM-head LSE + inline top-k for chunks `c0..c1` (zero barrier, zero heap alloc for `m <= 4`!).
    pub fn lm_head_chunk_range(
        &self,
        act_q: &[i8],
        act_sa: &[f32],
        m: usize,
        c0: usize,
        c1: usize,
        k_top: usize,
        stats_out: &mut [LmChunkStat],
    ) {
        let n = self.n;
        let np = n.div_ceil(8);
        let k_clamped = k_top.min(LM_MAX_TOP_K);
        let mut stack_buf = [0.0f32; 4 * LM_CHUNK_NP * 8];
        let mut heap_buf: Vec<f32> = Vec::new();
        let buf: &mut [f32] = if m <= 4 {
            &mut stack_buf[..m * LM_CHUNK_NP * 8]
        } else {
            heap_buf.resize(m * LM_CHUNK_NP * 8, 0.0);
            &mut heap_buf
        };
        for ci in c0..c1 {
            let jp0 = ci * LM_CHUNK_NP;
            let jp1 = (jp0 + LM_CHUNK_NP).min(np);
            let j0 = jp0 * 8;
            let w_cols = (jp1 - jp0) * 8;
            let valid_cols = w_cols.min(n - j0);
            self.block_int(act_q, act_sa, m, jp0, jp1, &mut buf[..m * w_cols], j0, w_cols);
            for r in 0..m {
                let row = &buf[r * w_cols..r * w_cols + valid_cols];
                let mut top = [(f32::NEG_INFINITY, 0u32); LM_MAX_TOP_K];
                let (mx, sum_exp, top_len) = lse_and_topk_chunk_inline(row, j0, j0 == 0, k_clamped, &mut top);
                stats_out[ci * m + r] = LmChunkStat { mx, sum_exp, top_len: top_len as u8, top };
            }
        }
    }

    /// Compute greedy argmax (skipping `PAD_ID = 0`) for chunks `c0..c1` (`m == 1`, zero barrier, zero heap!).
    pub fn lm_head_argmax_chunk_range(
        &self,
        act_q: &[i8],
        act_sa: &[f32],
        c0: usize,
        c1: usize,
        bests_out: &mut [(f32, u32)],
    ) {
        let n = self.n;
        let np = n.div_ceil(8);
        let mut stack_buf = [0.0f32; LM_CHUNK_NP * 8];
        let buf = &mut stack_buf[..];
        for ci in c0..c1 {
            let jp0 = ci * LM_CHUNK_NP;
            let jp1 = (jp0 + LM_CHUNK_NP).min(np);
            let j0 = jp0 * 8;
            let w_cols = (jp1 - jp0) * 8;
            let valid_cols = w_cols.min(n - j0);
            self.block_int(act_q, act_sa, 1, jp0, jp1, &mut buf[..w_cols], j0, w_cols);
            let start = usize::from(j0 == 0);
            let mut bv = f32::NEG_INFINITY;
            let mut bi = 2u32;
            for i in start..valid_cols {
                let v = buf[i];
                if v > bv {
                    bv = v;
                    bi = (j0 + i) as u32;
                }
            }
            bests_out[ci] = (bv, bi);
        }
    }

    /// Fused `out = a * W^T` + `lse_and_topk_skip_pad` (ZERO full logits buffer, ZERO per-chunk heap allocs, 100% thread-deterministic!).
    pub fn gemm_act_lse_topk(&self, act: &ActRows, k_top: usize) -> Vec<(f32, Vec<(f32, u32)>)> {
        let (n, k, g) = (self.n, self.k, self.group);
        let m = act.m;
        debug_assert_eq!(act.k, k);
        debug_assert_eq!(act.g, g);
        let n_chunks = self.lm_n_chunks();
        let work = m * n * k;
        let eff = par::active_threads(work).min(n_chunks);

        let mut stats_stack = [LmChunkStat::EMPTY; 96]; // 24 chunks x 4 beams = 96 -> ZERO heap alloc!
        let mut stats_heap: Vec<LmChunkStat> = Vec::new();
        let stats: &mut [LmChunkStat] = if n_chunks * m <= stats_stack.len() {
            &mut stats_stack[..n_chunks * m]
        } else {
            stats_heap.resize(n_chunks * m, LmChunkStat::EMPTY);
            &mut stats_heap
        };

        if eff > 1 && n_chunks >= 2 {
            struct StatPtr(*mut LmChunkStat);
            unsafe impl Send for StatPtr {}
            unsafe impl Sync for StatPtr {}
            impl StatPtr {
                #[inline(always)]
                fn ptr(&self) -> *mut LmChunkStat { self.0 }
            }
            let sp = StatPtr(stats.as_mut_ptr());
            par::run_capped(eff, eff, &|ti| {
                let (c0, c1) = split_range(n_chunks, ti, eff);
                let out_all = unsafe { core::slice::from_raw_parts_mut(sp.ptr(), n_chunks * m) };
                self.lm_head_chunk_range(&act.q, &act.sa, m, c0, c1, k_top, out_all);
            });
        } else {
            self.lm_head_chunk_range(&act.q, &act.sa, m, 0, n_chunks, k_top, stats);
        }

        lm_head_merge_stats(stats, m, n_chunks, k_top)
    }

    /// Fused `argmax(a * W^T)` skipping `PAD_ID = 0` for `m == 1` greedy decode (ZERO logits buffer, ZERO `exp`, ZERO heap!).
    pub fn gemm_act_argmax(&self, act: &ActRows) -> u32 {
        let (n, k, g) = (self.n, self.k, self.group);
        debug_assert_eq!(act.m, 1);
        debug_assert_eq!(act.k, k);
        debug_assert_eq!(act.g, g);
        let n_chunks = self.lm_n_chunks();
        let work = n * k;
        let eff = par::active_threads(work).min(n_chunks);
        let mut bests_stack = [(f32::NEG_INFINITY, 2u32); 32];
        let mut bests_heap: Vec<(f32, u32)> = Vec::new();
        let bests: &mut [(f32, u32)] = if n_chunks <= bests_stack.len() {
            &mut bests_stack[..n_chunks]
        } else {
            bests_heap.resize(n_chunks, (f32::NEG_INFINITY, 2u32));
            &mut bests_heap
        };

        if eff > 1 && n_chunks >= 2 {
            struct BestPtr(*mut (f32, u32));
            unsafe impl Send for BestPtr {}
            unsafe impl Sync for BestPtr {}
            impl BestPtr {
                #[inline(always)]
                fn ptr(&self) -> *mut (f32, u32) { self.0 }
            }
            let bp = BestPtr(bests.as_mut_ptr());
            par::run_capped(eff, eff, &|ti| {
                let (c0, c1) = split_range(n_chunks, ti, eff);
                let out_all = unsafe { core::slice::from_raw_parts_mut(bp.ptr(), n_chunks) };
                self.lm_head_argmax_chunk_range(&act.q, &act.sa, c0, c1, out_all);
            });
        } else {
            self.lm_head_argmax_chunk_range(&act.q, &act.sa, 0, n_chunks, bests);
        }

        let mut best_v = f32::NEG_INFINITY;
        let mut best_i = 2u32;
        for &(v, i) in bests.iter() {
            if v > best_v {
                best_v = v;
                best_i = i;
            }
        }
        best_i
    }

    pub fn gemm_act(&self, act: &ActRows, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let m = act.m;
        debug_assert_eq!(act.k, k);
        debug_assert_eq!(act.g, g);
        debug_assert_eq!(out.len(), m * n);
        let np = n.div_ceil(8);
        let work = m * n * k;
        let eff = par::active_threads(work).min(np / 2).max(1);

        if eff > 1 && np >= 2 * eff {
            let out_p = OutPtr(out.as_mut_ptr());
            let n_tasks = if m >= 16 { (3 * eff).min(np / 2).max(eff) } else { eff };
            par::run_capped(n_tasks, eff, &|ti| {
                let (jp0, jp1) = split_even_panels(np, ti, n_tasks);
                if jp0 < jp1 {
                    let o_slice = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), m * n) };
                    self.block_int(&act.q, &act.sa, m, jp0, jp1, o_slice, 0, n);
                }
            });
            return;
        }
        self.block_int(&act.q, &act.sa, m, 0, np, out, 0, n);
    }

    #[inline(never)]
    fn block_int(&self, q: &[i8], sa: &[f32], rows: usize, jp0: usize, jp1: usize, out: &mut [f32], c0: usize, stride: usize) {
        let (n, k, g) = (self.n, self.k, self.group);
        let ng = k / g;
        let pb = k * 4;
        let smul = self.scale_mul;
        let p = path();
        let mut jp = jp0;

        #[cfg(target_arch = "aarch64")]
        if p == Path::I8mm && self.i8mm_layout {
            if rows == 1 {
                while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                    let j0 = jp * 8;
                    unsafe {
                        neon::mmla4_2p_m1(
                            q.as_ptr(), sa.as_ptr(),
                            self.w[jp * pb..].as_ptr(), self.w[(jp + 1) * pb..].as_ptr(),
                            self.s[jp * ng * 8..].as_ptr(), self.s[(jp + 1) * ng * 8..].as_ptr(),
                            smul, k, ng, g,
                            out[j0 - c0..].as_mut_ptr(),
                        );
                    }
                    jp += 2;
                }
            } else if rows == 4 && g == 64 && ng <= 32 {
                let jp_end = jp1.min(n / 8);
                if jp < jp_end {
                    let n_panels = jp_end - jp;
                    let j0 = jp * 8;
                    unsafe {
                        neon::mmla4_r4_panels_g64_fast(
                            q.as_ptr(), sa.as_ptr(),
                            self.w[jp * pb..].as_ptr(), self.s[jp * ng * 8..].as_ptr(),
                            smul, k, ng, n_panels,
                            out[j0 - c0..].as_mut_ptr(), stride,
                        );
                    }
                    jp = jp_end;
                }
            }
            while jp < jp1 {
                let w = &self.w[jp * pb..(jp + 1) * pb];
                let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                if cols == 8 {
                    unsafe {
                        neon::panel4_i8mm_fast(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel4_i8mm_fast(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
            }
            return;
        }

        #[cfg(target_arch = "aarch64")]
        if (p == Path::Dot || p == Path::I8mm) && rows == 1 {
            // 4 panels = 32 outputs at once (8 accumulators, 25 regs, ZERO spills!)
            while jp + 4 <= jp1 && (jp + 4) * 8 <= n {
                let j0 = jp * 8;
                unsafe {
                    neon::dot4_4p_m1(
                        q.as_ptr(),
                        sa.as_ptr(),
                        self.w[jp * pb..].as_ptr(),
                        self.w[(jp + 1) * pb..].as_ptr(),
                        self.w[(jp + 2) * pb..].as_ptr(),
                        self.w[(jp + 3) * pb..].as_ptr(),
                        self.s[jp * ng * 8..].as_ptr(),
                        self.s[(jp + 1) * ng * 8..].as_ptr(),
                        self.s[(jp + 2) * ng * 8..].as_ptr(),
                        self.s[(jp + 3) * ng * 8..].as_ptr(),
                        smul, k, ng, g,
                        out[j0 - c0..].as_mut_ptr(),
                    );
                }
                jp += 4;
            }
            while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                let j0 = jp * 8;
                unsafe {
                    neon::dot4_2p::<1>(
                        q.as_ptr(), sa.as_ptr(),
                        self.w[jp * pb..].as_ptr(), self.w[(jp + 1) * pb..].as_ptr(),
                        self.s[jp * ng * 8..].as_ptr(), self.s[(jp + 1) * ng * 8..].as_ptr(),
                        smul, k, ng, g,
                        out[j0 - c0..].as_mut_ptr(), stride,
                    );
                }
                jp += 2;
            }
        }

        #[cfg(target_arch = "aarch64")]
        if p == Path::Dot && rows >= 2 {
            // 2 panels (16 outputs) across ALL rows >= 2 (beam=2, beam=4, AND full Encoder!)
            while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                let j0 = jp * 8;
                let w0 = self.w[jp * pb..].as_ptr();
                let w1 = self.w[(jp + 1) * pb..].as_ptr();
                let sw0 = self.s[jp * ng * 8..].as_ptr();
                let sw1 = self.s[(jp + 1) * ng * 8..].as_ptr();
                let mut r = 0;
                unsafe {
                    let op = out[j0 - c0..].as_mut_ptr();
                    while r + 4 <= rows {
                        neon::dot4_2p_r4(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                        r += 4;
                    }
                    if r + 2 <= rows {
                        neon::dot4_2p::<2>(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                        r += 2;
                    }
                    if r < rows {
                        neon::dot4_2p::<1>(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                    }
                }
                jp += 2;
            }
        }

        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let mut asum_stack = [0i32; 512];
        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let mut asum_heap: Vec<i32> = Vec::new();
        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let asum_slice: &[i32] = if p == Path::Wasm {
            let need = rows * ng;
            let dst: &mut [i32] = if need <= asum_stack.len() {
                &mut asum_stack[..need]
            } else {
                asum_heap.resize(need, 0);
                &mut asum_heap
            };
            unsafe { wasm_simd::compute_group_sums(q.as_ptr(), rows, k, ng, g, dst.as_mut_ptr()); }
            dst
        } else {
            &[]
        };

        while jp < jp1 {
            let w = &self.w[jp * pb..(jp + 1) * pb];
            let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
            let j0 = jp * 8;
            let cols = 8.min(n - j0);
            #[cfg(all(target_arch = "x86_64", feature = "std"))]
            if cols == 8 && rows > 0 && !self.i8mm_layout && x86::is_integer() {
                let panel = x86::Panel {
                    w,
                    scales: sw,
                    group: g,
                    mul: smul,
                };
                panel.integer::<false>(
                    q,
                    sa,
                    k,
                    rows,
                    (&x86::NIBBLES, &x86::NIBBLES),
                    &mut out[j0 - c0..],
                    stride,
                );
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::I8mm {
                if cols == 8 {
                    unsafe {
                        neon::panel4_i8mm(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel4_i8mm(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::Dot {
                if cols == 8 {
                    unsafe {
                        neon::panel4(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel4(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::Neon {
                if cols == 8 {
                    unsafe {
                        neon::panel4_plain(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel4_plain(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            if p == Path::Wasm {
                #[cfg(target_feature = "relaxed-simd")]
                let asum_p = asum_slice.as_ptr();
                if cols == 8 {
                    unsafe {
                        #[cfg(target_feature = "relaxed-simd")]
                        wasm_simd::panel4_relaxed(q.as_ptr(), sa.as_ptr(), asum_p, rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                        #[cfg(not(target_feature = "relaxed-simd"))]
                        wasm_simd::panel4(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        #[cfg(target_feature = "relaxed-simd")]
                        wasm_simd::panel4_relaxed(q.as_ptr(), sa.as_ptr(), asum_p, rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                        #[cfg(not(target_feature = "relaxed-simd"))]
                        wasm_simd::panel4(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            // Portable scalar int8 fallback (matches ARM64 sdot/smmla bit-for-bit!)
            let _ = p;
            for r in 0..rows {
                let qr = &q[r * k..(r + 1) * k];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut idot = [0i32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 8) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                let mut s0 = 0i32;
                                for l in 0..4 {
                                    let b = w[p0 + l];
                                    let lo = (b << 4) as i8;
                                    let hi = (b & 0xF0) as i8;
                                    s0 += (lo as i32) * (qr[kk + l] as i32) + (hi as i32) * (qr[kk + 4 + l] as i32);
                                }
                                idot[o] += s0;
                            }
                        }
                        kk += 8;
                    }
                    let ax = sa[r * ng + c] * smul;
                    for o in 0..8 {
                        acc[o] += (idot[o] as f32) * (f16_to_f32(sw[c * 8 + o]) * ax);
                    }
                }
                let oo = r * stride + j0 - c0;
                out[oo..oo + cols].copy_from_slice(&acc[..cols]);
            }
            jp += 1;
        }
    }
}

/// 2-bit Learned 4-Level LUT (`{-1, -b, +b, +1}`) in `Dot4` 8-output panel layout with FP16 scales.
pub struct Quant2Lut {
    pub n: usize,
    pub k: usize,
    pub group: usize,
    pub lut_f32: [f32; 4], // exact [-1.0, -b, +b, +1.0]
    pub scale_mul: f32,    // 1.0 / lut_m
    /// True when packed in zero-`vzip` ARMv8.6 `I8mm` 2x8 layout (`32 k` per 64-byte block).
    pub i8mm_layout: bool,
    /// Dual-LUT low table: `lut_i8[i] = base[i & 3]` (4x repeating [-M,-B,+B,+M]) for `vqtbl1q_s8`!
    pub lut_i8: [i8; 16],
    /// Dual-LUT high table: `lut_hi[i] = base[(i >> 2) & 3]` for zero-shift odd-pair `vqtbl1q_s8`!
    pub lut_hi: [i8; 16],
    #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
    pub lut_u7: [u8; 16],
    #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
    pub lut_u7_hi: [u8; 16],
    #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
    pub u7_off: i32,
    #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
    pub u7_smul: f32,
    /// `np * (k * 2)` bytes.
    pub w: Vec<u8>,
    /// `np * (k / group) * 8` raw IEEE-754 FP16 scales (`2 bytes` each).
    pub s: Vec<u16>,
}

impl Quant2Lut {
    /// Sequential panel-by-panel Q2-LUT repacking (10x faster than bit-by-bit scatter!).
    pub fn from_q2lut_raw(n: usize, k: usize, group: usize, raw: &[u8]) -> Result<Self, String> {
        if n == 0 || k == 0 || group == 0 || group > 64 || group % 16 != 0 || k % group != 0 || k % 16 != 0 {
            return Err(String::from("invalid Q2Lut tensor shape or group size"));
        }
        let ng = k / group;
        let total_scales = n.checked_mul(ng).ok_or_else(|| String::from("Q2Lut scale count overflow"))?;
        let scales_len = total_scales.checked_mul(2).ok_or_else(|| String::from("Q2Lut scales len overflow"))?;
        let row_code_bytes = k / 4;
        let codes_len = n.checked_mul(row_code_bytes).ok_or_else(|| String::from("Q2Lut codes len overflow"))?;
        let expected = scales_len
            .checked_add(codes_len)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| String::from("Q2Lut total len overflow"))?;
        if raw.len() != expected {
            return Err(String::from("Q2Lut raw byte length mismatch"));
        }

        let b = f16_to_f32(u16::from_le_bytes([raw[0], raw[1]]));
        let lut_f32 = [-1.0, -b, b, 1.0];
        let (m_i8, b_i8) = best_lut_i8(b);
        let scale_mul = 1.0 / (m_i8 as f32);
        let base = [-m_i8, -b_i8, b_i8, m_i8];
        let mut lut_i8 = [0i8; 16];
        let mut lut_hi = [0i8; 16];
        for i in 0..16 {
            lut_i8[i] = base[i & 3];
            lut_hi[i] = base[(i >> 2) & 3];
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let (lut_u7, lut_u7_hi, u7_off, u7_smul) = {
            let mut best_m = 63i32;
            let mut best_bi = (b * 63.0).round() as i32;
            let mut best_err = f32::INFINITY;
            for m in 50..=63i32 {
                let bi = (b * (m as f32)).round().clamp(0.0, m as f32) as i32;
                let err = ((bi as f32) / (m as f32) - b).abs();
                if err < best_err {
                    best_err = err;
                    best_m = m;
                    best_bi = bi;
                }
            }
            let ubase = [0u8, (best_m - best_bi) as u8, (best_m + best_bi) as u8, (2 * best_m) as u8];
            let mut tbl = [0u8; 16];
            let mut tbl_hi = [0u8; 16];
            for i in 0..16 {
                tbl[i] = ubase[i & 3];
                tbl_hi[i] = ubase[(i >> 2) & 3];
            }
            (tbl, tbl_hi, best_m, 1.0 / (best_m as f32))
        };

        let scales_b = &raw[2..2 + scales_len];
        let codes_b = &raw[2 + scales_len..];

        let np = n.div_ceil(8);
        let pb = k * 2;
        let mut w = vec![0u8; np * pb];
        let mut s = vec![0u16; np * ng * 8];
        let i8mm_layout = path() == Path::I8mm && k % 32 == 0 && group % 32 == 0;
        let k16_cnt = k / 16;
        let k32_cnt = k / 32;

        let pack_range = |jp0: usize, wp_all: &mut [u8], sp_all: &mut [u16]| {
            let panels = wp_all.len() / pb;
            for local_jp in 0..panels {
                let jp = jp0 + local_jp;
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let wp = &mut wp_all[local_jp * pb..(local_jp + 1) * pb];
                let sp = &mut sp_all[local_jp * ng * 8..(local_jp + 1) * ng * 8];

                for o in 0..cols {
                    let j = j0 + o;
                    let crow = &codes_b[j * row_code_bytes..(j + 1) * row_code_bytes];
                    if i8mm_layout {
                        let o_off = (o / 2) * 16 + (o % 2) * 8;
                        for k32 in 0..k32_cnt {
                            let b0 = crow[k32 * 8];
                            let b1 = crow[k32 * 8 + 1];
                            let b2 = crow[k32 * 8 + 2];
                            let b3 = crow[k32 * 8 + 3];
                            let b4 = crow[k32 * 8 + 4];
                            let b5 = crow[k32 * 8 + 5];
                            let b6 = crow[k32 * 8 + 6];
                            let b7 = crow[k32 * 8 + 7];
                            let d = k32 * 64 + o_off;
                            for l in 0..4 {
                                let sh = l * 2;
                                wp[d + l] = ((b0 >> sh) & 3)
                                    | (((b2 >> sh) & 3) << 2)
                                    | (((b4 >> sh) & 3) << 4)
                                    | (((b6 >> sh) & 3) << 6);
                                wp[d + 4 + l] = ((b1 >> sh) & 3)
                                    | (((b3 >> sh) & 3) << 2)
                                    | (((b5 >> sh) & 3) << 4)
                                    | (((b7 >> sh) & 3) << 6);
                            }
                        }
                    } else {
                        let o_off = (o / 4) * 16 + (o % 4) * 4;
                        for k16 in 0..k16_cnt {
                            let c0 = crow[k16 * 4];
                            let c1 = crow[k16 * 4 + 1];
                            let c2 = crow[k16 * 4 + 2];
                            let c3 = crow[k16 * 4 + 3];
                            let d = k16 * 32 + o_off;
                            wp[d] = (c0 & 3) | ((c1 & 3) << 2) | ((c2 & 3) << 4) | ((c3 & 3) << 6);
                            wp[d + 1] = ((c0 >> 2) & 3)
                                | (((c1 >> 2) & 3) << 2)
                                | (((c2 >> 2) & 3) << 4)
                                | (((c3 >> 2) & 3) << 6);
                            wp[d + 2] = ((c0 >> 4) & 3)
                                | (((c1 >> 4) & 3) << 2)
                                | (((c2 >> 4) & 3) << 4)
                                | (((c3 >> 4) & 3) << 6);
                            wp[d + 3] = (c0 >> 6) | ((c1 >> 6) << 2) | ((c2 >> 6) << 4) | ((c3 >> 6) << 6);
                        }
                    }
                    let s_base = j * ng;
                    for c in 0..ng {
                        sp[c * 8 + o] = read_split_f16_u16(scales_b, total_scales, s_base + c);
                    }
                }
            }
        };

        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if n * k >= 2_000_000 && np >= 64 {
            let nt = std::thread::available_parallelism().map(|v| v.get()).unwrap_or(4).min(4);
            let chunk_np = np.div_ceil(nt);
            std::thread::scope(|sc| {
                for (ti, (wc, s_c)) in w.chunks_mut(chunk_np * pb).zip(s.chunks_mut(chunk_np * ng * 8)).enumerate() {
                    let jp0 = ti * chunk_np;
                    let pack = &pack_range;
                    sc.spawn(move || pack(jp0, wc, s_c));
                }
            });
            return Ok(Self { n, k, group, lut_f32, scale_mul, i8mm_layout, lut_i8, lut_hi, w, s });
        }
        pack_range(0, &mut w, &mut s);
        Ok(Self {
            n,
            k,
            group,
            lut_f32,
            scale_mul,
            i8mm_layout,
            lut_i8,
            lut_hi,
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            lut_u7,
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            lut_u7_hi,
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            u7_off,
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            u7_smul,
            w,
            s,
        })
    }

    fn gemm_f32(&self, a: &[f32], m: usize, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let ng = k / g;
        let np = n.div_ceil(8);
        let pb = k * 2;
        let lut = self.lut_f32;
        let work = m * n * k;

        let run_panel = |jp: usize, out_rows: &mut [f32], r0: usize, rows: usize, c0: usize, stride: usize| {
            let j0 = jp * 8;
            let cols = 8.min(n - j0);
            let wp = &self.w[jp * pb..(jp + 1) * pb];
            let sp = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
            #[cfg(all(target_arch = "x86_64", feature = "std"))]
            if cols == 8 && rows > 0 && x86::backend() == x86::Backend::Exact {
                let panel = x86::Panel {
                    w: wp,
                    scales: sp,
                    group: g,
                    mul: self.scale_mul,
                };
                panel.exact::<true>(
                    &a[r0 * k..(r0 + rows) * k],
                    k,
                    rows,
                    lut,
                    &mut out_rows[j0 - c0..],
                    stride,
                );
                return;
            }
            for r in 0..rows {
                let ar = &a[(r0 + r) * k..(r0 + r + 1) * k];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut gacc = [0.0f32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 16) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                let mut s0 = 0.0f32;
                                for l in 0..4 {
                                    let b = wp[p0 + l];
                                    s0 += lut[(b & 3) as usize] * ar[kk + l]
                                        + lut[((b >> 2) & 3) as usize] * ar[kk + 4 + l]
                                        + lut[((b >> 4) & 3) as usize] * ar[kk + 8 + l]
                                        + lut[(b >> 6) as usize] * ar[kk + 12 + l];
                                }
                                gacc[o] += s0;
                            }
                        }
                        kk += 16;
                    }
                    let sc = &sp[c * 8..c * 8 + 8];
                    for o in 0..8 {
                        acc[o] += gacc[o] * f16_to_f32(sc[o]);
                    }
                }
                let oo = r * stride + j0 - c0;
                out_rows[oo..oo + cols].copy_from_slice(&acc[..cols]);
            }
        };

        let eff = par::active_threads(work);
        if eff > 1 && m < 2 * eff && np >= 2 * eff {
            let pg = np.div_ceil(2 * eff);
            let parts = par::map(np.div_ceil(pg), work, |grp| {
                let (jp0, jp1) = (grp * pg, (grp * pg + pg).min(np));
                let w_cols = (jp1 - jp0) * 8;
                let mut o = vec![0.0f32; m * w_cols];
                for jp in jp0..jp1 {
                    run_panel(jp, &mut o, 0, m, jp0 * 8, w_cols);
                }
                o
            });
            for (grp, o) in parts.iter().enumerate() {
                let j0 = grp * pg * 8;
                let w_cols = o.len() / m;
                let c = w_cols.min(n - j0);
                for r in 0..m {
                    out[r * n + j0..r * n + j0 + c].copy_from_slice(&o[r * w_cols..r * w_cols + c]);
                }
            }
            return;
        }
        let mb = par::block_rows(m, 32);
        par::chunks_mut(out, mb * n, work, |blk, out_c| {
            let r0 = blk * mb;
            let rows = out_c.len() / n;
            for jp in 0..np {
                run_panel(jp, out_c, r0, rows, 0, n);
            }
        });
    }

    pub fn gemm_act(&self, act: &ActRows, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let m = act.m;
        debug_assert_eq!(act.k, k);
        debug_assert_eq!(act.g, g);
        debug_assert_eq!(out.len(), m * n);
        let np = n.div_ceil(8);
        let work = m * n * k;
        let eff = par::active_threads(work).min(np / 2).max(1);

        if eff > 1 && np >= 2 * eff {
            let out_p = OutPtr(out.as_mut_ptr());
            let n_tasks = if m >= 16 { (3 * eff).min(np / 2).max(eff) } else { eff };
            par::run_capped(n_tasks, eff, &|ti| {
                let (jp0, jp1) = split_even_panels(np, ti, n_tasks);
                if jp0 < jp1 {
                    let o_slice = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), m * n) };
                    self.block_int(&act.q, &act.sa, m, jp0, jp1, o_slice, 0, n);
                }
            });
            return;
        }
        self.block_int(&act.q, &act.sa, m, 0, np, out, 0, n);
    }

    #[inline(never)]
    fn block_int(&self, q: &[i8], sa: &[f32], rows: usize, jp0: usize, jp1: usize, out: &mut [f32], c0: usize, stride: usize) {
        let (n, k, g) = (self.n, self.k, self.group);
        let ng = k / g;
        let pb = k * 2;
        let smul = self.scale_mul;
        let p = path();
        let mut jp = jp0;

        #[cfg(target_arch = "aarch64")]
        if p == Path::I8mm && self.i8mm_layout {
            if rows == 1 {
                while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                    let j0 = jp * 8;
                    unsafe {
                        neon::mmla2_2p_m1(
                            q.as_ptr(), sa.as_ptr(),
                            self.w[jp * pb..].as_ptr(), self.w[(jp + 1) * pb..].as_ptr(),
                            self.s[jp * ng * 8..].as_ptr(), self.s[(jp + 1) * ng * 8..].as_ptr(),
                            &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            out[j0 - c0..].as_mut_ptr(),
                        );
                    }
                    jp += 2;
                }
            } else if rows == 4 && g == 64 && ng <= 32 {
                let jp_end = jp1.min(n / 8);
                if jp < jp_end {
                    let n_panels = jp_end - jp;
                    let j0 = jp * 8;
                    unsafe {
                        neon::mmla2_r4_panels_g64_fast(
                            q.as_ptr(), sa.as_ptr(),
                            self.w[jp * pb..].as_ptr(), self.s[jp * ng * 8..].as_ptr(),
                            &self.lut_i8, &self.lut_hi, smul, k, ng, n_panels,
                            out[j0 - c0..].as_mut_ptr(), stride,
                        );
                    }
                    jp = jp_end;
                }
            }
            while jp < jp1 {
                let w = &self.w[jp * pb..(jp + 1) * pb];
                let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                if cols == 8 {
                    unsafe {
                        neon::panel2_i8mm_fast(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel2_i8mm_fast(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
            }
            return;
        }

        #[cfg(target_arch = "aarch64")]
        if (p == Path::Dot || p == Path::I8mm) && rows == 1 {
            while jp + 4 <= jp1 && (jp + 4) * 8 <= n {
                let j0 = jp * 8;
                unsafe {
                    neon::dot2_4p_m1(
                        q.as_ptr(),
                        sa.as_ptr(),
                        self.w[jp * pb..].as_ptr(),
                        self.w[(jp + 1) * pb..].as_ptr(),
                        self.w[(jp + 2) * pb..].as_ptr(),
                        self.w[(jp + 3) * pb..].as_ptr(),
                        self.s[jp * ng * 8..].as_ptr(),
                        self.s[(jp + 1) * ng * 8..].as_ptr(),
                        self.s[(jp + 2) * ng * 8..].as_ptr(),
                        self.s[(jp + 3) * ng * 8..].as_ptr(),
                        &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                        out[j0 - c0..].as_mut_ptr(),
                    );
                }
                jp += 4;
            }
            while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                let j0 = jp * 8;
                unsafe {
                    neon::dot2_2p::<1>(
                        q.as_ptr(), sa.as_ptr(),
                        self.w[jp * pb..].as_ptr(), self.w[(jp + 1) * pb..].as_ptr(),
                        self.s[jp * ng * 8..].as_ptr(), self.s[(jp + 1) * ng * 8..].as_ptr(),
                        &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                        out[j0 - c0..].as_mut_ptr(), stride,
                    );
                }
                jp += 2;
            }
        }

        #[cfg(target_arch = "aarch64")]
        if p == Path::Dot && rows >= 2 {
            // 2 panels (16 outputs) across ALL rows >= 2 (beam=2, beam=4, AND full Encoder!)
            while jp + 2 <= jp1 && (jp + 2) * 8 <= n {
                let j0 = jp * 8;
                let w0 = self.w[jp * pb..].as_ptr();
                let w1 = self.w[(jp + 1) * pb..].as_ptr();
                let sw0 = self.s[jp * ng * 8..].as_ptr();
                let sw1 = self.s[(jp + 1) * ng * 8..].as_ptr();
                let mut r = 0;
                unsafe {
                    let op = out[j0 - c0..].as_mut_ptr();
                    while r + 4 <= rows {
                        neon::dot2_2p_r4(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                        r += 4;
                    }
                    if r + 2 <= rows {
                        neon::dot2_2p::<2>(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                        r += 2;
                    }
                    if r < rows {
                        neon::dot2_2p::<1>(
                            q.as_ptr().add(r * k), sa.as_ptr().add(r * ng),
                            w0, w1, sw0, sw1, &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            op.add(r * stride), stride,
                        );
                    }
                }
                jp += 2;
            }
        }

        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let mut asum_stack = [0i32; 512];
        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let mut asum_heap: Vec<i32> = Vec::new();
        #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
        let asum_slice: &[i32] = if p == Path::Wasm {
            let need = rows * ng;
            let dst: &mut [i32] = if need <= asum_stack.len() {
                &mut asum_stack[..need]
            } else {
                asum_heap.resize(need, 0);
                &mut asum_heap
            };
            unsafe { wasm_simd::compute_group_sums(q.as_ptr(), rows, k, ng, g, dst.as_mut_ptr()); }
            dst
        } else {
            &[]
        };

        while jp < jp1 {
            let w = &self.w[jp * pb..(jp + 1) * pb];
            let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
            let j0 = jp * 8;
            let cols = 8.min(n - j0);
            #[cfg(all(target_arch = "x86_64", feature = "std"))]
            if cols == 8 && rows > 0 && !self.i8mm_layout && x86::is_integer() {
                let panel = x86::Panel {
                    w,
                    scales: sw,
                    group: g,
                    mul: smul,
                };
                panel.integer::<true>(
                    q,
                    sa,
                    k,
                    rows,
                    (&self.lut_i8, &self.lut_hi),
                    &mut out[j0 - c0..],
                    stride,
                );
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::I8mm {
                if cols == 8 {
                    unsafe {
                        neon::panel2_i8mm(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel2_i8mm(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::Dot {
                if cols == 8 {
                    unsafe {
                        neon::panel2(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel2(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            if p == Path::Neon {
                if cols == 8 {
                    unsafe {
                        neon::panel2_plain(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, out[j0 - c0..].as_mut_ptr(), stride);
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        neon::panel2_plain(q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(), &self.lut_i8, &self.lut_hi, smul, k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            if p == Path::Wasm {
                #[cfg(target_feature = "relaxed-simd")]
                let asum_p = asum_slice.as_ptr();
                if cols == 8 {
                    unsafe {
                        #[cfg(target_feature = "relaxed-simd")]
                        wasm_simd::panel2_relaxed(
                            q.as_ptr(), sa.as_ptr(), asum_p, rows, w.as_ptr(), sw.as_ptr(),
                            &self.lut_u7, &self.lut_u7_hi, self.u7_off, self.u7_smul, k, ng, g,
                            out[j0 - c0..].as_mut_ptr(), stride,
                        );
                        #[cfg(not(target_feature = "relaxed-simd"))]
                        wasm_simd::panel2(
                            q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(),
                            &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            out[j0 - c0..].as_mut_ptr(), stride,
                        );
                    }
                } else {
                    let mut part = vec![0.0f32; rows * 8];
                    unsafe {
                        #[cfg(target_feature = "relaxed-simd")]
                        wasm_simd::panel2_relaxed(
                            q.as_ptr(), sa.as_ptr(), asum_p, rows, w.as_ptr(), sw.as_ptr(),
                            &self.lut_u7, &self.lut_u7_hi, self.u7_off, self.u7_smul, k, ng, g,
                            part.as_mut_ptr(), 8,
                        );
                        #[cfg(not(target_feature = "relaxed-simd"))]
                        wasm_simd::panel2(
                            q.as_ptr(), sa.as_ptr(), rows, w.as_ptr(), sw.as_ptr(),
                            &self.lut_i8, &self.lut_hi, smul, k, ng, g,
                            part.as_mut_ptr(), 8,
                        );
                    }
                    for r in 0..rows {
                        out[r * stride + j0 - c0..r * stride + j0 - c0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
                jp += 1;
                continue;
            }

            // Portable scalar int8 fallback matching ARM64 sdot/smmla bit-for-bit!
            let _ = p;
            let lut = &self.lut_i8;
            for r in 0..rows {
                let qr = &q[r * k..(r + 1) * k];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut idot = [0i32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 16) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                let mut s0 = 0i32;
                                for l in 0..4 {
                                    let b = w[p0 + l];
                                    s0 += (lut[(b & 3) as usize] as i32) * (qr[kk + l] as i32)
                                        + (lut[((b >> 2) & 3) as usize] as i32) * (qr[kk + 4 + l] as i32)
                                        + (lut[((b >> 4) & 3) as usize] as i32) * (qr[kk + 8 + l] as i32)
                                        + (lut[(b >> 6) as usize] as i32) * (qr[kk + 12 + l] as i32);
                                }
                                idot[o] += s0;
                            }
                        }
                        kk += 16;
                    }
                    let ax = sa[r * ng + c] * smul;
                    for o in 0..8 {
                        acc[o] += (idot[o] as f32) * (f16_to_f32(sw[c * 8 + o]) * ax);
                    }
                }
                let oo = r * stride + j0 - c0;
                out[oo..oo + cols].copy_from_slice(&acc[..cols]);
            }
            jp += 1;
        }
    }
}

/// 8-bit signed weights (`[-127..+127]`) in `Dot4` 8-output panel layout with FP16 scales.
pub struct Quant8 {
    pub n: usize,
    pub k: usize,
    pub group: usize,
    pub w: Vec<u8>,
    pub s: Vec<u16>,
}

impl Quant8 {
    #[inline(always)]
    fn place(o: usize, kk: usize) -> usize {
        (kk / 4) * 32 + (o / 4) * 16 + (o % 4) * 4 + (kk % 4)
    }

    pub fn from_q8_raw(n: usize, k: usize, group: usize, raw: &[u8]) -> Result<Self, String> {
        if n == 0 || k == 0 || group == 0 || group > 64 || group % 16 != 0 || k % group != 0 {
            return Err(String::from("invalid Q8 tensor shape or group size"));
        }
        let ng = k / group;
        let total_scales = n.checked_mul(ng).ok_or_else(|| String::from("Q8 scale count overflow"))?;
        let scales_len = total_scales.checked_mul(2).ok_or_else(|| String::from("Q8 scales len overflow"))?;
        let codes_len = n.checked_mul(k).ok_or_else(|| String::from("Q8 codes len overflow"))?;
        let expected = scales_len.checked_add(codes_len).ok_or_else(|| String::from("Q8 total len overflow"))?;
        if raw.len() != expected {
            return Err(String::from("Q8 raw byte length mismatch"));
        }
        let scales_b = &raw[..scales_len];
        let codes_b = &raw[scales_len..];

        let np = n.div_ceil(8);
        let pb = k * 8;
        let mut w = vec![0u8; np * pb];
        let mut s = vec![0u16; np * ng * 8];
        for j in 0..n {
            let (jp, o) = (j / 8, j % 8);
            let wp = &mut w[jp * pb..(jp + 1) * pb];
            let crow = &codes_b[j * k..(j + 1) * k];
            for kk in 0..k {
                wp[Self::place(o, kk)] = crow[kk];
            }
            for c in 0..ng {
                s[(jp * ng + c) * 8 + o] = read_split_f16_u16(scales_b, total_scales, j * ng + c);
            }
        }
        Ok(Self { n, k, group, w, s })
    }

    fn gemm_f32(&self, a: &[f32], m: usize, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let ng = k / g;
        let np = n.div_ceil(8);
        let pb = k * 8;
        for r in 0..m {
            let ar = &a[r * k..(r + 1) * k];
            for jp in 0..np {
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let wp = &self.w[jp * pb..(jp + 1) * pb];
                let sp = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut gacc = [0.0f32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 4) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                for l in 0..4 {
                                    gacc[o] += (wp[p0 + l] as i8 as f32) * ar[kk + l];
                                }
                            }
                        }
                        kk += 4;
                    }
                    for o in 0..8 {
                        acc[o] += gacc[o] * f16_to_f32(sp[c * 8 + o]);
                    }
                }
                out[r * n + j0..r * n + j0 + cols].copy_from_slice(&acc[..cols]);
            }
        }
    }

    pub fn gemm_act(&self, act: &ActRows, out: &mut [f32]) {
        let (n, k, g) = (self.n, self.k, self.group);
        let m = act.m;
        let ng = k / g;
        let np = n.div_ceil(8);
        let pb = k * 8;
        #[cfg(target_arch = "aarch64")]
        if path() == Path::Dot || path() == Path::I8mm {
            for jp in 0..np {
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let w = &self.w[jp * pb..(jp + 1) * pb];
                let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                if cols == 8 {
                    unsafe {
                        neon::panel8(act.q.as_ptr(), act.sa.as_ptr(), m, w.as_ptr(), sw.as_ptr(), k, ng, g, out[j0..].as_mut_ptr(), n);
                    }
                } else {
                    let mut part = vec![0.0f32; m * 8];
                    unsafe {
                        neon::panel8(act.q.as_ptr(), act.sa.as_ptr(), m, w.as_ptr(), sw.as_ptr(), k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..m {
                        out[r * n + j0..r * n + j0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if path() == Path::Wasm {
            for jp in 0..np {
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let w = &self.w[jp * pb..(jp + 1) * pb];
                let sw = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                if cols == 8 {
                    unsafe {
                        wasm_simd::panel8(act.q.as_ptr(), act.sa.as_ptr(), m, w.as_ptr(), sw.as_ptr(), k, ng, g, out[j0..].as_mut_ptr(), n);
                    }
                } else {
                    let mut part = vec![0.0f32; m * 8];
                    unsafe {
                        wasm_simd::panel8(act.q.as_ptr(), act.sa.as_ptr(), m, w.as_ptr(), sw.as_ptr(), k, ng, g, part.as_mut_ptr(), 8);
                    }
                    for r in 0..m {
                        out[r * n + j0..r * n + j0 + cols].copy_from_slice(&part[r * 8..r * 8 + cols]);
                    }
                }
            }
            return;
        }
        // Portable scalar fallback
        for r in 0..m {
            let qr = &act.q[r * k..(r + 1) * k];
            for jp in 0..np {
                let j0 = jp * 8;
                let cols = 8.min(n - j0);
                let wp = &self.w[jp * pb..(jp + 1) * pb];
                let sp = &self.s[jp * ng * 8..(jp + 1) * ng * 8];
                let mut acc = [0.0f32; 8];
                for c in 0..ng {
                    let mut idot = [0i32; 8];
                    let k0 = c * g;
                    let mut kk = k0;
                    while kk < k0 + g {
                        let base = (kk / 4) * 32;
                        for half in 0..2 {
                            for sub in 0..4 {
                                let o = half * 4 + sub;
                                let p0 = base + half * 16 + sub * 4;
                                for l in 0..4 {
                                    idot[o] += (wp[p0 + l] as i8 as i32) * (qr[kk + l] as i32);
                                }
                            }
                        }
                        kk += 4;
                    }
                    let ax = act.sa[r * ng + c];
                    for o in 0..8 {
                        acc[o] += (idot[o] as f32) * (f16_to_f32(sp[c * 8 + o]) * ax);
                    }
                }
                out[r * n + j0..r * n + j0 + cols].copy_from_slice(&acc[..cols]);
            }
        }
    }
}

/// Compact row-major FP16 matrix for small projections (`emb_in_proj`, `emb_out_proj`).
/// Uses 50% less RAM & bandwidth than F32 and ARMv8.0 `fcvtl` hardware conversion on aarch64!
pub struct DenseF16 {
    pub n: usize,
    pub k: usize,
    pub w: Vec<u16>, // n x k row-major IEEE-754 f16
}

impl DenseF16 {
    pub fn from_f16_raw(n: usize, k: usize, raw: &[u8]) -> Result<Self, String> {
        let elems = n.checked_mul(k).ok_or_else(|| String::from("DenseF16 shape overflow"))?;
        let expected = elems.checked_mul(2).ok_or_else(|| String::from("DenseF16 len overflow"))?;
        if n == 0 || k == 0 || raw.len() != expected {
            return Err(String::from("DenseF16 raw byte length mismatch"));
        }
        let mut w = Vec::with_capacity(elems);
        for ch in raw.chunks_exact(2) {
            w.push(u16::from_le_bytes([ch[0], ch[1]]));
        }
        Ok(Self { n, k, w })
    }

    pub fn from_f32_raw(n: usize, k: usize, raw: &[u8]) -> Result<Self, String> {
        let elems = n.checked_mul(k).ok_or_else(|| String::from("DenseF32 shape overflow"))?;
        let expected = elems.checked_mul(4).ok_or_else(|| String::from("DenseF32 len overflow"))?;
        if n == 0 || k == 0 || raw.len() != expected {
            return Err(String::from("DenseF32 raw byte length mismatch"));
        }
        let mut w = Vec::with_capacity(elems);
        for ch in raw.chunks_exact(4) {
            w.push(f32_to_f16(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]])));
        }
        Ok(Self { n, k, w })
    }

    /// Compute output columns `j0..j1` from pre-converted FP16 activations `a_f16` (`m x k`) with zero barrier!
    pub fn gemm_f16_col_range(&self, a_f16: &[u16], m: usize, j0: usize, j1: usize, out: &mut [f32]) {
        let (n, k) = (self.n, self.k);
        if j0 >= j1 {
            return;
        }
        #[cfg(target_arch = "aarch64")]
        if has_fhm() && k % 8 == 0 && k > 0 {
            let mut r = 0;
            unsafe {
                while r + 4 <= m {
                    neon::dense_f16_fhm_r4(
                        a_f16.as_ptr().add(r * k),
                        self.w.as_ptr(),
                        k,
                        j0,
                        j1,
                        out.as_mut_ptr().add(r * n),
                        n,
                    );
                    r += 4;
                }
                while r < m {
                    neon::dense_f16_fhm_r1(
                        a_f16.as_ptr().add(r * k),
                        self.w.as_ptr(),
                        k,
                        j0,
                        j1,
                        out.as_mut_ptr().add(r * n),
                    );
                    r += 1;
                }
            }
            return;
        }
        let mut row_f32 = [0.0f32; 1024];
        let mut heap_f32: Vec<f32> = Vec::new();
        let ar_buf: &mut [f32] = if k <= 1024 {
            &mut row_f32[..k]
        } else {
            heap_f32.resize(k, 0.0);
            &mut heap_f32
        };
        for r in 0..m {
            let src = &a_f16[r * k..(r + 1) * k];
            for (d, &h) in ar_buf.iter_mut().zip(src) {
                *d = f16_to_f32(h);
            }
            let or = &mut out[r * n..(r + 1) * n];
            let mut j = j0;
            while j + 4 <= j1 {
                let (d0, d1, d2, d3) = dot4_f32_f16(
                    ar_buf,
                    &self.w[j * k..(j + 1) * k],
                    &self.w[(j + 1) * k..(j + 2) * k],
                    &self.w[(j + 2) * k..(j + 3) * k],
                    &self.w[(j + 3) * k..(j + 4) * k],
                );
                or[j] = d0;
                or[j + 1] = d1;
                or[j + 2] = d2;
                or[j + 3] = d3;
                j += 4;
            }
            while j < j1 {
                or[j] = dot_f32_f16(ar_buf, &self.w[j * k..(j + 1) * k]);
                j += 1;
            }
        }
    }

    pub fn gemm(&self, a: &[f32], m: usize, out: &mut [f32]) {
        let (n, k) = (self.n, self.k);
        debug_assert!(a.len() >= m * k && out.len() >= m * n);

        #[cfg(target_arch = "aarch64")]
        if has_fhm() && k % 8 == 0 && k > 0 {
            let mut stack_buf = [0u16; 2560];
            let mut heap_buf: Vec<u16> = Vec::new();
            let a_f16: &mut [u16] = if m * k <= stack_buf.len() {
                &mut stack_buf[..m * k]
            } else {
                heap_buf.resize(m * k, 0);
                &mut heap_buf
            };
            f32_slice_to_f16(&a[..m * k], a_f16);
            {
                let work = m * n * k;
                let n_quads = n / 4;
                let eff = par::active_threads(work).min(n_quads).max(1);
                if eff > 1 && n >= 16 {
                    let out_p = OutPtr(out.as_mut_ptr());
                    par::run_capped(eff, eff, &|ti| {
                        let (q0, q1) = split_range(n_quads, ti, eff);
                        let j0 = q0 * 4;
                        let j1 = if ti + 1 == eff { n } else { q1 * 4 };
                        let os = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), m * n) };
                        self.gemm_f16_col_range(a_f16, m, j0, j1, os);
                    });
                    return;
                }
            }
            self.gemm_f16_col_range(a_f16, m, 0, n, out);
            return;
        }

        let run_cols_f32 = |j0: usize, j1: usize, out_slice: &mut [f32]| {
            for r in 0..m {
                let ar = &a[r * k..(r + 1) * k];
                let or = &mut out_slice[r * n..(r + 1) * n];
                let mut j = j0;
                while j + 4 <= j1 {
                    let (d0, d1, d2, d3) = dot4_f32_f16(
                        ar,
                        &self.w[j * k..(j + 1) * k],
                        &self.w[(j + 1) * k..(j + 2) * k],
                        &self.w[(j + 2) * k..(j + 3) * k],
                        &self.w[(j + 3) * k..(j + 4) * k],
                    );
                    or[j] = d0;
                    or[j + 1] = d1;
                    or[j + 2] = d2;
                    or[j + 3] = d3;
                    j += 4;
                }
                while j < j1 {
                    or[j] = dot_f32_f16(ar, &self.w[j * k..(j + 1) * k]);
                    j += 1;
                }
            }
        };
        {
            let work = m * n * k;
            let eff = par::active_threads(work);
            if eff > 1 && n >= 16 {
                let chunk = ((n.div_ceil(2 * eff).max(4) + 3) & !3).min(n);
                let n_tasks = n.div_ceil(chunk);
                let out_p = OutPtr(out.as_mut_ptr());
                par::run_capped(n_tasks, eff, &|ti| {
                    let j0 = ti * chunk;
                    let j1 = (j0 + chunk).min(n);
                    let os = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), m * n) };
                    run_cols_f32(j0, j1, os);
                });
                return;
            }
        }
        run_cols_f32(0, n, out);
    }
}

/// Compact raw embedding table for encoder-only lookup (zero load-time repacking!).
pub enum RawEmb {
    Q4 { rows: usize, cols: usize, group: usize, data: Vec<u8> },
    Q3 { rows: usize, cols: usize, group: usize, data: Vec<u8> },
    Q8 { rows: usize, cols: usize, group: usize, data: Vec<u8> },
    F16 { rows: usize, cols: usize, data: Vec<u8> },
}

impl RawEmb {
    pub fn rows(&self) -> usize {
        match self {
            RawEmb::Q4 { rows, .. } | RawEmb::Q3 { rows, .. } | RawEmb::Q8 { rows, .. } | RawEmb::F16 { rows, .. } => *rows,
        }
    }

    pub fn cols(&self) -> usize {
        match self {
            RawEmb::Q4 { cols, .. } | RawEmb::Q3 { cols, .. } | RawEmb::Q8 { cols, .. } | RawEmb::F16 { cols, .. } => *cols,
        }
    }

    pub fn lookup(&self, idx: usize, out: &mut [f32]) {
        match self {
            RawEmb::Q4 { rows, cols, group, data } => {
                if *rows == 0 || out.len() < *cols {
                    return;
                }
                let idx = if idx < *rows { idx } else { 3.min(*rows - 1) };
                let ng = *cols / *group;
                let total_scales = *rows * ng;
                let scales_len = total_scales * 2;
                let row_code_bytes = *cols / 2;
                let scales_b = &data[..scales_len];
                let codes_b = &data[scales_len + idx * row_code_bytes..scales_len + (idx + 1) * row_code_bytes];
                for c in 0..ng {
                    let sc = read_split_f16(scales_b, total_scales, idx * ng + c);
                    let k0 = c * *group;
                    let cp = &codes_b[k0 / 2..(k0 + *group) / 2];
                    for p in 0..(*group / 2) {
                        let b = cp[p];
                        out[k0 + 2 * p] = ((b & 0x0F) as i32 - 7) as f32 * sc;
                        out[k0 + 2 * p + 1] = (((b >> 4) & 0x0F) as i32 - 7) as f32 * sc;
                    }
                }
            }
            RawEmb::Q3 { rows, cols, group, data } => {
                if *rows == 0 || out.len() < *cols {
                    return;
                }
                let idx = if idx < *rows { idx } else { 3.min(*rows - 1) };
                let ng = *cols / *group;
                let total_scales = *rows * ng;
                let scales_len = total_scales * 2;
                let plane_len = (*rows * *cols) / 8;
                let row_bytes = *cols / 8;
                let scales_b = &data[..scales_len];
                let p_sgn = &data[scales_len + idx * row_bytes..scales_len + (idx + 1) * row_bytes];
                let p_m0 = &data[scales_len + plane_len + idx * row_bytes..scales_len + plane_len + (idx + 1) * row_bytes];
                let p_m1 = &data[scales_len + 2 * plane_len + idx * row_bytes..scales_len + 2 * plane_len + (idx + 1) * row_bytes];
                for c in 0..ng {
                    let sc = read_split_f16(scales_b, total_scales, idx * ng + c);
                    let k0 = c * *group;
                    let blk0 = k0 / 8;
                    let nblk = *group / 8;
                    for b_i in 0..nblk {
                        let sb = p_sgn[blk0 + b_i];
                        let m0b = p_m0[blk0 + b_i];
                        let m1b = p_m1[blk0 + b_i];
                        for m in 0..8 {
                            let sgn = (sb >> m) & 1;
                            let mag = (((m1b >> m) & 1) << 1) | ((m0b >> m) & 1);
                            let v = (mag as f32) + 0.5;
                            out[k0 + b_i * 8 + m] = (if sgn != 0 { v } else { -v }) * sc;
                        }
                    }
                }
            }
            RawEmb::Q8 { rows, cols, group, data } => {
                if *rows == 0 || out.len() < *cols {
                    return;
                }
                let idx = if idx < *rows { idx } else { 3.min(*rows - 1) };
                let ng = *cols / *group;
                let total_scales = *rows * ng;
                let scales_len = total_scales * 2;
                let scales_b = &data[..scales_len];
                let codes_b = &data[scales_len + idx * *cols..scales_len + (idx + 1) * *cols];
                for c in 0..ng {
                    let sc = read_split_f16(scales_b, total_scales, idx * ng + c);
                    let k0 = c * *group;
                    for j in 0..*group {
                        out[k0 + j] = (codes_b[k0 + j] as i8) as f32 * sc;
                    }
                }
            }
            RawEmb::F16 { rows, cols, data } => {
                if *rows == 0 || out.len() < *cols {
                    return;
                }
                let idx = if idx < *rows { idx } else { 3.min(*rows - 1) };
                let base = idx * *cols * 2;
                for j in 0..*cols {
                    let p = base + 2 * j;
                    out[j] = f16_to_f32(u16::from_le_bytes([data[p], data[p + 1]]));
                }
            }
        }
    }
}

/// Unified linear projection matrix (dispatches transparently across Q4/Q3, Q2-LUT, Q8, DenseF16).
pub enum LinearMat {
    Q4(Quant4),
    Q2Lut(Quant2Lut),
    Q8(Quant8),
    Dense(DenseF16),
}

impl LinearMat {
    #[inline]
    pub fn rows(&self) -> usize {
        match self {
            LinearMat::Q4(m) => m.n,
            LinearMat::Q2Lut(m) => m.n,
            LinearMat::Q8(m) => m.n,
            LinearMat::Dense(m) => m.n,
        }
    }

    #[inline]
    pub fn cols(&self) -> usize {
        match self {
            LinearMat::Q4(m) => m.k,
            LinearMat::Q2Lut(m) => m.k,
            LinearMat::Q8(m) => m.k,
            LinearMat::Dense(m) => m.k,
        }
    }

    #[inline]
    pub fn group_size(&self) -> usize {
        match self {
            LinearMat::Q4(m) => m.group,
            LinearMat::Q2Lut(m) => m.group,
            LinearMat::Q8(m) => m.group,
            LinearMat::Dense(_) => 0,
        }
    }

    #[inline]
    pub fn is_quant_fast(&self) -> bool {
        matches!(self, LinearMat::Q4(_) | LinearMat::Q2Lut(_))
    }

    #[inline]
    pub fn as_q4(&self) -> Option<&Quant4> {
        match self {
            LinearMat::Q4(q) => Some(q),
            _ => None,
        }
    }

    #[inline]
    pub fn as_dense(&self) -> Option<&DenseF16> {
        match self {
            LinearMat::Dense(d) => Some(d),
            _ => None,
        }
    }

    /// Zero-copy single-row `out = a_row * W^T` (no `ActRows` stack copy, no pool dispatch — ideal for per-beam DepthLoRA!).
    #[inline(never)]
    pub fn gemm_row1(&self, a_row: &[f32], out_row: &mut [f32]) {
        if path() != Path::F32 {
            match self {
                LinearMat::Q4(m4) if m4.k <= 1024 => {
                    let ng = m4.k / m4.group;
                    let mut q_buf = [0i8; 1024];
                    let mut s_buf = [0.0f32; 64];
                    let qr = &mut q_buf[..m4.k];
                    let sr = &mut s_buf[..ng];
                    quantize_row(a_row, m4.group, qr, sr);
                    m4.block_int(qr, sr, 1, 0, m4.n.div_ceil(8), out_row, 0, m4.n);
                    return;
                }
                LinearMat::Q2Lut(m2) if m2.k <= 1024 => {
                    let ng = m2.k / m2.group;
                    let mut q_buf = [0i8; 1024];
                    let mut s_buf = [0.0f32; 64];
                    let qr = &mut q_buf[..m2.k];
                    let sr = &mut s_buf[..ng];
                    quantize_row(a_row, m2.group, qr, sr);
                    m2.block_int(qr, sr, 1, 0, m2.n.div_ceil(8), out_row, 0, m2.n);
                    return;
                }
                _ => {}
            }
        }
        self.gemm(a_row, 1, out_row);
    }

    /// Zero-copy single-row `out = rms_norm(x_row, w) * W^T` in ONE L1 pass (ideal for `DepthLoRA::down`!).
    #[inline(never)]
    pub fn gemm_rms_row1(&self, x_row: &[f32], norm_w: &[f32], eps: f32, out_row: &mut [f32]) {
        if path() != Path::F32 {
            match self {
                LinearMat::Q4(m4) if m4.k <= 1024 && m4.group <= 64 => {
                    let ng = m4.k / m4.group;
                    let mut q_buf = [0i8; 1024];
                    let mut s_buf = [0.0f32; 64];
                    let qr = &mut q_buf[..m4.k];
                    let sr = &mut s_buf[..ng];
                    rms_norm_and_quantize_row(x_row, norm_w, eps, m4.group, qr, sr);
                    m4.block_int(qr, sr, 1, 0, m4.n.div_ceil(8), out_row, 0, m4.n);
                    return;
                }
                LinearMat::Q2Lut(m2) if m2.k <= 1024 && m2.group <= 64 => {
                    let ng = m2.k / m2.group;
                    let mut q_buf = [0i8; 1024];
                    let mut s_buf = [0.0f32; 64];
                    let qr = &mut q_buf[..m2.k];
                    let sr = &mut s_buf[..ng];
                    rms_norm_and_quantize_row(x_row, norm_w, eps, m2.group, qr, sr);
                    m2.block_int(qr, sr, 1, 0, m2.n.div_ceil(8), out_row, 0, m2.n);
                    return;
                }
                _ => {}
            }
        }
        let mut h = vec![0.0f32; x_row.len()];
        rms_norm(x_row, norm_w, eps, &mut h);
        self.gemm(&h, 1, out_row);
    }

    /// Compute panel range `jp0..jp1` directly from pre-quantized `(q, sa)` with ZERO thread barriers!
    #[inline(never)]
    pub fn block_int_range(&self, q: &[i8], sa: &[f32], m: usize, jp0: usize, jp1: usize, out: &mut [f32]) {
        if jp0 >= jp1 {
            return;
        }
        match self {
            LinearMat::Q4(m4) => m4.block_int(q, sa, m, jp0, jp1, out, 0, m4.n),
            LinearMat::Q2Lut(m2) => m2.block_int(q, sa, m, jp0, jp1, out, 0, m2.n),
            _ => {}
        }
    }

    /// `out (m x rows) = a (m x cols) * W^T`.
    pub fn gemm(&self, a: &[f32], m: usize, out: &mut [f32]) {
        if path() == Path::F32 {
            match self {
                LinearMat::Q4(q) => q.gemm_f32(a, m, out),
                LinearMat::Q2Lut(q) => q.gemm_f32(a, m, out),
                LinearMat::Q8(q) => q.gemm_f32(a, m, out),
                LinearMat::Dense(d) => d.gemm(a, m, out),
            }
            return;
        }
        match self {
            LinearMat::Q4(q) => {
                let act = ActRows::quantize(a, m, q.k, q.group);
                q.gemm_act(&act, out);
                act.release();
            }
            LinearMat::Q2Lut(q) => {
                let act = ActRows::quantize(a, m, q.k, q.group);
                q.gemm_act(&act, out);
                act.release();
            }
            LinearMat::Q8(q) => {
                let act = ActRows::quantize_unpacked(a, m, q.k, q.group);
                q.gemm_act(&act, out);
                act.release();
            }
            LinearMat::Dense(d) => d.gemm(a, m, out),
        }
    }

    /// Multiply using pre-quantized activations (amortizes activation quant across Q/K/V and Gate/Up!).
    pub fn gemm_shared(&self, a: &[f32], act: Option<&ActRows>, m: usize, out: &mut [f32]) {
        if let Some(act) = act {
            match self {
                LinearMat::Q4(q) if q.group == act.g => {
                    q.gemm_act(act, out);
                    return;
                }
                LinearMat::Q2Lut(q) if q.group == act.g => {
                    q.gemm_act(act, out);
                    return;
                }
                LinearMat::Q8(q) if q.group == act.g && !act.i8mm_packed => {
                    q.gemm_act(act, out);
                    return;
                }
                _ => {}
            }
        }
        self.gemm(a, m, out);
    }

    /// Fused `lse_and_topk_skip_pad(a * W^T, k_top)` avoiding full `m * vocab` logits allocation/bandwidth!
    pub fn gemm_lse_topk(&self, a: &[f32], m: usize, k_top: usize) -> Vec<(f32, Vec<(f32, u32)>)> {
        if path() != Path::F32 {
            if let LinearMat::Q4(q) = self {
                let act = ActRows::quantize(a, m, q.k, q.group);
                let res = q.gemm_act_lse_topk(&act, k_top);
                act.release();
                return res;
            }
        }
        let v = self.rows();
        let mut logits = vec![0.0f32; m * v];
        self.gemm(a, m, &mut logits);
        (0..m)
            .map(|r| lse_and_topk_skip_pad(&logits[r * v..(r + 1) * v], k_top))
            .collect()
    }

    /// Fused greedy `argmax(a * W^T)` skipping `PAD_ID = 0` for `m == 1` (ZERO logits buffer!).
    pub fn gemm_argmax_skip_pad(&self, a: &[f32]) -> u32 {
        if path() != Path::F32 {
            if let LinearMat::Q4(q) = self {
                let act = ActRows::quantize(a, 1, q.k, q.group);
                let res = q.gemm_act_argmax(&act);
                act.release();
                return res;
            }
        }
        let v = self.rows();
        let mut logits = vec![0.0f32; v];
        self.gemm(a, 1, &mut logits);
        let mut best_id = 2u32;
        let mut best_val = f32::NEG_INFINITY;
        for (idx, &val) in logits.iter().enumerate().skip(1) {
            if val > best_val {
                best_val = val;
                best_id = idx as u32;
            }
        }
        best_id
    }

    /// Look up one row (for tied `token_emb` on decoder). Clamps out-of-range IDs safely.
    pub fn lookup_row(&self, idx: usize, out: &mut [f32]) {
        match self {
            LinearMat::Q4(q) => q.lookup_row(idx, out),
            LinearMat::Dense(d) => {
                if d.n == 0 || out.len() < d.k {
                    return;
                }
                let idx = if idx < d.n { idx } else { 3.min(d.n - 1) };
                let row = &d.w[idx * d.k..(idx + 1) * d.k];
                for (o, &h) in out.iter_mut().zip(row) {
                    *o = f16_to_f32(h);
                }
            }
            _ => {
                out.fill(0.0);
            }
        }
    }
}

/// Zero-barrier fused SwiGLU + `w_down` quantization for column-group range `g0..g1`!
/// Supports both `Q2Lut` (Arm 2/3/4) and `Q4` (Arm 1/3 edges) gate/up pairs seamlessly.
pub fn gemm_swiglu_quantize_group_range(
    w_gate: &LinearMat,
    w_up: &LinearMat,
    act_q: &[i8],
    act_sa: &[f32],
    m: usize,
    k_in: usize,
    g_in: usize,
    g_down: usize,
    g0: usize,
    g1: usize,
    q_out: &mut [i8],
    sa_out: &mut [f32],
) {
    if g0 >= g1 {
        return;
    }
    let n = w_gate.rows();
    let ng_in = k_in / g_in;
    let ng_down = n / g_down;
    let panels_per_grp = g_down / 8;
    const R_TILE: usize = 16;
    let mut g_buf = [0.0f32; R_TILE * 64];
    let mut u_buf = [0.0f32; R_TILE * 64];
    let pack_out = use_i8mm_packed(m, n, g_down);
    for c in g0..g1 {
        let jp0 = c * panels_per_grp;
        let jp1 = jp0 + panels_per_grp;
        let c0 = c * g_down;
        let mut r0 = 0usize;
        while r0 < m {
            let rc = (m - r0).min(R_TILE);
            let q_in = &act_q[r0 * k_in..(r0 + rc) * k_in];
            let sa_in = &act_sa[r0 * ng_in..(r0 + rc) * ng_in];
            let len = rc * g_down;
            match (w_gate, w_up) {
                (LinearMat::Q2Lut(qg), LinearMat::Q2Lut(qu)) => {
                    qg.block_int(q_in, sa_in, rc, jp0, jp1, &mut g_buf[..len], c0, g_down);
                    qu.block_int(q_in, sa_in, rc, jp0, jp1, &mut u_buf[..len], c0, g_down);
                }
                (LinearMat::Q4(qg), LinearMat::Q4(qu)) => {
                    qg.block_int(q_in, sa_in, rc, jp0, jp1, &mut g_buf[..len], c0, g_down);
                    qu.block_int(q_in, sa_in, rc, jp0, jp1, &mut u_buf[..len], c0, g_down);
                }
                _ => return,
            }
            if pack_out {
                let mut lr = 0usize;
                while lr + 2 <= rc {
                    let g0_row = &mut g_buf[lr * g_down..(lr + 1) * g_down];
                    let u0_row = &u_buf[lr * g_down..(lr + 1) * g_down];
                    let amax0 = silu_mul_absmax_inplace(g0_row, u0_row);
                    let g1_row = &mut g_buf[(lr + 1) * g_down..(lr + 2) * g_down];
                    let u1_row = &u_buf[(lr + 1) * g_down..(lr + 2) * g_down];
                    let amax1 = silu_mul_absmax_inplace(g1_row, u1_row);
                    let r = r0 + lr;
                    let inv0 = if amax0 == 0.0 {
                        sa_out[r * ng_down + c] = 0.0;
                        0.0
                    } else {
                        sa_out[r * ng_down + c] = amax0 / 127.0;
                        127.0 / amax0
                    };
                    let inv1 = if amax1 == 0.0 {
                        sa_out[(r + 1) * ng_down + c] = 0.0;
                        0.0
                    } else {
                        sa_out[(r + 1) * ng_down + c] = amax1 / 127.0;
                        127.0 / amax1
                    };
                    let dst_pair = &mut q_out[r * n + 2 * c0..r * n + 2 * c0 + 2 * g_down];
                    if amax0 == 0.0 && amax1 == 0.0 {
                        dst_pair.fill(0);
                    } else {
                        let g0_r = &g_buf[lr * g_down..(lr + 1) * g_down];
                        let g1_r = &g_buf[(lr + 1) * g_down..(lr + 2) * g_down];
                        quant8_pair_i8mm(g0_r, inv0, g1_r, inv1, dst_pair);
                    }
                    lr += 2;
                }
                if lr < rc {
                    let g_row = &mut g_buf[lr * g_down..(lr + 1) * g_down];
                    let u_row = &u_buf[lr * g_down..(lr + 1) * g_down];
                    let amax = silu_mul_absmax_inplace(g_row, u_row);
                    let r = r0 + lr;
                    let dst_q = &mut q_out[r * n + c0..r * n + c0 + g_down];
                    if amax == 0.0 {
                        sa_out[r * ng_down + c] = 0.0;
                        dst_q.fill(0);
                    } else {
                        let inv = 127.0 / amax;
                        sa_out[r * ng_down + c] = amax / 127.0;
                        quant8(g_row, inv, dst_q);
                    }
                }
            } else {
                for lr in 0..rc {
                    let g_row = &mut g_buf[lr * g_down..(lr + 1) * g_down];
                    let u_row = &u_buf[lr * g_down..(lr + 1) * g_down];
                    let amax = silu_mul_absmax_inplace(g_row, u_row);
                    let r = r0 + lr;
                    let dst_q = &mut q_out[r * n + c0..r * n + c0 + g_down];
                    if amax == 0.0 {
                        sa_out[r * ng_down + c] = 0.0;
                        dst_q.fill(0);
                    } else {
                        let inv = 127.0 / amax;
                        sa_out[r * ng_down + c] = amax / 127.0;
                        quant8(g_row, inv, dst_q);
                    }
                }
            }
            r0 += rc;
        }
    }
}

/// Zero-barrier fused Q/K/V projection for panel range `p0..p1` over `[0..npq+npk+npv)`.
#[inline(never)]
pub fn gemm_qkv_panel_range(
    wq: &LinearMat,
    wk: &LinearMat,
    wv: &LinearMat,
    act_q: &[i8],
    act_sa: &[f32],
    m: usize,
    p0: usize,
    p1: usize,
    q_out: &mut [f32],
    k_out: &mut [f32],
    v_out: &mut [f32],
) {
    if p0 >= p1 {
        return;
    }
    let npq = wq.rows().div_ceil(8);
    let npk = wk.rows().div_ceil(8);
    let npv = wv.rows().div_ceil(8);
    if p0 < npq {
        wq.block_int_range(act_q, act_sa, m, p0, p1.min(npq), q_out);
    }
    if p1 > npq && p0 < npq + npk {
        wk.block_int_range(act_q, act_sa, m, p0.saturating_sub(npq), (p1 - npq).min(npk), k_out);
    }
    if p1 > npq + npk {
        wv.block_int_range(act_q, act_sa, m, p0.saturating_sub(npq + npk), (p1 - npq - npk).min(npv), v_out);
    }
}

/// Fused parallel SwiGLU + `ActRows::quantize` for `w_down`!
/// Computes `silu(W_gate @ act) * (W_up @ act)` in 64-col x 16-row L1 tiles and quantizes straight into `ActRows`,
/// eliminating BOTH full `gate_seq` and `up_seq` buffers (saves ~3 MiB peak encoder RAM + parallelizes quantize!).
pub fn gemm_swiglu_quantize_fused(
    w_gate: &LinearMat,
    w_up: &LinearMat,
    act: &ActRows,
    g_down: usize,
) -> Option<ActRows> {
    let ok_pair = matches!(
        (w_gate, w_up),
        (LinearMat::Q2Lut(_), LinearMat::Q2Lut(_)) | (LinearMat::Q4(_), LinearMat::Q4(_))
    );
    if !ok_pair {
        return None;
    }
    let n = w_gate.rows();
    let m = act.m;
    if w_up.rows() != n
        || w_gate.cols() != act.k
        || w_up.cols() != act.k
        || w_gate.group_size() != act.g
        || w_up.group_size() != act.g
    {
        return None;
    }
    if g_down == 0 || g_down > 64 || g_down % 16 != 0 || n % g_down != 0 {
        return None;
    }
    let ng_down = n / g_down;
    let mut q_out = SmallI8::alloc_uninit(m * n);
    let mut sa_out = SmallF32::alloc_uninit(m * ng_down);
    let qp_raw = q_out.as_mut_ptr_raw();
    let sp_raw = sa_out.as_mut_ptr_raw();
    let work = 2 * m * n * act.k;
    let eff = par::active_threads(work).min(ng_down);

    if eff > 1 && ng_down >= 2 {
        struct I8Ptr(*mut i8);
        unsafe impl Send for I8Ptr {}
        unsafe impl Sync for I8Ptr {}
        impl I8Ptr {
            #[inline(always)]
            fn ptr(&self) -> *mut i8 { self.0 }
        }
        let qp = I8Ptr(qp_raw);
        let sp = OutPtr(sp_raw);
        let n_tasks = if m >= 16 { (3 * eff).min(ng_down).max(eff) } else { eff };
        par::run_capped(n_tasks, eff, &|ti| {
            let (g0, g1) = split_range(ng_down, ti, n_tasks);
            let q_slice = unsafe { core::slice::from_raw_parts_mut(qp.ptr(), m * n) };
            let sa_slice = unsafe { core::slice::from_raw_parts_mut(sp.ptr(), m * ng_down) };
            gemm_swiglu_quantize_group_range(
                w_gate, w_up, &act.q, &act.sa, m, act.k, act.g, g_down, g0, g1, q_slice, sa_slice,
            );
        });
    } else {
        let q_slice = unsafe { core::slice::from_raw_parts_mut(qp_raw, m * n) };
        let sa_slice = unsafe { core::slice::from_raw_parts_mut(sp_raw, m * ng_down) };
        gemm_swiglu_quantize_group_range(
            w_gate, w_up, &act.q, &act.sa, m, act.k, act.g, g_down, 0, ng_down, q_slice, sa_slice,
        );
    }

    Some(ActRows { m, k: n, g: g_down, i8mm_packed: use_i8mm_packed(m, n, g_down), q: q_out, sa: sa_out })
}

/// Fused parallel SwiGLU `gate_out = silu(W_gate @ act) * (W_up @ act)` in ONE single lock-free barrier.
pub fn gemm_swiglu_fused(
    w_gate: &LinearMat,
    w_up: &LinearMat,
    a: &[f32],
    act: Option<&ActRows>,
    m: usize,
    gate_out: &mut [f32],
    up_tmp: &mut [f32],
) {
    if let (Some(act), LinearMat::Q2Lut(qg), LinearMat::Q2Lut(qu)) = (act, w_gate, w_up) {
        let n = qg.n;
        let np = n.div_ceil(8);
        let work = 2 * m * n * qg.k;
        let eff = par::active_threads(work);
        if eff > 1 && np >= 2 * eff {
            let pg = (np.div_ceil(2 * eff).max(2) + 1) & !1;
            let n_tasks = np.div_ceil(pg);
            let gp = OutPtr(gate_out.as_mut_ptr());
            let up = OutPtr(up_tmp.as_mut_ptr());
            par::run_capped(n_tasks, eff, &|grp| {
                let (jp0, jp1) = (grp * pg, (grp * pg + pg).min(np));
                let g_slice = unsafe { core::slice::from_raw_parts_mut(gp.ptr(), m * n) };
                let u_slice = unsafe { core::slice::from_raw_parts_mut(up.ptr(), m * n) };
                qg.block_int(&act.q, &act.sa, m, jp0, jp1, g_slice, 0, n);
                qu.block_int(&act.q, &act.sa, m, jp0, jp1, u_slice, 0, n);
                let j0 = jp0 * 8;
                let j1 = (jp1 * 8).min(n);
                for r in 0..m {
                    silu_mul_inplace(&mut g_slice[r * n + j0..r * n + j1], &u_slice[r * n + j0..r * n + j1]);
                }
            });
            return;
        }
    }
    w_gate.gemm_shared(a, act, m, gate_out);
    w_up.gemm_shared(a, act, m, up_tmp);
    silu_mul_inplace(gate_out, up_tmp);
}

/// Fused parallel Q/K/V projection in ONE single lock-free barrier.
pub fn gemm_qkv_fused(
    wq: &LinearMat,
    wk: &LinearMat,
    wv: &LinearMat,
    a: &[f32],
    act: Option<&ActRows>,
    m: usize,
    q_out: &mut [f32],
    k_out: &mut [f32],
    v_out: &mut [f32],
) {
    if let Some(act) = act.filter(|_| wq.is_quant_fast() && wk.is_quant_fast() && wv.is_quant_fast()) {
        let (nq, nk, nv) = (wq.rows(), wk.rows(), wv.rows());
        let (npq, npk, npv) = (nq.div_ceil(8), nk.div_ceil(8), nv.div_ceil(8));
        let total_np = npq + npk + npv;
        let work = m * (nq + nk + nv) * wq.cols();
        let eff = par::active_threads(work).min(total_np / 2).max(1);
        if eff > 1 && total_np >= 2 * eff {
            let qp = OutPtr(q_out.as_mut_ptr());
            let kp = OutPtr(k_out.as_mut_ptr());
            let vp = OutPtr(v_out.as_mut_ptr());
            let n_tasks = if m >= 16 { (3 * eff).min(total_np / 2).max(eff) } else { eff };
            par::run_capped(n_tasks, eff, &|ti| {
                let (p0, p1) = split_even_panels(total_np, ti, n_tasks);
                let qs = unsafe { core::slice::from_raw_parts_mut(qp.ptr(), m * nq) };
                let ks = unsafe { core::slice::from_raw_parts_mut(kp.ptr(), m * nk) };
                let vs = unsafe { core::slice::from_raw_parts_mut(vp.ptr(), m * nv) };
                gemm_qkv_panel_range(wq, wk, wv, &act.q, &act.sa, m, p0, p1, qs, ks, vs);
            });
            return;
        }
    }
    wq.gemm_shared(a, act, m, q_out);
    wk.gemm_shared(a, act, m, k_out);
    wv.gemm_shared(a, act, m, v_out);
}

// ============================================================================
// ARM64 NEON / dotprod / i8mm (smmla) Micro-Kernels (ZERO Register Spills!)
// ============================================================================

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::*;

    /// Baseline ARMv8.0-A hardware FP16 -> FP32 conversion of 8 scales in 2 instructions.
    #[inline(always)]
    unsafe fn load_f16x8(p: *const u16) -> (float32x4_t, float32x4_t) {
        let raw = vld1q_u16(p);
        let lo: float32x4_t;
        let hi: float32x4_t;
        core::arch::asm!(
            "fcvtl {lo:v}.4s, {src:v}.4h",
            "fcvtl2 {hi:v}.4s, {src:v}.8h",
            src = in(vreg) raw,
            lo = out(vreg) lo,
            hi = lateout(vreg) hi,
            options(pure, nomem, nostack)
        );
        (lo, hi)
    }

    macro_rules! sdot_lane {
        ($acc:expr, $w:expr, $a:expr, $l:literal) => {
            core::arch::asm!(
                concat!("sdot {acc:v}.4s, {w:v}.16b, {a:v}.4b[", $l, "]"),
                acc = inout(vreg) $acc,
                w = in(vreg) $w,
                a = in(vreg) $a,
                options(pure, nomem, nostack)
            )
        };
    }

    macro_rules! smmla_op {
        ($acc:expr, $a:expr, $w:expr) => {
            core::arch::asm!(
                "smmla {acc:v}.4s, {a:v}.16b, {w:v}.16b",
                acc = inout(vreg) $acc,
                a = in(vreg) $a,
                w = in(vreg) $w,
                options(pure, nomem, nostack)
            )
        };
    }

    macro_rules! fmlal_op {
        ($acc:expr, $a:expr, $b:expr) => {
            core::arch::asm!(
                "fmlal {acc:v}.4s, {a:v}.4h, {b:v}.4h",
                acc = inout(vreg) $acc,
                a = in(vreg) $a,
                b = in(vreg) $b,
                options(pure, nomem, nostack)
            )
        };
    }

    macro_rules! fmlal2_op {
        ($acc:expr, $a:expr, $b:expr) => {
            core::arch::asm!(
                "fmlal2 {acc:v}.4s, {a:v}.4h, {b:v}.4h",
                acc = inout(vreg) $acc,
                a = in(vreg) $a,
                b = in(vreg) $b,
                options(pure, nomem, nostack)
            )
        };
    }

    // ---- Q4 / Q3: 4-panel (32 outputs) x m=1 GEMV (8 acc + 8 accf = 25 regs, ZERO spills!) ----

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot4_4p_m1(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, w2: *const u8, w3: *const u8,
        sw0: *const u16, sw1: *const u16, sw2: *const u16, sw3: *const u16,
        smul: f32, k: usize, ng: usize, g: usize,
        out: *mut f32,
    ) {
        let _ = k;
        let mut accf = [vdupq_n_f32(0.0); 8];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut p0 = w0 as *const i8;
        let mut p1 = w1 as *const i8;
        let mut p2 = w2 as *const i8;
        let mut p3 = w3 as *const i8;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 8];
            for _ in 0..steps {
                let av = vld1q_s8(ap);
                macro_rules! step_half {
                    ($off:expr, $lo_l:literal, $hi_l:literal) => {
                        let a0 = vld1q_s8(p0.add($off));
                        let a1 = vld1q_s8(p0.add($off + 16));
                        let b0 = vld1q_s8(p1.add($off));
                        let b1 = vld1q_s8(p1.add($off + 16));
                        sdot_lane!(acc[0], vshlq_n_s8::<4>(a0), av, $lo_l);
                        sdot_lane!(acc[1], vshlq_n_s8::<4>(a1), av, $lo_l);
                        sdot_lane!(acc[2], vshlq_n_s8::<4>(b0), av, $lo_l);
                        sdot_lane!(acc[3], vshlq_n_s8::<4>(b1), av, $lo_l);
                        sdot_lane!(acc[0], vandq_s8(a0, mask), av, $hi_l);
                        sdot_lane!(acc[1], vandq_s8(a1, mask), av, $hi_l);
                        sdot_lane!(acc[2], vandq_s8(b0, mask), av, $hi_l);
                        sdot_lane!(acc[3], vandq_s8(b1, mask), av, $hi_l);

                        let c0 = vld1q_s8(p2.add($off));
                        let c1 = vld1q_s8(p2.add($off + 16));
                        let d0 = vld1q_s8(p3.add($off));
                        let d1 = vld1q_s8(p3.add($off + 16));
                        sdot_lane!(acc[4], vshlq_n_s8::<4>(c0), av, $lo_l);
                        sdot_lane!(acc[5], vshlq_n_s8::<4>(c1), av, $lo_l);
                        sdot_lane!(acc[6], vshlq_n_s8::<4>(d0), av, $lo_l);
                        sdot_lane!(acc[7], vshlq_n_s8::<4>(d1), av, $lo_l);
                        sdot_lane!(acc[4], vandq_s8(c0, mask), av, $hi_l);
                        sdot_lane!(acc[5], vandq_s8(c1, mask), av, $hi_l);
                        sdot_lane!(acc[6], vandq_s8(d0, mask), av, $hi_l);
                        sdot_lane!(acc[7], vandq_s8(d1, mask), av, $hi_l);
                    };
                }
                step_half!(0, "0", "1");
                step_half!(32, "2", "3");
                p0 = p0.add(64);
                p1 = p1.add(64);
                p2 = p2.add(64);
                p3 = p3.add(64);
                ap = ap.add(16);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            let (s4, s5) = load_f16x8(sw2.add(c * 8));
            let (s6, s7) = load_f16x8(sw3.add(c * 8));
            accf[0] = vfmaq_f32(accf[0], vcvtq_f32_s32(acc[0]), vmulq_n_f32(s0, x));
            accf[1] = vfmaq_f32(accf[1], vcvtq_f32_s32(acc[1]), vmulq_n_f32(s1, x));
            accf[2] = vfmaq_f32(accf[2], vcvtq_f32_s32(acc[2]), vmulq_n_f32(s2, x));
            accf[3] = vfmaq_f32(accf[3], vcvtq_f32_s32(acc[3]), vmulq_n_f32(s3, x));
            accf[4] = vfmaq_f32(accf[4], vcvtq_f32_s32(acc[4]), vmulq_n_f32(s4, x));
            accf[5] = vfmaq_f32(accf[5], vcvtq_f32_s32(acc[5]), vmulq_n_f32(s5, x));
            accf[6] = vfmaq_f32(accf[6], vcvtq_f32_s32(acc[6]), vmulq_n_f32(s6, x));
            accf[7] = vfmaq_f32(accf[7], vcvtq_f32_s32(acc[7]), vmulq_n_f32(s7, x));
        }
        for i in 0..8 {
            vst1q_f32(out.add(i * 4), accf[i]);
        }
    }

    // ---- Q4 / Q3: Zero-spill dotprod panel (R = 4, 2, 1; max 25 regs!) ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn panel4(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        macro_rules! go {
            ($n:literal) => {{
                dot4::<$n>(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
                r += $n;
            }};
        }
        while r < rows {
            match rows - r {
                8.. => {
                    dot4_r8(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
                    r += 8;
                }
                4..8 => go!(4),
                2..4 => go!(2),
                _ => go!(1),
            }
        }
    }

    /// Spill-free 8-row x 8-output Q4/Q3 encoder microkernel:
    /// keeps `accf` in `[f32; 64]` on stack (updated once per 64-k group) so the hot k-loop uses
    /// only 16 `acc` + 4 `w` + 2 `av` + 1 `mask` = 23 <= 32 NEON registers (ZERO inner-loop spills!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    unsafe fn dot4_r8(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [0.0f32; 64];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 2]; 8];
            for _ in 0..steps {
                let v0 = vld1q_s8(wp);
                let vec1 = vld1q_s8(wp.add(16));
                let l0 = vshlq_n_s8::<4>(v0);
                let l1 = vshlq_n_s8::<4>(vec1);
                let h0 = vandq_s8(v0, mask);
                let h1 = vandq_s8(vec1, mask);
                let v2 = vld1q_s8(wp.add(32));
                let v3 = vld1q_s8(wp.add(48));
                let l2 = vshlq_n_s8::<4>(v2);
                let l3 = vshlq_n_s8::<4>(v3);
                let h2 = vandq_s8(v2, mask);
                let h3 = vandq_s8(v3, mask);
                for r in 0..8 {
                    let av = vld1q_s8(a.add(r * k + a_off));
                    sdot_lane!(acc[r][0], l0, av, "0");
                    sdot_lane!(acc[r][1], l1, av, "0");
                    sdot_lane!(acc[r][0], h0, av, "1");
                    sdot_lane!(acc[r][1], h1, av, "1");
                    sdot_lane!(acc[r][0], l2, av, "2");
                    sdot_lane!(acc[r][1], l3, av, "2");
                    sdot_lane!(acc[r][0], h2, av, "3");
                    sdot_lane!(acc[r][1], h3, av, "3");
                }
                wp = wp.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let fp = accf.as_mut_ptr();
            for r in 0..8 {
                let x = *sa.add(r * ng + c) * smul;
                let a0 = vld1q_f32(fp.add(r * 8));
                let a1 = vld1q_f32(fp.add(r * 8 + 4));
                vst1q_f32(fp.add(r * 8), vfmaq_f32(a0, vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                vst1q_f32(fp.add(r * 8 + 4), vfmaq_f32(a1, vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
            }
        }
        let fp = accf.as_ptr();
        for r in 0..8 {
            vst1q_f32(out.add(r * stride), vld1q_f32(fp.add(r * 8)));
            vst1q_f32(out.add(r * stride + 4), vld1q_f32(fp.add(r * 8 + 4)));
        }
    }

    /// Spill-free 2-panel (16 outputs) x 4-row (`beam=4`!) Q4/Q3 microkernel with direct-write c==0/c==ng-1!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot4_2p_r4(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        smul: f32, k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut accf = core::mem::MaybeUninit::<[f32; 64]>::uninit();
        let fp = accf.as_mut_ptr() as *mut f32;
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp0 = w0 as *const i8;
        let mut wp1 = w1 as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 4];
            for _ in 0..steps {
                let av0 = vld1q_s8(a.add(a_off));
                let av1 = vld1q_s8(a.add(k + a_off));
                let av2 = vld1q_s8(a.add(2 * k + a_off));
                let av3 = vld1q_s8(a.add(3 * k + a_off));
                macro_rules! half_step {
                    ($off:expr, $lo_l:literal, $hi_l:literal) => {
                        let a0 = vld1q_s8(wp0.add($off));
                        let a1 = vld1q_s8(wp0.add($off + 16));
                        let b0 = vld1q_s8(wp1.add($off));
                        let b1 = vld1q_s8(wp1.add($off + 16));
                        let la0 = vshlq_n_s8::<4>(a0);
                        let la1 = vshlq_n_s8::<4>(a1);
                        let lb0 = vshlq_n_s8::<4>(b0);
                        let lb1 = vshlq_n_s8::<4>(b1);
                        sdot_lane!(acc[0][0], la0, av0, $lo_l); sdot_lane!(acc[0][1], la1, av0, $lo_l);
                        sdot_lane!(acc[0][2], lb0, av0, $lo_l); sdot_lane!(acc[0][3], lb1, av0, $lo_l);
                        sdot_lane!(acc[1][0], la0, av1, $lo_l); sdot_lane!(acc[1][1], la1, av1, $lo_l);
                        sdot_lane!(acc[1][2], lb0, av1, $lo_l); sdot_lane!(acc[1][3], lb1, av1, $lo_l);
                        sdot_lane!(acc[2][0], la0, av2, $lo_l); sdot_lane!(acc[2][1], la1, av2, $lo_l);
                        sdot_lane!(acc[2][2], lb0, av2, $lo_l); sdot_lane!(acc[2][3], lb1, av2, $lo_l);
                        sdot_lane!(acc[3][0], la0, av3, $lo_l); sdot_lane!(acc[3][1], la1, av3, $lo_l);
                        sdot_lane!(acc[3][2], lb0, av3, $lo_l); sdot_lane!(acc[3][3], lb1, av3, $lo_l);

                        let ha0 = vandq_s8(a0, mask);
                        let ha1 = vandq_s8(a1, mask);
                        let hb0 = vandq_s8(b0, mask);
                        let hb1 = vandq_s8(b1, mask);
                        sdot_lane!(acc[0][0], ha0, av0, $hi_l); sdot_lane!(acc[0][1], ha1, av0, $hi_l);
                        sdot_lane!(acc[0][2], hb0, av0, $hi_l); sdot_lane!(acc[0][3], hb1, av0, $hi_l);
                        sdot_lane!(acc[1][0], ha0, av1, $hi_l); sdot_lane!(acc[1][1], ha1, av1, $hi_l);
                        sdot_lane!(acc[1][2], hb0, av1, $hi_l); sdot_lane!(acc[1][3], hb1, av1, $hi_l);
                        sdot_lane!(acc[2][0], ha0, av2, $hi_l); sdot_lane!(acc[2][1], ha1, av2, $hi_l);
                        sdot_lane!(acc[2][2], hb0, av2, $hi_l); sdot_lane!(acc[2][3], hb1, av2, $hi_l);
                        sdot_lane!(acc[3][0], ha0, av3, $hi_l); sdot_lane!(acc[3][1], ha1, av3, $hi_l);
                        sdot_lane!(acc[3][2], hb0, av3, $hi_l); sdot_lane!(acc[3][3], hb1, av3, $hi_l);
                    };
                }
                half_step!(0, "0", "1");
                half_step!(32, "2", "3");
                wp0 = wp0.add(64);
                wp1 = wp1.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            if c == 0 {
                for r in 0..4 {
                    let x = *sa.add(r * ng) * smul;
                    let dst = if ng == 1 { out.add(r * stride) } else { fp.add(r * 16) };
                    vst1q_f32(dst, vmulq_f32(vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(dst.add(4), vmulq_f32(vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(dst.add(8), vmulq_f32(vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(dst.add(12), vmulq_f32(vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            } else if c + 1 == ng {
                for r in 0..4 {
                    let x = *sa.add(r * ng + c) * smul;
                    let src = fp.add(r * 16);
                    let dst = out.add(r * stride);
                    vst1q_f32(dst, vfmaq_f32(vld1q_f32(src), vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(dst.add(4), vfmaq_f32(vld1q_f32(src.add(4)), vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(dst.add(8), vfmaq_f32(vld1q_f32(src.add(8)), vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(dst.add(12), vfmaq_f32(vld1q_f32(src.add(12)), vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            } else {
                for r in 0..4 {
                    let x = *sa.add(r * ng + c) * smul;
                    let row = fp.add(r * 16);
                    vst1q_f32(row, vfmaq_f32(vld1q_f32(row), vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(row.add(4), vfmaq_f32(vld1q_f32(row.add(4)), vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(row.add(8), vfmaq_f32(vld1q_f32(row.add(8)), vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(row.add(12), vfmaq_f32(vld1q_f32(row.add(12)), vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    #[target_feature(enable = "dotprod")]
    unsafe fn dot4<const R: usize>(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; R];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 2]; R];
            for _ in 0..steps {
                let av: [int8x16_t; R] = core::array::from_fn(|r| vld1q_s8(a.add(r * k + a_off)));
                let v0 = vld1q_s8(wp);
                let vec1 = vld1q_s8(wp.add(16));
                let l0 = vshlq_n_s8::<4>(v0);
                let l1 = vshlq_n_s8::<4>(vec1);
                let h0 = vandq_s8(v0, mask);
                let h1 = vandq_s8(vec1, mask);
                for r in 0..R {
                    sdot_lane!(acc[r][0], l0, av[r], "0");
                    sdot_lane!(acc[r][1], l1, av[r], "0");
                }
                for r in 0..R {
                    sdot_lane!(acc[r][0], h0, av[r], "1");
                    sdot_lane!(acc[r][1], h1, av[r], "1");
                }
                let v2 = vld1q_s8(wp.add(32));
                let v3 = vld1q_s8(wp.add(48));
                let l2 = vshlq_n_s8::<4>(v2);
                let l3 = vshlq_n_s8::<4>(v3);
                let h2 = vandq_s8(v2, mask);
                let h3 = vandq_s8(v3, mask);
                for r in 0..R {
                    sdot_lane!(acc[r][0], l2, av[r], "2");
                    sdot_lane!(acc[r][1], l3, av[r], "2");
                }
                for r in 0..R {
                    sdot_lane!(acc[r][0], h2, av[r], "3");
                    sdot_lane!(acc[r][1], h3, av[r], "3");
                }
                wp = wp.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for r in 0..R {
                let x = *sa.add(r * ng + c) * smul;
                accf[r][0] = vfmaq_f32(accf[r][0], vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x));
                accf[r][1] = vfmaq_f32(accf[r][1], vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x));
            }
        }
        for r in 0..R {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    /// 2 panels (16 outputs) x R rows (R = 1 or 2; <= 24 regs, ZERO spills!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot4_2p<const R: usize>(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        smul: f32, k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 4]; R];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp0 = w0 as *const i8;
        let mut wp1 = w1 as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; R];
            for _ in 0..steps {
                let av: [int8x16_t; R] = core::array::from_fn(|r| vld1q_s8(a.add(r * k + a_off)));
                let a0 = vld1q_s8(wp0);
                let a1 = vld1q_s8(wp0.add(16));
                let b0 = vld1q_s8(wp1);
                let b1 = vld1q_s8(wp1.add(16));
                let la0 = vshlq_n_s8::<4>(a0);
                let la1 = vshlq_n_s8::<4>(a1);
                let lb0 = vshlq_n_s8::<4>(b0);
                let lb1 = vshlq_n_s8::<4>(b1);
                for r in 0..R {
                    sdot_lane!(acc[r][0], la0, av[r], "0");
                    sdot_lane!(acc[r][1], la1, av[r], "0");
                    sdot_lane!(acc[r][2], lb0, av[r], "0");
                    sdot_lane!(acc[r][3], lb1, av[r], "0");
                }
                let ha0 = vandq_s8(a0, mask);
                let ha1 = vandq_s8(a1, mask);
                let hb0 = vandq_s8(b0, mask);
                let hb1 = vandq_s8(b1, mask);
                for r in 0..R {
                    sdot_lane!(acc[r][0], ha0, av[r], "1");
                    sdot_lane!(acc[r][1], ha1, av[r], "1");
                    sdot_lane!(acc[r][2], hb0, av[r], "1");
                    sdot_lane!(acc[r][3], hb1, av[r], "1");
                }

                let a2 = vld1q_s8(wp0.add(32));
                let a3 = vld1q_s8(wp0.add(48));
                let b2 = vld1q_s8(wp1.add(32));
                let b3 = vld1q_s8(wp1.add(48));
                let la2 = vshlq_n_s8::<4>(a2);
                let la3 = vshlq_n_s8::<4>(a3);
                let lb2 = vshlq_n_s8::<4>(b2);
                let lb3 = vshlq_n_s8::<4>(b3);
                for r in 0..R {
                    sdot_lane!(acc[r][0], la2, av[r], "2");
                    sdot_lane!(acc[r][1], la3, av[r], "2");
                    sdot_lane!(acc[r][2], lb2, av[r], "2");
                    sdot_lane!(acc[r][3], lb3, av[r], "2");
                }
                let ha2 = vandq_s8(a2, mask);
                let ha3 = vandq_s8(a3, mask);
                let hb2 = vandq_s8(b2, mask);
                let hb3 = vandq_s8(b3, mask);
                for r in 0..R {
                    sdot_lane!(acc[r][0], ha2, av[r], "3");
                    sdot_lane!(acc[r][1], ha3, av[r], "3");
                    sdot_lane!(acc[r][2], hb2, av[r], "3");
                    sdot_lane!(acc[r][3], hb3, av[r], "3");
                }

                wp0 = wp0.add(64);
                wp1 = wp1.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            for r in 0..R {
                let x = *sa.add(r * ng + c) * smul;
                accf[r][0] = vfmaq_f32(accf[r][0], vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x));
                accf[r][1] = vfmaq_f32(accf[r][1], vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x));
                accf[r][2] = vfmaq_f32(accf[r][2], vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x));
                accf[r][3] = vfmaq_f32(accf[r][3], vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x));
            }
        }
        for r in 0..R {
            let row = out.add(r * stride);
            vst1q_f32(row, accf[r][0]);
            vst1q_f32(row.add(4), accf[r][1]);
            vst1q_f32(row.add(8), accf[r][2]);
            vst1q_f32(row.add(12), accf[r][3]);
        }
    }

    // ---- Q4 / Q3: ZERO-`vzip` ARMv8.6 `i8mm` (`smmla`) — 32 MACs/instr (2x `sdot`)! ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn panel4_i8mm_fast(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        while r + 8 <= rows {
            mmla4_r8_fast(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
            r += 8;
        }
        while r + 4 <= rows {
            mmla4_r4_fast(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
            r += 4;
        }
        if r + 2 <= rows {
            mmla4_r2_fast(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
            r += 2;
        }
        if r < rows {
            mmla4_m1_fast(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride));
        }
    }

    /// 2 panels (16 outputs) x 1 row (`beam=1`) zero-`vzip` Q4/Q3 `smmla` GEMV!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla4_2p_m1(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        smul: f32, k: usize, ng: usize, g: usize, out: *mut f32,
    ) {
        let _ = k;
        let mut accf = [vdupq_n_f32(0.0); 4];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp0 = w0 as *const i8;
        let mut wp1 = w1 as *const i8;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 8];
            for _ in 0..steps {
                let a_lo = vld1q_s8(ap);
                let a_hi = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a_lo)));
                macro_rules! m1_pair {
                    ($wp:expr, $off:expr, $idx:literal) => {
                        let v = vld1q_s8($wp.add($off));
                        smmla_op!(acc[$idx], a_lo, vshlq_n_s8::<4>(v));
                        smmla_op!(acc[$idx], a_hi, vandq_s8(v, mask));
                    };
                }
                m1_pair!(wp0, 0, 0);
                m1_pair!(wp0, 16, 1);
                m1_pair!(wp0, 32, 2);
                m1_pair!(wp0, 48, 3);
                m1_pair!(wp1, 0, 4);
                m1_pair!(wp1, 16, 5);
                m1_pair!(wp1, 32, 6);
                m1_pair!(wp1, 48, 7);
                wp0 = wp0.add(64);
                wp1 = wp1.add(64);
                ap = ap.add(16);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            let d0 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[0]), vreinterpretq_s64_s32(acc[1])));
            let d1 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[2]), vreinterpretq_s64_s32(acc[3])));
            let d2 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[4]), vreinterpretq_s64_s32(acc[5])));
            let d3 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[6]), vreinterpretq_s64_s32(acc[7])));
            accf[0] = vfmaq_f32(accf[0], vcvtq_f32_s32(d0), vmulq_n_f32(s0, x));
            accf[1] = vfmaq_f32(accf[1], vcvtq_f32_s32(d1), vmulq_n_f32(s1, x));
            accf[2] = vfmaq_f32(accf[2], vcvtq_f32_s32(d2), vmulq_n_f32(s2, x));
            accf[3] = vfmaq_f32(accf[3], vcvtq_f32_s32(d3), vmulq_n_f32(s3, x));
        }
        vst1q_f32(out, accf[0]);
        vst1q_f32(out.add(4), accf[1]);
        vst1q_f32(out.add(8), accf[2]);
        vst1q_f32(out.add(12), accf[3]);
    }

    /// 8 rows x 8 outputs Encoder zero-`vzip` Q4/Q3 `smmla` microkernel (80% pure `smmla`!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla4_r8_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = core::mem::MaybeUninit::<[f32; 64]>::uninit();
        let fp = accf.as_mut_ptr() as *mut f32;
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut p_off = 0usize;
        let stride_p = 2 * k;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 4];
            for _ in 0..steps {
                // Split lo/hi passes (re-reading L1-hot 64B wp) -> peak 22 regs, ZERO inner-loop spills, 16-way smmla!
                let l0 = vshlq_n_s8::<4>(vld1q_s8(wp));
                let l1 = vshlq_n_s8::<4>(vld1q_s8(wp.add(16)));
                let l2 = vshlq_n_s8::<4>(vld1q_s8(wp.add(32)));
                let l3 = vshlq_n_s8::<4>(vld1q_s8(wp.add(48)));
                for p_i in 0..4 {
                    let ap_lo = vld1q_s8(a.add(p_i * stride_p + p_off));
                    smmla_op!(acc[p_i][0], ap_lo, l0);
                    smmla_op!(acc[p_i][1], ap_lo, l1);
                    smmla_op!(acc[p_i][2], ap_lo, l2);
                    smmla_op!(acc[p_i][3], ap_lo, l3);
                }
                let h0 = vandq_s8(vld1q_s8(wp), mask);
                let h1 = vandq_s8(vld1q_s8(wp.add(16)), mask);
                let h2 = vandq_s8(vld1q_s8(wp.add(32)), mask);
                let h3 = vandq_s8(vld1q_s8(wp.add(48)), mask);
                for p_i in 0..4 {
                    let ap_hi = vld1q_s8(a.add(p_i * stride_p + p_off + 16));
                    smmla_op!(acc[p_i][0], ap_hi, h0);
                    smmla_op!(acc[p_i][1], ap_hi, h1);
                    smmla_op!(acc[p_i][2], ap_hi, h2);
                    smmla_op!(acc[p_i][3], ap_hi, h3);
                }
                wp = wp.add(64);
                p_off += 32;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..4 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                let v_lo0 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23)));
                let v_lo1 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67)));
                let v_hi0 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23)));
                let v_hi1 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67)));
                if c == 0 {
                    let d0 = if ng == 1 { out.add(r_lo * stride) } else { fp.add(r_lo * 8) };
                    let d1 = if ng == 1 { out.add(r_hi * stride) } else { fp.add(r_hi * 8) };
                    vst1q_f32(d0, vmulq_f32(v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(d0.add(4), vmulq_f32(v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(d1, vmulq_f32(v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(d1.add(4), vmulq_f32(v_hi1, vmulq_n_f32(s1, x1)));
                } else if c + 1 == ng {
                    let p0 = fp.add(r_lo * 8);
                    let p1 = fp.add(r_hi * 8);
                    let d0 = out.add(r_lo * stride);
                    let d1 = out.add(r_hi * stride);
                    vst1q_f32(d0, vfmaq_f32(vld1q_f32(p0), v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(d0.add(4), vfmaq_f32(vld1q_f32(p0.add(4)), v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(d1, vfmaq_f32(vld1q_f32(p1), v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(d1.add(4), vfmaq_f32(vld1q_f32(p1.add(4)), v_hi1, vmulq_n_f32(s1, x1)));
                } else {
                    let p0 = fp.add(r_lo * 8);
                    let p1 = fp.add(r_hi * 8);
                    vst1q_f32(p0, vfmaq_f32(vld1q_f32(p0), v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(p0.add(4), vfmaq_f32(vld1q_f32(p0.add(4)), v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(p1, vfmaq_f32(vld1q_f32(p1), v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(p1.add(4), vfmaq_f32(vld1q_f32(p1.add(4)), v_hi1, vmulq_n_f32(s1, x1)));
                }
            }
        }
    }

    /// Multi-panel (`n_panels` x 8 outputs) x 4 rows (`beam=4`, `g == 64`) zero-spill 8-way interleaved Q4/Q3 `smmla`!
    /// Hoists `mask`, callee-saved regs, and pre-scaled `sa * smul` ONCE across the entire panel chunk (33x fewer calls!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla4_r4_panels_g64_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, n_panels: usize, out: *mut f32, stride: usize,
    ) {
        let mut sa_s = [0.0f32; 128];
        let vsmul = vdupq_n_f32(smul);
        let sa_tot = 4 * ng;
        let mut si = 0usize;
        while si + 4 <= sa_tot {
            vst1q_f32(sa_s.as_mut_ptr().add(si), vmulq_f32(vld1q_f32(sa.add(si)), vsmul));
            si += 4;
        }
        while si < sa_tot {
            *sa_s.as_mut_ptr().add(si) = *sa.add(si) * smul;
            si += 1;
        }
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut swp = sw;
        let sa_p = sa_s.as_ptr();
        for p_idx in 0..n_panels {
            let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
            let mut ap0 = a;
            let mut ap1 = a.add(2 * k);
            for c in 0..ng {
                let mut acc = [[vdupq_n_s32(0); 4]; 2];
                for _ in 0..4 {
                    let v0 = vld1q_s8(wp);
                    let vec1 = vld1q_s8(wp.add(16));
                    let v2 = vld1q_s8(wp.add(32));
                    let v3 = vld1q_s8(wp.add(48));
                    {
                        let ap0_lo = vld1q_s8(ap0);
                        let ap1_lo = vld1q_s8(ap1);
                        let w0 = vshlq_n_s8::<4>(v0);
                        let w1 = vshlq_n_s8::<4>(vec1);
                        smmla_op!(acc[0][0], ap0_lo, w0);
                        smmla_op!(acc[1][0], ap1_lo, w0);
                        smmla_op!(acc[0][1], ap0_lo, w1);
                        smmla_op!(acc[1][1], ap1_lo, w1);
                        let w2 = vshlq_n_s8::<4>(v2);
                        let w3 = vshlq_n_s8::<4>(v3);
                        smmla_op!(acc[0][2], ap0_lo, w2);
                        smmla_op!(acc[1][2], ap1_lo, w2);
                        smmla_op!(acc[0][3], ap0_lo, w3);
                        smmla_op!(acc[1][3], ap1_lo, w3);
                    }
                    {
                        let ap0_hi = vld1q_s8(ap0.add(16));
                        let ap1_hi = vld1q_s8(ap1.add(16));
                        let w0 = vandq_s8(v0, mask);
                        let w1 = vandq_s8(vec1, mask);
                        smmla_op!(acc[0][0], ap0_hi, w0);
                        smmla_op!(acc[1][0], ap1_hi, w0);
                        smmla_op!(acc[0][1], ap0_hi, w1);
                        smmla_op!(acc[1][1], ap1_hi, w1);
                        let w2 = vandq_s8(v2, mask);
                        let w3 = vandq_s8(v3, mask);
                        smmla_op!(acc[0][2], ap0_hi, w2);
                        smmla_op!(acc[1][2], ap1_hi, w2);
                        smmla_op!(acc[0][3], ap0_hi, w3);
                        smmla_op!(acc[1][3], ap1_hi, w3);
                    }
                    wp = wp.add(64);
                    ap0 = ap0.add(32);
                    ap1 = ap1.add(32);
                }
                let (s0, s1) = load_f16x8(swp);
                swp = swp.add(8);
                for p_i in 0..2 {
                    let r_lo = p_i * 2;
                    let r_hi = r_lo + 1;
                    let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                    let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                    let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                    let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                    let x0 = *sa_p.add(r_lo * ng + c);
                    let x1 = *sa_p.add(r_hi * ng + c);
                    accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                    accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                    accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                    accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
                }
            }
            let op = out.add(p_idx * 8);
            for r in 0..4 {
                vst1q_f32(op.add(r * stride), accf[r][0]);
                vst1q_f32(op.add(r * stride + 4), accf[r][1]);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla4_r4_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut ap0 = a;
        let mut ap1 = a.add(2 * k);
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 2];
            for _ in 0..steps {
                // 8-way interleaved lo then hi -> hides 4-cycle smmla latency across all 8 accs, peak 24 regs, ZERO spills!
                let v0 = vld1q_s8(wp);
                let vec1 = vld1q_s8(wp.add(16));
                let v2 = vld1q_s8(wp.add(32));
                let v3 = vld1q_s8(wp.add(48));
                {
                    let ap0_lo = vld1q_s8(ap0);
                    let ap1_lo = vld1q_s8(ap1);
                    let w0 = vshlq_n_s8::<4>(v0);
                    let w1 = vshlq_n_s8::<4>(vec1);
                    smmla_op!(acc[0][0], ap0_lo, w0);
                    smmla_op!(acc[1][0], ap1_lo, w0);
                    smmla_op!(acc[0][1], ap0_lo, w1);
                    smmla_op!(acc[1][1], ap1_lo, w1);
                    let w2 = vshlq_n_s8::<4>(v2);
                    let w3 = vshlq_n_s8::<4>(v3);
                    smmla_op!(acc[0][2], ap0_lo, w2);
                    smmla_op!(acc[1][2], ap1_lo, w2);
                    smmla_op!(acc[0][3], ap0_lo, w3);
                    smmla_op!(acc[1][3], ap1_lo, w3);
                }
                {
                    let ap0_hi = vld1q_s8(ap0.add(16));
                    let ap1_hi = vld1q_s8(ap1.add(16));
                    let w0 = vandq_s8(v0, mask);
                    let w1 = vandq_s8(vec1, mask);
                    smmla_op!(acc[0][0], ap0_hi, w0);
                    smmla_op!(acc[1][0], ap1_hi, w0);
                    smmla_op!(acc[0][1], ap0_hi, w1);
                    smmla_op!(acc[1][1], ap1_hi, w1);
                    let w2 = vandq_s8(v2, mask);
                    let w3 = vandq_s8(v3, mask);
                    smmla_op!(acc[0][2], ap0_hi, w2);
                    smmla_op!(acc[1][2], ap1_hi, w2);
                    smmla_op!(acc[0][3], ap0_hi, w3);
                    smmla_op!(acc[1][3], ap1_hi, w3);
                }
                wp = wp.add(64);
                ap0 = ap0.add(32);
                ap1 = ap1.add(32);
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..2 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
            }
        }
        for r in 0..4 {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla4_r2_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 2];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let _ = k;
        let mut wp = w as *const i8;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let ap_lo = vld1q_s8(ap);
                let ap_hi = vld1q_s8(ap.add(16));
                for oi in 0..4 {
                    let v = vld1q_s8(wp.add(oi * 16));
                    smmla_op!(acc[oi], ap_lo, vshlq_n_s8::<4>(v));
                    smmla_op!(acc[oi], ap_hi, vandq_s8(v, mask));
                }
                wp = wp.add(64);
                ap = ap.add(32);
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let c01 = vreinterpretq_s64_s32(acc[0]);
            let c23 = vreinterpretq_s64_s32(acc[1]);
            let c45 = vreinterpretq_s64_s32(acc[2]);
            let c67 = vreinterpretq_s64_s32(acc[3]);
            let x0 = *sa.add(c) * smul;
            let x1 = *sa.add(ng + c) * smul;
            accf[0][0] = vfmaq_f32(accf[0][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
            accf[0][1] = vfmaq_f32(accf[0][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
            accf[1][0] = vfmaq_f32(accf[1][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
            accf[1][1] = vfmaq_f32(accf[1][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
        }
        vst1q_f32(out, accf[0][0]);
        vst1q_f32(out.add(4), accf[0][1]);
        vst1q_f32(out.add(stride), accf[1][0]);
        vst1q_f32(out.add(stride + 4), accf[1][1]);
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla4_m1_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32,
    ) {
        let _ = k;
        let mut accf0 = vdupq_n_f32(0.0);
        let mut accf1 = vdupq_n_f32(0.0);
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let a_lo = vld1q_s8(ap);
                let a_hi = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a_lo)));
                for oi in 0..4 {
                    let v = vld1q_s8(wp.add(oi * 16));
                    smmla_op!(acc[oi], a_lo, vshlq_n_s8::<4>(v));
                    smmla_op!(acc[oi], a_hi, vandq_s8(v, mask));
                }
                wp = wp.add(64);
                ap = ap.add(16);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let d0 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[0]), vreinterpretq_s64_s32(acc[1])));
            let d1 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[2]), vreinterpretq_s64_s32(acc[3])));
            accf0 = vfmaq_f32(accf0, vcvtq_f32_s32(d0), vmulq_n_f32(s0, x));
            accf1 = vfmaq_f32(accf1, vcvtq_f32_s32(d1), vmulq_n_f32(s1, x));
        }
        vst1q_f32(out, accf0);
        vst1q_f32(out.add(4), accf1);
    }

    // ---- Q4 / Q3: ARMv8.6 i8mm (`smmla`) — legacy Dot4 layout fallback ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "i8mm,dotprod")]
    pub unsafe fn panel4_i8mm(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        while r + 4 <= rows {
            mmla4_r4(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
            r += 4;
        }
        if r + 2 <= rows {
            mmla4_r2(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
            r += 2;
        }
        if r < rows {
            dot4::<1>(q.add(r * k), sa.add(r * ng), w, sw, smul, k, ng, g, out.add(r * stride), stride);
        }
    }

    /// 4 rows x 8 outputs via `smmla` (2 row-pairs x 4 out-pairs = 8 int32 acc + 8 f32 acc = 24 regs, ZERO spills!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla4_r4(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            // acc[pair][out_pair]: pair 0 = (r0,r1), pair 1 = (r2,r3); out_pair 0..4 = (o0,o1)..(o6,o7)
            let mut acc = [[vdupq_n_s32(0); 4]; 2];
            for _ in 0..steps {
                let a0 = vreinterpretq_s64_s8(vld1q_s8(a.add(a_off)));
                let a1 = vreinterpretq_s64_s8(vld1q_s8(a.add(k + a_off)));
                let a2 = vreinterpretq_s64_s8(vld1q_s8(a.add(2 * k + a_off)));
                let a3 = vreinterpretq_s64_s8(vld1q_s8(a.add(3 * k + a_off)));
                // First 8 k: [r0[0..8] | r1[0..8]] and [r2[0..8] | r3[0..8]]
                let ap0_lo = vreinterpretq_s8_s64(vzip1q_s64(a0, a1));
                let ap1_lo = vreinterpretq_s8_s64(vzip1q_s64(a2, a3));
                let ap0_hi = vreinterpretq_s8_s64(vzip2q_s64(a0, a1));
                let ap1_hi = vreinterpretq_s8_s64(vzip2q_s64(a2, a3));

                // First 8 k of weights (wp[0..32]): transpose [o0..3: k0..3] + [o0..3: k4..7] -> [o0:k0..7 | o1:k0..7]
                let v0 = vld1q_s8(wp);
                let vec1 = vld1q_s8(wp.add(16));
                let l0 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v0));
                let h0 = vreinterpretq_s32_s8(vandq_s8(v0, mask));
                let l1 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(vec1));
                let h1 = vreinterpretq_s32_s8(vandq_s8(vec1, mask));
                let w01 = vreinterpretq_s8_s32(vzip1q_s32(l0, h0));
                let w23 = vreinterpretq_s8_s32(vzip2q_s32(l0, h0));
                let w45 = vreinterpretq_s8_s32(vzip1q_s32(l1, h1));
                let w67 = vreinterpretq_s8_s32(vzip2q_s32(l1, h1));
                smmla_op!(acc[0][0], ap0_lo, w01);
                smmla_op!(acc[0][1], ap0_lo, w23);
                smmla_op!(acc[0][2], ap0_lo, w45);
                smmla_op!(acc[0][3], ap0_lo, w67);
                smmla_op!(acc[1][0], ap1_lo, w01);
                smmla_op!(acc[1][1], ap1_lo, w23);
                smmla_op!(acc[1][2], ap1_lo, w45);
                smmla_op!(acc[1][3], ap1_lo, w67);

                // Next 8 k of weights (wp[32..64])
                let v2 = vld1q_s8(wp.add(32));
                let v3 = vld1q_s8(wp.add(48));
                let l2 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v2));
                let h2 = vreinterpretq_s32_s8(vandq_s8(v2, mask));
                let l3 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v3));
                let h3 = vreinterpretq_s32_s8(vandq_s8(v3, mask));
                let w01 = vreinterpretq_s8_s32(vzip1q_s32(l2, h2));
                let w23 = vreinterpretq_s8_s32(vzip2q_s32(l2, h2));
                let w45 = vreinterpretq_s8_s32(vzip1q_s32(l3, h3));
                let w67 = vreinterpretq_s8_s32(vzip2q_s32(l3, h3));
                smmla_op!(acc[0][0], ap0_hi, w01);
                smmla_op!(acc[0][1], ap0_hi, w23);
                smmla_op!(acc[0][2], ap0_hi, w45);
                smmla_op!(acc[0][3], ap0_hi, w67);
                smmla_op!(acc[1][0], ap1_hi, w01);
                smmla_op!(acc[1][1], ap1_hi, w23);
                smmla_op!(acc[1][2], ap1_hi, w45);
                smmla_op!(acc[1][3], ap1_hi, w67);

                wp = wp.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..2 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
            }
        }
        for r in 0..4 {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla4_r2(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 2];
        let steps = g / 16;
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let mut wp = w as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let a0 = vreinterpretq_s64_s8(vld1q_s8(a.add(a_off)));
                let a1 = vreinterpretq_s64_s8(vld1q_s8(a.add(k + a_off)));
                let ap_lo = vreinterpretq_s8_s64(vzip1q_s64(a0, a1));
                let ap_hi = vreinterpretq_s8_s64(vzip2q_s64(a0, a1));

                let v0 = vld1q_s8(wp);
                let vec1 = vld1q_s8(wp.add(16));
                let l0 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v0));
                let h0 = vreinterpretq_s32_s8(vandq_s8(v0, mask));
                let l1 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(vec1));
                let h1 = vreinterpretq_s32_s8(vandq_s8(vec1, mask));
                smmla_op!(acc[0], ap_lo, vreinterpretq_s8_s32(vzip1q_s32(l0, h0)));
                smmla_op!(acc[1], ap_lo, vreinterpretq_s8_s32(vzip2q_s32(l0, h0)));
                smmla_op!(acc[2], ap_lo, vreinterpretq_s8_s32(vzip1q_s32(l1, h1)));
                smmla_op!(acc[3], ap_lo, vreinterpretq_s8_s32(vzip2q_s32(l1, h1)));

                let v2 = vld1q_s8(wp.add(32));
                let v3 = vld1q_s8(wp.add(48));
                let l2 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v2));
                let h2 = vreinterpretq_s32_s8(vandq_s8(v2, mask));
                let l3 = vreinterpretq_s32_s8(vshlq_n_s8::<4>(v3));
                let h3 = vreinterpretq_s32_s8(vandq_s8(v3, mask));
                smmla_op!(acc[0], ap_hi, vreinterpretq_s8_s32(vzip1q_s32(l2, h2)));
                smmla_op!(acc[1], ap_hi, vreinterpretq_s8_s32(vzip2q_s32(l2, h2)));
                smmla_op!(acc[2], ap_hi, vreinterpretq_s8_s32(vzip1q_s32(l3, h3)));
                smmla_op!(acc[3], ap_hi, vreinterpretq_s8_s32(vzip2q_s32(l3, h3)));

                wp = wp.add(64);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let c01 = vreinterpretq_s64_s32(acc[0]);
            let c23 = vreinterpretq_s64_s32(acc[1]);
            let c45 = vreinterpretq_s64_s32(acc[2]);
            let c67 = vreinterpretq_s64_s32(acc[3]);
            let x0 = *sa.add(c) * smul;
            let x1 = *sa.add(ng + c) * smul;
            accf[0][0] = vfmaq_f32(accf[0][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
            accf[0][1] = vfmaq_f32(accf[0][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
            accf[1][0] = vfmaq_f32(accf[1][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
            accf[1][1] = vfmaq_f32(accf[1][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
        }
        vst1q_f32(out, accf[0][0]);
        vst1q_f32(out.add(4), accf[0][1]);
        vst1q_f32(out.add(stride), accf[1][0]);
        vst1q_f32(out.add(stride + 4), accf[1][1]);
    }

    // ---- Q2-LUT: Dual-LUT 4-panel (32 outputs) x m=1 GEMV (67% fewer shift/mask ops, ZERO spills!) ----

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot2_4p_m1(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, w2: *const u8, w3: *const u8,
        sw0: *const u16, sw1: *const u16, sw2: *const u16, sw3: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32, k: usize, ng: usize, g: usize,
        out: *mut f32,
    ) {
        let _ = k;
        let mut accf = [vdupq_n_f32(0.0); 8];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut p0 = w0;
        let mut p1 = w1;
        let mut p2 = w2;
        let mut p3 = w3;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 8];
            for _ in 0..steps {
                let av = vld1q_s8(ap);
                macro_rules! do_one {
                    ($wp:expr, $i0:literal, $i1:literal) => {
                        let q0 = vld1q_u8($wp);
                        let q1 = vld1q_u8($wp.add(16));
                        let l0 = vandq_u8(q0, mask0f);
                        let l1 = vandq_u8(q1, mask0f);
                        sdot_lane!(acc[$i0], vqtbl1q_s8(lut_lo, l0), av, "0");
                        sdot_lane!(acc[$i1], vqtbl1q_s8(lut_lo, l1), av, "0");
                        sdot_lane!(acc[$i0], vqtbl1q_s8(lut_hi, l0), av, "1");
                        sdot_lane!(acc[$i1], vqtbl1q_s8(lut_hi, l1), av, "1");
                        let h0 = vshrq_n_u8::<4>(q0);
                        let h1 = vshrq_n_u8::<4>(q1);
                        sdot_lane!(acc[$i0], vqtbl1q_s8(lut_lo, h0), av, "2");
                        sdot_lane!(acc[$i1], vqtbl1q_s8(lut_lo, h1), av, "2");
                        sdot_lane!(acc[$i0], vqtbl1q_s8(lut_hi, h0), av, "3");
                        sdot_lane!(acc[$i1], vqtbl1q_s8(lut_hi, h1), av, "3");
                    };
                }
                do_one!(p0, 0, 1);
                do_one!(p1, 2, 3);
                do_one!(p2, 4, 5);
                do_one!(p3, 6, 7);
                p0 = p0.add(32);
                p1 = p1.add(32);
                p2 = p2.add(32);
                p3 = p3.add(32);
                ap = ap.add(16);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            let (s4, s5) = load_f16x8(sw2.add(c * 8));
            let (s6, s7) = load_f16x8(sw3.add(c * 8));
            accf[0] = vfmaq_f32(accf[0], vcvtq_f32_s32(acc[0]), vmulq_n_f32(s0, x));
            accf[1] = vfmaq_f32(accf[1], vcvtq_f32_s32(acc[1]), vmulq_n_f32(s1, x));
            accf[2] = vfmaq_f32(accf[2], vcvtq_f32_s32(acc[2]), vmulq_n_f32(s2, x));
            accf[3] = vfmaq_f32(accf[3], vcvtq_f32_s32(acc[3]), vmulq_n_f32(s3, x));
            accf[4] = vfmaq_f32(accf[4], vcvtq_f32_s32(acc[4]), vmulq_n_f32(s4, x));
            accf[5] = vfmaq_f32(accf[5], vcvtq_f32_s32(acc[5]), vmulq_n_f32(s5, x));
            accf[6] = vfmaq_f32(accf[6], vcvtq_f32_s32(acc[6]), vmulq_n_f32(s6, x));
            accf[7] = vfmaq_f32(accf[7], vcvtq_f32_s32(acc[7]), vmulq_n_f32(s7, x));
        }
        for i in 0..8 {
            vst1q_f32(out.add(i * 4), accf[i]);
        }
    }

    // ---- Q2-LUT: Dual-LUT Zero-spill dotprod panel (R = 8, 4, 2, 1) ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn panel2(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        macro_rules! go {
            ($n:literal) => {{
                dot2::<$n>(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
                r += $n;
            }};
        }
        while r < rows {
            match rows - r {
                8.. => {
                    dot2_r8(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
                    r += 8;
                }
                4..8 => go!(4),
                2..4 => go!(2),
                _ => go!(1),
            }
        }
    }

    /// Spill-free Dual-LUT 8-row x 8-output Q2-LUT microkernel.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    unsafe fn dot2_r8(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [0.0f32; 64];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 2]; 8];
            for _ in 0..steps {
                let v0 = vld1q_u8(wp);
                let vec1 = vld1q_u8(wp.add(16));
                let l0 = vandq_u8(v0, mask0f);
                let l1 = vandq_u8(vec1, mask0f);
                let h0 = vshrq_n_u8::<4>(v0);
                let h1 = vshrq_n_u8::<4>(vec1);
                let w0_0 = vqtbl1q_s8(lut_lo, l0);
                let w1_0 = vqtbl1q_s8(lut_lo, l1);
                let w0_1 = vqtbl1q_s8(lut_hi, l0);
                let w1_1 = vqtbl1q_s8(lut_hi, l1);
                let w0_2 = vqtbl1q_s8(lut_lo, h0);
                let w1_2 = vqtbl1q_s8(lut_lo, h1);
                let w0_3 = vqtbl1q_s8(lut_hi, h0);
                let w1_3 = vqtbl1q_s8(lut_hi, h1);
                for r in 0..8 {
                    let av = vld1q_s8(a.add(r * k + a_off));
                    sdot_lane!(acc[r][0], w0_0, av, "0");
                    sdot_lane!(acc[r][1], w1_0, av, "0");
                    sdot_lane!(acc[r][0], w0_1, av, "1");
                    sdot_lane!(acc[r][1], w1_1, av, "1");
                    sdot_lane!(acc[r][0], w0_2, av, "2");
                    sdot_lane!(acc[r][1], w1_2, av, "2");
                    sdot_lane!(acc[r][0], w0_3, av, "3");
                    sdot_lane!(acc[r][1], w1_3, av, "3");
                }
                wp = wp.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let fp = accf.as_mut_ptr();
            for r in 0..8 {
                let x = *sa.add(r * ng + c) * smul;
                let a0 = vld1q_f32(fp.add(r * 8));
                let a1 = vld1q_f32(fp.add(r * 8 + 4));
                vst1q_f32(fp.add(r * 8), vfmaq_f32(a0, vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                vst1q_f32(fp.add(r * 8 + 4), vfmaq_f32(a1, vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
            }
        }
        let fp = accf.as_ptr();
        for r in 0..8 {
            vst1q_f32(out.add(r * stride), vld1q_f32(fp.add(r * 8)));
            vst1q_f32(out.add(r * stride + 4), vld1q_f32(fp.add(r * 8 + 4)));
        }
    }

    /// Spill-free Dual-LUT 2-panel (16 outputs) x 4-row (`beam=4` + Encoder!) Q2-LUT microkernel!
    /// Uses 67% fewer shift/mask ops (`& 0x0F`, `>> 4` + dual `vqtbl1q_s8`), max 29 regs, direct-write c==0/ng-1!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot2_2p_r4(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut accf = core::mem::MaybeUninit::<[f32; 64]>::uninit();
        let fp = accf.as_mut_ptr() as *mut f32;
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp0 = w0;
        let mut wp1 = w1;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 4];
            for _ in 0..steps {
                let av0 = vld1q_s8(a.add(a_off));
                let av1 = vld1q_s8(a.add(k + a_off));
                let av2 = vld1q_s8(a.add(2 * k + a_off));
                let av3 = vld1q_s8(a.add(3 * k + a_off));

                macro_rules! do_panel {
                    ($wp:expr, $c0:literal, $c1:literal) => {
                        let p0 = vld1q_u8($wp);
                        let p1 = vld1q_u8($wp.add(16));
                        let lo0 = vandq_u8(p0, mask0f);
                        let lo1 = vandq_u8(p1, mask0f);

                        let u0 = vqtbl1q_s8(lut_lo, lo0);
                        let u1 = vqtbl1q_s8(lut_lo, lo1);
                        sdot_lane!(acc[0][$c0], u0, av0, "0"); sdot_lane!(acc[0][$c1], u1, av0, "0");
                        sdot_lane!(acc[1][$c0], u0, av1, "0"); sdot_lane!(acc[1][$c1], u1, av1, "0");
                        sdot_lane!(acc[2][$c0], u0, av2, "0"); sdot_lane!(acc[2][$c1], u1, av2, "0");
                        sdot_lane!(acc[3][$c0], u0, av3, "0"); sdot_lane!(acc[3][$c1], u1, av3, "0");

                        let u0 = vqtbl1q_s8(lut_hi, lo0);
                        let u1 = vqtbl1q_s8(lut_hi, lo1);
                        sdot_lane!(acc[0][$c0], u0, av0, "1"); sdot_lane!(acc[0][$c1], u1, av0, "1");
                        sdot_lane!(acc[1][$c0], u0, av1, "1"); sdot_lane!(acc[1][$c1], u1, av1, "1");
                        sdot_lane!(acc[2][$c0], u0, av2, "1"); sdot_lane!(acc[2][$c1], u1, av2, "1");
                        sdot_lane!(acc[3][$c0], u0, av3, "1"); sdot_lane!(acc[3][$c1], u1, av3, "1");

                        let hi0 = vshrq_n_u8::<4>(p0);
                        let hi1 = vshrq_n_u8::<4>(p1);

                        let u0 = vqtbl1q_s8(lut_lo, hi0);
                        let u1 = vqtbl1q_s8(lut_lo, hi1);
                        sdot_lane!(acc[0][$c0], u0, av0, "2"); sdot_lane!(acc[0][$c1], u1, av0, "2");
                        sdot_lane!(acc[1][$c0], u0, av1, "2"); sdot_lane!(acc[1][$c1], u1, av1, "2");
                        sdot_lane!(acc[2][$c0], u0, av2, "2"); sdot_lane!(acc[2][$c1], u1, av2, "2");
                        sdot_lane!(acc[3][$c0], u0, av3, "2"); sdot_lane!(acc[3][$c1], u1, av3, "2");

                        let u0 = vqtbl1q_s8(lut_hi, hi0);
                        let u1 = vqtbl1q_s8(lut_hi, hi1);
                        sdot_lane!(acc[0][$c0], u0, av0, "3"); sdot_lane!(acc[0][$c1], u1, av0, "3");
                        sdot_lane!(acc[1][$c0], u0, av1, "3"); sdot_lane!(acc[1][$c1], u1, av1, "3");
                        sdot_lane!(acc[2][$c0], u0, av2, "3"); sdot_lane!(acc[2][$c1], u1, av2, "3");
                        sdot_lane!(acc[3][$c0], u0, av3, "3"); sdot_lane!(acc[3][$c1], u1, av3, "3");
                    };
                }
                do_panel!(wp0, 0, 1);
                do_panel!(wp1, 2, 3);

                wp0 = wp0.add(32);
                wp1 = wp1.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            if c == 0 {
                for r in 0..4 {
                    let x = *sa.add(r * ng) * smul;
                    let dst = if ng == 1 { out.add(r * stride) } else { fp.add(r * 16) };
                    vst1q_f32(dst, vmulq_f32(vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(dst.add(4), vmulq_f32(vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(dst.add(8), vmulq_f32(vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(dst.add(12), vmulq_f32(vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            } else if c + 1 == ng {
                for r in 0..4 {
                    let x = *sa.add(r * ng + c) * smul;
                    let src = fp.add(r * 16);
                    let dst = out.add(r * stride);
                    vst1q_f32(dst, vfmaq_f32(vld1q_f32(src), vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(dst.add(4), vfmaq_f32(vld1q_f32(src.add(4)), vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(dst.add(8), vfmaq_f32(vld1q_f32(src.add(8)), vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(dst.add(12), vfmaq_f32(vld1q_f32(src.add(12)), vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            } else {
                for r in 0..4 {
                    let x = *sa.add(r * ng + c) * smul;
                    let row = fp.add(r * 16);
                    vst1q_f32(row, vfmaq_f32(vld1q_f32(row), vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x)));
                    vst1q_f32(row.add(4), vfmaq_f32(vld1q_f32(row.add(4)), vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x)));
                    vst1q_f32(row.add(8), vfmaq_f32(vld1q_f32(row.add(8)), vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x)));
                    vst1q_f32(row.add(12), vfmaq_f32(vld1q_f32(row.add(12)), vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x)));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    #[target_feature(enable = "dotprod")]
    unsafe fn dot2<const R: usize>(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; R];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 2]; R];
            for _ in 0..steps {
                let av: [int8x16_t; R] = core::array::from_fn(|r| vld1q_s8(a.add(r * k + a_off)));
                let v0 = vld1q_u8(wp);
                let vec1 = vld1q_u8(wp.add(16));
                let l0 = vandq_u8(v0, mask0f);
                let l1 = vandq_u8(vec1, mask0f);

                let w0 = vqtbl1q_s8(lut_lo, l0);
                let w1 = vqtbl1q_s8(lut_lo, l1);
                for r in 0..R {
                    sdot_lane!(acc[r][0], w0, av[r], "0");
                    sdot_lane!(acc[r][1], w1, av[r], "0");
                }
                let w0 = vqtbl1q_s8(lut_hi, l0);
                let w1 = vqtbl1q_s8(lut_hi, l1);
                for r in 0..R {
                    sdot_lane!(acc[r][0], w0, av[r], "1");
                    sdot_lane!(acc[r][1], w1, av[r], "1");
                }
                let h0 = vshrq_n_u8::<4>(v0);
                let h1 = vshrq_n_u8::<4>(vec1);
                let w0 = vqtbl1q_s8(lut_lo, h0);
                let w1 = vqtbl1q_s8(lut_lo, h1);
                for r in 0..R {
                    sdot_lane!(acc[r][0], w0, av[r], "2");
                    sdot_lane!(acc[r][1], w1, av[r], "2");
                }
                let w0 = vqtbl1q_s8(lut_hi, h0);
                let w1 = vqtbl1q_s8(lut_hi, h1);
                for r in 0..R {
                    sdot_lane!(acc[r][0], w0, av[r], "3");
                    sdot_lane!(acc[r][1], w1, av[r], "3");
                }

                wp = wp.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for r in 0..R {
                let x = *sa.add(r * ng + c) * smul;
                accf[r][0] = vfmaq_f32(accf[r][0], vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x));
                accf[r][1] = vfmaq_f32(accf[r][1], vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x));
            }
        }
        for r in 0..R {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn dot2_2p<const R: usize>(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 4]; R];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp0 = w0;
        let mut wp1 = w1;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; R];
            for _ in 0..steps {
                let av: [int8x16_t; R] = core::array::from_fn(|r| vld1q_s8(a.add(r * k + a_off)));
                macro_rules! do_p {
                    ($wp:expr, $c0:literal, $c1:literal) => {
                        let p0 = vld1q_u8($wp);
                        let p1 = vld1q_u8($wp.add(16));
                        let l0 = vandq_u8(p0, mask0f);
                        let l1 = vandq_u8(p1, mask0f);
                        let u0 = vqtbl1q_s8(lut_lo, l0);
                        let u1 = vqtbl1q_s8(lut_lo, l1);
                        for r in 0..R {
                            sdot_lane!(acc[r][$c0], u0, av[r], "0");
                            sdot_lane!(acc[r][$c1], u1, av[r], "0");
                        }
                        let u0 = vqtbl1q_s8(lut_hi, l0);
                        let u1 = vqtbl1q_s8(lut_hi, l1);
                        for r in 0..R {
                            sdot_lane!(acc[r][$c0], u0, av[r], "1");
                            sdot_lane!(acc[r][$c1], u1, av[r], "1");
                        }
                        let h0 = vshrq_n_u8::<4>(p0);
                        let h1 = vshrq_n_u8::<4>(p1);
                        let u0 = vqtbl1q_s8(lut_lo, h0);
                        let u1 = vqtbl1q_s8(lut_lo, h1);
                        for r in 0..R {
                            sdot_lane!(acc[r][$c0], u0, av[r], "2");
                            sdot_lane!(acc[r][$c1], u1, av[r], "2");
                        }
                        let u0 = vqtbl1q_s8(lut_hi, h0);
                        let u1 = vqtbl1q_s8(lut_hi, h1);
                        for r in 0..R {
                            sdot_lane!(acc[r][$c0], u0, av[r], "3");
                            sdot_lane!(acc[r][$c1], u1, av[r], "3");
                        }
                    };
                }
                do_p!(wp0, 0, 1);
                do_p!(wp1, 2, 3);

                wp0 = wp0.add(32);
                wp1 = wp1.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            for r in 0..R {
                let x = *sa.add(r * ng + c) * smul;
                accf[r][0] = vfmaq_f32(accf[r][0], vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x));
                accf[r][1] = vfmaq_f32(accf[r][1], vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x));
                accf[r][2] = vfmaq_f32(accf[r][2], vcvtq_f32_s32(acc[r][2]), vmulq_n_f32(s2, x));
                accf[r][3] = vfmaq_f32(accf[r][3], vcvtq_f32_s32(acc[r][3]), vmulq_n_f32(s3, x));
            }
        }
        for r in 0..R {
            let row = out.add(r * stride);
            vst1q_f32(row, accf[r][0]);
            vst1q_f32(row.add(4), accf[r][1]);
            vst1q_f32(row.add(8), accf[r][2]);
            vst1q_f32(row.add(12), accf[r][3]);
        }
    }

    // ---- Q2-LUT: ZERO-`vzip` Dual-LUT ARMv8.6 `i8mm` (`smmla`) — 32 MACs/instr + 32 k/step! ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn panel2_i8mm_fast(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        while r + 8 <= rows {
            mmla2_r8_fast(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
            r += 8;
        }
        while r + 4 <= rows {
            mmla2_r4_fast(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
            r += 4;
        }
        if r + 2 <= rows {
            mmla2_r2_fast(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
            r += 2;
        }
        if r < rows {
            mmla2_m1_fast(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride));
        }
    }

    /// 2 panels (16 outputs) x 1 row (`beam=1`) Dual-LUT zero-`vzip` Q2-LUT `smmla` GEMV!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla2_2p_m1(
        a: *const i8, sa: *const f32,
        w0: *const u8, w1: *const u8, sw0: *const u16, sw1: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32,
    ) {
        let _ = k;
        let mut accf = [vdupq_n_f32(0.0); 4];
        let steps = g / 32;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp0 = w0;
        let mut wp1 = w1;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 8];
            for _ in 0..steps {
                let a0 = vld1q_s8(ap);
                let a1 = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a0)));
                let a2 = vld1q_s8(ap.add(16));
                let a3 = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a2)));
                macro_rules! m1_q2 {
                    ($wp:expr, $off:expr, $idx:literal) => {
                        let v = vld1q_u8($wp.add($off));
                        let lo = vandq_u8(v, mask0f);
                        smmla_op!(acc[$idx], a0, vqtbl1q_s8(lut_lo, lo));
                        smmla_op!(acc[$idx], a1, vqtbl1q_s8(lut_hi, lo));
                        let hi = vshrq_n_u8::<4>(v);
                        smmla_op!(acc[$idx], a2, vqtbl1q_s8(lut_lo, hi));
                        smmla_op!(acc[$idx], a3, vqtbl1q_s8(lut_hi, hi));
                    };
                }
                m1_q2!(wp0, 0, 0);
                m1_q2!(wp0, 16, 1);
                m1_q2!(wp0, 32, 2);
                m1_q2!(wp0, 48, 3);
                m1_q2!(wp1, 0, 4);
                m1_q2!(wp1, 16, 5);
                m1_q2!(wp1, 32, 6);
                m1_q2!(wp1, 48, 7);
                wp0 = wp0.add(64);
                wp1 = wp1.add(64);
                ap = ap.add(32);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw0.add(c * 8));
            let (s2, s3) = load_f16x8(sw1.add(c * 8));
            let d0 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[0]), vreinterpretq_s64_s32(acc[1])));
            let d1 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[2]), vreinterpretq_s64_s32(acc[3])));
            let d2 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[4]), vreinterpretq_s64_s32(acc[5])));
            let d3 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[6]), vreinterpretq_s64_s32(acc[7])));
            accf[0] = vfmaq_f32(accf[0], vcvtq_f32_s32(d0), vmulq_n_f32(s0, x));
            accf[1] = vfmaq_f32(accf[1], vcvtq_f32_s32(d1), vmulq_n_f32(s1, x));
            accf[2] = vfmaq_f32(accf[2], vcvtq_f32_s32(d2), vmulq_n_f32(s2, x));
            accf[3] = vfmaq_f32(accf[3], vcvtq_f32_s32(d3), vmulq_n_f32(s3, x));
        }
        vst1q_f32(out, accf[0]);
        vst1q_f32(out.add(4), accf[1]);
        vst1q_f32(out.add(8), accf[2]);
        vst1q_f32(out.add(12), accf[3]);
    }

    /// 8 rows x 8 outputs Encoder Dual-LUT zero-`vzip` Q2-LUT `smmla` microkernel (2,048 MACs/step, 73% pure `smmla`!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla2_r8_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = core::mem::MaybeUninit::<[f32; 64]>::uninit();
        let fp = accf.as_mut_ptr() as *mut f32;
        let steps = g / 32;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut p_off = 0usize;
        let stride_p = 2 * k;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 4];
            for _ in 0..steps {
                // Split lo/hi passes (re-reading L1-hot 64B wp) -> peak 28 regs, ZERO inner-loop spills, 16-way smmla!
                macro_rules! run_k8 {
                    ($p_add:expr, $lut:expr, $n0:expr, $n1:expr, $n2:expr, $n3:expr) => {
                        let w0 = vqtbl1q_s8($lut, $n0);
                        let w1 = vqtbl1q_s8($lut, $n1);
                        let w2 = vqtbl1q_s8($lut, $n2);
                        let w3 = vqtbl1q_s8($lut, $n3);
                        for p_i in 0..4 {
                            let ap = vld1q_s8(a.add(p_i * stride_p + p_off + $p_add));
                            smmla_op!(acc[p_i][0], ap, w0);
                            smmla_op!(acc[p_i][1], ap, w1);
                            smmla_op!(acc[p_i][2], ap, w2);
                            smmla_op!(acc[p_i][3], ap, w3);
                        }
                    };
                }
                let lo0 = vandq_u8(vld1q_u8(wp), mask0f);
                let lo1 = vandq_u8(vld1q_u8(wp.add(16)), mask0f);
                let lo2 = vandq_u8(vld1q_u8(wp.add(32)), mask0f);
                let lo3 = vandq_u8(vld1q_u8(wp.add(48)), mask0f);
                run_k8!(0, lut_lo, lo0, lo1, lo2, lo3);
                run_k8!(16, lut_hi, lo0, lo1, lo2, lo3);

                let hi0 = vshrq_n_u8::<4>(vld1q_u8(wp));
                let hi1 = vshrq_n_u8::<4>(vld1q_u8(wp.add(16)));
                let hi2 = vshrq_n_u8::<4>(vld1q_u8(wp.add(32)));
                let hi3 = vshrq_n_u8::<4>(vld1q_u8(wp.add(48)));
                run_k8!(32, lut_lo, hi0, hi1, hi2, hi3);
                run_k8!(48, lut_hi, hi0, hi1, hi2, hi3);

                wp = wp.add(64);
                p_off += 64;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..4 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                let v_lo0 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23)));
                let v_lo1 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67)));
                let v_hi0 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23)));
                let v_hi1 = vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67)));
                if c == 0 {
                    let d0 = if ng == 1 { out.add(r_lo * stride) } else { fp.add(r_lo * 8) };
                    let d1 = if ng == 1 { out.add(r_hi * stride) } else { fp.add(r_hi * 8) };
                    vst1q_f32(d0, vmulq_f32(v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(d0.add(4), vmulq_f32(v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(d1, vmulq_f32(v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(d1.add(4), vmulq_f32(v_hi1, vmulq_n_f32(s1, x1)));
                } else if c + 1 == ng {
                    let p0 = fp.add(r_lo * 8);
                    let p1 = fp.add(r_hi * 8);
                    let d0 = out.add(r_lo * stride);
                    let d1 = out.add(r_hi * stride);
                    vst1q_f32(d0, vfmaq_f32(vld1q_f32(p0), v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(d0.add(4), vfmaq_f32(vld1q_f32(p0.add(4)), v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(d1, vfmaq_f32(vld1q_f32(p1), v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(d1.add(4), vfmaq_f32(vld1q_f32(p1.add(4)), v_hi1, vmulq_n_f32(s1, x1)));
                } else {
                    let p0 = fp.add(r_lo * 8);
                    let p1 = fp.add(r_hi * 8);
                    vst1q_f32(p0, vfmaq_f32(vld1q_f32(p0), v_lo0, vmulq_n_f32(s0, x0)));
                    vst1q_f32(p0.add(4), vfmaq_f32(vld1q_f32(p0.add(4)), v_lo1, vmulq_n_f32(s1, x0)));
                    vst1q_f32(p1, vfmaq_f32(vld1q_f32(p1), v_hi0, vmulq_n_f32(s0, x1)));
                    vst1q_f32(p1.add(4), vfmaq_f32(vld1q_f32(p1.add(4)), v_hi1, vmulq_n_f32(s1, x1)));
                }
            }
        }
    }

    /// Multi-panel (`n_panels` x 8 outputs) x 4 rows (`beam=4`, `g == 64`) 8-way interleaved Q2-LUT `smmla`!
    /// Hoists `lut_lo`/`lut_hi`/`mask0f`, callee-saved regs, and pre-scaled `sa * smul` ONCE across the entire panel chunk!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla2_r4_panels_g64_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, n_panels: usize, out: *mut f32, stride: usize,
    ) {
        let mut sa_s = [0.0f32; 128];
        let vsmul = vdupq_n_f32(smul);
        let sa_tot = 4 * ng;
        let mut si = 0usize;
        while si + 4 <= sa_tot {
            vst1q_f32(sa_s.as_mut_ptr().add(si), vmulq_f32(vld1q_f32(sa.add(si)), vsmul));
            si += 4;
        }
        while si < sa_tot {
            *sa_s.as_mut_ptr().add(si) = *sa.add(si) * smul;
            si += 1;
        }
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut swp = sw;
        let sa_p = sa_s.as_ptr();
        for p_idx in 0..n_panels {
            let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
            let mut ap0 = a;
            let mut ap1 = a.add(2 * k);
            for c in 0..ng {
                let mut acc = [[vdupq_n_s32(0); 4]; 2];
                for _ in 0..2 {
                    macro_rules! run_sub {
                        ($a_off:expr, $lut:expr, $n0:expr, $n1:expr, $n2:expr, $n3:expr) => {
                            let a0 = vld1q_s8(ap0.add($a_off));
                            let a1 = vld1q_s8(ap1.add($a_off));
                            let w0 = vqtbl1q_s8($lut, $n0);
                            let w1 = vqtbl1q_s8($lut, $n1);
                            smmla_op!(acc[0][0], a0, w0);
                            smmla_op!(acc[1][0], a1, w0);
                            smmla_op!(acc[0][1], a0, w1);
                            smmla_op!(acc[1][1], a1, w1);
                            let w2 = vqtbl1q_s8($lut, $n2);
                            let w3 = vqtbl1q_s8($lut, $n3);
                            smmla_op!(acc[0][2], a0, w2);
                            smmla_op!(acc[1][2], a1, w2);
                            smmla_op!(acc[0][3], a0, w3);
                            smmla_op!(acc[1][3], a1, w3);
                        };
                    }
                    let lo0 = vandq_u8(vld1q_u8(wp), mask0f);
                    let lo1 = vandq_u8(vld1q_u8(wp.add(16)), mask0f);
                    let lo2 = vandq_u8(vld1q_u8(wp.add(32)), mask0f);
                    let lo3 = vandq_u8(vld1q_u8(wp.add(48)), mask0f);
                    run_sub!(0, lut_lo, lo0, lo1, lo2, lo3);
                    run_sub!(16, lut_hi, lo0, lo1, lo2, lo3);

                    let hi0 = vshrq_n_u8::<4>(vld1q_u8(wp));
                    let hi1 = vshrq_n_u8::<4>(vld1q_u8(wp.add(16)));
                    let hi2 = vshrq_n_u8::<4>(vld1q_u8(wp.add(32)));
                    let hi3 = vshrq_n_u8::<4>(vld1q_u8(wp.add(48)));
                    run_sub!(32, lut_lo, hi0, hi1, hi2, hi3);
                    run_sub!(48, lut_hi, hi0, hi1, hi2, hi3);

                    wp = wp.add(64);
                    ap0 = ap0.add(64);
                    ap1 = ap1.add(64);
                }
                let (s0, s1) = load_f16x8(swp);
                swp = swp.add(8);
                for p_i in 0..2 {
                    let r_lo = p_i * 2;
                    let r_hi = r_lo + 1;
                    let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                    let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                    let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                    let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                    let x0 = *sa_p.add(r_lo * ng + c);
                    let x1 = *sa_p.add(r_hi * ng + c);
                    accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                    accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                    accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                    accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
                }
            }
            let op = out.add(p_idx * 8);
            for r in 0..4 {
                vst1q_f32(op.add(r * stride), accf[r][0]);
                vst1q_f32(op.add(r * stride + 4), accf[r][1]);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla2_r4_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
        let steps = g / 32;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut ap0 = a;
        let mut ap1 = a.add(2 * k);
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 2];
            for _ in 0..steps {
                // Split lo/hi passes (re-reading L1-hot 64B wp) -> peak 27 regs (ZERO spills!) + 8-way interleaved smmla!
                macro_rules! run_sub {
                    ($a_off:expr, $lut:expr, $n0:expr, $n1:expr, $n2:expr, $n3:expr) => {
                        let a0 = vld1q_s8(ap0.add($a_off));
                        let a1 = vld1q_s8(ap1.add($a_off));
                        let w0 = vqtbl1q_s8($lut, $n0);
                        let w1 = vqtbl1q_s8($lut, $n1);
                        smmla_op!(acc[0][0], a0, w0);
                        smmla_op!(acc[1][0], a1, w0);
                        smmla_op!(acc[0][1], a0, w1);
                        smmla_op!(acc[1][1], a1, w1);
                        let w2 = vqtbl1q_s8($lut, $n2);
                        let w3 = vqtbl1q_s8($lut, $n3);
                        smmla_op!(acc[0][2], a0, w2);
                        smmla_op!(acc[1][2], a1, w2);
                        smmla_op!(acc[0][3], a0, w3);
                        smmla_op!(acc[1][3], a1, w3);
                    };
                }
                let lo0 = vandq_u8(vld1q_u8(wp), mask0f);
                let lo1 = vandq_u8(vld1q_u8(wp.add(16)), mask0f);
                let lo2 = vandq_u8(vld1q_u8(wp.add(32)), mask0f);
                let lo3 = vandq_u8(vld1q_u8(wp.add(48)), mask0f);
                run_sub!(0, lut_lo, lo0, lo1, lo2, lo3);
                run_sub!(16, lut_hi, lo0, lo1, lo2, lo3);

                let hi0 = vshrq_n_u8::<4>(vld1q_u8(wp));
                let hi1 = vshrq_n_u8::<4>(vld1q_u8(wp.add(16)));
                let hi2 = vshrq_n_u8::<4>(vld1q_u8(wp.add(32)));
                let hi3 = vshrq_n_u8::<4>(vld1q_u8(wp.add(48)));
                run_sub!(32, lut_lo, hi0, hi1, hi2, hi3);
                run_sub!(48, lut_hi, hi0, hi1, hi2, hi3);

                wp = wp.add(64);
                ap0 = ap0.add(64);
                ap1 = ap1.add(64);
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..2 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
            }
        }
        for r in 0..4 {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla2_r2_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 2];
        let steps = g / 32;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let _ = k;
        let mut wp = w;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let ap0 = vld1q_s8(ap);
                let ap1 = vld1q_s8(ap.add(16));
                let ap2 = vld1q_s8(ap.add(32));
                let ap3 = vld1q_s8(ap.add(48));
                for oi in 0..4 {
                    let v = vld1q_u8(wp.add(oi * 16));
                    let lo = vandq_u8(v, mask0f);
                    smmla_op!(acc[oi], ap0, vqtbl1q_s8(lut_lo, lo));
                    smmla_op!(acc[oi], ap1, vqtbl1q_s8(lut_hi, lo));
                    let hi = vshrq_n_u8::<4>(v);
                    smmla_op!(acc[oi], ap2, vqtbl1q_s8(lut_lo, hi));
                    smmla_op!(acc[oi], ap3, vqtbl1q_s8(lut_hi, hi));
                }
                wp = wp.add(64);
                ap = ap.add(64);
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let c01 = vreinterpretq_s64_s32(acc[0]);
            let c23 = vreinterpretq_s64_s32(acc[1]);
            let c45 = vreinterpretq_s64_s32(acc[2]);
            let c67 = vreinterpretq_s64_s32(acc[3]);
            let x0 = *sa.add(c) * smul;
            let x1 = *sa.add(ng + c) * smul;
            accf[0][0] = vfmaq_f32(accf[0][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
            accf[0][1] = vfmaq_f32(accf[0][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
            accf[1][0] = vfmaq_f32(accf[1][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
            accf[1][1] = vfmaq_f32(accf[1][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
        }
        vst1q_f32(out, accf[0][0]);
        vst1q_f32(out.add(4), accf[0][1]);
        vst1q_f32(out.add(stride), accf[1][0]);
        vst1q_f32(out.add(stride + 4), accf[1][1]);
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    pub unsafe fn mmla2_m1_fast(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32,
    ) {
        let _ = k;
        let mut accf0 = vdupq_n_f32(0.0);
        let mut accf1 = vdupq_n_f32(0.0);
        let steps = g / 32;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut ap = a;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let a0 = vld1q_s8(ap);
                let a1 = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a0)));
                let a2 = vld1q_s8(ap.add(16));
                let a3 = vreinterpretq_s8_s64(vdupq_laneq_s64::<1>(vreinterpretq_s64_s8(a2)));
                for oi in 0..4 {
                    let v = vld1q_u8(wp.add(oi * 16));
                    let lo = vandq_u8(v, mask0f);
                    smmla_op!(acc[oi], a0, vqtbl1q_s8(lut_lo, lo));
                    smmla_op!(acc[oi], a1, vqtbl1q_s8(lut_hi, lo));
                    let hi = vshrq_n_u8::<4>(v);
                    smmla_op!(acc[oi], a2, vqtbl1q_s8(lut_lo, hi));
                    smmla_op!(acc[oi], a3, vqtbl1q_s8(lut_hi, hi));
                }
                wp = wp.add(64);
                ap = ap.add(32);
            }
            let x = *sa.add(c) * smul;
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let d0 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[0]), vreinterpretq_s64_s32(acc[1])));
            let d1 = vreinterpretq_s32_s64(vzip1q_s64(vreinterpretq_s64_s32(acc[2]), vreinterpretq_s64_s32(acc[3])));
            accf0 = vfmaq_f32(accf0, vcvtq_f32_s32(d0), vmulq_n_f32(s0, x));
            accf1 = vfmaq_f32(accf1, vcvtq_f32_s32(d1), vmulq_n_f32(s1, x));
        }
        vst1q_f32(out, accf0);
        vst1q_f32(out.add(4), accf1);
    }

    // ---- Q2-LUT: ARMv8.6 i8mm (Dual-LUT `vqtbl1q_s8` + `smmla`, legacy Dot4 layout fallback) ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "i8mm,dotprod")]
    pub unsafe fn panel2_i8mm(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        while r + 4 <= rows {
            mmla2_r4(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
            r += 4;
        }
        if r + 2 <= rows {
            mmla2_r2(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
            r += 2;
        }
        if r < rows {
            dot2::<1>(q.add(r * k), sa.add(r * ng), w, sw, lut_lo_i8, lut_hi_i8, smul, k, ng, g, out.add(r * stride), stride);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla2_r4(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 4];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 4]; 2];
            for _ in 0..steps {
                let a0 = vreinterpretq_s64_s8(vld1q_s8(a.add(a_off)));
                let a1 = vreinterpretq_s64_s8(vld1q_s8(a.add(k + a_off)));
                let a2 = vreinterpretq_s64_s8(vld1q_s8(a.add(2 * k + a_off)));
                let a3 = vreinterpretq_s64_s8(vld1q_s8(a.add(3 * k + a_off)));
                let ap0_lo = vreinterpretq_s8_s64(vzip1q_s64(a0, a1));
                let ap1_lo = vreinterpretq_s8_s64(vzip1q_s64(a2, a3));
                let ap0_hi = vreinterpretq_s8_s64(vzip2q_s64(a0, a1));
                let ap1_hi = vreinterpretq_s8_s64(vzip2q_s64(a2, a3));

                let v0 = vld1q_u8(wp);
                let vec1 = vld1q_u8(wp.add(16));
                let lo0 = vandq_u8(v0, mask0f);
                let lo1 = vandq_u8(vec1, mask0f);

                let l0 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, lo0));
                let h0 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, lo0));
                let l1 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, lo1));
                let h1 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, lo1));
                let w01 = vreinterpretq_s8_s32(vzip1q_s32(l0, h0));
                let w23 = vreinterpretq_s8_s32(vzip2q_s32(l0, h0));
                let w45 = vreinterpretq_s8_s32(vzip1q_s32(l1, h1));
                let w67 = vreinterpretq_s8_s32(vzip2q_s32(l1, h1));
                smmla_op!(acc[0][0], ap0_lo, w01);
                smmla_op!(acc[0][1], ap0_lo, w23);
                smmla_op!(acc[0][2], ap0_lo, w45);
                smmla_op!(acc[0][3], ap0_lo, w67);
                smmla_op!(acc[1][0], ap1_lo, w01);
                smmla_op!(acc[1][1], ap1_lo, w23);
                smmla_op!(acc[1][2], ap1_lo, w45);
                smmla_op!(acc[1][3], ap1_lo, w67);

                let hi0 = vshrq_n_u8::<4>(v0);
                let hi1 = vshrq_n_u8::<4>(vec1);
                let l2 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, hi0));
                let h2 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, hi0));
                let l3 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, hi1));
                let h3 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, hi1));
                let w01 = vreinterpretq_s8_s32(vzip1q_s32(l2, h2));
                let w23 = vreinterpretq_s8_s32(vzip2q_s32(l2, h2));
                let w45 = vreinterpretq_s8_s32(vzip1q_s32(l3, h3));
                let w67 = vreinterpretq_s8_s32(vzip2q_s32(l3, h3));
                smmla_op!(acc[0][0], ap0_hi, w01);
                smmla_op!(acc[0][1], ap0_hi, w23);
                smmla_op!(acc[0][2], ap0_hi, w45);
                smmla_op!(acc[0][3], ap0_hi, w67);
                smmla_op!(acc[1][0], ap1_hi, w01);
                smmla_op!(acc[1][1], ap1_hi, w23);
                smmla_op!(acc[1][2], ap1_hi, w45);
                smmla_op!(acc[1][3], ap1_hi, w67);

                wp = wp.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for p_i in 0..2 {
                let r_lo = p_i * 2;
                let r_hi = r_lo + 1;
                let c01 = vreinterpretq_s64_s32(acc[p_i][0]);
                let c23 = vreinterpretq_s64_s32(acc[p_i][1]);
                let c45 = vreinterpretq_s64_s32(acc[p_i][2]);
                let c67 = vreinterpretq_s64_s32(acc[p_i][3]);
                let x0 = *sa.add(r_lo * ng + c) * smul;
                let x1 = *sa.add(r_hi * ng + c) * smul;
                accf[r_lo][0] = vfmaq_f32(accf[r_lo][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
                accf[r_lo][1] = vfmaq_f32(accf[r_lo][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
                accf[r_hi][0] = vfmaq_f32(accf[r_hi][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
                accf[r_hi][1] = vfmaq_f32(accf[r_hi][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
            }
        }
        for r in 0..4 {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "i8mm")]
    unsafe fn mmla2_r2(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; 2];
        let steps = g / 16;
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let mut wp = w;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [vdupq_n_s32(0); 4];
            for _ in 0..steps {
                let a0 = vreinterpretq_s64_s8(vld1q_s8(a.add(a_off)));
                let a1 = vreinterpretq_s64_s8(vld1q_s8(a.add(k + a_off)));
                let ap_lo = vreinterpretq_s8_s64(vzip1q_s64(a0, a1));
                let ap_hi = vreinterpretq_s8_s64(vzip2q_s64(a0, a1));

                let v0 = vld1q_u8(wp);
                let vec1 = vld1q_u8(wp.add(16));
                let lo0 = vandq_u8(v0, mask0f);
                let lo1 = vandq_u8(vec1, mask0f);

                let l0 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, lo0));
                let h0 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, lo0));
                let l1 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, lo1));
                let h1 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, lo1));
                smmla_op!(acc[0], ap_lo, vreinterpretq_s8_s32(vzip1q_s32(l0, h0)));
                smmla_op!(acc[1], ap_lo, vreinterpretq_s8_s32(vzip2q_s32(l0, h0)));
                smmla_op!(acc[2], ap_lo, vreinterpretq_s8_s32(vzip1q_s32(l1, h1)));
                smmla_op!(acc[3], ap_lo, vreinterpretq_s8_s32(vzip2q_s32(l1, h1)));

                let hi0 = vshrq_n_u8::<4>(v0);
                let hi1 = vshrq_n_u8::<4>(vec1);
                let l2 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, hi0));
                let h2 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, hi0));
                let l3 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_lo, hi1));
                let h3 = vreinterpretq_s32_s8(vqtbl1q_s8(lut_hi, hi1));
                smmla_op!(acc[0], ap_hi, vreinterpretq_s8_s32(vzip1q_s32(l2, h2)));
                smmla_op!(acc[1], ap_hi, vreinterpretq_s8_s32(vzip2q_s32(l2, h2)));
                smmla_op!(acc[2], ap_hi, vreinterpretq_s8_s32(vzip1q_s32(l3, h3)));
                smmla_op!(acc[3], ap_hi, vreinterpretq_s8_s32(vzip2q_s32(l3, h3)));

                wp = wp.add(32);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            let c01 = vreinterpretq_s64_s32(acc[0]);
            let c23 = vreinterpretq_s64_s32(acc[1]);
            let c45 = vreinterpretq_s64_s32(acc[2]);
            let c67 = vreinterpretq_s64_s32(acc[3]);
            let x0 = *sa.add(c) * smul;
            let x1 = *sa.add(ng + c) * smul;
            accf[0][0] = vfmaq_f32(accf[0][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c01, c23))), vmulq_n_f32(s0, x0));
            accf[0][1] = vfmaq_f32(accf[0][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip1q_s64(c45, c67))), vmulq_n_f32(s1, x0));
            accf[1][0] = vfmaq_f32(accf[1][0], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c01, c23))), vmulq_n_f32(s0, x1));
            accf[1][1] = vfmaq_f32(accf[1][1], vcvtq_f32_s32(vreinterpretq_s32_s64(vzip2q_s64(c45, c67))), vmulq_n_f32(s1, x1));
        }
        vst1q_f32(out, accf[0][0]);
        vst1q_f32(out.add(4), accf[0][1]);
        vst1q_f32(out.add(stride), accf[1][0]);
        vst1q_f32(out.add(stride + 4), accf[1][1]);
    }

    // ---- Q8 (8-bit signed, Dot4 layout, FP16 scales) ----

    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn panel8(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut r = 0;
        macro_rules! go {
            ($n:literal) => {{
                dot8::<$n>(q.add(r * k), sa.add(r * ng), w, sw, k, ng, g, out.add(r * stride), stride);
                r += $n;
            }};
        }
        while r < rows {
            match rows - r {
                4.. => go!(4),
                2..4 => go!(2),
                _ => go!(1),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    #[target_feature(enable = "dotprod")]
    unsafe fn dot8<const R: usize>(
        a: *const i8, sa: *const f32, w: *const u8, sw: *const u16,
        k: usize, ng: usize, g: usize, out: *mut f32, stride: usize,
    ) {
        let mut accf = [[vdupq_n_f32(0.0); 2]; R];
        let steps = g / 16;
        let mut wp = w as *const i8;
        let mut a_off = 0usize;
        for c in 0..ng {
            let mut acc = [[vdupq_n_s32(0); 2]; R];
            for _ in 0..steps {
                let av: [int8x16_t; R] = core::array::from_fn(|r| vld1q_s8(a.add(r * k + a_off)));
                macro_rules! step_q8 {
                    ($off:expr, $l:literal) => {
                        let w0 = vld1q_s8(wp.add($off));
                        let w1 = vld1q_s8(wp.add($off + 16));
                        for r in 0..R {
                            sdot_lane!(acc[r][0], w0, av[r], $l);
                            sdot_lane!(acc[r][1], w1, av[r], $l);
                        }
                    };
                }
                step_q8!(0, "0");
                step_q8!(32, "1");
                step_q8!(64, "2");
                step_q8!(96, "3");
                wp = wp.add(128);
                a_off += 16;
            }
            let (s0, s1) = load_f16x8(sw.add(c * 8));
            for r in 0..R {
                let x = *sa.add(r * ng + c);
                accf[r][0] = vfmaq_f32(accf[r][0], vcvtq_f32_s32(acc[r][0]), vmulq_n_f32(s0, x));
                accf[r][1] = vfmaq_f32(accf[r][1], vcvtq_f32_s32(acc[r][1]), vmulq_n_f32(s1, x));
            }
        }
        for r in 0..R {
            vst1q_f32(out.add(r * stride), accf[r][0]);
            vst1q_f32(out.add(r * stride + 4), accf[r][1]);
        }
    }

    // ---- Plain ARMv8.0 NEON fallbacks (no dotprod required) ----

    #[inline(always)]
    unsafe fn neon_dot4_vec(w: int8x16_t, a4: int8x16_t) -> int32x4_t {
        let p_lo = vmull_s8(vget_low_s8(w), vget_low_s8(a4));
        let p_hi = vmull_s8(vget_high_s8(w), vget_high_s8(a4));
        let s_lo = vpaddlq_s16(p_lo);
        let s_hi = vpaddlq_s16(p_hi);
        vpaddq_s32(s_lo, s_hi)
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel4_plain(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let mask = vdupq_n_s8(0xf0u8 as i8);
        let steps = g / 16;
        for r in 0..rows {
            let mut accf0 = vdupq_n_f32(0.0);
            let mut accf1 = vdupq_n_f32(0.0);
            let mut wp = w as *const i8;
            let mut ap = q.add(r * k);
            for c in 0..ng {
                let mut acc0 = vdupq_n_s32(0);
                let mut acc1 = vdupq_n_s32(0);
                for _ in 0..steps {
                    let av = vreinterpretq_s32_s8(vld1q_s8(ap));
                    let a0 = vreinterpretq_s8_s32(vdupq_laneq_s32::<0>(av));
                    let a1 = vreinterpretq_s8_s32(vdupq_laneq_s32::<1>(av));
                    let a2 = vreinterpretq_s8_s32(vdupq_laneq_s32::<2>(av));
                    let a3 = vreinterpretq_s8_s32(vdupq_laneq_s32::<3>(av));
                    let v0 = vld1q_s8(wp);
                    let vec1 = vld1q_s8(wp.add(16));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vshlq_n_s8::<4>(v0), a0));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vshlq_n_s8::<4>(vec1), a0));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vandq_s8(v0, mask), a1));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vandq_s8(vec1, mask), a1));
                    let v2 = vld1q_s8(wp.add(32));
                    let v3 = vld1q_s8(wp.add(48));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vshlq_n_s8::<4>(v2), a2));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vshlq_n_s8::<4>(v3), a2));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vandq_s8(v2, mask), a3));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vandq_s8(v3, mask), a3));
                    wp = wp.add(64);
                    ap = ap.add(16);
                }
                let x = *sa.add(r * ng + c) * smul;
                let (s0, s1) = load_f16x8(sw.add(c * 8));
                accf0 = vfmaq_f32(accf0, vcvtq_f32_s32(acc0), vmulq_n_f32(s0, x));
                accf1 = vfmaq_f32(accf1, vcvtq_f32_s32(acc1), vmulq_n_f32(s1, x));
            }
            vst1q_f32(out.add(r * stride), accf0);
            vst1q_f32(out.add(r * stride + 4), accf1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel2_plain(
        q: *const i8, sa: *const f32, rows: usize,
        w: *const u8, sw: *const u16, lut_lo_i8: &[i8; 16], lut_hi_i8: &[i8; 16], smul: f32,
        k: usize, ng: usize, g: usize,
        out: *mut f32, stride: usize,
    ) {
        let lut_lo = vld1q_s8(lut_lo_i8.as_ptr());
        let lut_hi = vld1q_s8(lut_hi_i8.as_ptr());
        let mask0f = vdupq_n_u8(0x0F);
        let steps = g / 16;
        for r in 0..rows {
            let mut accf0 = vdupq_n_f32(0.0);
            let mut accf1 = vdupq_n_f32(0.0);
            let mut wp = w;
            let mut ap = q.add(r * k);
            for c in 0..ng {
                let mut acc0 = vdupq_n_s32(0);
                let mut acc1 = vdupq_n_s32(0);
                for _ in 0..steps {
                    let av = vreinterpretq_s32_s8(vld1q_s8(ap));
                    let a0 = vreinterpretq_s8_s32(vdupq_laneq_s32::<0>(av));
                    let a1 = vreinterpretq_s8_s32(vdupq_laneq_s32::<1>(av));
                    let a2 = vreinterpretq_s8_s32(vdupq_laneq_s32::<2>(av));
                    let a3 = vreinterpretq_s8_s32(vdupq_laneq_s32::<3>(av));
                    let v0 = vld1q_u8(wp);
                    let vec1 = vld1q_u8(wp.add(16));
                    let l0 = vandq_u8(v0, mask0f);
                    let l1 = vandq_u8(vec1, mask0f);
                    let h0 = vshrq_n_u8::<4>(v0);
                    let h1 = vshrq_n_u8::<4>(vec1);
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vqtbl1q_s8(lut_lo, l0), a0));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vqtbl1q_s8(lut_lo, l1), a0));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vqtbl1q_s8(lut_hi, l0), a1));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vqtbl1q_s8(lut_hi, l1), a1));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vqtbl1q_s8(lut_lo, h0), a2));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vqtbl1q_s8(lut_lo, h1), a2));
                    acc0 = vaddq_s32(acc0, neon_dot4_vec(vqtbl1q_s8(lut_hi, h0), a3));
                    acc1 = vaddq_s32(acc1, neon_dot4_vec(vqtbl1q_s8(lut_hi, h1), a3));
                    wp = wp.add(32);
                    ap = ap.add(16);
                }
                let x = *sa.add(r * ng + c) * smul;
                let (s0, s1) = load_f16x8(sw.add(c * 8));
                accf0 = vfmaq_f32(accf0, vcvtq_f32_s32(acc0), vmulq_n_f32(s0, x));
                accf1 = vfmaq_f32(accf1, vcvtq_f32_s32(acc1), vmulq_n_f32(s1, x));
            }
            vst1q_f32(out.add(r * stride), accf0);
            vst1q_f32(out.add(r * stride + 4), accf1);
        }
    }

    // ---- ARMv8.2-FHM (`fmlal` / `fmlal2`): Native FP16xFP16 -> FP32 Attention & DenseF16 ----

    #[inline(always)]
    unsafe fn f32x8_to_f16x8_scaled(p: *const f32, vscale: float32x4_t) -> uint16x8_t {
        let v0 = vmulq_f32(vld1q_f32(p), vscale);
        let vec1 = vmulq_f32(vld1q_f32(p.add(4)), vscale);
        let h: uint16x8_t;
        core::arch::asm!(
            "fcvtn {h:v}.4h, {v0:v}.4s",
            "fcvtn2 {h:v}.8h, {vec1:v}.4s",
            h = out(vreg) h,
            v0 = in(vreg) v0,
            vec1 = in(vreg) vec1,
            options(pure, nomem, nostack)
        );
        h
    }

    #[inline(always)]
    unsafe fn dup_f32_to_f16x8(w: f32) -> uint16x8_t {
        let wf = vdupq_n_f32(w);
        let wh: uint16x8_t;
        core::arch::asm!(
            "fcvtn {wh:v}.4h, {wf:v}.4s",
            "fcvtn2 {wh:v}.8h, {wf:v}.4s",
            wh = out(vreg) wh,
            wf = in(vreg) wf,
            options(pure, nomem, nostack)
        );
        wh
    }

    /// 4-row x 4-col FHM (`fmlal`/`fmlal2`) microkernel for `DenseF16::gemm` (`k % 8 == 0`).
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn dense_f16_fhm_r4(
        a_f16: *const u16, w: *const u16, k: usize, j0: usize, j1: usize,
        out: *mut f32, stride: usize,
    ) {
        let mut j = j0;
        while j + 4 <= j1 {
            let mut acc = [[vdupq_n_f32(0.0); 4]; 4];
            let w0 = w.add(j * k);
            let w1 = w.add((j + 1) * k);
            let w2 = w.add((j + 2) * k);
            let w3 = w.add((j + 3) * k);
            let mut kk = 0usize;
            while kk < k {
                let a0 = vld1q_u16(a_f16.add(kk));
                let a1 = vld1q_u16(a_f16.add(k + kk));
                let a2 = vld1q_u16(a_f16.add(2 * k + kk));
                let a3 = vld1q_u16(a_f16.add(3 * k + kk));

                macro_rules! col_step {
                    ($wp:expr, $ci:literal) => {
                        let wv = vld1q_u16($wp.add(kk));
                        fmlal_op!(acc[0][$ci], a0, wv); fmlal2_op!(acc[0][$ci], a0, wv);
                        fmlal_op!(acc[1][$ci], a1, wv); fmlal2_op!(acc[1][$ci], a1, wv);
                        fmlal_op!(acc[2][$ci], a2, wv); fmlal2_op!(acc[2][$ci], a2, wv);
                        fmlal_op!(acc[3][$ci], a3, wv); fmlal2_op!(acc[3][$ci], a3, wv);
                    };
                }
                col_step!(w0, 0);
                col_step!(w1, 1);
                col_step!(w2, 2);
                col_step!(w3, 3);
                kk += 8;
            }
            for r in 0..4 {
                let p01 = vpaddq_f32(acc[r][0], acc[r][1]);
                let p23 = vpaddq_f32(acc[r][2], acc[r][3]);
                vst1q_f32(out.add(r * stride + j), vpaddq_f32(p01, p23));
            }
            j += 4;
        }
        while j < j1 {
            let mut s0 = vdupq_n_f32(0.0);
            let (mut s1, mut s2, mut s3) = (s0, s0, s0);
            let wp = w.add(j * k);
            let mut kk = 0usize;
            while kk < k {
                let wv = vld1q_u16(wp.add(kk));
                let a0 = vld1q_u16(a_f16.add(kk));
                let a1 = vld1q_u16(a_f16.add(k + kk));
                let a2 = vld1q_u16(a_f16.add(2 * k + kk));
                let a3 = vld1q_u16(a_f16.add(3 * k + kk));
                fmlal_op!(s0, a0, wv); fmlal2_op!(s0, a0, wv);
                fmlal_op!(s1, a1, wv); fmlal2_op!(s1, a1, wv);
                fmlal_op!(s2, a2, wv); fmlal2_op!(s2, a2, wv);
                fmlal_op!(s3, a3, wv); fmlal2_op!(s3, a3, wv);
                kk += 8;
            }
            *out.add(j) = vaddvq_f32(s0);
            *out.add(stride + j) = vaddvq_f32(s1);
            *out.add(2 * stride + j) = vaddvq_f32(s2);
            *out.add(3 * stride + j) = vaddvq_f32(s3);
            j += 1;
        }
    }

    /// 1-row x 4-col FHM (`fmlal`/`fmlal2`) microkernel for `DenseF16::gemm` (`k % 8 == 0`).
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn dense_f16_fhm_r1(
        a_f16: *const u16, w: *const u16, k: usize, j0: usize, j1: usize, out: *mut f32,
    ) {
        let mut j = j0;
        while j + 4 <= j1 {
            let mut s0 = vdupq_n_f32(0.0);
            let (mut s1, mut s2, mut s3) = (s0, s0, s0);
            let w0 = w.add(j * k);
            let w1 = w.add((j + 1) * k);
            let w2 = w.add((j + 2) * k);
            let w3 = w.add((j + 3) * k);
            let mut kk = 0usize;
            while kk < k {
                let av = vld1q_u16(a_f16.add(kk));
                let b0 = vld1q_u16(w0.add(kk));
                let b1 = vld1q_u16(w1.add(kk));
                let b2 = vld1q_u16(w2.add(kk));
                let b3 = vld1q_u16(w3.add(kk));
                fmlal_op!(s0, av, b0); fmlal2_op!(s0, av, b0);
                fmlal_op!(s1, av, b1); fmlal2_op!(s1, av, b1);
                fmlal_op!(s2, av, b2); fmlal2_op!(s2, av, b2);
                fmlal_op!(s3, av, b3); fmlal2_op!(s3, av, b3);
                kk += 8;
            }
            let p01 = vpaddq_f32(s0, s1);
            let p23 = vpaddq_f32(s2, s3);
            vst1q_f32(out.add(j), vpaddq_f32(p01, p23));
            j += 4;
        }
        while j < j1 {
            let mut s0 = vdupq_n_f32(0.0);
            let wp = w.add(j * k);
            let mut kk = 0usize;
            while kk < k {
                let av = vld1q_u16(a_f16.add(kk));
                let b0 = vld1q_u16(wp.add(kk));
                fmlal_op!(s0, av, b0); fmlal2_op!(s0, av, b0);
                kk += 8;
            }
            *out.add(j) = vaddvq_f32(s0);
            j += 1;
        }
    }

    /// Register-resident `hd == 64` FHM attention scores: converts `q * scale` to 8 `uint16x8_t` regs ONCE!
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_scores_f16_fhm_64(
        q: *const f32, k_f16: *const u16, len: usize, scale: f32, scores: *mut f32,
    ) {
        let vs = vdupq_n_f32(scale);
        let q0 = f32x8_to_f16x8_scaled(q, vs);
        let q1 = f32x8_to_f16x8_scaled(q.add(8), vs);
        let q2 = f32x8_to_f16x8_scaled(q.add(16), vs);
        let q3 = f32x8_to_f16x8_scaled(q.add(24), vs);
        let q4 = f32x8_to_f16x8_scaled(q.add(32), vs);
        let q5 = f32x8_to_f16x8_scaled(q.add(40), vs);
        let q6 = f32x8_to_f16x8_scaled(q.add(48), vs);
        let q7 = f32x8_to_f16x8_scaled(q.add(56), vs);

        let mut u = 0usize;
        let mut kp = k_f16;
        while u + 4 <= len {
            let mut s0 = vdupq_n_f32(0.0);
            let (mut s1, mut s2, mut s3) = (s0, s0, s0);
            let k1p = kp.add(64);
            let k2p = kp.add(128);
            let k3p = kp.add(192);
            macro_rules! step_g {
                ($qv:expr, $off:expr) => {
                    let b0 = vld1q_u16(kp.add($off));
                    let b1 = vld1q_u16(k1p.add($off));
                    let b2 = vld1q_u16(k2p.add($off));
                    let b3 = vld1q_u16(k3p.add($off));
                    fmlal_op!(s0, $qv, b0); fmlal2_op!(s0, $qv, b0);
                    fmlal_op!(s1, $qv, b1); fmlal2_op!(s1, $qv, b1);
                    fmlal_op!(s2, $qv, b2); fmlal2_op!(s2, $qv, b2);
                    fmlal_op!(s3, $qv, b3); fmlal2_op!(s3, $qv, b3);
                };
            }
            step_g!(q0, 0);
            step_g!(q1, 8);
            step_g!(q2, 16);
            step_g!(q3, 24);
            step_g!(q4, 32);
            step_g!(q5, 40);
            step_g!(q6, 48);
            step_g!(q7, 56);
            let p01 = vpaddq_f32(s0, s1);
            let p23 = vpaddq_f32(s2, s3);
            vst1q_f32(scores.add(u), vpaddq_f32(p01, p23));
            kp = kp.add(256);
            u += 4;
        }
        while u < len {
            let mut s0 = vdupq_n_f32(0.0);
            let mut s1 = vdupq_n_f32(0.0);
            macro_rules! tail_g {
                ($acc:expr, $qv:expr, $off:expr) => {
                    let b = vld1q_u16(kp.add($off));
                    fmlal_op!($acc, $qv, b); fmlal2_op!($acc, $qv, b);
                };
            }
            tail_g!(s0, q0, 0);
            tail_g!(s1, q1, 8);
            tail_g!(s0, q2, 16);
            tail_g!(s1, q3, 24);
            tail_g!(s0, q4, 32);
            tail_g!(s1, q5, 40);
            tail_g!(s0, q6, 48);
            tail_g!(s1, q7, 56);
            *scores.add(u) = vaddvq_f32(vaddq_f32(s0, s1));
            kp = kp.add(64);
            u += 1;
        }
    }

    /// 4-wide NEON zero-skipping + single-`fcvtn` indexed-lane FHM value weighted sum helper (`w < thresh` skipped).
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    unsafe fn vsum_fhm_64_range(
        acc: &mut [float32x4_t; 16],
        sp: *const f32,
        v_f16: *const u16,
        u0: usize,
        u1: usize,
        thresh: f32,
    ) {
        macro_rules! vsum_lane {
            ($vp:expr, $wh4:expr, $lane:literal) => {
                for g in 0..8 {
                    let vh = vld1q_u16($vp.add(g * 8));
                    core::arch::asm!(
                        concat!("fmlal {a0:v}.4s, {vh:v}.4h, {wh:v}.h[", $lane, "]"),
                        concat!("fmlal2 {a1:v}.4s, {vh:v}.4h, {wh:v}.h[", $lane, "]"),
                        a0 = inout(vreg) acc[g * 2],
                        a1 = inout(vreg) acc[g * 2 + 1],
                        vh = in(vreg) vh,
                        wh = in(vreg_low16) $wh4,
                        options(pure, nomem, nostack)
                    );
                }
            };
        }
        let mut u = u0;
        let mut vp = v_f16.add(u0 * 64);
        while u + 4 <= u1 {
            let w4 = vld1q_f32(sp.add(u));
            if vmaxvq_f32(w4) < thresh {
                u += 4;
                vp = vp.add(256);
                continue;
            }
            let wh4: uint16x4_t;
            core::arch::asm!(
                "fcvtn {wh:v}.4h, {w4:v}.4s",
                wh = out(vreg_low16) wh4,
                w4 = in(vreg) w4,
                options(pure, nomem, nostack)
            );
            if vminvq_f32(w4) >= thresh {
                // Fast branchless 4-token block: 1 fcvtn + 4x indexed-lane fmlal/fmlal2!
                vsum_lane!(vp, wh4, "0");
                vsum_lane!(vp.add(64), wh4, "1");
                vsum_lane!(vp.add(128), wh4, "2");
                vsum_lane!(vp.add(192), wh4, "3");
            } else {
                if *sp.add(u) >= thresh { vsum_lane!(vp, wh4, "0"); }
                if *sp.add(u + 1) >= thresh { vsum_lane!(vp.add(64), wh4, "1"); }
                if *sp.add(u + 2) >= thresh { vsum_lane!(vp.add(128), wh4, "2"); }
                if *sp.add(u + 3) >= thresh { vsum_lane!(vp.add(192), wh4, "3"); }
            }
            vp = vp.add(256);
            u += 4;
        }
        while u < u1 {
            let w = *sp.add(u);
            if w >= thresh {
                let wh = dup_f32_to_f16x8(w);
                for g in 0..8 {
                    let vh = vld1q_u16(vp.add(g * 8));
                    fmlal_op!(acc[g * 2], vh, wh);
                    fmlal2_op!(acc[g * 2 + 1], vh, wh);
                }
            }
            vp = vp.add(64);
            u += 1;
        }
    }

    /// Register-resident `hd == 64` FHM attention weighted sum (16 FP32 accumulators, ZERO `fcvtl`!).
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_weighted_sum_f16_fhm_64(
        scores: *const f32, v_f16: *const u16, len: usize, out: *mut f32,
    ) {
        let mut acc = [vdupq_n_f32(0.0); 16];
        vsum_fhm_64_range(&mut acc, scores, v_f16, 0, len, 2.9802322e-8);
        for i in 0..16 {
            vst1q_f32(out.add(i * 4), acc[i]);
        }
    }

    /// 2-query GQA FHM attention scores (`hd == 64`): keeps ALL 16 query regs in NEON regs, streams `k_f16` ONCE,
    /// AND tracks `(mx0, mx1)` in registers (eliminating Pass 1 max-scan in softmax!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_gqa2_scores_f16_fhm_64(
        q0: *const f32, q1: *const f32,
        k_f16: *const u16, len: usize, scale: f32,
        s0: *mut f32, s1: *mut f32,
    ) -> (f32, f32) {
        let vs = vdupq_n_f32(scale);
        let qa0 = f32x8_to_f16x8_scaled(q0, vs);
        let qa1 = f32x8_to_f16x8_scaled(q0.add(8), vs);
        let qa2 = f32x8_to_f16x8_scaled(q0.add(16), vs);
        let qa3 = f32x8_to_f16x8_scaled(q0.add(24), vs);
        let qa4 = f32x8_to_f16x8_scaled(q0.add(32), vs);
        let qa5 = f32x8_to_f16x8_scaled(q0.add(40), vs);
        let qa6 = f32x8_to_f16x8_scaled(q0.add(48), vs);
        let qa7 = f32x8_to_f16x8_scaled(q0.add(56), vs);

        let qb0 = f32x8_to_f16x8_scaled(q1, vs);
        let qb1 = f32x8_to_f16x8_scaled(q1.add(8), vs);
        let qb2 = f32x8_to_f16x8_scaled(q1.add(16), vs);
        let qb3 = f32x8_to_f16x8_scaled(q1.add(24), vs);
        let qb4 = f32x8_to_f16x8_scaled(q1.add(32), vs);
        let qb5 = f32x8_to_f16x8_scaled(q1.add(40), vs);
        let qb6 = f32x8_to_f16x8_scaled(q1.add(48), vs);
        let qb7 = f32x8_to_f16x8_scaled(q1.add(56), vs);

        let mut mx0_v = vdupq_n_f32(f32::NEG_INFINITY);
        let mut mx1_v = vdupq_n_f32(f32::NEG_INFINITY);
        let mut u = 0usize;
        let mut kp = k_f16;
        while u + 4 <= len {
            let mut a0 = vdupq_n_f32(0.0);
            let (mut a1, mut a2, mut a3) = (a0, a0, a0);
            let mut b0 = vdupq_n_f32(0.0);
            let (mut b1, mut b2, mut b3) = (b0, b0, b0);
            let k1p = kp.add(64);
            let k2p = kp.add(128);
            let k3p = kp.add(192);
            macro_rules! step_g {
                ($qa:expr, $qb:expr, $off:expr) => {
                    let kv0 = vld1q_u16(kp.add($off));
                    let kv1 = vld1q_u16(k1p.add($off));
                    let kv2 = vld1q_u16(k2p.add($off));
                    let kv3 = vld1q_u16(k3p.add($off));
                    fmlal_op!(a0, $qa, kv0);
                    fmlal_op!(a1, $qa, kv1);
                    fmlal_op!(a2, $qa, kv2);
                    fmlal_op!(a3, $qa, kv3);
                    fmlal_op!(b0, $qb, kv0);
                    fmlal_op!(b1, $qb, kv1);
                    fmlal_op!(b2, $qb, kv2);
                    fmlal_op!(b3, $qb, kv3);
                    fmlal2_op!(a0, $qa, kv0);
                    fmlal2_op!(a1, $qa, kv1);
                    fmlal2_op!(a2, $qa, kv2);
                    fmlal2_op!(a3, $qa, kv3);
                    fmlal2_op!(b0, $qb, kv0);
                    fmlal2_op!(b1, $qb, kv1);
                    fmlal2_op!(b2, $qb, kv2);
                    fmlal2_op!(b3, $qb, kv3);
                };
            }
            step_g!(qa0, qb0, 0);
            step_g!(qa1, qb1, 8);
            step_g!(qa2, qb2, 16);
            step_g!(qa3, qb3, 24);
            step_g!(qa4, qb4, 32);
            step_g!(qa5, qb5, 40);
            step_g!(qa6, qb6, 48);
            step_g!(qa7, qb7, 56);
            let r0 = vpaddq_f32(vpaddq_f32(a0, a1), vpaddq_f32(a2, a3));
            let r1 = vpaddq_f32(vpaddq_f32(b0, b1), vpaddq_f32(b2, b3));
            vst1q_f32(s0.add(u), r0);
            vst1q_f32(s1.add(u), r1);
            mx0_v = vmaxq_f32(mx0_v, r0);
            mx1_v = vmaxq_f32(mx1_v, r1);
            kp = kp.add(256);
            u += 4;
        }
        let mut mx0 = vmaxvq_f32(mx0_v);
        let mut mx1 = vmaxvq_f32(mx1_v);
        while u < len {
            let mut a0 = vdupq_n_f32(0.0);
            let mut b0 = vdupq_n_f32(0.0);
            macro_rules! tail_g {
                ($qa:expr, $qb:expr, $off:expr) => {
                    let kv = vld1q_u16(kp.add($off));
                    fmlal_op!(a0, $qa, kv); fmlal2_op!(a0, $qa, kv);
                    fmlal_op!(b0, $qb, kv); fmlal2_op!(b0, $qb, kv);
                };
            }
            tail_g!(qa0, qb0, 0);
            tail_g!(qa1, qb1, 8);
            tail_g!(qa2, qb2, 16);
            tail_g!(qa3, qb3, 24);
            tail_g!(qa4, qb4, 32);
            tail_g!(qa5, qb5, 40);
            tail_g!(qa6, qb6, 48);
            tail_g!(qa7, qb7, 56);
            let v0 = vaddvq_f32(a0);
            let vec1 = vaddvq_f32(b0);
            *s0.add(u) = v0;
            *s1.add(u) = vec1;
            if v0 > mx0 { mx0 = v0; }
            if vec1 > mx1 { mx1 = vec1; }
            kp = kp.add(64);
            u += 1;
        }
        (mx0, mx1)
    }

    /// 2-query L1-tiled FHM value weighted sum (`hd == 64`): 32 KiB L1 tiles + 4-wide NEON zero-skip!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_gqa2_vsum_f16_fhm_64(
        s0: *const f32, s1: *const f32,
        v_f16: *const u16, len: usize,
        o0: *mut f32, o1: *mut f32,
    ) {
        const TILE: usize = 256;
        let s_ptrs = [s0, s1];
        let o_ptrs = [o0, o1];
        if len == 0 {
            core::ptr::write_bytes(o0, 0, 64);
            core::ptr::write_bytes(o1, 0, 64);
            return;
        }
        let mut u0 = 0usize;
        while u0 < len {
            let u1 = (u0 + TILE).min(len);
            for b in 0..2 {
                let mut acc = if u0 == 0 {
                    [vdupq_n_f32(0.0); 16]
                } else {
                    let op = o_ptrs[b];
                    core::array::from_fn(|i| vld1q_f32(op.add(i * 4)))
                };
                vsum_fhm_64_range(&mut acc, s_ptrs[b], v_f16, u0, u1, 2.9802322e-8);
                let op = o_ptrs[b];
                for i in 0..16 {
                    vst1q_f32(op.add(i * 4), acc[i]);
                }
            }
            u0 = u1;
        }
    }

    /// 4-query batched FHM attention scores (`hd == 64`): streams `k_f16` ONCE across all 4 queries/beams
    /// AND tracks `[mx0..mx3]` in NEON registers (eliminating Pass 1 max-scan in softmax!).
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_cross_scores_f16_fhm_b4_64(
        q0: *const f32, q1: *const f32, q2: *const f32, q3: *const f32,
        k_f16: *const u16, len: usize, scale: f32,
        s0: *mut f32, s1: *mut f32, s2: *mut f32, s3: *mut f32,
    ) -> [f32; 4] {
        let vs = vdupq_n_f32(scale);
        let q_ptrs = [q0, q1, q2, q3];
        let s_ptrs = [s0, s1, s2, s3];
        let mut q_f16 = [[0u16; 64]; 4];
        for b in 0..4 {
            let qp = q_ptrs[b];
            let dst = q_f16[b].as_mut_ptr();
            for g in 0..8 {
                vst1q_u16(dst.add(g * 8), f32x8_to_f16x8_scaled(qp.add(g * 8), vs));
            }
        }
        let mut mx_v = [vdupq_n_f32(f32::NEG_INFINITY); 4];
        let mut u = 0usize;
        let mut kp = k_f16;
        while u + 4 <= len {
            let mut acc = [[vdupq_n_f32(0.0); 4]; 4];
            let k1p = kp.add(64);
            let k2p = kp.add(128);
            let k3p = kp.add(192);
            for g in 0..8 {
                let off = g * 8;
                let k0 = vld1q_u16(kp.add(off));
                let k1 = vld1q_u16(k1p.add(off));
                let k2 = vld1q_u16(k2p.add(off));
                let k3 = vld1q_u16(k3p.add(off));
                for b in 0..4 {
                    let qb = vld1q_u16(q_f16[b].as_ptr().add(off));
                    fmlal_op!(acc[b][0], qb, k0);
                    fmlal_op!(acc[b][1], qb, k1);
                    fmlal_op!(acc[b][2], qb, k2);
                    fmlal_op!(acc[b][3], qb, k3);
                    fmlal2_op!(acc[b][0], qb, k0);
                    fmlal2_op!(acc[b][1], qb, k1);
                    fmlal2_op!(acc[b][2], qb, k2);
                    fmlal2_op!(acc[b][3], qb, k3);
                }
            }
            for b in 0..4 {
                let p01 = vpaddq_f32(acc[b][0], acc[b][1]);
                let p23 = vpaddq_f32(acc[b][2], acc[b][3]);
                let rb = vpaddq_f32(p01, p23);
                vst1q_f32(s_ptrs[b].add(u), rb);
                mx_v[b] = vmaxq_f32(mx_v[b], rb);
            }
            kp = kp.add(256);
            u += 4;
        }
        let mut mx = [
            vmaxvq_f32(mx_v[0]),
            vmaxvq_f32(mx_v[1]),
            vmaxvq_f32(mx_v[2]),
            vmaxvq_f32(mx_v[3]),
        ];
        while u < len {
            let mut acc = [vdupq_n_f32(0.0); 4];
            for g in 0..8 {
                let off = g * 8;
                let kv = vld1q_u16(kp.add(off));
                for b in 0..4 {
                    let qb = vld1q_u16(q_f16[b].as_ptr().add(off));
                    fmlal_op!(acc[b], qb, kv);
                    fmlal2_op!(acc[b], qb, kv);
                }
            }
            for b in 0..4 {
                let vb = vaddvq_f32(acc[b]);
                *s_ptrs[b].add(u) = vb;
                if vb > mx[b] { mx[b] = vb; }
            }
            kp = kp.add(64);
            u += 1;
        }
        mx
    }

    /// 4-query L1-tiled FHM value weighted sum (`hd == 64`): 32 KiB L1 tiles + 4-wide NEON zero-skip!
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    #[target_feature(enable = "fhm")]
    pub unsafe fn attn_cross_vsum_f16_fhm_b4_64(
        s0: *const f32, s1: *const f32, s2: *const f32, s3: *const f32,
        v_f16: *const u16, len: usize,
        o0: *mut f32, o1: *mut f32, o2: *mut f32, o3: *mut f32,
    ) {
        const TILE: usize = 256;
        let s_ptrs = [s0, s1, s2, s3];
        let o_ptrs = [o0, o1, o2, o3];
        if len == 0 {
            for b in 0..4 {
                core::ptr::write_bytes(o_ptrs[b], 0, 64);
            }
            return;
        }
        let mut u0 = 0usize;
        while u0 < len {
            let u1 = (u0 + TILE).min(len);
            for b in 0..4 {
                let mut acc = if u0 == 0 {
                    [vdupq_n_f32(0.0); 16]
                } else {
                    let op = o_ptrs[b];
                    core::array::from_fn(|i| vld1q_f32(op.add(i * 4)))
                };
                vsum_fhm_64_range(&mut acc, s_ptrs[b], v_f16, u0, u1, 2.9802322e-8);
                let op = o_ptrs[b];
                for i in 0..16 {
                    vst1q_f32(op.add(i * 4), acc[i]);
                }
            }
            u0 = u1;
        }
    }
}

// ============================================================================
// WebAssembly SIMD128 / Relaxed-SIMD Micro-Kernels (ZERO Register Spills!)
// ============================================================================

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm_simd {
    use core::arch::wasm32::*;

    #[inline(always)]
    fn fmadd(a: v128, b: v128, c: v128) -> v128 {
        #[cfg(target_feature = "relaxed-simd")]
        {
            f32x4_relaxed_madd(a, b, c)
        }
        #[cfg(not(target_feature = "relaxed-simd"))]
        {
            f32x4_add(f32x4_mul(a, b), c)
        }
    }

    #[inline(always)]
    fn hsum(v: v128) -> f32 {
        let s = f32x4_add(v, i32x4_shuffle::<2, 3, 0, 1>(v, v));
        let s = f32x4_add(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
        f32x4_extract_lane::<0>(s)
    }

    #[inline(always)]
    fn hmax(v: v128) -> f32 {
        let m = f32x4_pmax(v, i32x4_shuffle::<2, 3, 0, 1>(v, v));
        let m = f32x4_pmax(m, i32x4_shuffle::<1, 0, 3, 2>(m, m));
        f32x4_extract_lane::<0>(m)
    }

    #[inline(always)]
    fn exp4(v: v128) -> v128 {
        let t = f32x4_pmax(
            f32x4_pmin(f32x4_mul(v, f32x4_splat(core::f32::consts::LOG2_E)), f32x4_splat(126.0)),
            f32x4_splat(-126.0),
        );
        let i = f32x4_floor(t);
        let fr = f32x4_sub(t, i);
        let mut p = f32x4_splat(0.001_333_355);
        for k in [0.009_618_129, 0.055_504_11, 0.240_226_5, 0.693_147_2, 1.0] {
            p = fmadd(p, fr, f32x4_splat(k));
        }
        let pow2 = i32x4_shl(i32x4_add(i32x4_trunc_sat_f32x4(i), i32x4_splat(127)), 23);
        f32x4_mul(pow2, p)
    }

    /// Exact IEEE-754 FP16×4 -> FP32×4 conversion (handles normals, subnormals, and signed zeros).
    #[inline(always)]
    unsafe fn f16x4_to_f32x4(p: *const u16) -> v128 {
        let h = v128_load64_zero(p as *const u64);
        let u = u32x4_extend_low_u16x8(h);
        let sign = u32x4_shl(v128_and(u, u32x4_splat(0x8000)), 16);
        let exp = v128_and(u, u32x4_splat(0x7C00));
        let mant = v128_and(u, u32x4_splat(0x03FF));
        let norm = v128_or(
            sign,
            i32x4_add(u32x4_shl(v128_and(u, u32x4_splat(0x7FFF)), 13), i32x4_splat(112 << 23)),
        );
        let sub = v128_or(sign, f32x4_mul(f32x4_convert_i32x4(mant), f32x4_splat(5.960_464_5e-8)));
        v128_bitselect(sub, norm, i32x4_eq(exp, i32x4_splat(0)))
    }

    #[cfg(target_feature = "relaxed-simd")]
    pub unsafe fn compute_group_sums(q: *const i8, rows: usize, k: usize, ng: usize, g: usize, out: *mut i32) {
        let ones = i8x16_splat(1);
        for r in 0..rows {
            let qp = q.add(r * k);
            let op = out.add(r * ng);
            for c in 0..ng {
                let mut acc = i32x4_splat(0);
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let v = v128_load(qp.add(kk) as *const v128);
                    acc = i32x4_relaxed_dot_i8x16_i7x16_add(v, ones, acc);
                    kk += 16;
                }
                let s = i32x4_add(acc, i32x4_shuffle::<2, 3, 0, 1>(acc, acc));
                let s = i32x4_add(s, i32x4_shuffle::<1, 0, 3, 2>(s, s));
                *op.add(c) = i32x4_extract_lane::<0>(s);
            }
        }
    }

    #[cfg(not(target_feature = "relaxed-simd"))]
    #[inline(always)]
    fn pack_pair_dots(d01: v128, d23: v128) -> v128 {
        i32x4_add(i32x4_shuffle::<0, 2, 4, 6>(d01, d23), i32x4_shuffle::<1, 3, 5, 7>(d01, d23))
    }

    /// Quant4 / Quant3 8-output panel kernel (`relaxed-simd`, hoisted `asum`, `R=4` amortized + `R=2`/`R=1` tail).
    #[cfg(target_feature = "relaxed-simd")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel4_relaxed(
        q: *const i8,
        sa: *const f32,
        asum: *const i32,
        rows: usize,
        w: *const u8,
        sw: *const u16,
        smul: f32,
        k: usize,
        ng: usize,
        g: usize,
        out: *mut f32,
        stride: usize,
    ) {
        let m0f = i8x16_splat(0x0F);
        let m08 = i8x16_splat(8);
        let smul_w = smul * 16.0;
        let mut r = 0usize;
        while r + 4 <= rows {
            let (qp0, qp1, qp2, qp3) = (q.add(r * k), q.add((r + 1) * k), q.add((r + 2) * k), q.add((r + 3) * k));
            let (sap0, sap1, sap2, sap3) = (sa.add(r * ng), sa.add((r + 1) * ng), sa.add((r + 2) * ng), sa.add((r + 3) * ng));
            let (ap0, ap1, ap2, ap3) = (asum.add(r * ng), asum.add((r + 1) * ng), asum.add((r + 2) * ng), asum.add((r + 3) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f20, mut f21) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f30, mut f31) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d10, mut d11) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d20, mut d21) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d30, mut d31) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 4);
                    let v0 = v128_load(wp as *const v128);
                    let w0l = v128_xor(v128_and(v0, m0f), m08);
                    let w0h = v128_xor(u8x16_shr(v0, 4), m08);
                    let a0l = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0h = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a0l, w0l, d00));
                    let a1l = v128_load32_splat(qp1.add(kk) as *const u32);
                    let a1h = v128_load32_splat(qp1.add(kk + 4) as *const u32);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a1l, w0l, d10));
                    let a2l = v128_load32_splat(qp2.add(kk) as *const u32);
                    let a2h = v128_load32_splat(qp2.add(kk + 4) as *const u32);
                    d20 = i32x4_relaxed_dot_i8x16_i7x16_add(a2h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a2l, w0l, d20));
                    let a3l = v128_load32_splat(qp3.add(kk) as *const u32);
                    let a3h = v128_load32_splat(qp3.add(kk + 4) as *const u32);
                    d30 = i32x4_relaxed_dot_i8x16_i7x16_add(a3h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a3l, w0l, d30));

                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let w1l = v128_xor(v128_and(vec1, m0f), m08);
                    let w1h = v128_xor(u8x16_shr(vec1, 4), m08);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a0l, w1l, d01));
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a1l, w1l, d11));
                    d21 = i32x4_relaxed_dot_i8x16_i7x16_add(a2h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a2l, w1l, d21));
                    d31 = i32x4_relaxed_dot_i8x16_i7x16_add(a3h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a3l, w1l, d31));
                    kk += 8;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat((*ap0.add(c)) << 3);
                let s0 = f32x4_splat(*sap0.add(c) * smul_w);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
                let off1 = i32x4_splat((*ap1.add(c)) << 3);
                let s1 = f32x4_splat(*sap1.add(c) * smul_w);
                f10 = fmadd(f32x4_convert_i32x4(i32x4_sub(d10, off1)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(i32x4_sub(d11, off1)), f32x4_mul(sw1, s1), f11);
                let off2 = i32x4_splat((*ap2.add(c)) << 3);
                let s2 = f32x4_splat(*sap2.add(c) * smul_w);
                f20 = fmadd(f32x4_convert_i32x4(i32x4_sub(d20, off2)), f32x4_mul(sw0, s2), f20);
                f21 = fmadd(f32x4_convert_i32x4(i32x4_sub(d21, off2)), f32x4_mul(sw1, s2), f21);
                let off3 = i32x4_splat((*ap3.add(c)) << 3);
                let s3 = f32x4_splat(*sap3.add(c) * smul_w);
                f30 = fmadd(f32x4_convert_i32x4(i32x4_sub(d30, off3)), f32x4_mul(sw0, s3), f30);
                f31 = fmadd(f32x4_convert_i32x4(i32x4_sub(d31, off3)), f32x4_mul(sw1, s3), f31);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            v128_store(out.add((r + 2) * stride) as *mut v128, f20);
            v128_store(out.add((r + 2) * stride + 4) as *mut v128, f21);
            v128_store(out.add((r + 3) * stride) as *mut v128, f30);
            v128_store(out.add((r + 3) * stride + 4) as *mut v128, f31);
            r += 4;
        }
        while r + 2 <= rows {
            let (qp0, qp1) = (q.add(r * k), q.add((r + 1) * k));
            let (sap0, sap1) = (sa.add(r * ng), sa.add((r + 1) * ng));
            let (ap0, ap1) = (asum.add(r * ng), asum.add((r + 1) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d10, mut d11) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 4);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let w0l = v128_xor(v128_and(v0, m0f), m08);
                    let w0h = v128_xor(u8x16_shr(v0, 4), m08);
                    let w1l = v128_xor(v128_and(vec1, m0f), m08);
                    let w1h = v128_xor(u8x16_shr(vec1, 4), m08);
                    let a0l = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0h = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a0l, w0l, d00));
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a0l, w1l, d01));
                    let a1l = v128_load32_splat(qp1.add(kk) as *const u32);
                    let a1h = v128_load32_splat(qp1.add(kk + 4) as *const u32);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1h, w0h, i32x4_relaxed_dot_i8x16_i7x16_add(a1l, w0l, d10));
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1h, w1h, i32x4_relaxed_dot_i8x16_i7x16_add(a1l, w1l, d11));
                    kk += 8;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat((*ap0.add(c)) << 3);
                let s0 = f32x4_splat(*sap0.add(c) * smul_w);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
                let off1 = i32x4_splat((*ap1.add(c)) << 3);
                let s1 = f32x4_splat(*sap1.add(c) * smul_w);
                f10 = fmadd(f32x4_convert_i32x4(i32x4_sub(d10, off1)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(i32x4_sub(d11, off1)), f32x4_mul(sw1, s1), f11);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            r += 2;
        }
        if r < rows {
            let qp0 = q.add(r * k);
            let sap0 = sa.add(r * ng);
            let ap0 = asum.add(r * ng);
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 4);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let a0l = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0h = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, v128_xor(u8x16_shr(v0, 4), m08), i32x4_relaxed_dot_i8x16_i7x16_add(a0l, v128_xor(v128_and(v0, m0f), m08), d00));
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0h, v128_xor(u8x16_shr(vec1, 4), m08), i32x4_relaxed_dot_i8x16_i7x16_add(a0l, v128_xor(v128_and(vec1, m0f), m08), d01));
                    kk += 8;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat((*ap0.add(c)) << 3);
                let s0 = f32x4_splat(*sap0.add(c) * smul_w);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
        }
    }

    /// Quant4 / Quant3 8-output panel kernel (standard `simd128`: `R=4` per-half zero-spill + `R=2`/`R=1` tail).
    #[cfg(not(target_feature = "relaxed-simd"))]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel4(
        q: *const i8,
        sa: *const f32,
        rows: usize,
        w: *const u8,
        sw: *const u16,
        smul: f32,
        k: usize,
        ng: usize,
        g: usize,
        out: *mut f32,
        stride: usize,
    ) {
        let mhi = i8x16_splat(0xF0u8 as i8);
        let mut r = 0usize;
        while r + 4 <= rows {
            let (qp0, qp1, qp2, qp3) = (q.add(r * k), q.add((r + 1) * k), q.add((r + 2) * k), q.add((r + 3) * k));
            let (sap0, sap1, sap2, sap3) = (sa.add(r * ng), sa.add((r + 1) * ng), sa.add((r + 2) * ng), sa.add((r + 3) * ng));
            for half in 0..2usize {
                let (mut f0, mut f1, mut f2, mut f3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
                let w_off = half * 16;
                let s_off = half * 4;
                for c in 0..ng {
                    let (mut a0_01, mut a0_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a1_01, mut a1_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a2_01, mut a2_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a3_01, mut a3_23) = (i32x4_splat(0), i32x4_splat(0));
                    let mut kk = c * g;
                    let kend = kk + g;
                    while kk < kend {
                        let v = v128_load(w.add(kk * 4 + w_off) as *const v128);
                        let wl = i8x16_shl(v, 4);
                        let wh = v128_and(v, mhi);
                        let wl_lo = i16x8_extend_low_i8x16(wl);
                        let wl_hi = i16x8_extend_high_i8x16(wl);
                        let wh_lo = i16x8_extend_low_i8x16(wh);
                        let wh_hi = i16x8_extend_high_i8x16(wh);

                        let x0l = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk) as *const u32));
                        let x0h = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + 4) as *const u32));
                        a0_01 = i32x4_add(a0_01, i32x4_add(i32x4_dot_i16x8(x0l, wl_lo), i32x4_dot_i16x8(x0h, wh_lo)));
                        a0_23 = i32x4_add(a0_23, i32x4_add(i32x4_dot_i16x8(x0l, wl_hi), i32x4_dot_i16x8(x0h, wh_hi)));

                        let x1l = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk) as *const u32));
                        let x1h = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk + 4) as *const u32));
                        a1_01 = i32x4_add(a1_01, i32x4_add(i32x4_dot_i16x8(x1l, wl_lo), i32x4_dot_i16x8(x1h, wh_lo)));
                        a1_23 = i32x4_add(a1_23, i32x4_add(i32x4_dot_i16x8(x1l, wl_hi), i32x4_dot_i16x8(x1h, wh_hi)));

                        let x2l = i16x8_extend_low_i8x16(v128_load32_splat(qp2.add(kk) as *const u32));
                        let x2h = i16x8_extend_low_i8x16(v128_load32_splat(qp2.add(kk + 4) as *const u32));
                        a2_01 = i32x4_add(a2_01, i32x4_add(i32x4_dot_i16x8(x2l, wl_lo), i32x4_dot_i16x8(x2h, wh_lo)));
                        a2_23 = i32x4_add(a2_23, i32x4_add(i32x4_dot_i16x8(x2l, wl_hi), i32x4_dot_i16x8(x2h, wh_hi)));

                        let x3l = i16x8_extend_low_i8x16(v128_load32_splat(qp3.add(kk) as *const u32));
                        let x3h = i16x8_extend_low_i8x16(v128_load32_splat(qp3.add(kk + 4) as *const u32));
                        a3_01 = i32x4_add(a3_01, i32x4_add(i32x4_dot_i16x8(x3l, wl_lo), i32x4_dot_i16x8(x3h, wh_lo)));
                        a3_23 = i32x4_add(a3_23, i32x4_add(i32x4_dot_i16x8(x3l, wl_hi), i32x4_dot_i16x8(x3h, wh_hi)));
                        kk += 8;
                    }
                    let swv = f16x4_to_f32x4(sw.add(c * 8 + s_off));
                    f0 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(swv, f32x4_splat(*sap0.add(c) * smul)), f0);
                    f1 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_01, a1_23)), f32x4_mul(swv, f32x4_splat(*sap1.add(c) * smul)), f1);
                    f2 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a2_01, a2_23)), f32x4_mul(swv, f32x4_splat(*sap2.add(c) * smul)), f2);
                    f3 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a3_01, a3_23)), f32x4_mul(swv, f32x4_splat(*sap3.add(c) * smul)), f3);
                }
                v128_store(out.add(r * stride + s_off) as *mut v128, f0);
                v128_store(out.add((r + 1) * stride + s_off) as *mut v128, f1);
                v128_store(out.add((r + 2) * stride + s_off) as *mut v128, f2);
                v128_store(out.add((r + 3) * stride + s_off) as *mut v128, f3);
            }
            r += 4;
        }
        while r + 2 <= rows {
            let (qp0, qp1) = (q.add(r * k), q.add((r + 1) * k));
            let (sap0, sap1) = (sa.add(r * ng), sa.add((r + 1) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut a0_01, mut a0_23, mut a0_45, mut a0_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let (mut a1_01, mut a1_23, mut a1_45, mut a1_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 4);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let w0l = i8x16_shl(v0, 4);
                    let w0h = v128_and(v0, mhi);
                    let w1l = i8x16_shl(vec1, 4);
                    let w1h = v128_and(vec1, mhi);
                    let w0l_lo = i16x8_extend_low_i8x16(w0l);
                    let w0l_hi = i16x8_extend_high_i8x16(w0l);
                    let w0h_lo = i16x8_extend_low_i8x16(w0h);
                    let w0h_hi = i16x8_extend_high_i8x16(w0h);
                    let w1l_lo = i16x8_extend_low_i8x16(w1l);
                    let w1l_hi = i16x8_extend_high_i8x16(w1l);
                    let w1h_lo = i16x8_extend_low_i8x16(w1h);
                    let w1h_hi = i16x8_extend_high_i8x16(w1h);
                    let x0l = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk) as *const u32));
                    let x0h = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + 4) as *const u32));
                    a0_01 = i32x4_add(a0_01, i32x4_add(i32x4_dot_i16x8(x0l, w0l_lo), i32x4_dot_i16x8(x0h, w0h_lo)));
                    a0_23 = i32x4_add(a0_23, i32x4_add(i32x4_dot_i16x8(x0l, w0l_hi), i32x4_dot_i16x8(x0h, w0h_hi)));
                    a0_45 = i32x4_add(a0_45, i32x4_add(i32x4_dot_i16x8(x0l, w1l_lo), i32x4_dot_i16x8(x0h, w1h_lo)));
                    a0_67 = i32x4_add(a0_67, i32x4_add(i32x4_dot_i16x8(x0l, w1l_hi), i32x4_dot_i16x8(x0h, w1h_hi)));
                    let x1l = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk) as *const u32));
                    let x1h = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk + 4) as *const u32));
                    a1_01 = i32x4_add(a1_01, i32x4_add(i32x4_dot_i16x8(x1l, w0l_lo), i32x4_dot_i16x8(x1h, w0h_lo)));
                    a1_23 = i32x4_add(a1_23, i32x4_add(i32x4_dot_i16x8(x1l, w0l_hi), i32x4_dot_i16x8(x1h, w0h_hi)));
                    a1_45 = i32x4_add(a1_45, i32x4_add(i32x4_dot_i16x8(x1l, w1l_lo), i32x4_dot_i16x8(x1h, w1h_lo)));
                    a1_67 = i32x4_add(a1_67, i32x4_add(i32x4_dot_i16x8(x1l, w1l_hi), i32x4_dot_i16x8(x1h, w1h_hi)));
                    kk += 8;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let s0 = f32x4_splat(*sap0.add(c) * smul);
                f00 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_45, a0_67)), f32x4_mul(sw1, s0), f01);
                let s1 = f32x4_splat(*sap1.add(c) * smul);
                f10 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_01, a1_23)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_45, a1_67)), f32x4_mul(sw1, s1), f11);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            r += 2;
        }
        if r < rows {
            let qp0 = q.add(r * k);
            let sap0 = sa.add(r * ng);
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut a0_01, mut a0_23, mut a0_45, mut a0_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 4);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let w0l = i8x16_shl(v0, 4);
                    let w0h = v128_and(v0, mhi);
                    let w1l = i8x16_shl(vec1, 4);
                    let w1h = v128_and(vec1, mhi);
                    let x0l = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk) as *const u32));
                    let x0h = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + 4) as *const u32));
                    a0_01 = i32x4_add(a0_01, i32x4_add(i32x4_dot_i16x8(x0l, i16x8_extend_low_i8x16(w0l)), i32x4_dot_i16x8(x0h, i16x8_extend_low_i8x16(w0h))));
                    a0_23 = i32x4_add(a0_23, i32x4_add(i32x4_dot_i16x8(x0l, i16x8_extend_high_i8x16(w0l)), i32x4_dot_i16x8(x0h, i16x8_extend_high_i8x16(w0h))));
                    a0_45 = i32x4_add(a0_45, i32x4_add(i32x4_dot_i16x8(x0l, i16x8_extend_low_i8x16(w1l)), i32x4_dot_i16x8(x0h, i16x8_extend_low_i8x16(w1h))));
                    a0_67 = i32x4_add(a0_67, i32x4_add(i32x4_dot_i16x8(x0l, i16x8_extend_high_i8x16(w1l)), i32x4_dot_i16x8(x0h, i16x8_extend_high_i8x16(w1h))));
                    kk += 8;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let s0 = f32x4_splat(*sap0.add(c) * smul);
                f00 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_45, a0_67)), f32x4_mul(sw1, s0), f01);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
        }
    }

    /// Quant2Lut 8-output panel kernel (`relaxed-simd`: dual-LUT `i8x16_swizzle` + hoisted `asum` + `R=4` amortized).
    #[cfg(target_feature = "relaxed-simd")]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel2_relaxed(
        q: *const i8,
        sa: *const f32,
        asum: *const i32,
        rows: usize,
        w: *const u8,
        sw: *const u16,
        lut_u7: &[u8; 16],
        lut_u7_hi: &[u8; 16],
        u7_off: i32,
        u7_smul: f32,
        k: usize,
        ng: usize,
        g: usize,
        out: *mut f32,
        stride: usize,
    ) {
        let lut_lo = v128_load(lut_u7.as_ptr() as *const v128);
        let lut_hi = v128_load(lut_u7_hi.as_ptr() as *const v128);
        let m0f = i8x16_splat(0x0F);
        let mut r = 0usize;
        while r + 4 <= rows {
            let (qp0, qp1, qp2, qp3) = (q.add(r * k), q.add((r + 1) * k), q.add((r + 2) * k), q.add((r + 3) * k));
            let (sap0, sap1, sap2, sap3) = (sa.add(r * ng), sa.add((r + 1) * ng), sa.add((r + 2) * ng), sa.add((r + 3) * ng));
            let (ap0, ap1, ap2, ap3) = (asum.add(r * ng), asum.add((r + 1) * ng), asum.add((r + 2) * ng), asum.add((r + 3) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f20, mut f21) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f30, mut f31) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d10, mut d11) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d20, mut d21) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d30, mut d31) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 2);
                    let v0 = v128_load(wp as *const v128);
                    let v0l = v128_and(v0, m0f);
                    let v0h = u8x16_shr(v0, 4);
                    let w0_0 = i8x16_swizzle(lut_lo, v0l);
                    let w0_1 = i8x16_swizzle(lut_hi, v0l);
                    let w0_2 = i8x16_swizzle(lut_lo, v0h);
                    let w0_3 = i8x16_swizzle(lut_hi, v0h);

                    let a0_0 = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0_1 = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    let a0_2 = v128_load32_splat(qp0.add(kk + 8) as *const u32);
                    let a0_3 = v128_load32_splat(qp0.add(kk + 12) as *const u32);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, w0_0, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, w0_1, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, w0_2, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, w0_3, d00);

                    let a1_0 = v128_load32_splat(qp1.add(kk) as *const u32);
                    let a1_1 = v128_load32_splat(qp1.add(kk + 4) as *const u32);
                    let a1_2 = v128_load32_splat(qp1.add(kk + 8) as *const u32);
                    let a1_3 = v128_load32_splat(qp1.add(kk + 12) as *const u32);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_0, w0_0, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_1, w0_1, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_2, w0_2, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_3, w0_3, d10);

                    let a2_0 = v128_load32_splat(qp2.add(kk) as *const u32);
                    let a2_1 = v128_load32_splat(qp2.add(kk + 4) as *const u32);
                    let a2_2 = v128_load32_splat(qp2.add(kk + 8) as *const u32);
                    let a2_3 = v128_load32_splat(qp2.add(kk + 12) as *const u32);
                    d20 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_0, w0_0, d20);
                    d20 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_1, w0_1, d20);
                    d20 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_2, w0_2, d20);
                    d20 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_3, w0_3, d20);

                    let a3_0 = v128_load32_splat(qp3.add(kk) as *const u32);
                    let a3_1 = v128_load32_splat(qp3.add(kk + 4) as *const u32);
                    let a3_2 = v128_load32_splat(qp3.add(kk + 8) as *const u32);
                    let a3_3 = v128_load32_splat(qp3.add(kk + 12) as *const u32);
                    d30 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_0, w0_0, d30);
                    d30 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_1, w0_1, d30);
                    d30 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_2, w0_2, d30);
                    d30 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_3, w0_3, d30);

                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let v1l = v128_and(vec1, m0f);
                    let v1h = u8x16_shr(vec1, 4);
                    let w1_0 = i8x16_swizzle(lut_lo, v1l);
                    let w1_1 = i8x16_swizzle(lut_hi, v1l);
                    let w1_2 = i8x16_swizzle(lut_lo, v1h);
                    let w1_3 = i8x16_swizzle(lut_hi, v1h);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, w1_0, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, w1_1, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, w1_2, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, w1_3, d01);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_0, w1_0, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_1, w1_1, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_2, w1_2, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_3, w1_3, d11);
                    d21 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_0, w1_0, d21);
                    d21 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_1, w1_1, d21);
                    d21 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_2, w1_2, d21);
                    d21 = i32x4_relaxed_dot_i8x16_i7x16_add(a2_3, w1_3, d21);
                    d31 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_0, w1_0, d31);
                    d31 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_1, w1_1, d31);
                    d31 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_2, w1_2, d31);
                    d31 = i32x4_relaxed_dot_i8x16_i7x16_add(a3_3, w1_3, d31);
                    kk += 16;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat(*ap0.add(c) * u7_off);
                let s0 = f32x4_splat(*sap0.add(c) * u7_smul);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
                let off1 = i32x4_splat(*ap1.add(c) * u7_off);
                let s1 = f32x4_splat(*sap1.add(c) * u7_smul);
                f10 = fmadd(f32x4_convert_i32x4(i32x4_sub(d10, off1)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(i32x4_sub(d11, off1)), f32x4_mul(sw1, s1), f11);
                let off2 = i32x4_splat(*ap2.add(c) * u7_off);
                let s2 = f32x4_splat(*sap2.add(c) * u7_smul);
                f20 = fmadd(f32x4_convert_i32x4(i32x4_sub(d20, off2)), f32x4_mul(sw0, s2), f20);
                f21 = fmadd(f32x4_convert_i32x4(i32x4_sub(d21, off2)), f32x4_mul(sw1, s2), f21);
                let off3 = i32x4_splat(*ap3.add(c) * u7_off);
                let s3 = f32x4_splat(*sap3.add(c) * u7_smul);
                f30 = fmadd(f32x4_convert_i32x4(i32x4_sub(d30, off3)), f32x4_mul(sw0, s3), f30);
                f31 = fmadd(f32x4_convert_i32x4(i32x4_sub(d31, off3)), f32x4_mul(sw1, s3), f31);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            v128_store(out.add((r + 2) * stride) as *mut v128, f20);
            v128_store(out.add((r + 2) * stride + 4) as *mut v128, f21);
            v128_store(out.add((r + 3) * stride) as *mut v128, f30);
            v128_store(out.add((r + 3) * stride + 4) as *mut v128, f31);
            r += 4;
        }
        while r + 2 <= rows {
            let (qp0, qp1) = (q.add(r * k), q.add((r + 1) * k));
            let (sap0, sap1) = (sa.add(r * ng), sa.add((r + 1) * ng));
            let (ap0, ap1) = (asum.add(r * ng), asum.add((r + 1) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let (mut d10, mut d11) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 2);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let (v0l, v0h) = (v128_and(v0, m0f), u8x16_shr(v0, 4));
                    let (v1l, v1h) = (v128_and(vec1, m0f), u8x16_shr(vec1, 4));
                    let a0_0 = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0_1 = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    let a0_2 = v128_load32_splat(qp0.add(kk + 8) as *const u32);
                    let a0_3 = v128_load32_splat(qp0.add(kk + 12) as *const u32);
                    let a1_0 = v128_load32_splat(qp1.add(kk) as *const u32);
                    let a1_1 = v128_load32_splat(qp1.add(kk + 4) as *const u32);
                    let a1_2 = v128_load32_splat(qp1.add(kk + 8) as *const u32);
                    let a1_3 = v128_load32_splat(qp1.add(kk + 12) as *const u32);

                    let w0_0 = i8x16_swizzle(lut_lo, v0l);
                    let w0_1 = i8x16_swizzle(lut_hi, v0l);
                    let w0_2 = i8x16_swizzle(lut_lo, v0h);
                    let w0_3 = i8x16_swizzle(lut_hi, v0h);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, w0_0, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, w0_1, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, w0_2, d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, w0_3, d00);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_0, w0_0, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_1, w0_1, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_2, w0_2, d10);
                    d10 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_3, w0_3, d10);

                    let w1_0 = i8x16_swizzle(lut_lo, v1l);
                    let w1_1 = i8x16_swizzle(lut_hi, v1l);
                    let w1_2 = i8x16_swizzle(lut_lo, v1h);
                    let w1_3 = i8x16_swizzle(lut_hi, v1h);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, w1_0, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, w1_1, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, w1_2, d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, w1_3, d01);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_0, w1_0, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_1, w1_1, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_2, w1_2, d11);
                    d11 = i32x4_relaxed_dot_i8x16_i7x16_add(a1_3, w1_3, d11);
                    kk += 16;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat(*ap0.add(c) * u7_off);
                let s0 = f32x4_splat(*sap0.add(c) * u7_smul);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
                let off1 = i32x4_splat(*ap1.add(c) * u7_off);
                let s1 = f32x4_splat(*sap1.add(c) * u7_smul);
                f10 = fmadd(f32x4_convert_i32x4(i32x4_sub(d10, off1)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(i32x4_sub(d11, off1)), f32x4_mul(sw1, s1), f11);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            r += 2;
        }
        if r < rows {
            let qp0 = q.add(r * k);
            let sap0 = sa.add(r * ng);
            let ap0 = asum.add(r * ng);
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut d00, mut d01) = (i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 2);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let (v0l, v0h) = (v128_and(v0, m0f), u8x16_shr(v0, 4));
                    let (v1l, v1h) = (v128_and(vec1, m0f), u8x16_shr(vec1, 4));
                    let a0_0 = v128_load32_splat(qp0.add(kk) as *const u32);
                    let a0_1 = v128_load32_splat(qp0.add(kk + 4) as *const u32);
                    let a0_2 = v128_load32_splat(qp0.add(kk + 8) as *const u32);
                    let a0_3 = v128_load32_splat(qp0.add(kk + 12) as *const u32);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, i8x16_swizzle(lut_lo, v0l), d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, i8x16_swizzle(lut_hi, v0l), d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, i8x16_swizzle(lut_lo, v0h), d00);
                    d00 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, i8x16_swizzle(lut_hi, v0h), d00);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_0, i8x16_swizzle(lut_lo, v1l), d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_1, i8x16_swizzle(lut_hi, v1l), d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_2, i8x16_swizzle(lut_lo, v1h), d01);
                    d01 = i32x4_relaxed_dot_i8x16_i7x16_add(a0_3, i8x16_swizzle(lut_hi, v1h), d01);
                    kk += 16;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let off0 = i32x4_splat(*ap0.add(c) * u7_off);
                let s0 = f32x4_splat(*sap0.add(c) * u7_smul);
                f00 = fmadd(f32x4_convert_i32x4(i32x4_sub(d00, off0)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(i32x4_sub(d01, off0)), f32x4_mul(sw1, s0), f01);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
        }
    }

    /// Quant2Lut 8-output panel kernel (standard `simd128`: dual-LUT `i8x16_swizzle` + `R=4` per-half zero-spill).
    #[cfg(not(target_feature = "relaxed-simd"))]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel2(
        q: *const i8,
        sa: *const f32,
        rows: usize,
        w: *const u8,
        sw: *const u16,
        lut_i8: &[i8; 16],
        lut_i8_hi: &[i8; 16],
        smul: f32,
        k: usize,
        ng: usize,
        g: usize,
        out: *mut f32,
        stride: usize,
    ) {
        let lut_lo = v128_load(lut_i8.as_ptr() as *const v128);
        let lut_hi = v128_load(lut_i8_hi.as_ptr() as *const v128);
        let m0f = i8x16_splat(0x0F);
        let mut r = 0usize;
        while r + 4 <= rows {
            let (qp0, qp1, qp2, qp3) = (q.add(r * k), q.add((r + 1) * k), q.add((r + 2) * k), q.add((r + 3) * k));
            let (sap0, sap1, sap2, sap3) = (sa.add(r * ng), sa.add((r + 1) * ng), sa.add((r + 2) * ng), sa.add((r + 3) * ng));
            for half in 0..2usize {
                let (mut f0, mut f1, mut f2, mut f3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
                let w_off = half * 16;
                let s_off = half * 4;
                for c in 0..ng {
                    let (mut a0_01, mut a0_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a1_01, mut a1_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a2_01, mut a2_23) = (i32x4_splat(0), i32x4_splat(0));
                    let (mut a3_01, mut a3_23) = (i32x4_splat(0), i32x4_splat(0));
                    let mut kk = c * g;
                    let kend = kk + g;
                    while kk < kend {
                        let v = v128_load(w.add(kk * 2 + w_off) as *const v128);
                        let vl = v128_and(v, m0f);
                        let vh = u8x16_shr(v, 4);
                        macro_rules! step_q2_r4 {
                            ($lut:expr, $idx:expr, $off:expr) => {{
                                let wv = i8x16_swizzle($lut, $idx);
                                let wl = i16x8_extend_low_i8x16(wv);
                                let wh = i16x8_extend_high_i8x16(wv);
                                let x0 = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + $off) as *const u32));
                                let x1 = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk + $off) as *const u32));
                                let x2 = i16x8_extend_low_i8x16(v128_load32_splat(qp2.add(kk + $off) as *const u32));
                                let x3 = i16x8_extend_low_i8x16(v128_load32_splat(qp3.add(kk + $off) as *const u32));
                                a0_01 = i32x4_add(a0_01, i32x4_dot_i16x8(x0, wl));
                                a0_23 = i32x4_add(a0_23, i32x4_dot_i16x8(x0, wh));
                                a1_01 = i32x4_add(a1_01, i32x4_dot_i16x8(x1, wl));
                                a1_23 = i32x4_add(a1_23, i32x4_dot_i16x8(x1, wh));
                                a2_01 = i32x4_add(a2_01, i32x4_dot_i16x8(x2, wl));
                                a2_23 = i32x4_add(a2_23, i32x4_dot_i16x8(x2, wh));
                                a3_01 = i32x4_add(a3_01, i32x4_dot_i16x8(x3, wl));
                                a3_23 = i32x4_add(a3_23, i32x4_dot_i16x8(x3, wh));
                            }};
                        }
                        step_q2_r4!(lut_lo, vl, 0);
                        step_q2_r4!(lut_hi, vl, 4);
                        step_q2_r4!(lut_lo, vh, 8);
                        step_q2_r4!(lut_hi, vh, 12);
                        kk += 16;
                    }
                    let swv = f16x4_to_f32x4(sw.add(c * 8 + s_off));
                    f0 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(swv, f32x4_splat(*sap0.add(c) * smul)), f0);
                    f1 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_01, a1_23)), f32x4_mul(swv, f32x4_splat(*sap1.add(c) * smul)), f1);
                    f2 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a2_01, a2_23)), f32x4_mul(swv, f32x4_splat(*sap2.add(c) * smul)), f2);
                    f3 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a3_01, a3_23)), f32x4_mul(swv, f32x4_splat(*sap3.add(c) * smul)), f3);
                }
                v128_store(out.add(r * stride + s_off) as *mut v128, f0);
                v128_store(out.add((r + 1) * stride + s_off) as *mut v128, f1);
                v128_store(out.add((r + 2) * stride + s_off) as *mut v128, f2);
                v128_store(out.add((r + 3) * stride + s_off) as *mut v128, f3);
            }
            r += 4;
        }
        while r + 2 <= rows {
            let (qp0, qp1) = (q.add(r * k), q.add((r + 1) * k));
            let (sap0, sap1) = (sa.add(r * ng), sa.add((r + 1) * ng));
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            let (mut f10, mut f11) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut a0_01, mut a0_23, mut a0_45, mut a0_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let (mut a1_01, mut a1_23, mut a1_45, mut a1_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 2);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let (v0l, v0h) = (v128_and(v0, m0f), u8x16_shr(v0, 4));
                    let (v1l, v1h) = (v128_and(vec1, m0f), u8x16_shr(vec1, 4));
                    macro_rules! step_q2_r2 {
                        ($lut:expr, $idx0:expr, $idx1:expr, $off:expr) => {{
                            let w0 = i8x16_swizzle($lut, $idx0);
                            let w1 = i8x16_swizzle($lut, $idx1);
                            let w0l = i16x8_extend_low_i8x16(w0);
                            let w0h = i16x8_extend_high_i8x16(w0);
                            let w1l = i16x8_extend_low_i8x16(w1);
                            let w1h = i16x8_extend_high_i8x16(w1);
                            let x0 = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + $off) as *const u32));
                            let x1 = i16x8_extend_low_i8x16(v128_load32_splat(qp1.add(kk + $off) as *const u32));
                            a0_01 = i32x4_add(a0_01, i32x4_dot_i16x8(x0, w0l));
                            a0_23 = i32x4_add(a0_23, i32x4_dot_i16x8(x0, w0h));
                            a0_45 = i32x4_add(a0_45, i32x4_dot_i16x8(x0, w1l));
                            a0_67 = i32x4_add(a0_67, i32x4_dot_i16x8(x0, w1h));
                            a1_01 = i32x4_add(a1_01, i32x4_dot_i16x8(x1, w0l));
                            a1_23 = i32x4_add(a1_23, i32x4_dot_i16x8(x1, w0h));
                            a1_45 = i32x4_add(a1_45, i32x4_dot_i16x8(x1, w1l));
                            a1_67 = i32x4_add(a1_67, i32x4_dot_i16x8(x1, w1h));
                        }};
                    }
                    step_q2_r2!(lut_lo, v0l, v1l, 0);
                    step_q2_r2!(lut_hi, v0l, v1l, 4);
                    step_q2_r2!(lut_lo, v0h, v1h, 8);
                    step_q2_r2!(lut_hi, v0h, v1h, 12);
                    kk += 16;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let s0 = f32x4_splat(*sap0.add(c) * smul);
                f00 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_45, a0_67)), f32x4_mul(sw1, s0), f01);
                let s1 = f32x4_splat(*sap1.add(c) * smul);
                f10 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_01, a1_23)), f32x4_mul(sw0, s1), f10);
                f11 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a1_45, a1_67)), f32x4_mul(sw1, s1), f11);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
            v128_store(out.add((r + 1) * stride) as *mut v128, f10);
            v128_store(out.add((r + 1) * stride + 4) as *mut v128, f11);
            r += 2;
        }
        if r < rows {
            let qp0 = q.add(r * k);
            let sap0 = sa.add(r * ng);
            let (mut f00, mut f01) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut a0_01, mut a0_23, mut a0_45, mut a0_67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 2);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let (v0l, v0h) = (v128_and(v0, m0f), u8x16_shr(v0, 4));
                    let (v1l, v1h) = (v128_and(vec1, m0f), u8x16_shr(vec1, 4));
                    macro_rules! step_q2_r1 {
                        ($lut:expr, $idx0:expr, $idx1:expr, $off:expr) => {{
                            let w0 = i8x16_swizzle($lut, $idx0);
                            let w1 = i8x16_swizzle($lut, $idx1);
                            let x0 = i16x8_extend_low_i8x16(v128_load32_splat(qp0.add(kk + $off) as *const u32));
                            a0_01 = i32x4_add(a0_01, i32x4_dot_i16x8(x0, i16x8_extend_low_i8x16(w0)));
                            a0_23 = i32x4_add(a0_23, i32x4_dot_i16x8(x0, i16x8_extend_high_i8x16(w0)));
                            a0_45 = i32x4_add(a0_45, i32x4_dot_i16x8(x0, i16x8_extend_low_i8x16(w1)));
                            a0_67 = i32x4_add(a0_67, i32x4_dot_i16x8(x0, i16x8_extend_high_i8x16(w1)));
                        }};
                    }
                    step_q2_r1!(lut_lo, v0l, v1l, 0);
                    step_q2_r1!(lut_hi, v0l, v1l, 4);
                    step_q2_r1!(lut_lo, v0h, v1h, 8);
                    step_q2_r1!(lut_hi, v0h, v1h, 12);
                    kk += 16;
                }
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let s0 = f32x4_splat(*sap0.add(c) * smul);
                f00 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_01, a0_23)), f32x4_mul(sw0, s0), f00);
                f01 = fmadd(f32x4_convert_i32x4(pack_pair_dots(a0_45, a0_67)), f32x4_mul(sw1, s0), f01);
            }
            v128_store(out.add(r * stride) as *mut v128, f00);
            v128_store(out.add(r * stride + 4) as *mut v128, f01);
        }
    }

    /// Quant8 8-output panel kernel (`DepthLoRA`, bit-exact `i32x4_dot_i16x8`).
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn panel8(
        q: *const i8,
        sa: *const f32,
        rows: usize,
        w: *const u8,
        sw: *const u16,
        k: usize,
        ng: usize,
        g: usize,
        out: *mut f32,
        stride: usize,
    ) {
        for r in 0..rows {
            let qp = q.add(r * k);
            let sap = sa.add(r * ng);
            let (mut f0, mut f1) = (f32x4_splat(0.0), f32x4_splat(0.0));
            for c in 0..ng {
                let (mut a01, mut a23, mut a45, mut a67) =
                    (i32x4_splat(0), i32x4_splat(0), i32x4_splat(0), i32x4_splat(0));
                let mut kk = c * g;
                let kend = kk + g;
                while kk < kend {
                    let wp = w.add(kk * 8);
                    let v0 = v128_load(wp as *const v128);
                    let vec1 = v128_load(wp.add(16) as *const v128);
                    let x = i16x8_extend_low_i8x16(v128_load32_splat(qp.add(kk) as *const u32));
                    a01 = i32x4_add(a01, i32x4_dot_i16x8(x, i16x8_extend_low_i8x16(v0)));
                    a23 = i32x4_add(a23, i32x4_dot_i16x8(x, i16x8_extend_high_i8x16(v0)));
                    a45 = i32x4_add(a45, i32x4_dot_i16x8(x, i16x8_extend_low_i8x16(vec1)));
                    a67 = i32x4_add(a67, i32x4_dot_i16x8(x, i16x8_extend_high_i8x16(vec1)));
                    kk += 4;
                }
                let d0 = i32x4_add(i32x4_shuffle::<0, 2, 4, 6>(a01, a23), i32x4_shuffle::<1, 3, 5, 7>(a01, a23));
                let d1 = i32x4_add(i32x4_shuffle::<0, 2, 4, 6>(a45, a67), i32x4_shuffle::<1, 3, 5, 7>(a45, a67));
                let sw0 = f16x4_to_f32x4(sw.add(c * 8));
                let sw1 = f16x4_to_f32x4(sw.add(c * 8 + 4));
                let s = f32x4_splat(*sap.add(c));
                f0 = fmadd(f32x4_convert_i32x4(d0), f32x4_mul(sw0, s), f0);
                f1 = fmadd(f32x4_convert_i32x4(d1), f32x4_mul(sw1, s), f1);
            }
            v128_store(out.add(r * stride) as *mut v128, f0);
            v128_store(out.add(r * stride + 4) as *mut v128, f1);
        }
    }

    #[inline(always)]
    pub fn absmax(x: &[f32]) -> f32 {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let mut p = x.as_ptr();
            let end = p.add(n16);
            let (mut m0, mut m1, mut m2, mut m3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while p < end {
                m0 = f32x4_pmax(m0, f32x4_abs(v128_load(p as *const v128)));
                m1 = f32x4_pmax(m1, f32x4_abs(v128_load(p.add(4) as *const v128)));
                m2 = f32x4_pmax(m2, f32x4_abs(v128_load(p.add(8) as *const v128)));
                m3 = f32x4_pmax(m3, f32x4_abs(v128_load(p.add(12) as *const v128)));
                p = p.add(16);
            }
            let mut mx = hmax(f32x4_pmax(f32x4_pmax(m0, m1), f32x4_pmax(m2, m3)));
            for &v in &x[n16..] {
                let a = v.abs();
                if a > mx { mx = a; }
            }
            mx
        }
    }

    #[inline(always)]
    pub fn quant8(x: &[f32], inv: f32, out: &mut [i8]) {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let vinv = f32x4_splat(inv);
            let half = f32x4_splat(0.5);
            let sign = i32x4_splat(i32::MIN);
            let mut p = x.as_ptr();
            let mut op = out.as_mut_ptr();
            let end = p.add(n16);
            while p < end {
                let x0 = f32x4_mul(v128_load(p as *const v128), vinv);
                let x1 = f32x4_mul(v128_load(p.add(4) as *const v128), vinv);
                let x2 = f32x4_mul(v128_load(p.add(8) as *const v128), vinv);
                let x3 = f32x4_mul(v128_load(p.add(12) as *const v128), vinv);
                let r0 = i32x4_trunc_sat_f32x4(f32x4_add(x0, v128_or(v128_and(x0, sign), half)));
                let r1 = i32x4_trunc_sat_f32x4(f32x4_add(x1, v128_or(v128_and(x1, sign), half)));
                let r2 = i32x4_trunc_sat_f32x4(f32x4_add(x2, v128_or(v128_and(x2, sign), half)));
                let r3 = i32x4_trunc_sat_f32x4(f32x4_add(x3, v128_or(v128_and(x3, sign), half)));
                let b0 = i16x8_narrow_i32x4(r0, r1);
                let b1 = i16x8_narrow_i32x4(r2, r3);
                v128_store(op as *mut v128, i8x16_narrow_i16x8(b0, b1));
                p = p.add(16);
                op = op.add(16);
            }
            for i in n16..n {
                out[i] = (x[i] * inv).round().clamp(-127.0, 127.0) as i8;
            }
        }
    }

    #[inline(always)]
    pub fn sum_sq_f32(x: &[f32]) -> f32 {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let mut p = x.as_ptr();
            let end = p.add(n16);
            let (mut s0, mut s1, mut s2, mut s3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while p < end {
                let a0 = v128_load(p as *const v128);
                let a1 = v128_load(p.add(4) as *const v128);
                let a2 = v128_load(p.add(8) as *const v128);
                let a3 = v128_load(p.add(12) as *const v128);
                s0 = fmadd(a0, a0, s0);
                s1 = fmadd(a1, a1, s1);
                s2 = fmadd(a2, a2, s2);
                s3 = fmadd(a3, a3, s3);
                p = p.add(16);
            }
            let mut ss = hsum(f32x4_add(f32x4_add(s0, s1), f32x4_add(s2, s3)));
            for &v in &x[n16..] { ss += v * v; }
            ss
        }
    }

    #[inline(always)]
    pub fn add_and_sum_sq_f32(x: &mut [f32], r: &[f32]) -> f32 {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let mut xp = x.as_mut_ptr();
            let mut rp = r.as_ptr();
            let end = xp.add(n16);
            let (mut s0, mut s1, mut s2, mut s3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while xp < end {
                let v0 = f32x4_add(v128_load(xp as *const v128), v128_load(rp as *const v128));
                let vec1 = f32x4_add(v128_load(xp.add(4) as *const v128), v128_load(rp.add(4) as *const v128));
                let v2 = f32x4_add(v128_load(xp.add(8) as *const v128), v128_load(rp.add(8) as *const v128));
                let v3 = f32x4_add(v128_load(xp.add(12) as *const v128), v128_load(rp.add(12) as *const v128));
                v128_store(xp as *mut v128, v0);
                v128_store(xp.add(4) as *mut v128, vec1);
                v128_store(xp.add(8) as *mut v128, v2);
                v128_store(xp.add(12) as *mut v128, v3);
                s0 = fmadd(v0, v0, s0);
                s1 = fmadd(vec1, vec1, s1);
                s2 = fmadd(v2, v2, s2);
                s3 = fmadd(v3, v3, s3);
                xp = xp.add(16);
                rp = rp.add(16);
            }
            let mut ss = hsum(f32x4_add(f32x4_add(s0, s1), f32x4_add(s2, s3)));
            for i in n16..n {
                let v = x[i] + r[i];
                x[i] = v;
                ss += v * v;
            }
            ss
        }
    }

    #[inline(always)]
    pub fn scale_mul_absmax(x: &[f32], w: &[f32], inv_rms: f32, dst: &mut [f32]) -> f32 {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let vs = f32x4_splat(inv_rms);
            let mut xp = x.as_ptr();
            let mut wp = w.as_ptr();
            let mut dp = dst.as_mut_ptr();
            let end = xp.add(n16);
            let (mut m0, mut m1, mut m2, mut m3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while xp < end {
                let y0 = f32x4_mul(f32x4_mul(v128_load(xp as *const v128), vs), v128_load(wp as *const v128));
                let y1 = f32x4_mul(f32x4_mul(v128_load(xp.add(4) as *const v128), vs), v128_load(wp.add(4) as *const v128));
                let y2 = f32x4_mul(f32x4_mul(v128_load(xp.add(8) as *const v128), vs), v128_load(wp.add(8) as *const v128));
                let y3 = f32x4_mul(f32x4_mul(v128_load(xp.add(12) as *const v128), vs), v128_load(wp.add(12) as *const v128));
                v128_store(dp as *mut v128, y0);
                v128_store(dp.add(4) as *mut v128, y1);
                v128_store(dp.add(8) as *mut v128, y2);
                v128_store(dp.add(12) as *mut v128, y3);
                m0 = f32x4_pmax(m0, f32x4_abs(y0));
                m1 = f32x4_pmax(m1, f32x4_abs(y1));
                m2 = f32x4_pmax(m2, f32x4_abs(y2));
                m3 = f32x4_pmax(m3, f32x4_abs(y3));
                xp = xp.add(16);
                wp = wp.add(16);
                dp = dp.add(16);
            }
            let mut mx = hmax(f32x4_pmax(f32x4_pmax(m0, m1), f32x4_pmax(m2, m3)));
            for i in n16..n {
                let y = x[i] * inv_rms * w[i];
                dst[i] = y;
                let ay = y.abs();
                if ay > mx { mx = ay; }
            }
            mx
        }
    }

    #[inline(always)]
    pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
        unsafe {
            let n = a.len();
            let n16 = n / 16 * 16;
            let mut ap = a.as_ptr();
            let mut bp = b.as_ptr();
            let end = ap.add(n16);
            let (mut s0, mut s1, mut s2, mut s3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while ap < end {
                s0 = fmadd(v128_load(ap as *const v128), v128_load(bp as *const v128), s0);
                s1 = fmadd(v128_load(ap.add(4) as *const v128), v128_load(bp.add(4) as *const v128), s1);
                s2 = fmadd(v128_load(ap.add(8) as *const v128), v128_load(bp.add(8) as *const v128), s2);
                s3 = fmadd(v128_load(ap.add(12) as *const v128), v128_load(bp.add(12) as *const v128), s3);
                ap = ap.add(16);
                bp = bp.add(16);
            }
            let mut sum = hsum(f32x4_add(f32x4_add(s0, s1), f32x4_add(s2, s3)));
            for i in n16..n { sum += a[i] * b[i]; }
            sum
        }
    }

    #[inline(always)]
    pub fn axpy_f32(dst: &mut [f32], src: &[f32], w: f32) {
        unsafe {
            let n = dst.len();
            let n16 = n / 16 * 16;
            let vw = f32x4_splat(w);
            let mut dp = dst.as_mut_ptr();
            let mut sp = src.as_ptr();
            let end = dp.add(n16);
            while dp < end {
                v128_store(dp as *mut v128, fmadd(v128_load(sp as *const v128), vw, v128_load(dp as *const v128)));
                v128_store(dp.add(4) as *mut v128, fmadd(v128_load(sp.add(4) as *const v128), vw, v128_load(dp.add(4) as *const v128)));
                v128_store(dp.add(8) as *mut v128, fmadd(v128_load(sp.add(8) as *const v128), vw, v128_load(dp.add(8) as *const v128)));
                v128_store(dp.add(12) as *mut v128, fmadd(v128_load(sp.add(12) as *const v128), vw, v128_load(dp.add(12) as *const v128)));
                dp = dp.add(16);
                sp = sp.add(16);
            }
            for i in n16..n { dst[i] += w * src[i]; }
        }
    }

    #[inline(always)]
    pub fn add_inplace(dst: &mut [f32], src: &[f32]) {
        unsafe {
            let n = dst.len();
            let n16 = n / 16 * 16;
            let mut dp = dst.as_mut_ptr();
            let mut sp = src.as_ptr();
            let end = dp.add(n16);
            while dp < end {
                v128_store(dp as *mut v128, f32x4_add(v128_load(dp as *const v128), v128_load(sp as *const v128)));
                v128_store(dp.add(4) as *mut v128, f32x4_add(v128_load(dp.add(4) as *const v128), v128_load(sp.add(4) as *const v128)));
                v128_store(dp.add(8) as *mut v128, f32x4_add(v128_load(dp.add(8) as *const v128), v128_load(sp.add(8) as *const v128)));
                v128_store(dp.add(12) as *mut v128, f32x4_add(v128_load(dp.add(12) as *const v128), v128_load(sp.add(12) as *const v128)));
                dp = dp.add(16);
                sp = sp.add(16);
            }
            for i in n16..n { dst[i] += src[i]; }
        }
    }

    #[inline(always)]
    pub fn rms_norm(x: &[f32], weight: &[f32], inv: f32, out: &mut [f32]) {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let vinv = f32x4_splat(inv);
            let mut xp = x.as_ptr();
            let mut wp = weight.as_ptr();
            let mut op = out.as_mut_ptr();
            let end = xp.add(n16);
            while xp < end {
                v128_store(op as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp as *const v128), vinv), v128_load(wp as *const v128)));
                v128_store(op.add(4) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(4) as *const v128), vinv), v128_load(wp.add(4) as *const v128)));
                v128_store(op.add(8) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(8) as *const v128), vinv), v128_load(wp.add(8) as *const v128)));
                v128_store(op.add(12) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(12) as *const v128), vinv), v128_load(wp.add(12) as *const v128)));
                xp = xp.add(16);
                wp = wp.add(16);
                op = op.add(16);
            }
            for i in n16..n { out[i] = x[i] * inv * weight[i]; }
        }
    }

    #[inline(always)]
    pub fn rms_norm_inplace(x: &mut [f32], weight: &[f32], inv: f32) {
        unsafe {
            let n = x.len();
            let n16 = n / 16 * 16;
            let vinv = f32x4_splat(inv);
            let mut xp = x.as_mut_ptr();
            let mut wp = weight.as_ptr();
            let end = xp.add(n16);
            while xp < end {
                v128_store(xp as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp as *const v128), vinv), v128_load(wp as *const v128)));
                v128_store(xp.add(4) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(4) as *const v128), vinv), v128_load(wp.add(4) as *const v128)));
                v128_store(xp.add(8) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(8) as *const v128), vinv), v128_load(wp.add(8) as *const v128)));
                v128_store(xp.add(12) as *mut v128, f32x4_mul(f32x4_mul(v128_load(xp.add(12) as *const v128), vinv), v128_load(wp.add(12) as *const v128)));
                xp = xp.add(16);
                wp = wp.add(16);
            }
            for i in n16..n { x[i] = x[i] * inv * weight[i]; }
        }
    }

    #[inline(always)]
    pub fn dot_f32_f16(a: &[f32], b: &[u16]) -> f32 {
        unsafe {
            let n = a.len();
            let n8 = n / 8 * 8;
            let mut ap = a.as_ptr();
            let mut bp = b.as_ptr();
            let end = ap.add(n8);
            let (mut s0, mut s1) = (f32x4_splat(0.0), f32x4_splat(0.0));
            while ap < end {
                s0 = fmadd(v128_load(ap as *const v128), f16x4_to_f32x4(bp), s0);
                s1 = fmadd(v128_load(ap.add(4) as *const v128), f16x4_to_f32x4(bp.add(4)), s1);
                ap = ap.add(8);
                bp = bp.add(8);
            }
            let mut sum = hsum(f32x4_add(s0, s1));
            for i in n8..n { sum += a[i] * super::f16_to_f32(b[i]); }
            sum
        }
    }

    #[inline(always)]
    pub fn dot4_f32_f16(a: &[f32], r0: &[u16], r1: &[u16], r2: &[u16], r3: &[u16]) -> (f32, f32, f32, f32) {
        unsafe {
            let n = a.len();
            let n4 = n / 4 * 4;
            let mut ap = a.as_ptr();
            let (mut p0, mut p1, mut p2, mut p3) = (r0.as_ptr(), r1.as_ptr(), r2.as_ptr(), r3.as_ptr());
            let end = ap.add(n4);
            let (mut s0, mut s1, mut s2, mut s3) = (f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0), f32x4_splat(0.0));
            while ap < end {
                let av = v128_load(ap as *const v128);
                s0 = fmadd(av, f16x4_to_f32x4(p0), s0);
                s1 = fmadd(av, f16x4_to_f32x4(p1), s1);
                s2 = fmadd(av, f16x4_to_f32x4(p2), s2);
                s3 = fmadd(av, f16x4_to_f32x4(p3), s3);
                ap = ap.add(4);
                p0 = p0.add(4);
                p1 = p1.add(4);
                p2 = p2.add(4);
                p3 = p3.add(4);
            }
            let (mut d0, mut d1, mut d2, mut d3) = (hsum(s0), hsum(s1), hsum(s2), hsum(s3));
            for i in n4..n {
                let x = a[i];
                d0 += x * super::f16_to_f32(r0[i]);
                d1 += x * super::f16_to_f32(r1[i]);
                d2 += x * super::f16_to_f32(r2[i]);
                d3 += x * super::f16_to_f32(r3[i]);
            }
            (d0, d1, d2, d3)
        }
    }

    #[inline(always)]
    pub fn attn_weighted_sum_f16(scores: &[f32], v_f16: &[u16], len: usize, hd: usize, out: &mut [f32]) {
        unsafe {
            out.fill(0.0);
            let hd8 = hd / 8 * 8;
            let op0 = out.as_mut_ptr();
            for u in 0..len {
                let w = *scores.get_unchecked(u);
                if w < 2.9802322e-8 {
                    continue;
                }
                let vw = f32x4_splat(w);
                let mut vp = v_f16.as_ptr().add(u * hd);
                let mut op = op0;
                let end = op0.add(hd8);
                while op < end {
                    v128_store(op as *mut v128, fmadd(f16x4_to_f32x4(vp), vw, v128_load(op as *const v128)));
                    v128_store(op.add(4) as *mut v128, fmadd(f16x4_to_f32x4(vp.add(4)), vw, v128_load(op.add(4) as *const v128)));
                    op = op.add(8);
                    vp = vp.add(8);
                }
                for i in hd8..hd {
                    *out.get_unchecked_mut(i) += w * super::f16_to_f32(*v_f16.get_unchecked(u * hd + i));
                }
            }
        }
    }

    pub fn silu_inplace(x: &mut [f32]) {
        unsafe {
            let n = x.len();
            let n4 = n / 4 * 4;
            let v_one = f32x4_splat(1.0);
            let mut p = x.as_mut_ptr();
            let end = p.add(n4);
            while p < end {
                let v = v128_load(p as *const v128);
                let e = exp4(f32x4_neg(v));
                v128_store(p as *mut v128, f32x4_div(v, f32x4_add(v_one, e)));
                p = p.add(4);
            }
            for v in &mut x[n4..] {
                *v = *v / (1.0 + super::fast_exp(-*v));
            }
        }
    }

    pub fn silu_mul_absmax_inplace(gate: &mut [f32], up: &[f32]) -> f32 {
        unsafe {
            let n = gate.len();
            let n4 = n / 4 * 4;
            let v_one = f32x4_splat(1.0);
            let mut gp = gate.as_mut_ptr();
            let mut up_p = up.as_ptr();
            let end = gp.add(n4);
            let mut mx_v = f32x4_splat(0.0);
            while gp < end {
                let v = v128_load(gp as *const v128);
                let u = v128_load(up_p as *const v128);
                let y = f32x4_mul(f32x4_div(v, f32x4_add(v_one, exp4(f32x4_neg(v)))), u);
                v128_store(gp as *mut v128, y);
                mx_v = f32x4_pmax(mx_v, f32x4_abs(y));
                gp = gp.add(4);
                up_p = up_p.add(4);
            }
            let mut mx = hmax(mx_v);
            for i in n4..n {
                let v = gate[i];
                let y = (v / (1.0 + super::fast_exp(-v))) * up[i];
                gate[i] = y;
                let ay = y.abs();
                if ay > mx { mx = ay; }
            }
            mx
        }
    }

    pub fn softmax_inplace(x: &mut [f32]) {
        unsafe {
            let n = x.len();
            let n4 = n / 4 * 4;
            let ptr = x.as_mut_ptr();
            let end = ptr.add(n4);
            let mut mx_v = f32x4_splat(f32::NEG_INFINITY);
            let mut p = ptr;
            while p < end {
                mx_v = f32x4_pmax(mx_v, v128_load(p as *const v128));
                p = p.add(4);
            }
            let mut mx = hmax(mx_v);
            for &v in &x[n4..] {
                if v > mx { mx = v; }
            }
            let v_mx = f32x4_splat(mx);
            let mut sum_v = f32x4_splat(0.0);
            p = ptr;
            while p < end {
                let e = exp4(f32x4_sub(v128_load(p as *const v128), v_mx));
                v128_store(p as *mut v128, e);
                sum_v = f32x4_add(sum_v, e);
                p = p.add(4);
            }
            let mut sum = hsum(sum_v);
            for v in &mut x[n4..] {
                let e = super::fast_exp(*v - mx);
                *v = e;
                sum += e;
            }
            let inv = 1.0 / sum;
            let v_inv = f32x4_splat(inv);
            p = ptr;
            while p < end {
                v128_store(p as *mut v128, f32x4_mul(v128_load(p as *const v128), v_inv));
                p = p.add(4);
            }
            for v in &mut x[n4..] { *v *= inv; }
        }
    }
}

// ============================================================================
// SIMD Vector, FP16 Attention & Activation Primitives
// ============================================================================

pub struct OutPtr(pub *mut f32);
unsafe impl Send for OutPtr {}
unsafe impl Sync for OutPtr {}
impl OutPtr {
    #[inline(always)]
    pub fn ptr(&self) -> *mut f32 {
        self.0
    }
}

/// Dot product of `a: &[f32]` and `b: &[u16]` (FP16).
#[inline(always)]
pub fn dot_f32_f16(a: &[f32], b: &[u16]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = a.len();
        let n16 = n / 16 * 16;
        let mut ap = a.as_ptr();
        let mut bp = b.as_ptr();
        let end = ap.add(n16);
        let mut s0 = vdupq_n_f32(0.0);
        let (mut s1, mut s2, mut s3) = (s0, s0, s0);
        while ap < end {
            let h0 = vld1q_u16(bp);
            let h1 = vld1q_u16(bp.add(8));
            let (b0, b1, b2, b3): (float32x4_t, float32x4_t, float32x4_t, float32x4_t);
            core::arch::asm!(
                "fcvtl {b0:v}.4s, {h0:v}.4h",
                "fcvtl2 {b1:v}.4s, {h0:v}.8h",
                "fcvtl {b2:v}.4s, {h1:v}.4h",
                "fcvtl2 {b3:v}.4s, {h1:v}.8h",
                h0 = in(vreg) h0, h1 = in(vreg) h1,
                b0 = out(vreg) b0, b1 = out(vreg) b1,
                b2 = out(vreg) b2, b3 = lateout(vreg) b3,
                options(pure, nomem, nostack)
            );
            s0 = vfmaq_f32(s0, vld1q_f32(ap), b0);
            s1 = vfmaq_f32(s1, vld1q_f32(ap.add(4)), b1);
            s2 = vfmaq_f32(s2, vld1q_f32(ap.add(8)), b2);
            s3 = vfmaq_f32(s3, vld1q_f32(ap.add(12)), b3);
            ap = ap.add(16);
            bp = bp.add(16);
        }
        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3)));
        for i in n16..n {
            sum += a[i] * f16_to_f32(b[i]);
        }
        return sum;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::dot_f32_f16(a, b);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut s = 0.0f32;
        for (&x, &h) in a.iter().zip(b) {
            s += x * f16_to_f32(h);
        }
        s
    }
}

/// 4 simultaneous dot products of ONE `a: &[f32]` against 4 FP16 rows (keeps `a` in registers!).
#[inline(always)]
pub fn dot4_f32_f16(a: &[f32], r0: &[u16], r1: &[u16], r2: &[u16], r3: &[u16]) -> (f32, f32, f32, f32) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = a.len();
        let n8 = n / 8 * 8;
        let mut ap = a.as_ptr();
        let mut p0 = r0.as_ptr();
        let mut p1 = r1.as_ptr();
        let mut p2 = r2.as_ptr();
        let mut p3 = r3.as_ptr();
        let end = ap.add(n8);
        let mut s0 = vdupq_n_f32(0.0);
        let (mut s1, mut s2, mut s3) = (s0, s0, s0);
        while ap < end {
            let a_lo = vld1q_f32(ap);
            let a_hi = vld1q_f32(ap.add(4));
            macro_rules! acc_row {
                ($s:expr, $p:expr) => {{
                    let h = vld1q_u16($p);
                    let (lo, hi): (float32x4_t, float32x4_t);
                    core::arch::asm!(
                        "fcvtl {lo:v}.4s, {h:v}.4h",
                        "fcvtl2 {hi:v}.4s, {h:v}.8h",
                        h = in(vreg) h, lo = out(vreg) lo, hi = lateout(vreg) hi,
                        options(pure, nomem, nostack)
                    );
                    $s = vfmaq_f32($s, a_lo, lo);
                    $s = vfmaq_f32($s, a_hi, hi);
                }};
            }
            acc_row!(s0, p0);
            acc_row!(s1, p1);
            acc_row!(s2, p2);
            acc_row!(s3, p3);
            ap = ap.add(8);
            p0 = p0.add(8);
            p1 = p1.add(8);
            p2 = p2.add(8);
            p3 = p3.add(8);
        }
        let mut d0 = vaddvq_f32(s0);
        let mut d1 = vaddvq_f32(s1);
        let mut d2 = vaddvq_f32(s2);
        let mut d3 = vaddvq_f32(s3);
        for i in n8..n {
            let x = a[i];
            d0 += x * f16_to_f32(r0[i]);
            d1 += x * f16_to_f32(r1[i]);
            d2 += x * f16_to_f32(r2[i]);
            d3 += x * f16_to_f32(r3[i]);
        }
        return (d0, d1, d2, d3);
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::dot4_f32_f16(a, r0, r1, r2, r3);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        (dot_f32_f16(a, r0), dot_f32_f16(a, r1), dot_f32_f16(a, r2), dot_f32_f16(a, r3))
    }
}

/// Fast FP16 attention scores: `scores[u] = dot(q, k_f16[u*hd..(u+1)*hd]) * scale` for `u in 0..len`.
/// Uses ARMv8.2-FHM `fmlal`/`fmlal2` when available (keeping `q` in 8 `uint16x8_t` regs across the entire sequence!).
#[inline(always)]
pub fn attn_scores_f16(q: &[f32], k_f16: &[u16], len: usize, hd: usize, scale: f32, scores: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    if hd == 64 && has_fhm() {
        unsafe {
            neon::attn_scores_f16_fhm_64(q.as_ptr(), k_f16.as_ptr(), len, scale, scores.as_mut_ptr());
        }
        return;
    }
    let mut u = 0;
    while u + 4 <= len {
        let (d0, d1, d2, d3) = dot4_f32_f16(
            q,
            &k_f16[u * hd..(u + 1) * hd],
            &k_f16[(u + 1) * hd..(u + 2) * hd],
            &k_f16[(u + 2) * hd..(u + 3) * hd],
            &k_f16[(u + 3) * hd..(u + 4) * hd],
        );
        scores[u] = d0 * scale;
        scores[u + 1] = d1 * scale;
        scores[u + 2] = d2 * scale;
        scores[u + 3] = d3 * scale;
        u += 4;
    }
    while u < len {
        scores[u] = dot_f32_f16(q, &k_f16[u * hd..(u + 1) * hd]) * scale;
        u += 1;
    }
}

/// Fast FP16 attention value accumulation: `out = sum_{u=0..len} scores[u] * v_f16[u*hd..(u+1)*hd]`.
/// Uses ARMv8.2-FHM `fmlal`/`fmlal2` when available (ZERO `fcvtl`, 16 FP32 regs in registers!).
#[inline(always)]
pub fn attn_weighted_sum_f16(scores: &[f32], v_f16: &[u16], len: usize, hd: usize, out: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    if hd == 64 {
        if has_fhm() {
            unsafe {
                neon::attn_weighted_sum_f16_fhm_64(scores.as_ptr(), v_f16.as_ptr(), len, out.as_mut_ptr());
            }
            return;
        }
        unsafe {
            use core::arch::aarch64::*;
            let mut acc = [vdupq_n_f32(0.0); 16];
            let mut vp = v_f16.as_ptr();
            for u in 0..len {
                let w = vdupq_n_f32(*scores.get_unchecked(u));
                for g in 0..8 {
                    let h = vld1q_u16(vp.add(g * 8));
                    let (lo, hi): (float32x4_t, float32x4_t);
                    core::arch::asm!(
                        "fcvtl {lo:v}.4s, {h:v}.4h",
                        "fcvtl2 {hi:v}.4s, {h:v}.8h",
                        h = in(vreg) h, lo = out(vreg) lo, hi = lateout(vreg) hi,
                        options(pure, nomem, nostack)
                    );
                    acc[g * 2] = vfmaq_f32(acc[g * 2], lo, w);
                    acc[g * 2 + 1] = vfmaq_f32(acc[g * 2 + 1], hi, w);
                }
                vp = vp.add(64);
            }
            let op = out.as_mut_ptr();
            for i in 0..16 {
                vst1q_f32(op.add(i * 4), acc[i]);
            }
            return;
        }
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::attn_weighted_sum_f16(scores, v_f16, len, hd, out);
        return;
    }
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    {
        out.fill(0.0);
        for u in 0..len {
            let w = scores[u];
            let vr = &v_f16[u * hd..(u + 1) * hd];
            for i in 0..hd {
                out[i] += w * f16_to_f32(vr[i]);
            }
        }
    }
}

/// 2-query GQA FP16 attention against ONE shared `(k_f16, v_f16)` KV head!
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn attn_gqa2_f16(
    q0: &[f32], q1: &[f32],
    k_f16: &[u16], v_f16: &[u16], len: usize, hd: usize, scale: f32,
    o0: &mut [f32], o1: &mut [f32],
) {
    #[cfg(target_arch = "aarch64")]
    if hd == 64 && has_fhm() {
        let mut stack_s = [0.0f32; 1024];
        let mut heap_s: Vec<f32> = Vec::new();
        let (s0, s1): (&mut [f32], &mut [f32]) = if len <= 512 {
            let all = &mut stack_s[..len * 2];
            all.split_at_mut(len)
        } else {
            heap_s.resize(len * 2, 0.0);
            heap_s.split_at_mut(len)
        };
        let (mx0, mx1) = unsafe {
            neon::attn_gqa2_scores_f16_fhm_64(
                q0.as_ptr(), q1.as_ptr(), k_f16.as_ptr(), len, scale,
                s0.as_mut_ptr(), s1.as_mut_ptr(),
            )
        };
        softmax_inplace_fhm_with_max(s0, mx0);
        softmax_inplace_fhm_with_max(s1, mx1);
        unsafe {
            neon::attn_gqa2_vsum_f16_fhm_64(
                s0.as_ptr(), s1.as_ptr(), v_f16.as_ptr(), len,
                o0.as_mut_ptr(), o1.as_mut_ptr(),
            );
        }
        return;
    }
    let mut stack_s = [0.0f32; 512];
    let mut heap_s: Vec<f32> = Vec::new();
    let scores: &mut [f32] = if len <= 512 {
        &mut stack_s[..len]
    } else {
        heap_s.resize(len, 0.0);
        &mut heap_s
    };
    for (q, o) in [(q0, o0), (q1, o1)] {
        attn_scores_f16(q, k_f16, len, hd, scale, scores);
        softmax_inplace(scores);
        attn_weighted_sum_f16(scores, v_f16, len, hd, o);
    }
}

/// 4-query batched FP16 attention against ONE shared `(k_f16, v_f16)` head!
/// Streams `k_f16` ONCE across all 4 queries (4x4 `fmlal` tiling) and L1-tiles `v_f16` (8 KiB tiles)!
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn attn_cross_f16_batch4(
    q0: &[f32], q1: &[f32], q2: &[f32], q3: &[f32],
    k_f16: &[u16], v_f16: &[u16], len: usize, hd: usize, scale: f32,
    o0: &mut [f32], o1: &mut [f32], o2: &mut [f32], o3: &mut [f32],
) {
    #[cfg(target_arch = "aarch64")]
    if hd == 64 && has_fhm() {
        let mut stack_s = [0.0f32; 2048];
        let mut heap_s: Vec<f32> = Vec::new();
        let (s0, s1, s2, s3): (&mut [f32], &mut [f32], &mut [f32], &mut [f32]) = if len <= 512 {
            let all = &mut stack_s[..len * 4];
            let (ab, cd) = all.split_at_mut(len * 2);
            let (a, b) = ab.split_at_mut(len);
            let (c, d) = cd.split_at_mut(len);
            (a, b, c, d)
        } else {
            heap_s.resize(len * 4, 0.0);
            let (ab, cd) = heap_s.split_at_mut(len * 2);
            let (a, b) = ab.split_at_mut(len);
            let (c, d) = cd.split_at_mut(len);
            (a, b, c, d)
        };
        let mx = unsafe {
            neon::attn_cross_scores_f16_fhm_b4_64(
                q0.as_ptr(), q1.as_ptr(), q2.as_ptr(), q3.as_ptr(),
                k_f16.as_ptr(), len, scale,
                s0.as_mut_ptr(), s1.as_mut_ptr(), s2.as_mut_ptr(), s3.as_mut_ptr(),
            )
        };
        softmax_inplace_fhm_with_max(s0, mx[0]);
        softmax_inplace_fhm_with_max(s1, mx[1]);
        softmax_inplace_fhm_with_max(s2, mx[2]);
        softmax_inplace_fhm_with_max(s3, mx[3]);
        unsafe {
            neon::attn_cross_vsum_f16_fhm_b4_64(
                s0.as_ptr(), s1.as_ptr(), s2.as_ptr(), s3.as_ptr(),
                v_f16.as_ptr(), len,
                o0.as_mut_ptr(), o1.as_mut_ptr(), o2.as_mut_ptr(), o3.as_mut_ptr(),
            );
        }
        return;
    }
    let mut stack_s = [0.0f32; 512];
    let mut heap_s: Vec<f32> = Vec::new();
    let scores: &mut [f32] = if len <= 512 {
        &mut stack_s[..len]
    } else {
        heap_s.resize(len, 0.0);
        &mut heap_s
    };
    for (q, o) in [(q0, o0), (q1, o1), (q2, o2), (q3, o3)] {
        attn_scores_f16(q, k_f16, len, hd, scale, scores);
        softmax_inplace(scores);
        attn_weighted_sum_f16(scores, v_f16, len, hd, o);
    }
}

/// Fast F32 attention scores: `scores[u] = dot(q, k_f32[u*hd..(u+1)*hd]) * scale` for `u in 0..len`.
#[inline(always)]
pub fn attn_scores_f32(q: &[f32], k_f32: &[f32], len: usize, hd: usize, scale: f32, scores: &mut [f32]) {
    for u in 0..len {
        scores[u] = dot_f32(q, &k_f32[u * hd..(u + 1) * hd]) * scale;
    }
}

/// Fast F32 attention value accumulation: `out = sum_{u=0..len} scores[u] * v_f32[u*hd..(u+1)*hd]`.
#[inline(always)]
pub fn attn_weighted_sum_f32(scores: &[f32], v_f32: &[f32], len: usize, hd: usize, out: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    if hd == 64 {
        unsafe {
            use core::arch::aarch64::*;
            let mut acc = [vdupq_n_f32(0.0); 16];
            let mut vp = v_f32.as_ptr();
            for u in 0..len {
                let w = vdupq_n_f32(*scores.get_unchecked(u));
                for i in 0..16 {
                    acc[i] = vfmaq_f32(acc[i], vld1q_f32(vp.add(i * 4)), w);
                }
                vp = vp.add(64);
            }
            let op = out.as_mut_ptr();
            for i in 0..16 {
                vst1q_f32(op.add(i * 4), acc[i]);
            }
            return;
        }
    }
    out.fill(0.0);
    for u in 0..len {
        axpy_f32(out, &v_f32[u * hd..(u + 1) * hd], scores[u]);
    }
}

/// Zero-allocation chunked NEON block-max-culled `(chunk_max, chunk_sum_exp_f64, top_len)` into an inline array!
fn lse_and_topk_chunk_inline(
    slice: &[f32],
    id_offset: usize,
    skip_first: bool,
    k: usize,
    top: &mut [(f32, u32)],
) -> (f32, f64, usize) {
    let start = usize::from(skip_first);
    if slice.len() <= start || k == 0 {
        return (f32::NEG_INFINITY, 0.0, 0);
    }
    let s = &slice[start..];
    let base_id = id_offset + start;
    let mut top_len = 0usize;
    let mut min_top = f32::NEG_INFINITY;
    let insert_top = |top: &mut [(f32, u32)], top_len: &mut usize, min_top: &mut f32, val: f32, idx: u32| {
        if *top_len < k || val > *min_top {
            let mut pos = *top_len;
            if pos < k {
                *top_len = pos + 1;
            } else {
                pos = k - 1;
            }
            while pos > 0 && val > top[pos - 1].0 {
                top[pos] = top[pos - 1];
                pos -= 1;
            }
            top[pos] = (val, idx);
            if *top_len == k {
                *min_top = top[k - 1].0;
            }
        }
    };

    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = s.len();
        let n16 = n / 16 * 16;
        let n_blk = n16 / 16;
        let mut blk_mxs = [f32::NEG_INFINITY; 96]; // Covers 1,536-col chunk on stack!
        let mut p = s.as_ptr();
        let mut mx = f32::NEG_INFINITY;
        let mut idx = 0usize;
        let mut bi = 0usize;
        while idx < n16 {
            let v0 = vld1q_f32(p.add(idx));
            let vec1 = vld1q_f32(p.add(idx + 4));
            let v2 = vld1q_f32(p.add(idx + 8));
            let v3 = vld1q_f32(p.add(idx + 12));
            let blk_mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(v0, vec1), vmaxq_f32(v2, v3)));
            if bi < blk_mxs.len() {
                blk_mxs[bi] = blk_mx;
            }
            if blk_mx > mx {
                mx = blk_mx;
            }
            if top_len < k || blk_mx > min_top {
                for j in 0..16 {
                    insert_top(top, &mut top_len, &mut min_top, *p.add(idx + j), (base_id + idx + j) as u32);
                }
            }
            idx += 16;
            bi += 1;
        }
        for i in n16..n {
            let val = s[i];
            if val > mx {
                mx = val;
            }
            insert_top(top, &mut top_len, &mut min_top, val, (base_id + i) as u32);
        }
        let thresh = mx - 18.0; // exp(-18) = 1.5e-8 < FP32 epsilon!
        let v_mx = vdupq_n_f32(mx);
        let v_log2e = vdupq_n_f32(core::f32::consts::LOG2_E);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let c0 = vdupq_n_f32(0.001_333_355);
        let c1 = vdupq_n_f32(0.009_618_129);
        let c2 = vdupq_n_f32(0.055_504_11);
        let c3 = vdupq_n_f32(0.240_226_5);
        let c4 = vdupq_n_f32(0.693_147_2);
        let c5 = vdupq_n_f32(1.0);
        let mut s0 = vdupq_n_f32(0.0);
        let (mut s1, mut s2, mut s3) = (s0, s0, s0);
        for b in 0..n_blk {
            if b < blk_mxs.len() && blk_mxs[b] < thresh {
                p = p.add(16);
                continue;
            }
            macro_rules! exp4 {
                ($v:expr) => {{
                    let t = vmaxq_f32(vmulq_f32(vsubq_f32($v, v_mx), v_log2e), v_n126);
                    let i = vrndmq_f32(t);
                    let fr = vsubq_f32(t, i);
                    let mut poly = vfmaq_f32(c1, c0, fr);
                    poly = vfmaq_f32(c2, poly, fr);
                    poly = vfmaq_f32(c3, poly, fr);
                    poly = vfmaq_f32(c4, poly, fr);
                    poly = vfmaq_f32(c5, poly, fr);
                    vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i), v_127))), poly)
                }};
            }
            s0 = vaddq_f32(s0, exp4!(vld1q_f32(p)));
            s1 = vaddq_f32(s1, exp4!(vld1q_f32(p.add(4))));
            s2 = vaddq_f32(s2, exp4!(vld1q_f32(p.add(8))));
            s3 = vaddq_f32(s3, exp4!(vld1q_f32(p.add(12))));
            p = p.add(16);
        }
        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3))) as f64;
        for &v in &s[n16..] {
            sum += fast_exp(v - mx) as f64;
        }
        return (mx, sum, top_len);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut mx = f32::NEG_INFINITY;
        for (i, &val) in s.iter().enumerate() {
            if val > mx {
                mx = val;
            }
            insert_top(top, &mut top_len, &mut min_top, val, (base_id + i) as u32);
        }
        let mut sum = 0.0f64;
        for &v in s {
            let d = v - mx;
            if d > -30.0 {
                sum += fast_exp(d) as f64;
            }
        }
        (mx, sum, top_len)
    }
}

/// Fused vectorized `log_sum_exp` + `top-k` over `logits[1..]` (skips `PAD_ID = 0`).
/// Uses 16-wide NEON block-max culling so 99.8% of vocabulary entries are skipped in ~1.5 us!
pub fn lse_and_topk_skip_pad(logits: &[f32], k: usize) -> (f32, Vec<(f32, u32)>) {
    if logits.len() <= 1 || k == 0 {
        return (f32::NEG_INFINITY, Vec::new());
    }
    let slice = &logits[1..];
    let mut top: Vec<(f32, u32)> = Vec::with_capacity(k + 1);
    let mut min_top = f32::NEG_INFINITY;
    let insert_top = |top: &mut Vec<(f32, u32)>, min_top: &mut f32, val: f32, idx: u32| {
        if top.len() < k || val > *min_top {
            top.push((val, idx));
            top.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
            if top.len() > k {
                top.pop();
            }
            if top.len() == k {
                *min_top = top[k - 1].0;
            }
        }
    };

    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = slice.len();
        let n16 = n / 16 * 16;
        let mut p = slice.as_ptr();
        let mut mx = f32::NEG_INFINITY;
        let mut idx = 0usize;
        while idx < n16 {
            let v0 = vld1q_f32(p.add(idx));
            let vec1 = vld1q_f32(p.add(idx + 4));
            let v2 = vld1q_f32(p.add(idx + 8));
            let v3 = vld1q_f32(p.add(idx + 12));
            let blk_mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(v0, vec1), vmaxq_f32(v2, v3)));
            if blk_mx > mx {
                mx = blk_mx;
            }
            if top.len() < k || blk_mx > min_top {
                for j in 0..16 {
                    let val = *p.add(idx + j);
                    insert_top(&mut top, &mut min_top, val, (idx + j + 1) as u32);
                }
            }
            idx += 16;
        }
        for i in n16..n {
            let val = slice[i];
            if val > mx {
                mx = val;
            }
            insert_top(&mut top, &mut min_top, val, (i + 1) as u32);
        }
        let v_mx = vdupq_n_f32(mx);
        let v_log2e = vdupq_n_f32(core::f32::consts::LOG2_E);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let c0 = vdupq_n_f32(0.001_333_355);
        let c1 = vdupq_n_f32(0.009_618_129);
        let c2 = vdupq_n_f32(0.055_504_11);
        let c3 = vdupq_n_f32(0.240_226_5);
        let c4 = vdupq_n_f32(0.693_147_2);
        let c5 = vdupq_n_f32(1.0);
        let mut s0 = vdupq_n_f32(0.0);
        let (mut s1, mut s2, mut s3) = (s0, s0, s0);
        let end = p.add(n16);
        while p < end {
            macro_rules! exp4 {
                ($v:expr) => {{
                    let t = vmaxq_f32(vmulq_f32(vsubq_f32($v, v_mx), v_log2e), v_n126);
                    let i = vrndmq_f32(t);
                    let fr = vsubq_f32(t, i);
                    let mut poly = vfmaq_f32(c1, c0, fr);
                    poly = vfmaq_f32(c2, poly, fr);
                    poly = vfmaq_f32(c3, poly, fr);
                    poly = vfmaq_f32(c4, poly, fr);
                    poly = vfmaq_f32(c5, poly, fr);
                    vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i), v_127))), poly)
                }};
            }
            s0 = vaddq_f32(s0, exp4!(vld1q_f32(p)));
            s1 = vaddq_f32(s1, exp4!(vld1q_f32(p.add(4))));
            s2 = vaddq_f32(s2, exp4!(vld1q_f32(p.add(8))));
            s3 = vaddq_f32(s3, exp4!(vld1q_f32(p.add(12))));
            p = p.add(16);
        }
        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3))) as f64;
        for &v in &slice[n16..] {
            sum += fast_exp(v - mx) as f64;
        }
        return (mx + (sum.ln() as f32), top);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut mx = f32::NEG_INFINITY;
        for (i, &val) in slice.iter().enumerate() {
            if val > mx {
                mx = val;
            }
            insert_top(&mut top, &mut min_top, val, (i + 1) as u32);
        }
        let mut sum = 0.0f64;
        for &v in slice {
            let d = v - mx;
            if d > -30.0 {
                sum += fast_exp(d) as f64;
            }
        }
        (mx + (sum.ln() as f32), top)
    }
}

/// Fast vectorized `log_sum_exp(logits)` skipping `idx == 0` (`PAD_ID`).
pub fn log_sum_exp_skip_pad(logits: &[f32]) -> f32 {
    if logits.len() <= 1 {
        return f32::NEG_INFINITY;
    }
    let slice = &logits[1..];
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = slice.len();
        let n16 = n / 16 * 16;
        let mut p = slice.as_ptr();
        let end = p.add(n16);
        let mut m0 = vdupq_n_f32(f32::NEG_INFINITY);
        let (mut m1, mut m2, mut m3) = (m0, m0, m0);
        while p < end {
            m0 = vmaxq_f32(m0, vld1q_f32(p));
            m1 = vmaxq_f32(m1, vld1q_f32(p.add(4)));
            m2 = vmaxq_f32(m2, vld1q_f32(p.add(8)));
            m3 = vmaxq_f32(m3, vld1q_f32(p.add(12)));
            p = p.add(16);
        }
        let mut mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(m0, m1), vmaxq_f32(m2, m3)));
        for &v in &slice[n16..] {
            if v > mx {
                mx = v;
            }
        }
        let v_mx = vdupq_n_f32(mx);
        let v_log2e = vdupq_n_f32(core::f32::consts::LOG2_E);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let c0 = vdupq_n_f32(0.001_333_355);
        let c1 = vdupq_n_f32(0.009_618_129);
        let c2 = vdupq_n_f32(0.055_504_11);
        let c3 = vdupq_n_f32(0.240_226_5);
        let c4 = vdupq_n_f32(0.693_147_2);
        let c5 = vdupq_n_f32(1.0);
        let mut s0 = vdupq_n_f32(0.0);
        let (mut s1, mut s2, mut s3) = (s0, s0, s0);
        p = slice.as_ptr();
        while p < end {
            macro_rules! exp4 {
                ($v:expr) => {{
                    let t = vmaxq_f32(vmulq_f32(vsubq_f32($v, v_mx), v_log2e), v_n126);
                    let i = vrndmq_f32(t);
                    let fr = vsubq_f32(t, i);
                    let mut poly = vfmaq_f32(c1, c0, fr);
                    poly = vfmaq_f32(c2, poly, fr);
                    poly = vfmaq_f32(c3, poly, fr);
                    poly = vfmaq_f32(c4, poly, fr);
                    poly = vfmaq_f32(c5, poly, fr);
                    vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i), v_127))), poly)
                }};
            }
            s0 = vaddq_f32(s0, exp4!(vld1q_f32(p)));
            s1 = vaddq_f32(s1, exp4!(vld1q_f32(p.add(4))));
            s2 = vaddq_f32(s2, exp4!(vld1q_f32(p.add(8))));
            s3 = vaddq_f32(s3, exp4!(vld1q_f32(p.add(12))));
            p = p.add(16);
        }
        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3))) as f64;
        for &v in &slice[n16..] {
            sum += fast_exp(v - mx) as f64;
        }
        return mx + (sum.ln() as f32);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut mx = f32::NEG_INFINITY;
        for &v in slice {
            if v > mx {
                mx = v;
            }
        }
        let mut sum = 0.0f64;
        for &v in slice {
            let d = v - mx;
            if d > -30.0 {
                sum += fast_exp(d) as f64;
            }
        }
        mx + (sum.ln() as f32)
    }
}

/// Fast branchless `exp(x)` via degree-5 polynomial (`rel err ~2e-7`, 1-cycle inline `frintm` on aarch64 -> ZERO `bl floorf`!).
#[inline(always)]
pub fn fast_exp(x: f32) -> f32 {
    let t = (x * core::f32::consts::LOG2_E).clamp(-126.0, 126.0);
    #[cfg(target_arch = "aarch64")]
    let i = unsafe {
        let r: f32;
        core::arch::asm!("frintm {r:s}, {t:s}", r = out(vreg) r, t = in(vreg) t, options(pure, nomem, nostack));
        r
    };
    #[cfg(not(target_arch = "aarch64"))]
    let i = t.floor();
    let f = t - i;
    let p = 1.0 + f * (0.693_147_2 + f * (0.240_226_5 + f * (0.055_504_11 + f * (0.009_618_129 + f * 0.001_333_355))));
    f32::from_bits(((i + 127.0 + 8_388_608.0).to_bits() - 0x4b00_0000) << 23) * p
}

#[inline(always)]
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = a.len();
        let n16 = n / 16 * 16;
        let mut ap = a.as_ptr();
        let mut bp = b.as_ptr();
        let end = ap.add(n16);
        let mut s0 = vdupq_n_f32(0.0);
        let mut s1 = s0;
        let mut s2 = s0;
        let mut s3 = s0;
        while ap < end {
            s0 = vfmaq_f32(s0, vld1q_f32(ap), vld1q_f32(bp));
            s1 = vfmaq_f32(s1, vld1q_f32(ap.add(4)), vld1q_f32(bp.add(4)));
            s2 = vfmaq_f32(s2, vld1q_f32(ap.add(8)), vld1q_f32(bp.add(8)));
            s3 = vfmaq_f32(s3, vld1q_f32(ap.add(12)), vld1q_f32(bp.add(12)));
            ap = ap.add(16);
            bp = bp.add(16);
        }
        let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(s0, s1), vaddq_f32(s2, s3)));
        for i in n16..n {
            sum += a[i] * b[i];
        }
        return sum;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::dot_f32(a, b);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut s0 = 0.0f32;
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        let mut s3 = 0.0f32;
        let n4 = a.len() / 4 * 4;
        let mut i = 0;
        while i < n4 {
            s0 += a[i] * b[i];
            s1 += a[i + 1] * b[i + 1];
            s2 += a[i + 2] * b[i + 2];
            s3 += a[i + 3] * b[i + 3];
            i += 4;
        }
        let mut sum = (s0 + s1) + (s2 + s3);
        for j in n4..a.len() {
            sum += a[j] * b[j];
        }
        sum
    }
}

/// `dst[i] += w * src[i]`
#[inline(always)]
pub fn axpy_f32(dst: &mut [f32], src: &[f32], w: f32) {
    debug_assert_eq!(dst.len(), src.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = dst.len();
        let n16 = n / 16 * 16;
        let vw = vdupq_n_f32(w);
        let mut dp = dst.as_mut_ptr();
        let mut sp = src.as_ptr();
        let end = dp.add(n16);
        while dp < end {
            vst1q_f32(dp, vfmaq_f32(vld1q_f32(dp), vld1q_f32(sp), vw));
            vst1q_f32(dp.add(4), vfmaq_f32(vld1q_f32(dp.add(4)), vld1q_f32(sp.add(4)), vw));
            vst1q_f32(dp.add(8), vfmaq_f32(vld1q_f32(dp.add(8)), vld1q_f32(sp.add(8)), vw));
            vst1q_f32(dp.add(12), vfmaq_f32(vld1q_f32(dp.add(12)), vld1q_f32(sp.add(12)), vw));
            dp = dp.add(16);
            sp = sp.add(16);
        }
        for i in n16..n {
            dst[i] += w * src[i];
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::axpy_f32(dst, src, w);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d += w * s;
        }
    }
}

#[inline(always)]
pub fn add_inplace(dst: &mut [f32], src: &[f32]) {
    debug_assert_eq!(dst.len(), src.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = dst.len();
        let n16 = n / 16 * 16;
        let mut dp = dst.as_mut_ptr();
        let mut sp = src.as_ptr();
        let end = dp.add(n16);
        while dp < end {
            vst1q_f32(dp, vaddq_f32(vld1q_f32(dp), vld1q_f32(sp)));
            vst1q_f32(dp.add(4), vaddq_f32(vld1q_f32(dp.add(4)), vld1q_f32(sp.add(4))));
            vst1q_f32(dp.add(8), vaddq_f32(vld1q_f32(dp.add(8)), vld1q_f32(sp.add(8))));
            vst1q_f32(dp.add(12), vaddq_f32(vld1q_f32(dp.add(12)), vld1q_f32(sp.add(12))));
            dp = dp.add(16);
            sp = sp.add(16);
        }
        for i in n16..n {
            dst[i] += src[i];
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::add_inplace(dst, src);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d += s;
        }
    }
}

#[inline(always)]
pub fn rms_norm(x: &[f32], weight: &[f32], eps: f32, out: &mut [f32]) {
    let n = x.len();
    debug_assert_eq!(weight.len(), n);
    debug_assert_eq!(out.len(), n);
    let ss = dot_f32(x, x);
    let inv = 1.0f32 / (ss / (n as f32) + eps).sqrt();
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let vinv = vdupq_n_f32(inv);
        let n16 = n / 16 * 16;
        let mut xp = x.as_ptr();
        let mut wp = weight.as_ptr();
        let mut op = out.as_mut_ptr();
        let end = xp.add(n16);
        while xp < end {
            vst1q_f32(op, vmulq_f32(vmulq_f32(vld1q_f32(xp), vinv), vld1q_f32(wp)));
            vst1q_f32(op.add(4), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(4)), vinv), vld1q_f32(wp.add(4))));
            vst1q_f32(op.add(8), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(8)), vinv), vld1q_f32(wp.add(8))));
            vst1q_f32(op.add(12), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(12)), vinv), vld1q_f32(wp.add(12))));
            xp = xp.add(16);
            wp = wp.add(16);
            op = op.add(16);
        }
        for i in n16..n {
            out[i] = x[i] * inv * weight[i];
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::rms_norm(x, weight, inv, out);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for i in 0..n {
            out[i] = x[i] * inv * weight[i];
        }
    }
}

#[inline(always)]
pub fn rms_norm_inplace(x: &mut [f32], weight: &[f32], eps: f32) {
    let n = x.len();
    let ss = dot_f32(x, x);
    let inv = 1.0f32 / (ss / (n as f32) + eps).sqrt();
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let vinv = vdupq_n_f32(inv);
        let n16 = n / 16 * 16;
        let mut xp = x.as_mut_ptr();
        let mut wp = weight.as_ptr();
        let end = xp.add(n16);
        while xp < end {
            vst1q_f32(xp, vmulq_f32(vmulq_f32(vld1q_f32(xp), vinv), vld1q_f32(wp)));
            vst1q_f32(xp.add(4), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(4)), vinv), vld1q_f32(wp.add(4))));
            vst1q_f32(xp.add(8), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(8)), vinv), vld1q_f32(wp.add(8))));
            vst1q_f32(xp.add(12), vmulq_f32(vmulq_f32(vld1q_f32(xp.add(12)), vinv), vld1q_f32(wp.add(12))));
            xp = xp.add(16);
            wp = wp.add(16);
        }
        for i in n16..n {
            x[i] = x[i] * inv * weight[i];
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::rms_norm_inplace(x, weight, inv);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for i in 0..n {
            x[i] = x[i] * inv * weight[i];
        }
    }
}

/// Fused bit-exact `rms_norm_inplace` + `apply_rope_inplace` in ONE write pass over `head`!
#[inline(always)]
pub fn rms_norm_rope_inplace(head: &mut [f32], weight: &[f32], eps: f32, cos: &[f32], sin: &[f32]) {
    let n = head.len();
    let d2 = n / 2;
    let ss = dot_f32(head, head);
    let inv = 1.0f32 / (ss / (n as f32) + eps).sqrt();
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let vinv = vdupq_n_f32(inv);
        let n4 = d2 / 4 * 4;
        let hp = head.as_mut_ptr();
        let wp = weight.as_ptr();
        let cp = cos.as_ptr();
        let sp = sin.as_ptr();
        let mut i = 0;
        while i < n4 {
            let y1 = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i)), vinv), vld1q_f32(wp.add(i)));
            let y2 = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i + d2)), vinv), vld1q_f32(wp.add(i + d2)));
            let c = vld1q_f32(cp.add(i));
            let s = vld1q_f32(sp.add(i));
            vst1q_f32(hp.add(i), vfmsq_f32(vmulq_f32(y1, c), y2, s));
            vst1q_f32(hp.add(i + d2), vfmaq_f32(vmulq_f32(y2, c), y1, s));
            i += 4;
        }
        for j in n4..d2 {
            let y1 = head[j] * inv * weight[j];
            let y2 = head[j + d2] * inv * weight[j + d2];
            let (c, s) = (cos[j], sin[j]);
            head[j] = y1 * c - y2 * s;
            head[j + d2] = y2 * c + y1 * s;
        }
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for j in 0..d2 {
            let y1 = head[j] * inv * weight[j];
            let y2 = head[j + d2] * inv * weight[j + d2];
            let (c, s) = (cos[j], sin[j]);
            head[j] = y1 * c - y2 * s;
            head[j + d2] = y2 * c + y1 * s;
        }
    }
}

/// Fused bit-exact `rms_norm` (optional) + `RoPE` + FP16 conversion straight into `dst_f16` (ZERO writeback to `head`!).
#[inline(always)]
pub fn rms_norm_rope_to_f16(
    head: &[f32],
    weight: Option<&[f32]>,
    eps: f32,
    cos: &[f32],
    sin: &[f32],
    dst_f16: &mut [u16],
) {
    let n = head.len();
    let d2 = n / 2;
    let inv = if weight.is_some() {
        let ss = dot_f32(head, head);
        1.0f32 / (ss / (n as f32) + eps).sqrt()
    } else {
        1.0f32
    };
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n8 = d2 / 8 * 8;
        let hp = head.as_ptr();
        let cp = cos.as_ptr();
        let sp = sin.as_ptr();
        let dp = dst_f16.as_mut_ptr();
        if let Some(w) = weight {
            let vinv = vdupq_n_f32(inv);
            let wp = w.as_ptr();
            let mut i = 0;
            while i < n8 {
                let y1a = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i)), vinv), vld1q_f32(wp.add(i)));
                let y2a = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i + d2)), vinv), vld1q_f32(wp.add(i + d2)));
                let ca = vld1q_f32(cp.add(i));
                let sa = vld1q_f32(sp.add(i));
                let r1a = vfmsq_f32(vmulq_f32(y1a, ca), y2a, sa);
                let r2a = vfmaq_f32(vmulq_f32(y2a, ca), y1a, sa);

                let y1b = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i + 4)), vinv), vld1q_f32(wp.add(i + 4)));
                let y2b = vmulq_f32(vmulq_f32(vld1q_f32(hp.add(i + d2 + 4)), vinv), vld1q_f32(wp.add(i + d2 + 4)));
                let cb = vld1q_f32(cp.add(i + 4));
                let sb = vld1q_f32(sp.add(i + 4));
                let r1b = vfmsq_f32(vmulq_f32(y1b, cb), y2b, sb);
                let r2b = vfmaq_f32(vmulq_f32(y2b, cb), y1b, sb);

                let (h1, h2): (uint16x8_t, uint16x8_t);
                core::arch::asm!(
                    "fcvtn {h1:v}.4h, {r1a:v}.4s",
                    "fcvtn2 {h1:v}.8h, {r1b:v}.4s",
                    "fcvtn {h2:v}.4h, {r2a:v}.4s",
                    "fcvtn2 {h2:v}.8h, {r2b:v}.4s",
                    h1 = out(vreg) h1, h2 = out(vreg) h2,
                    r1a = in(vreg) r1a, r1b = in(vreg) r1b,
                    r2a = in(vreg) r2a, r2b = in(vreg) r2b,
                    options(pure, nomem, nostack)
                );
                vst1q_u16(dp.add(i), h1);
                vst1q_u16(dp.add(i + d2), h2);
                i += 8;
            }
            for j in n8..d2 {
                let y1 = head[j] * inv * w[j];
                let y2 = head[j + d2] * inv * w[j + d2];
                let (c, s) = (cos[j], sin[j]);
                dst_f16[j] = f32_to_f16(y1 * c - y2 * s);
                dst_f16[j + d2] = f32_to_f16(y2 * c + y1 * s);
            }
        } else {
            let mut i = 0;
            while i < n8 {
                let y1a = vld1q_f32(hp.add(i));
                let y2a = vld1q_f32(hp.add(i + d2));
                let ca = vld1q_f32(cp.add(i));
                let sa = vld1q_f32(sp.add(i));
                let r1a = vfmsq_f32(vmulq_f32(y1a, ca), y2a, sa);
                let r2a = vfmaq_f32(vmulq_f32(y2a, ca), y1a, sa);

                let y1b = vld1q_f32(hp.add(i + 4));
                let y2b = vld1q_f32(hp.add(i + d2 + 4));
                let cb = vld1q_f32(cp.add(i + 4));
                let sb = vld1q_f32(sp.add(i + 4));
                let r1b = vfmsq_f32(vmulq_f32(y1b, cb), y2b, sb);
                let r2b = vfmaq_f32(vmulq_f32(y2b, cb), y1b, sb);

                let (h1, h2): (uint16x8_t, uint16x8_t);
                core::arch::asm!(
                    "fcvtn {h1:v}.4h, {r1a:v}.4s",
                    "fcvtn2 {h1:v}.8h, {r1b:v}.4s",
                    "fcvtn {h2:v}.4h, {r2a:v}.4s",
                    "fcvtn2 {h2:v}.8h, {r2b:v}.4s",
                    h1 = out(vreg) h1, h2 = out(vreg) h2,
                    r1a = in(vreg) r1a, r1b = in(vreg) r1b,
                    r2a = in(vreg) r2a, r2b = in(vreg) r2b,
                    options(pure, nomem, nostack)
                );
                vst1q_u16(dp.add(i), h1);
                vst1q_u16(dp.add(i + d2), h2);
                i += 8;
            }
            for j in n8..d2 {
                let (y1, y2, c, s) = (head[j], head[j + d2], cos[j], sin[j]);
                dst_f16[j] = f32_to_f16(y1 * c - y2 * s);
                dst_f16[j + d2] = f32_to_f16(y2 * c + y1 * s);
            }
        }
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for j in 0..d2 {
            let (y1, y2) = if let Some(w) = weight {
                (head[j] * inv * w[j], head[j + d2] * inv * w[j + d2])
            } else {
                (head[j], head[j + d2])
            };
            let (c, s) = (cos[j], sin[j]);
            dst_f16[j] = f32_to_f16(y1 * c - y2 * s);
            dst_f16[j + d2] = f32_to_f16(y2 * c + y1 * s);
        }
    }
}

#[inline(always)]
pub fn apply_rope_inplace(head: &mut [f32], cos: &[f32], sin: &[f32]) {
    let d2 = head.len() / 2;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n4 = d2 / 4 * 4;
        let hp = head.as_mut_ptr();
        let cp = cos.as_ptr();
        let sp = sin.as_ptr();
        let mut i = 0;
        while i < n4 {
            let x1 = vld1q_f32(hp.add(i));
            let x2 = vld1q_f32(hp.add(i + d2));
            let c = vld1q_f32(cp.add(i));
            let s = vld1q_f32(sp.add(i));
            vst1q_f32(hp.add(i), vfmsq_f32(vmulq_f32(x1, c), x2, s));
            vst1q_f32(hp.add(i + d2), vfmaq_f32(vmulq_f32(x2, c), x1, s));
            i += 4;
        }
        for j in n4..d2 {
            let (x1, x2, c, s) = (head[j], head[j + d2], cos[j], sin[j]);
            head[j] = x1 * c - x2 * s;
            head[j + d2] = x2 * c + x1 * s;
        }
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for i in 0..d2 {
            let (x1, x2, c, s) = (head[i], head[i + d2], cos[i], sin[i]);
            head[i] = x1 * c - x2 * s;
            head[i + d2] = x2 * c + x1 * s;
        }
    }
}

/// Vectorized `silu(x)` in place (used by DepthLoRA rank-32 bottleneck).
pub fn silu_inplace(x: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let n16 = n / 16 * 16;
        let v_nlog2e = vdupq_n_f32(-core::f32::consts::LOG2_E);
        let v_126 = vdupq_n_f32(126.0);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let v_one = vdupq_n_f32(1.0);
        let mut p = x.as_mut_ptr();
        let end = p.add(n16);
        while p < end {
            let v0 = vld1q_f32(p);
            let vec1 = vld1q_f32(p.add(4));
            let v2 = vld1q_f32(p.add(8));
            let v3 = vld1q_f32(p.add(12));
            let t0 = vmaxq_f32(vminq_f32(vmulq_f32(v0, v_nlog2e), v_126), v_n126);
            let t1 = vmaxq_f32(vminq_f32(vmulq_f32(vec1, v_nlog2e), v_126), v_n126);
            let t2 = vmaxq_f32(vminq_f32(vmulq_f32(v2, v_nlog2e), v_126), v_n126);
            let t3 = vmaxq_f32(vminq_f32(vmulq_f32(v3, v_nlog2e), v_126), v_n126);
            let i0 = vrndmq_f32(t0);
            let i1 = vrndmq_f32(t1);
            let i2 = vrndmq_f32(t2);
            let i3 = vrndmq_f32(t3);
            let fr0 = vsubq_f32(t0, i0);
            let fr1 = vsubq_f32(t1, i1);
            let fr2 = vsubq_f32(t2, i2);
            let fr3 = vsubq_f32(t3, i3);
            let mut p0 = vdupq_n_f32(0.001_333_355);
            let (mut p1, mut p2, mut p3) = (p0, p0, p0);
            for k in [0.009_618_129, 0.055_504_11, 0.240_226_5, 0.693_147_2, 1.0] {
                let ck = vdupq_n_f32(k);
                p0 = vfmaq_f32(ck, p0, fr0);
                p1 = vfmaq_f32(ck, p1, fr1);
                p2 = vfmaq_f32(ck, p2, fr2);
                p3 = vfmaq_f32(ck, p3, fr3);
            }
            let e0 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i0), v_127))), p0);
            let e1 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i1), v_127))), p1);
            let e2 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i2), v_127))), p2);
            let e3 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i3), v_127))), p3);
            vst1q_f32(p, vdivq_f32(v0, vaddq_f32(v_one, e0)));
            vst1q_f32(p.add(4), vdivq_f32(vec1, vaddq_f32(v_one, e1)));
            vst1q_f32(p.add(8), vdivq_f32(v2, vaddq_f32(v_one, e2)));
            vst1q_f32(p.add(12), vdivq_f32(v3, vaddq_f32(v_one, e3)));
            p = p.add(16);
        }
        for v in &mut x[n16..] {
            *v = *v / (1.0 + fast_exp(-*v));
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::silu_inplace(x);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        for v in x.iter_mut() {
            *v = *v / (1.0 + (-*v).exp());
        }
    }
}

/// Fused SwiGLU + absmax in ONE NEON pass (`gate[i] = silu(gate[i]) * up[i]`, returns `max_i |gate[i]|`).
pub fn silu_mul_absmax_inplace(gate: &mut [f32], up: &[f32]) -> f32 {
    debug_assert_eq!(gate.len(), up.len());
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = gate.len();
        let n16 = n / 16 * 16;
        let v_nlog2e = vdupq_n_f32(-core::f32::consts::LOG2_E);
        let v_126 = vdupq_n_f32(126.0);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let v_one = vdupq_n_f32(1.0);
        let mut gp = gate.as_mut_ptr();
        let mut up_p = up.as_ptr();
        let end = gp.add(n16);
        let mut m0 = vdupq_n_f32(0.0);
        let (mut m1, mut m2, mut m3) = (m0, m0, m0);
        while gp < end {
            let v0 = vld1q_f32(gp);
            let vec1 = vld1q_f32(gp.add(4));
            let v2 = vld1q_f32(gp.add(8));
            let v3 = vld1q_f32(gp.add(12));
            let t0 = vmaxq_f32(vminq_f32(vmulq_f32(v0, v_nlog2e), v_126), v_n126);
            let t1 = vmaxq_f32(vminq_f32(vmulq_f32(vec1, v_nlog2e), v_126), v_n126);
            let t2 = vmaxq_f32(vminq_f32(vmulq_f32(v2, v_nlog2e), v_126), v_n126);
            let t3 = vmaxq_f32(vminq_f32(vmulq_f32(v3, v_nlog2e), v_126), v_n126);
            let i0 = vrndmq_f32(t0);
            let i1 = vrndmq_f32(t1);
            let i2 = vrndmq_f32(t2);
            let i3 = vrndmq_f32(t3);
            let fr0 = vsubq_f32(t0, i0);
            let fr1 = vsubq_f32(t1, i1);
            let fr2 = vsubq_f32(t2, i2);
            let fr3 = vsubq_f32(t3, i3);
            let mut p0 = vdupq_n_f32(0.001_333_355);
            let (mut p1, mut p2, mut p3) = (p0, p0, p0);
            for k in [0.009_618_129, 0.055_504_11, 0.240_226_5, 0.693_147_2, 1.0] {
                let ck = vdupq_n_f32(k);
                p0 = vfmaq_f32(ck, p0, fr0);
                p1 = vfmaq_f32(ck, p1, fr1);
                p2 = vfmaq_f32(ck, p2, fr2);
                p3 = vfmaq_f32(ck, p3, fr3);
            }
            let e0 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i0), v_127))), p0);
            let e1 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i1), v_127))), p1);
            let e2 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i2), v_127))), p2);
            let e3 = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i3), v_127))), p3);
            let y0 = vmulq_f32(vdivq_f32(v0, vaddq_f32(v_one, e0)), vld1q_f32(up_p));
            let y1 = vmulq_f32(vdivq_f32(vec1, vaddq_f32(v_one, e1)), vld1q_f32(up_p.add(4)));
            let y2 = vmulq_f32(vdivq_f32(v2, vaddq_f32(v_one, e2)), vld1q_f32(up_p.add(8)));
            let y3 = vmulq_f32(vdivq_f32(v3, vaddq_f32(v_one, e3)), vld1q_f32(up_p.add(12)));
            vst1q_f32(gp, y0);
            vst1q_f32(gp.add(4), y1);
            vst1q_f32(gp.add(8), y2);
            vst1q_f32(gp.add(12), y3);
            m0 = vmaxq_f32(m0, vabsq_f32(y0));
            m1 = vmaxq_f32(m1, vabsq_f32(y1));
            m2 = vmaxq_f32(m2, vabsq_f32(y2));
            m3 = vmaxq_f32(m3, vabsq_f32(y3));
            gp = gp.add(16);
            up_p = up_p.add(16);
        }
        let mut mx = vmaxvq_f32(vmaxq_f32(vmaxq_f32(m0, m1), vmaxq_f32(m2, m3)));
        for i in n16..n {
            let v = gate[i];
            let y = (v / (1.0 + fast_exp(-v))) * up[i];
            gate[i] = y;
            let ay = y.abs();
            if ay > mx {
                mx = ay;
            }
        }
        return mx;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return wasm_simd::silu_mul_absmax_inplace(gate, up);
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut mx = 0.0f32;
        for (g, &u) in gate.iter_mut().zip(up) {
            let v = *g;
            let y = (v / (1.0 + (-v).exp())) * u;
            *g = y;
            let ay = y.abs();
            if ay > mx {
                mx = ay;
            }
        }
        mx
    }
}

/// Fused SwiGLU activation: `gate[i] = silu(gate[i]) * up[i]`.
pub fn silu_mul_inplace(gate: &mut [f32], up: &[f32]) {
    let _ = silu_mul_absmax_inplace(gate, up);
}

/// Zero-spill sparse-culled NEON softmax taking precomputed `mx` from FHM scores (eliminates Pass 1 max-scan,
/// 4-wide aggressive cutoff culling, inline `frintm` with ZERO `bl floorf` / ZERO callee-saved spills, exact V12 parity!).
#[cfg(target_arch = "aarch64")]
#[inline(never)]
pub fn softmax_inplace_fhm_with_max(x: &mut [f32], mx: f32) {
    if x.is_empty() {
        return;
    }
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let cutoff = mx - 20.0;
        let v_mx = vdupq_n_f32(mx);
        let v_log2e = vdupq_n_f32(core::f32::consts::LOG2_E);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let v_zero = vdupq_n_f32(0.0);
        let c0 = vdupq_n_f32(0.001_333_355);
        let c1 = vdupq_n_f32(0.009_618_129);
        let c2 = vdupq_n_f32(0.055_504_11);
        let c3 = vdupq_n_f32(0.240_226_5);
        let c4 = vdupq_n_f32(0.693_147_2);
        let c5 = vdupq_n_f32(1.0);
        let n4 = n / 4 * 4;
        let mut sum_v = vdupq_n_f32(0.0);
        let mut p = x.as_mut_ptr();
        let end4 = p.add(n4);
        while p < end4 {
            let v = vld1q_f32(p);
            if vmaxvq_f32(v) < cutoff {
                vst1q_f32(p, v_zero);
            } else {
                let t = vmaxq_f32(vmulq_f32(vsubq_f32(v, v_mx), v_log2e), v_n126);
                let i = vrndmq_f32(t);
                let fr = vsubq_f32(t, i);
                let mut poly = vfmaq_f32(c1, c0, fr);
                poly = vfmaq_f32(c2, poly, fr);
                poly = vfmaq_f32(c3, poly, fr);
                poly = vfmaq_f32(c4, poly, fr);
                poly = vfmaq_f32(c5, poly, fr);
                let e = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i), v_127))), poly);
                vst1q_f32(p, e);
                sum_v = vaddq_f32(sum_v, e);
            }
            p = p.add(4);
        }
        let mut sum = vaddvq_f32(sum_v);
        for v in &mut x[n4..] {
            if *v < cutoff {
                *v = 0.0;
            } else {
                let e = fast_exp(*v - mx);
                *v = e;
                sum += e;
            }
        }
        let inv = if sum > 0.0 && sum.is_finite() { 1.0 / sum } else { 0.0 };
        let v_inv = vdupq_n_f32(inv);
        let n8 = n / 8 * 8;
        p = x.as_mut_ptr();
        let end8 = p.add(n8);
        while p < end8 {
            vst1q_f32(p, vmulq_f32(vld1q_f32(p), v_inv));
            vst1q_f32(p.add(4), vmulq_f32(vld1q_f32(p.add(4)), v_inv));
            p = p.add(8);
        }
        while p < end4 {
            vst1q_f32(p, vmulq_f32(vld1q_f32(p), v_inv));
            p = p.add(4);
        }
        for v in &mut x[n4..] {
            *v *= inv;
        }
    }
}

/// Vectorized in-place softmax (NEON polynomial exp on aarch64).
pub fn softmax_inplace(x: &mut [f32]) {
    if x.is_empty() {
        return;
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let n = x.len();
        let mut mx = f32::NEG_INFINITY;
        for &v in x.iter() {
            if v > mx {
                mx = v;
            }
        }
        let v_mx = vdupq_n_f32(mx);
        let v_log2e = vdupq_n_f32(core::f32::consts::LOG2_E);
        let v_n126 = vdupq_n_f32(-126.0);
        let v_127 = vdupq_n_s32(127);
        let n4 = n / 4 * 4;
        let mut sum_v = vdupq_n_f32(0.0);
        let mut p = x.as_mut_ptr();
        let end = p.add(n4);
        while p < end {
            let t = vmaxq_f32(vmulq_f32(vsubq_f32(vld1q_f32(p), v_mx), v_log2e), v_n126);
            let i = vrndmq_f32(t);
            let fr = vsubq_f32(t, i);
            let mut poly = vdupq_n_f32(0.001_333_355);
            for k in [0.009_618_129, 0.055_504_11, 0.240_226_5, 0.693_147_2, 1.0] {
                poly = vfmaq_f32(vdupq_n_f32(k), poly, fr);
            }
            let e = vmulq_f32(vreinterpretq_f32_s32(vshlq_n_s32::<23>(vaddq_s32(vcvtq_s32_f32(i), v_127))), poly);
            vst1q_f32(p, e);
            sum_v = vaddq_f32(sum_v, e);
            p = p.add(4);
        }
        let mut sum = vaddvq_f32(sum_v);
        for v in &mut x[n4..] {
            let e = fast_exp(*v - mx);
            *v = e;
            sum += e;
        }
        let inv = 1.0 / sum;
        let v_inv = vdupq_n_f32(inv);
        p = x.as_mut_ptr();
        while p < end {
            vst1q_f32(p, vmulq_f32(vld1q_f32(p), v_inv));
            p = p.add(4);
        }
        for v in &mut x[n4..] {
            *v *= inv;
        }
        return;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        wasm_simd::softmax_inplace(x);
        return;
    }
    #[cfg(not(any(target_arch = "aarch64", all(target_arch = "wasm32", target_feature = "simd128"))))]
    {
        let mut mx = f32::NEG_INFINITY;
        for &v in x.iter() {
            if v > mx {
                mx = v;
            }
        }
        let mut sum = 0.0f32;
        for v in x.iter_mut() {
            let e = (*v - mx).exp();
            *v = e;
            sum += e;
        }
        let inv = 1.0 / sum;
        for v in x.iter_mut() {
            *v *= inv;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_roundtrip() {
        for &x in &[0.0f32, -0.0, 1.0, -1.0, 0.5, 0.125, 3.140625, -42.5, 1e-4, 65504.0] {
            let h = f32_to_f16(x);
            let y = f16_to_f32(h);
            assert!((x - y).abs() <= x.abs() * 1e-3 + 1e-6, "x={x} y={y}");
        }
    }

    #[test]
    fn q4_q3_q2lut_roundtrip_parity() {
        let n = 16usize;
        let k = 64usize;
        let g = 64usize;
        let mut q4_raw = Vec::new();
        for j in 0..n {
            let sc: u16 = if j % 2 == 0 { 0x3800 } else { 0x3c00 };
            q4_raw.push((sc & 0xFF) as u8);
        }
        for j in 0..n {
            let sc: u16 = if j % 2 == 0 { 0x3800 } else { 0x3c00 };
            q4_raw.push((sc >> 8) as u8);
        }
        for j in 0..n {
            for p in 0..(k / 2) {
                let u0 = ((j + 2 * p) % 15) as u8;
                let u1 = ((j + 2 * p + 1) % 15) as u8;
                q4_raw.push(u0 | (u1 << 4));
            }
        }
        let q4 = Quant4::from_q4_raw(n, k, g, &q4_raw).unwrap();
        let x: Vec<f32> = (0..4 * k).map(|i| (i as f32 * 0.13).sin()).collect();
        let mut y_f32 = vec![0.0f32; 4 * n];
        q4.gemm_f32(&x, 4, &mut y_f32);
        let act = ActRows::quantize(&x, 4, k, g);
        let mut y_int = vec![0.0f32; 4 * n];
        q4.gemm_act(&act, &mut y_int);
        act.release();
        for (a, b) in y_f32.iter().zip(&y_int) {
            assert!((a - b).abs() < 0.25, "Q4 f32={} int={}", a, b);
        }

        let mut q2_raw = Vec::new();
        q2_raw.extend(0x34cdu16.to_le_bytes());
        for _ in 0..n {
            q2_raw.push(0x00);
        }
        for _ in 0..n {
            q2_raw.push(0x3c);
        }
        for j in 0..n {
            for p in 0..(k / 4) {
                let u0 = ((j + 4 * p) & 3) as u8;
                let u1 = ((j + 4 * p + 1) & 3) as u8;
                let u2 = ((j + 4 * p + 2) & 3) as u8;
                let u3 = ((j + 4 * p + 3) & 3) as u8;
                q2_raw.push(u0 | (u1 << 2) | (u2 << 4) | (u3 << 6));
            }
        }
        let q2 = Quant2Lut::from_q2lut_raw(n, k, g, &q2_raw).unwrap();
        let mut y2_f32 = vec![0.0f32; 4 * n];
        q2.gemm_f32(&x, 4, &mut y2_f32);
        let act = ActRows::quantize(&x, 4, k, g);
        let mut y2_int = vec![0.0f32; 4 * n];
        q2.gemm_act(&act, &mut y2_int);
        act.release();
        for (a, b) in y2_f32.iter().zip(&y2_int) {
            assert!((a - b).abs() < 0.08, "Q2LUT f32={} int={}", a, b);
        }
    }
}
