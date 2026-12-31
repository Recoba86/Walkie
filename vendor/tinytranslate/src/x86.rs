//! x86-64 kernels for the existing eight-output panel layout.
//! All loads are unaligned. No alternate pack, expanded weights or CPU-specific build required.
use core::arch::x86_64::*;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backend {
    Portable,
    Exact,
    Avx2,
    Vnni256,
    Vnni512,
}

pub(super) fn backend() -> Backend {
    static SELECT: OnceLock<Backend> = OnceLock::new();
    *SELECT.get_or_init(|| {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("f16c") {
            return Backend::Portable;
        }
        let wide = is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512vnni");
        let vnni = is_x86_feature_detected!("avxvnni");
        match std::env::var("TINYTRANSLATE_KERNEL").as_deref() {
            Ok("scalar" | "f32") => Backend::Portable,
            Ok("avx2") => Backend::Avx2,
            Ok("avx512" | "int8") if wide => Backend::Vnni512,
            Ok("avx512" | "avxvnni" | "int8") if vnni => Backend::Vnni256,
            Ok("avx512" | "avxvnni" | "int8") => Backend::Avx2,
            _ => Backend::Exact,
        }
    })
}

pub(super) fn is_integer() -> bool {
    matches!(
        backend(),
        Backend::Avx2 | Backend::Vnni256 | Backend::Vnni512
    )
}

// Each dword contains four bytes for one output, with the higher bit planes
// representing subsequent blocks of four activations. Q3 is already packed as Q4.
pub(super) struct Panel<'a> {
    pub w: &'a [u8],
    pub scales: &'a [u16],
    pub group: usize,
    pub mul: f32,
}

impl Panel<'_> {
    fn check<const Q2: bool>(&self, k: usize, rows: usize, len: usize, stride: usize) {
        assert!(self.group > 0 && self.group % 16 == 0 && k % self.group == 0);
        assert_eq!(self.w.len(), k.checked_mul(if Q2 { 2 } else { 4 }).unwrap());
        assert_eq!(self.scales.len(), k / self.group * 8);
        assert!(rows > 0 && stride >= 8 && (rows - 1) <= (len.checked_sub(8).unwrap() / stride));
    }

    pub(super) fn exact<const Q2: bool>(
        &self,
        x: &[f32],
        k: usize,
        rows: usize,
        lut: [f32; 4],
        dst: &mut [f32],
        stride: usize,
    ) {
        self.check::<Q2>(k, rows, dst.len(), stride);
        assert_eq!(x.len(), rows.checked_mul(k).unwrap());
        assert_eq!(backend(), Backend::Exact);
        // SAFETY: dispatch checks AVX2 and F16C. check() covers all panel and output ranges.
        unsafe { self.float_rows::<Q2>(x, k, rows, lut, dst, stride) }
    }

    #[target_feature(enable = "avx2,f16c")]
    unsafe fn float_rows<const Q2: bool>(
        &self,
        x: &[f32],
        k: usize,
        rows: usize,
        lut: [f32; 4],
        dst: &mut [f32],
        stride: usize,
    ) {
        let table = _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast()));
        let table = _mm256_castsi256_ps(table);
        let step = if Q2 { 16 } else { 8 };
        for row in 0..rows {
            let mut sum = _mm256_setzero_ps();
            let a = x.as_ptr().add(row * k);
            for g in 0..k / self.group {
                let mut group_sum = _mm256_setzero_ps();
                for i in (g * self.group..(g + 1) * self.group).step_by(step) {
                    let packed = _mm256_loadu_si256(self.w.as_ptr().add(i / step * 32).cast());
                    let mut local = _mm256_setzero_ps();
                    // Keep the exact grouping and rounding of gemm_f32. No FMA.
                    macro_rules! lane {
                        ($l:literal) => {{
                            let act = |off| _mm256_set1_ps(*a.add(i + $l + off));
                            if Q2 {
                                let weight = |off| {
                                    _mm256_permutevar8x32_ps(
                                        table,
                                        _mm256_srlv_epi32(packed, _mm256_set1_epi32(8 * $l + off)),
                                    )
                                };
                                let mut v = _mm256_add_ps(
                                    _mm256_mul_ps(weight(0), act(0)),
                                    _mm256_mul_ps(weight(2), act(4)),
                                );
                                v = _mm256_add_ps(v, _mm256_mul_ps(weight(4), act(8)));
                                local = _mm256_add_ps(
                                    local,
                                    _mm256_add_ps(v, _mm256_mul_ps(weight(6), act(12))),
                                );
                            } else {
                                let lo = _mm256_cvtepi32_ps(_mm256_srai_epi32::<28>(
                                    _mm256_slli_epi32::<{ 28 - 8 * $l }>(packed),
                                ));
                                let hi = _mm256_cvtepi32_ps(_mm256_srai_epi32::<28>(
                                    _mm256_slli_epi32::<{ 24 - 8 * $l }>(packed),
                                ));
                                // The portable path uses q * 16. Scaling by 16 is exact.
                                let lo = _mm256_mul_ps(lo, _mm256_set1_ps(16.));
                                let hi = _mm256_mul_ps(hi, _mm256_set1_ps(16.));
                                local = _mm256_add_ps(
                                    local,
                                    _mm256_add_ps(
                                        _mm256_mul_ps(lo, act(0)),
                                        _mm256_mul_ps(hi, act(4)),
                                    ),
                                );
                            }
                        }};
                    }
                    lane!(0);
                    lane!(1);
                    lane!(2);
                    lane!(3);
                    group_sum = _mm256_add_ps(group_sum, local);
                }
                let sw = _mm256_cvtph_ps(_mm_loadu_si128(self.scales.as_ptr().add(8 * g).cast()));
                let scale = if Q2 {
                    sw
                } else {
                    _mm256_mul_ps(sw, _mm256_set1_ps(self.mul))
                };
                sum = _mm256_add_ps(sum, _mm256_mul_ps(group_sum, scale));
            }
            _mm256_storeu_ps(dst.as_mut_ptr().add(row * stride), sum);
        }
    }
}

// The first table returns the low two bits of a nibble for Q2, or a
// sign-extended nibble for Q3/Q4. The second table returns the high Q2 pair.
pub(super) const NIBBLES: [i8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, -8, -7, -6, -5, -4, -3, -2, -1];

impl Panel<'_> {
    pub(super) fn integer<const Q2: bool>(
        &self,
        x: &[i8],
        sa: &[f32],
        k: usize,
        rows: usize,
        tables: (&[i8; 16], &[i8; 16]),
        dst: &mut [f32],
        stride: usize,
    ) {
        self.check::<Q2>(k, rows, dst.len(), stride);
        assert!(x.len() >= rows.checked_mul(k).unwrap() && sa.len() >= rows * (k / self.group));
        // SAFETY: cached dispatch checks the ISA, and the shape checks above
        // include the last partial batch. A full panel always has eight outputs.
        unsafe {
            match backend() {
                Backend::Vnni512 => self.wide::<Q2>(x, sa, k, rows, tables, dst, stride),
                Backend::Vnni256 => self.vnni::<Q2>(x, sa, k, rows, tables, dst, stride),
                Backend::Avx2 => self.avx2::<Q2>(x, sa, k, rows, tables, dst, stride),
                _ => unreachable!(),
            }
        }
    }

    #[target_feature(enable = "avx2,f16c")]
    unsafe fn avx2<const Q2: bool>(
        &self,
        x: &[i8],
        sa: &[f32],
        k: usize,
        rows: usize,
        tables: (&[i8; 16], &[i8; 16]),
        dst: &mut [f32],
        stride: usize,
    ) {
        self.narrow::<Q2, false>(x, sa, k, rows, tables, dst, stride)
    }

    #[target_feature(enable = "avx2,f16c,avxvnni")]
    unsafe fn vnni<const Q2: bool>(
        &self,
        x: &[i8],
        sa: &[f32],
        k: usize,
        rows: usize,
        tables: (&[i8; 16], &[i8; 16]),
        dst: &mut [f32],
        stride: usize,
    ) {
        self.narrow::<Q2, true>(x, sa, k, rows, tables, dst, stride)
    }

    // A dword covers four consecutive signed activations. Use the sign of
    // each activation on the weight: |a| * sign(a) * w. Since |w| <= 127,
    // even two products of magnitude 128*127 fit the saturating i16 operation.
    #[inline(always)]
    unsafe fn narrow<const Q2: bool, const VNNI: bool>(
        &self,
        x: &[i8],
        sa: &[f32],
        k: usize,
        rows: usize,
        tables: (&[i8; 16], &[i8; 16]),
        dst: &mut [f32],
        stride: usize,
    ) {
        let lo = _mm256_broadcastsi128_si256(_mm_loadu_si128(tables.0.as_ptr().cast()));
        let hi = _mm256_broadcastsi128_si256(_mm_loadu_si128(tables.1.as_ptr().cast()));
        let mask = _mm256_set1_epi8(15);
        let step = if Q2 { 16 } else { 8 };
        let ng = k / self.group;
        let mul = self.mul;
        for r0 in (0..rows).step_by(4) {
            let nr = (rows - r0).min(4);
            let mut sum = [_mm256_setzero_ps(); 4];
            for g in 0..ng {
                let mut dot = [_mm256_setzero_si256(); 4];
                for i in (g * self.group..(g + 1) * self.group).step_by(step) {
                    let packed = _mm256_loadu_si256(self.w.as_ptr().add(i / step * 32).cast());
                    let low = _mm256_and_si256(packed, mask);
                    let high = _mm256_and_si256(_mm256_srli_epi16::<4>(packed), mask);
                    let weights = [
                        _mm256_shuffle_epi8(lo, low),
                        _mm256_shuffle_epi8(hi, low),
                        _mm256_shuffle_epi8(lo, high),
                        _mm256_shuffle_epi8(hi, high),
                    ];
                    for r in 0..nr {
                        for j in 0..step / 4 {
                            let w = weights[if Q2 { j } else { j * 2 }];
                            let a = _mm256_set1_epi32(
                                x.as_ptr()
                                    .add((r0 + r) * k + i + j * 4)
                                    .cast::<i32>()
                                    .read_unaligned(),
                            );
                            let signed = _mm256_sign_epi8(w, a);
                            let abs = _mm256_abs_epi8(a);
                            dot[r] = if VNNI {
                                _mm256_dpbusd_avx_epi32(dot[r], abs, signed)
                            } else {
                                let pairs = _mm256_maddubs_epi16(abs, signed);
                                _mm256_add_epi32(
                                    dot[r],
                                    _mm256_madd_epi16(pairs, _mm256_set1_epi16(1)),
                                )
                            };
                        }
                    }
                }
                let sw = _mm256_cvtph_ps(_mm_loadu_si128(self.scales.as_ptr().add(g * 8).cast()));
                for r in 0..nr {
                    let scale = _mm256_mul_ps(sw, _mm256_set1_ps(sa[(r0 + r) * ng + g] * mul));
                    let value = dot[r];
                    let value = if Q2 {
                        value
                    } else {
                        _mm256_slli_epi32::<4>(value)
                    };
                    sum[r] = _mm256_add_ps(sum[r], _mm256_mul_ps(scale, _mm256_cvtepi32_ps(value)));
                }
            }
            for r in 0..nr {
                _mm256_storeu_ps(dst.as_mut_ptr().add((r0 + r) * stride), sum[r]);
            }
        }
    }

    // The low and high 256-bit halves hold the two nibbles of the same
    // packed panel. VPDPBUSD takes unsigned activations: add 128 with XOR,
    // then subtract the dot product of that constant with the weights once
    // per group, shared across up to four rows.
    #[target_feature(enable = "avx2,f16c,avx512f,avx512bw,avx512vnni")]
    unsafe fn wide<const Q2: bool>(
        &self,
        x: &[i8],
        sa: &[f32],
        k: usize,
        rows: usize,
        tables: (&[i8; 16], &[i8; 16]),
        dst: &mut [f32],
        stride: usize,
    ) {
        let lo = _mm512_broadcast_i32x4(_mm_loadu_si128(tables.0.as_ptr().cast()));
        let hi = _mm512_broadcast_i32x4(_mm_loadu_si128(tables.1.as_ptr().cast()));
        let bias = _mm512_set1_epi8(-128);
        let step = if Q2 { 16 } else { 8 };
        let ng = k / self.group;
        let mul = self.mul;
        for r0 in (0..rows).step_by(4) {
            let nr = (rows - r0).min(4);
            let mut sum = [_mm256_setzero_ps(); 4];
            for g in 0..ng {
                let mut dot = [_mm512_setzero_si512(); 4];
                let mut correction = _mm512_setzero_si512();
                for i in (g * self.group..(g + 1) * self.group).step_by(step) {
                    let packed = _mm512_broadcast_i64x4(_mm256_loadu_si256(
                        self.w.as_ptr().add(i / step * 32).cast(),
                    ));
                    let nib = _mm512_and_si512(
                        _mm512_mask_srli_epi16::<4>(packed, 0xffff0000, packed),
                        _mm512_set1_epi8(15),
                    );
                    for j in 0..step / 8 {
                        let w = _mm512_shuffle_epi8(if j == 0 { lo } else { hi }, nib);
                        correction = _mm512_dpbusd_epi32(correction, bias, w);
                        for r in 0..nr {
                            let p = x.as_ptr().add((r0 + r) * k + i + j * 4);
                            let a = _mm512_set1_epi32(p.cast::<i32>().read_unaligned());
                            let b =
                                _mm512_set1_epi32(p.add(step / 2).cast::<i32>().read_unaligned());
                            let both = _mm512_mask_blend_epi32(0xff00, a, b);
                            dot[r] = _mm512_dpbusd_epi32(dot[r], _mm512_xor_si512(both, bias), w);
                        }
                    }
                }
                let sw = _mm256_cvtph_ps(_mm_loadu_si128(self.scales.as_ptr().add(g * 8).cast()));
                for r in 0..nr {
                    let exact = _mm512_sub_epi32(dot[r], correction);
                    let value = _mm256_add_epi32(
                        _mm512_castsi512_si256(exact),
                        _mm512_extracti64x4_epi64::<1>(exact),
                    );
                    let scale = _mm256_mul_ps(sw, _mm256_set1_ps(sa[(r0 + r) * ng + g] * mul));
                    let value = if Q2 {
                        value
                    } else {
                        _mm256_slli_epi32::<4>(value)
                    };
                    sum[r] = _mm256_add_ps(sum[r], _mm256_mul_ps(scale, _mm256_cvtepi32_ps(value)));
                }
            }
            for r in 0..nr {
                _mm256_storeu_ps(dst.as_mut_ptr().add((r0 + r) * stride), sum[r]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::f16_to_f32;
    use super::*;

    #[test]
    fn compare_packed_panels() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("f16c") {
            return;
        }
        for group in [16, 32, 48, 64] {
            for rows in [1, 2, 3, 4, 5, 9] {
                compare::<true>(group, rows, 1. / 127.);
                compare::<false>(group, rows, 1. / 16.);
                compare::<false>(group, rows, 1. / 32.);
            }
        }
    }

    fn compare<const Q2: bool>(group: usize, rows: usize, mul: f32) {
        let k = group * 3;
        let step = if Q2 { 16 } else { 8 };
        let stride = 13;
        let w: Vec<_> = (0..k / step * 32).map(|i| (i * 173 + 39) as u8).collect();
        let scales: Vec<_> = (0..24).map(|i| (i * 593 + 1) as u16).collect();
        let panel = Panel {
            w: &w,
            scales: &scales,
            group,
            mul,
        };
        let sa: Vec<_> = (0..rows * 3).map(|i| (i + 1) as f32 / 191.).collect();
        let q: Vec<_> = (0..rows * k).map(|i| (i * 111 + 128) as i8).collect();
        let x: Vec<_> = q.iter().map(|&v| v as f32 / 57.).collect();
        let lut = [-1., -0.3125, 0.3125, 1.];
        let codes = [-127i8, -40, 40, 127];
        let low = core::array::from_fn(|i| codes[i % 4]);
        let high = core::array::from_fn(|i| codes[i / 4]);
        let tables = if Q2 {
            (&low, &high)
        } else {
            (&NIBBLES, &NIBBLES)
        };
        let blank = vec![123.; (rows - 1) * stride + 8];
        let mut fp = blank.clone();
        let mut int = blank.clone();
        for r in 0..rows {
            for o in 0..8 {
                let pos = r * stride + o;
                fp[pos] = 0.;
                int[pos] = 0.;
                for g in 0..3 {
                    let mut dot = 0;
                    let mut sum = 0.;
                    for i in (g * group..(g + 1) * group).step_by(step) {
                        let mut local = 0.;
                        for l in 0..4 {
                            let b = w[i / step * 32 + 4 * o + l];
                            let mut lane = 0.;
                            for t in 0..step / 4 {
                                let a = r * k + i + 4 * t + l;
                                let (wf, wi) = if Q2 {
                                    let code = ((b >> (2 * t)) & 3) as usize;
                                    (lut[code], codes[code])
                                } else {
                                    let v = if t == 0 {
                                        (b << 4) as i8
                                    } else {
                                        (b & 240) as i8
                                    };
                                    (v as f32, v)
                                };
                                lane += wf * x[a];
                                dot += wi as i32 * q[a] as i32;
                            }
                            local += lane;
                        }
                        sum += local;
                    }
                    let sw = f16_to_f32(scales[g * 8 + o]);
                    fp[pos] += sum * (if Q2 { sw } else { sw * mul });
                    int[pos] += dot as f32 * (sw * (sa[r * 3 + g] * mul));
                }
            }
        }
        let check = |a: &[f32], b: &[f32]| {
            assert!(
                a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
                "Q2={Q2} group={group} rows={rows}"
            )
        };
        // SAFETY: the test checks CPU features and uses exactly sized buffers.
        unsafe {
            let mut out = blank.clone();
            panel.float_rows::<Q2>(&x, k, rows, lut, &mut out, stride);
            check(&out, &fp);
            out.copy_from_slice(&blank);
            panel.avx2::<Q2>(&q, &sa, k, rows, tables, &mut out, stride);
            check(&out, &int);
            if is_x86_feature_detected!("avxvnni") {
                out.copy_from_slice(&blank);
                panel.vnni::<Q2>(&q, &sa, k, rows, tables, &mut out, stride);
                check(&out, &int);
            }
            if is_x86_feature_detected!("avx512f")
                && is_x86_feature_detected!("avx512bw")
                && is_x86_feature_detected!("avx512vnni")
            {
                out.copy_from_slice(&blank);
                panel.wide::<Q2>(&q, &sa, k, rows, tables, &mut out, stride);
                check(&out, &int);
            }
        }
    }
}
