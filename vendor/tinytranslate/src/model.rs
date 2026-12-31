//! TinyTranslate runtime.
//!
//! Architecture:
//!   - `SharedCore`: 10 shared upper encoder layers (`4..13`) + 5 shared lower decoder layers (`0..4`).
//!   - `LangEncoder`: Flat-arena SPM + Q4 `RawEmb` + `emb_in_proj` + 4 private lower encoder layers (`0..3`)
//!                    + `enc_final_norm` + 10 per-lang `RMSNorm` overrides + 10 `DepthLoRAAdapter` (`r=32`).
//!   - `LangDecoder`: Flat-arena decode-only SPM + Q4 `LinearMat` tied `token_emb` + `emb_in_proj` + `emb_out_proj`
//!                    + 3 private upper decoder layers (`5..7`) + `dec_final_norm` + 5-tap `depth_logits`
//!                    + `dec_ctrl_emb` + 5 per-lang `RMSNorm` overrides + 5 `DepthLoRAAdapter` (`r=32`).
//!
//! Key Inference & RAM Optimizations:
//!   1. Precomputed 5-tap `mem_li` AND head-major FP16 Cross-Attention K/V computed in PARALLEL across all 8 layers.
//!   2. Batched Beam Search (`m = n_active <= beam_size`) with pre-allocated reusable flat FP16 `SelfKV` slots
//!      (ZERO heap alloc/free per beam step, 50% less KV RAM & bandwidth!).
//!   3. Head-major FP16 Encoder Self-Attention with 4-way unrolled NEON register-resident kernels.
//!   4. Shared activation quantization (`ActRows`) across Q/K/V, Gate/Up, and Cross-K/V.
//!   5. Streaming disk loader (`from_file`) + flat tokenizer arena + FP16 weight scales.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use crate::compat::F32Ext;
use crate::compat::{cat2, cat_idx};
use crate::format::{
    decode_f32_vec, decode_linear_mat, decode_raw_emb, read_header, stream_tensors, ModelConfig,
    PackKind, Source,
};
#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
use crate::format::CFileReader;
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
use crate::format::stream_tensors_parallel;
use crate::kernels::{
    add_and_sum_sq_f32, add_inplace, apply_rope_inplace, attn_cross_f16_batch4, attn_gqa2_f16,
    attn_scores_f16, attn_weighted_sum_f16, axpy_f32, f32_slice_to_f16, gemm_qkv_fused,
    gemm_qkv_panel_range, gemm_swiglu_fused, gemm_swiglu_quantize_fused,
    gemm_swiglu_quantize_group_range, lm_head_merge_stats, norm_quant_all_local,
    norm_quantize_group_pair_packed, norm_quantize_group_row, norm_slice_to_f16, pack_rows_i8mm, path, quantize_row,
    quantize_row_pair_packed, rms_norm, rms_norm_and_quantize_row, rms_norm_inplace,
    rms_norm_rope_inplace, rms_norm_rope_to_f16, silu_inplace,
    softmax_inplace, split_aligned_panels, split_range, sum_sq_f32, use_i8mm_packed, ActRows,
    LinearMat, LmChunkStat, OutPtr, Path, RawEmb,
};
use crate::par;
use crate::pool;
use crate::tokenizer::{Tokenizer, BOS_ID, EOS_ID, PAD_ID};

const NORM_EPS: f32 = 1e-6;

#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
mod prof {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::Instant;

    #[inline(always)]
    pub fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("TINYTRANSLATE_PROFILE").as_deref() == Ok("1"))
    }

    pub struct Counters {
        pub enc_emb: AtomicU64,
        pub enc_quant: AtomicU64,
        pub enc_qkv: AtomicU64,
        pub enc_rope_kv: AtomicU64,
        pub enc_attn: AtomicU64,
        pub enc_o: AtomicU64,
        pub enc_ffn_gu: AtomicU64,
        pub enc_ffn_dn: AtomicU64,
        pub enc_lora: AtomicU64,
        pub enc_taps: AtomicU64,
        pub dec_emb: AtomicU64,
        pub dec_sa_qkv: AtomicU64,
        pub dec_sa_attn: AtomicU64,
        pub dec_sa_o: AtomicU64,
        pub dec_ca_q: AtomicU64,
        pub dec_ca_attn: AtomicU64,
        pub dec_ca_o: AtomicU64,
        pub dec_ffn_gu: AtomicU64,
        pub dec_ffn_dn: AtomicU64,
        pub dec_lora: AtomicU64,
        pub dec_lm_proj: AtomicU64,
        pub dec_lm_head: AtomicU64,
        pub dec_beam_sel: AtomicU64,
        pub dec_steps: AtomicU64,
    }

    impl Counters {
        const fn new() -> Self {
            Self {
                enc_emb: AtomicU64::new(0), enc_quant: AtomicU64::new(0), enc_qkv: AtomicU64::new(0),
                enc_rope_kv: AtomicU64::new(0), enc_attn: AtomicU64::new(0), enc_o: AtomicU64::new(0),
                enc_ffn_gu: AtomicU64::new(0), enc_ffn_dn: AtomicU64::new(0), enc_lora: AtomicU64::new(0),
                enc_taps: AtomicU64::new(0),
                dec_emb: AtomicU64::new(0), dec_sa_qkv: AtomicU64::new(0), dec_sa_attn: AtomicU64::new(0),
                dec_sa_o: AtomicU64::new(0), dec_ca_q: AtomicU64::new(0), dec_ca_attn: AtomicU64::new(0),
                dec_ca_o: AtomicU64::new(0), dec_ffn_gu: AtomicU64::new(0), dec_ffn_dn: AtomicU64::new(0),
                dec_lora: AtomicU64::new(0), dec_lm_proj: AtomicU64::new(0), dec_lm_head: AtomicU64::new(0),
                dec_beam_sel: AtomicU64::new(0), dec_steps: AtomicU64::new(0),
            }
        }
    }

    pub static C: Counters = Counters::new();

    #[inline(always)]
    pub fn mark() -> Option<Instant> {
        if enabled() { Some(Instant::now()) } else { None }
    }

    #[inline(always)]
    pub fn add(slot: &AtomicU64, t: Option<Instant>) {
        if let Some(t0) = t {
            slot.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
    }

    pub fn dump_and_reset(tag: &str) {
        if !enabled() { return; }
        let take = |a: &AtomicU64| a.swap(0, Ordering::Relaxed) as f64 / 1e6;
        let enc = [
            ("emb", take(&C.enc_emb)), ("norm+q", take(&C.enc_quant)), ("qkv", take(&C.enc_qkv)),
            ("rope+f16", take(&C.enc_rope_kv)), ("attn", take(&C.enc_attn)), ("o", take(&C.enc_o)),
            ("ffn_gu", take(&C.enc_ffn_gu)), ("ffn_dn", take(&C.enc_ffn_dn)), ("lora", take(&C.enc_lora)),
            ("taps", take(&C.enc_taps)),
        ];
        let enc_tot: f64 = enc.iter().map(|x| x.1).sum();
        let dec = [
            ("emb", take(&C.dec_emb)), ("sa_qkv", take(&C.dec_sa_qkv)), ("sa_attn", take(&C.dec_sa_attn)),
            ("sa_o", take(&C.dec_sa_o)), ("ca_q", take(&C.dec_ca_q)), ("ca_attn", take(&C.dec_ca_attn)),
            ("ca_o", take(&C.dec_ca_o)), ("ffn_gu", take(&C.dec_ffn_gu)), ("ffn_dn", take(&C.dec_ffn_dn)),
            ("lora", take(&C.dec_lora)), ("lm_proj", take(&C.dec_lm_proj)), ("lm_head", take(&C.dec_lm_head)),
            ("beam_sel", take(&C.dec_beam_sel)),
        ];
        let dec_tot: f64 = dec.iter().map(|x| x.1).sum();
        let steps = C.dec_steps.swap(0, Ordering::Relaxed);
        if enc_tot > 0.0 {
            eprint!("  [PROF {tag} ENC {enc_tot:.2}ms]");
            for (k, v) in enc { eprint!(" {k}={v:.2}({:.0}%)", 100.0 * v / enc_tot); }
            eprintln!();
        }
        if dec_tot > 0.0 {
            eprint!("  [PROF {tag} DEC {dec_tot:.2}ms/{steps}st]");
            for (k, v) in dec { eprint!(" {k}={v:.2}({:.0}%)", 100.0 * v / dec_tot); }
            eprintln!();
        }
    }
}

#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
mod prof {
    pub struct Counters {
        pub enc_emb: (), pub enc_quant: (), pub enc_qkv: (), pub enc_rope_kv: (), pub enc_attn: (),
        pub enc_o: (), pub enc_ffn_gu: (), pub enc_ffn_dn: (), pub enc_lora: (), pub enc_taps: (),
        pub dec_emb: (), pub dec_sa_qkv: (), pub dec_sa_attn: (), pub dec_sa_o: (), pub dec_ca_q: (),
        pub dec_ca_attn: (), pub dec_ca_o: (), pub dec_ffn_gu: (), pub dec_ffn_dn: (), pub dec_lora: (),
        pub dec_lm_proj: (), pub dec_lm_head: (), pub dec_beam_sel: (),
    }
    pub static C: Counters = Counters {
        enc_emb: (), enc_quant: (), enc_qkv: (), enc_rope_kv: (), enc_attn: (),
        enc_o: (), enc_ffn_gu: (), enc_ffn_dn: (), enc_lora: (), enc_taps: (),
        dec_emb: (), dec_sa_qkv: (), dec_sa_attn: (), dec_sa_o: (), dec_ca_q: (),
        dec_ca_attn: (), dec_ca_o: (), dec_ffn_gu: (), dec_ffn_dn: (), dec_lora: (),
        dec_lm_proj: (), dec_lm_head: (), dec_beam_sel: (),
    };
    #[inline(always)]
    pub fn mark() -> Option<()> { None }
    #[inline(always)]
    pub fn add(_: &(), _: Option<()>) {}
}

pub fn dump_profile(tag: &str) {
    #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
    prof::dump_and_reset(tag);
    #[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
    let _ = tag;
}

struct RopeCache {
    cos: Vec<f32>,
    sin: Vec<f32>,
    half_dim: usize,
    max_len: usize,
}

impl RopeCache {
    fn new(head_dim: usize, max_len: usize) -> Self {
        let half = head_dim / 2;
        let ml = max_len.max(1);
        let mut cos = vec![0.0f32; ml * half];
        let mut sin = vec![0.0f32; ml * half];
        for pos in 0..ml {
            for i in 0..half {
                let inv_freq = 1.0f32 / (10000.0f32.powf((2 * i) as f32 / (head_dim as f32)));
                let angle = (pos as f32) * inv_freq;
                cos[pos * half + i] = angle.cos();
                sin[pos * half + i] = angle.sin();
            }
        }
        Self { cos, sin, half_dim: half, max_len: ml }
    }

    #[inline(always)]
    fn get(&self, pos: usize) -> (&[f32], &[f32]) {
        let p = pos.min(self.max_len - 1);
        let o = p * self.half_dim;
        (&self.cos[o..o + self.half_dim], &self.sin[o..o + self.half_dim])
    }
}

struct EncLayerWeights {
    norm1: Option<Vec<f32>>,
    norm2: Option<Vec<f32>>,
    q_proj: LinearMat,
    k_proj: LinearMat,
    v_proj: LinearMat,
    o_proj: LinearMat,
    q_norm: Option<Vec<f32>>,
    k_norm: Option<Vec<f32>>,
    w_gate: LinearMat,
    w_up: LinearMat,
    w_down: LinearMat,
}

struct DecLayerWeights {
    norm1: Option<Vec<f32>>,
    norm2: Option<Vec<f32>>,
    norm3: Option<Vec<f32>>,
    sa_q: LinearMat,
    sa_k: LinearMat,
    sa_v: LinearMat,
    sa_o: LinearMat,
    sa_q_norm: Option<Vec<f32>>,
    sa_k_norm: Option<Vec<f32>>,
    ca_q: LinearMat,
    ca_k: LinearMat,
    ca_v: LinearMat,
    ca_o: LinearMat,
    ca_q_norm: Option<Vec<f32>>,
    ca_k_norm: Option<Vec<f32>>,
    w_gate: LinearMat,
    w_up: LinearMat,
    w_down: LinearMat,
}

struct DepthLoRA {
    norm: Vec<f32>,
    down: LinearMat,
    up: LinearMat,
}

impl DepthLoRA {
    /// Apply `x += up(silu(down(rms_norm(x))))` across `m` rows of width `d_model`.
    fn apply(&self, x: &mut [f32], m: usize, dm: usize, h_buf: &mut [f32], rank_buf: &mut [f32], out_buf: &mut [f32]) {
        let r_dim = self.down.rows();
        for t in 0..m {
            rms_norm(&x[t * dm..(t + 1) * dm], &self.norm, NORM_EPS, &mut h_buf[t * dm..(t + 1) * dm]);
        }
        self.down.gemm(&h_buf[..m * dm], m, &mut rank_buf[..m * r_dim]);
        silu_inplace(&mut rank_buf[..m * r_dim]);
        self.up.gemm(&rank_buf[..m * r_dim], m, &mut out_buf[..m * dm]);
        add_inplace(&mut x[..m * dm], &out_buf[..m * dm]);
    }

    /// Single-row `DepthLoRA` for zero-barrier per-beam parallel execution inside the persistent decoder team.
    /// Zero `ActRows` stack copies + fused `rms_norm`+`quantize` for `down`!
    #[inline(never)]
    fn apply_row(&self, x_row: &mut [f32], rank_row: &mut [f32], out_row: &mut [f32]) {
        let r_dim = self.down.rows();
        self.down.gemm_rms_row1(x_row, &self.norm, NORM_EPS, &mut rank_row[..r_dim]);
        silu_inplace(&mut rank_row[..r_dim]);
        self.up.gemm_row1(&rank_row[..r_dim], out_row);
        add_inplace(x_row, out_row);
    }
}

/// Loaded shared core (`core.ttpack`): shared encoder layers `4..13` + shared decoder layers `0..4`.
/// Read-only and thread-safe (`Arc<SharedCore>` can be shared across all language pairs!).
pub struct SharedCore {
    pub cfg: ModelConfig,
    enc_layers: Vec<EncLayerWeights>,
    dec_layers: Vec<DecLayerWeights>,
}

/// Source-language input pack (`<src>_in.ttpack`).
pub struct LangEncoder {
    pub cfg: ModelConfig,
    pub tokenizer: Tokenizer,
    emb_scale: f32,
    token_emb: RawEmb,
    emb_in_proj: LinearMat,
    priv_layers: Vec<EncLayerWeights>,
    final_norm: Vec<f32>,
    lang_norms: Vec<[Vec<f32>; 2]>,
    lang_loras: Vec<DepthLoRA>,
    rope: RopeCache,
}

/// Target-language output pack (`<tgt>_out.ttpack`).
pub struct LangDecoder {
    pub cfg: ModelConfig,
    pub tokenizer: Tokenizer,
    emb_scale: f32,
    token_emb: LinearMat,
    emb_in_proj: LinearMat,
    emb_out_proj: LinearMat,
    priv_layers: Vec<DecLayerWeights>,
    final_norm: Vec<f32>,
    depth_weights: Vec<Vec<f32>>,
    dec_ctrl_emb: Vec<f32>,
    dec_ctrl_layer_emb: Option<Vec<f32>>,
    lang_norms: Vec<[Vec<f32>; 3]>,
    lang_loras: Vec<DepthLoRA>,
    rope: RopeCache,
}

fn take_mat(map: &mut BTreeMap<String, LinearMat>, name: &str) -> Result<LinearMat, String> {
    map.remove(name).ok_or_else(|| cat2("missing matrix tensor: ", name))
}

fn take_vec(map: &mut BTreeMap<String, Vec<f32>>, name: &str) -> Result<Vec<f32>, String> {
    map.remove(name).ok_or_else(|| cat2("missing vector tensor: ", name))
}

fn check_vec_len(v: &[f32], expected: usize, name: &str) -> Result<(), String> {
    if v.len() != expected {
        return Err(cat2("invalid vector length: ", name));
    }
    Ok(())
}

fn check_mat_shape(m: &LinearMat, rows: usize, cols: usize, name: &str) -> Result<(), String> {
    if m.rows() != rows || m.cols() != cols {
        return Err(cat2("invalid matrix shape: ", name));
    }
    let g = m.group_size();
    if g != 0 && (g > 64 || g % 16 != 0 || cols % g != 0) {
        return Err(cat2("invalid matrix group size: ", name));
    }
    Ok(())
}

fn validate_enc_layer(layer: &EncLayerWeights, cfg: &ModelConfig, has_norms: bool) -> Result<(), String> {
    let dm = cfg.d_model;
    let dff = cfg.d_ff;
    let hd = dm / cfg.n_heads;
    let kv_dim = cfg.enc_kv_heads * hd;
    if has_norms {
        check_vec_len(layer.norm1.as_deref().unwrap_or(&[]), dm, "enc.norm1")?;
        check_vec_len(layer.norm2.as_deref().unwrap_or(&[]), dm, "enc.norm2")?;
    }
    if cfg.use_qk_norm {
        check_vec_len(layer.q_norm.as_deref().unwrap_or(&[]), hd, "enc.q_norm")?;
        check_vec_len(layer.k_norm.as_deref().unwrap_or(&[]), hd, "enc.k_norm")?;
    }
    check_mat_shape(&layer.q_proj, dm, dm, "enc.q_proj")?;
    check_mat_shape(&layer.k_proj, kv_dim, dm, "enc.k_proj")?;
    check_mat_shape(&layer.v_proj, kv_dim, dm, "enc.v_proj")?;
    check_mat_shape(&layer.o_proj, dm, dm, "enc.o_proj")?;
    check_mat_shape(&layer.w_gate, dff, dm, "enc.w_gate")?;
    check_mat_shape(&layer.w_up, dff, dm, "enc.w_up")?;
    check_mat_shape(&layer.w_down, dm, dff, "enc.w_down")?;
    Ok(())
}

fn validate_dec_layer(layer: &DecLayerWeights, cfg: &ModelConfig, has_norms: bool) -> Result<(), String> {
    let dm = cfg.d_model;
    let dff = cfg.d_ff;
    let hd = dm / cfg.n_heads;
    let kv_dim = cfg.dec_kv_heads * hd;
    let ckv_dim = cfg.cross_kv_heads * hd;
    if has_norms {
        check_vec_len(layer.norm1.as_deref().unwrap_or(&[]), dm, "dec.norm1")?;
        check_vec_len(layer.norm2.as_deref().unwrap_or(&[]), dm, "dec.norm2")?;
        check_vec_len(layer.norm3.as_deref().unwrap_or(&[]), dm, "dec.norm3")?;
    }
    if cfg.use_qk_norm {
        check_vec_len(layer.sa_q_norm.as_deref().unwrap_or(&[]), hd, "dec.sa_q_norm")?;
        check_vec_len(layer.sa_k_norm.as_deref().unwrap_or(&[]), hd, "dec.sa_k_norm")?;
        check_vec_len(layer.ca_q_norm.as_deref().unwrap_or(&[]), hd, "dec.ca_q_norm")?;
        check_vec_len(layer.ca_k_norm.as_deref().unwrap_or(&[]), hd, "dec.ca_k_norm")?;
    }
    check_mat_shape(&layer.sa_q, dm, dm, "dec.sa_q")?;
    check_mat_shape(&layer.sa_k, kv_dim, dm, "dec.sa_k")?;
    check_mat_shape(&layer.sa_v, kv_dim, dm, "dec.sa_v")?;
    check_mat_shape(&layer.sa_o, dm, dm, "dec.sa_o")?;
    check_mat_shape(&layer.ca_q, dm, dm, "dec.ca_q")?;
    check_mat_shape(&layer.ca_k, ckv_dim, dm, "dec.ca_k")?;
    check_mat_shape(&layer.ca_v, ckv_dim, dm, "dec.ca_v")?;
    check_mat_shape(&layer.ca_o, dm, dm, "dec.ca_o")?;
    check_mat_shape(&layer.w_gate, dff, dm, "dec.w_gate")?;
    check_mat_shape(&layer.w_up, dff, dm, "dec.w_up")?;
    check_mat_shape(&layer.w_down, dm, dff, "dec.w_down")?;
    Ok(())
}

fn validate_lora(lora: &DepthLoRA, cfg: &ModelConfig, tag: &str) -> Result<(), String> {
    let dm = cfg.d_model;
    let r = lora.down.rows();
    if r == 0 || r > cfg.lora_rank.max(1) {
        return Err(cat2("invalid lora rank: ", tag));
    }
    check_vec_len(&lora.norm, dm, tag)?;
    check_mat_shape(&lora.down, r, dm, tag)?;
    check_mat_shape(&lora.up, dm, r, tag)?;
    Ok(())
}

fn parse_enc_layer(
    mats: &mut BTreeMap<String, LinearMat>,
    vecs: &mut BTreeMap<String, Vec<f32>>,
    li: usize,
    has_norms: bool,
    use_qk_norm: bool,
) -> Result<EncLayerWeights, String> {
    let p = cat_idx("enc_layers.", li, "");
    Ok(EncLayerWeights {
        norm1: if has_norms { Some(take_vec(vecs, &cat2(&p, ".norm1.weight"))?) } else { None },
        norm2: if has_norms { Some(take_vec(vecs, &cat2(&p, ".norm2.weight"))?) } else { None },
        q_proj: take_mat(mats, &cat2(&p, ".self_attn.q_proj.weight"))?,
        k_proj: take_mat(mats, &cat2(&p, ".self_attn.k_proj.weight"))?,
        v_proj: take_mat(mats, &cat2(&p, ".self_attn.v_proj.weight"))?,
        o_proj: take_mat(mats, &cat2(&p, ".self_attn.o_proj.weight"))?,
        q_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".self_attn.q_norm.weight"))?) } else { None },
        k_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".self_attn.k_norm.weight"))?) } else { None },
        w_gate: take_mat(mats, &cat2(&p, ".ffn.w_gate.weight"))?,
        w_up: take_mat(mats, &cat2(&p, ".ffn.w_up.weight"))?,
        w_down: take_mat(mats, &cat2(&p, ".ffn.w_down.weight"))?,
    })
}

fn parse_dec_layer(
    mats: &mut BTreeMap<String, LinearMat>,
    vecs: &mut BTreeMap<String, Vec<f32>>,
    li: usize,
    has_norms: bool,
    use_qk_norm: bool,
) -> Result<DecLayerWeights, String> {
    let p = cat_idx("dec_layers.", li, "");
    Ok(DecLayerWeights {
        norm1: if has_norms { Some(take_vec(vecs, &cat2(&p, ".norm1.weight"))?) } else { None },
        norm2: if has_norms { Some(take_vec(vecs, &cat2(&p, ".norm2.weight"))?) } else { None },
        norm3: if has_norms { Some(take_vec(vecs, &cat2(&p, ".norm3.weight"))?) } else { None },
        sa_q: take_mat(mats, &cat2(&p, ".self_attn.q_proj.weight"))?,
        sa_k: take_mat(mats, &cat2(&p, ".self_attn.k_proj.weight"))?,
        sa_v: take_mat(mats, &cat2(&p, ".self_attn.v_proj.weight"))?,
        sa_o: take_mat(mats, &cat2(&p, ".self_attn.o_proj.weight"))?,
        sa_q_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".self_attn.q_norm.weight"))?) } else { None },
        sa_k_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".self_attn.k_norm.weight"))?) } else { None },
        ca_q: take_mat(mats, &cat2(&p, ".cross_attn.q_proj.weight"))?,
        ca_k: take_mat(mats, &cat2(&p, ".cross_attn.k_proj.weight"))?,
        ca_v: take_mat(mats, &cat2(&p, ".cross_attn.v_proj.weight"))?,
        ca_o: take_mat(mats, &cat2(&p, ".cross_attn.o_proj.weight"))?,
        ca_q_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".cross_attn.q_norm.weight"))?) } else { None },
        ca_k_norm: if use_qk_norm { Some(take_vec(vecs, &cat2(&p, ".cross_attn.k_norm.weight"))?) } else { None },
        w_gate: take_mat(mats, &cat2(&p, ".ffn.w_gate.weight"))?,
        w_up: take_mat(mats, &cat2(&p, ".ffn.w_up.weight"))?,
        w_down: take_mat(mats, &cat2(&p, ".ffn.w_down.weight"))?,
    })
}

fn is_1d_tensor(name: &str) -> bool {
    name.ends_with("norm.weight")
        || name.ends_with("norm1.weight")
        || name.ends_with("norm2.weight")
        || name.ends_with("norm3.weight")
        || name.ends_with("_norm.weight")
        || name.contains("lang_norms.")
        || name == "depth_logits"
        || name == "dec_ctrl_emb"
        || name == "dec_ctrl_layer_emb"
}

impl SharedCore {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut src = Source::Bytes(bytes, 0);
        Self::from_source(&mut src)
    }

    #[cfg(feature = "std")]
    pub fn from_file(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        let f = std::fs::File::open(path).map_err(|_| String::from("open shared core failed"))?;
        let mut src = Source::File(std::io::BufReader::with_capacity(64 * 1024, f));
        Self::from_source(&mut src)
    }

    #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
    pub fn from_cfile(path: &core::ffi::CStr) -> Result<Self, String> {
        let mut src = Source::CFile(CFileReader::open(path)?);
        Self::from_source(&mut src)
    }

    fn from_source(src: &mut Source<'_>) -> Result<Self, String> {
        let hdr = read_header(src, false)?;
        if hdr.cfg.kind != PackKind::SharedCore {
            return Err(String::from("expected SharedCore pack"));
        }
        let mut mats = BTreeMap::new();
        let mut vecs = BTreeMap::new();
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        {
            enum Decoded {
                Vec(String, Vec<f32>),
                Mat(String, LinearMat),
            }
            let nw = std::thread::available_parallelism()
                .map(|v| v.get().saturating_sub(1).clamp(1, 3))
                .unwrap_or(3);
            let items = stream_tensors_parallel(src, hdr.n_tensors, nw, |meta, raw| {
                if is_1d_tensor(&meta.name) {
                    Ok(Decoded::Vec(meta.name.clone(), decode_f32_vec(&meta, raw)?))
                } else {
                    Ok(Decoded::Mat(meta.name.clone(), decode_linear_mat(&meta, raw)?))
                }
            })?;
            for item in items {
                match item {
                    Decoded::Vec(k, v) => { vecs.insert(k, v); }
                    Decoded::Mat(k, m) => { mats.insert(k, m); }
                }
            }
        }
        #[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
        stream_tensors(src, hdr.n_tensors, |meta, raw| {
            if is_1d_tensor(&meta.name) {
                vecs.insert(meta.name.clone(), decode_f32_vec(&meta, raw)?);
            } else {
                mats.insert(meta.name.clone(), decode_linear_mat(&meta, raw)?);
            }
            Ok(())
        })?;

        let cfg = hdr.cfg;
        let enc_start = cfg.enc_layers - cfg.shared_enc;
        let mut enc_layers = Vec::with_capacity(cfg.shared_enc);
        for li in enc_start..cfg.enc_layers {
            let layer = parse_enc_layer(&mut mats, &mut vecs, li, false, cfg.use_qk_norm)?;
            validate_enc_layer(&layer, &cfg, false)?;
            enc_layers.push(layer);
        }
        let mut dec_layers = Vec::with_capacity(cfg.shared_dec);
        for li in 0..cfg.shared_dec {
            let layer = parse_dec_layer(&mut mats, &mut vecs, li, false, cfg.use_qk_norm)?;
            validate_dec_layer(&layer, &cfg, false)?;
            dec_layers.push(layer);
        }
        Ok(Self { cfg, enc_layers, dec_layers })
    }
}

impl LangEncoder {
    pub fn from_bytes(emb_bytes: &[u8], in_bytes: &[u8]) -> Result<Self, String> {
        let mut emb_src = Source::Bytes(emb_bytes, 0);
        let mut in_src = Source::Bytes(in_bytes, 0);
        Self::from_source(&mut emb_src, &mut in_src)
    }

    #[cfg(feature = "std")]
    pub fn from_file(
        emb_path: impl AsRef<std::path::Path>,
        in_path: impl AsRef<std::path::Path>,
    ) -> Result<Self, String> {
        let fe = std::fs::File::open(emb_path).map_err(|_| String::from("open lang emb failed"))?;
        let fi = std::fs::File::open(in_path).map_err(|_| String::from("open lang in failed"))?;
        let mut emb_src = Source::File(std::io::BufReader::with_capacity(64 * 1024, fe));
        let mut in_src = Source::File(std::io::BufReader::with_capacity(64 * 1024, fi));
        Self::from_source(&mut emb_src, &mut in_src)
    }

    #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
    pub fn from_cfile(emb_path: &core::ffi::CStr, in_path: &core::ffi::CStr) -> Result<Self, String> {
        let mut emb_src = Source::CFile(CFileReader::open(emb_path)?);
        let mut in_src = Source::CFile(CFileReader::open(in_path)?);
        Self::from_source(&mut emb_src, &mut in_src)
    }

    fn from_source(emb_src: &mut Source<'_>, in_src: &mut Source<'_>) -> Result<Self, String> {
        let emb_hdr = read_header(emb_src, true)?;
        if emb_hdr.cfg.kind != PackKind::LangEmb {
            return Err(String::from("expected LangEmb pack (<lang>.ttpack)"));
        }
        let mut tokenizer = Tokenizer::from_arena(
            emb_hdr.piece_arena,
            emb_hdr.piece_offs,
            emb_hdr.scores,
            true,
        );
        tokenizer.set_nmt_nfkc(emb_hdr.cfg.spm_nmt_nfkc);
        let mut token_emb: Option<RawEmb> = None;
        let mut mats = BTreeMap::new();
        let mut vecs = BTreeMap::new();
        stream_tensors(emb_src, emb_hdr.n_tensors, |meta, raw| {
            if meta.name == "token_emb.weight" {
                token_emb = Some(decode_raw_emb(&meta, raw)?);
            } else if is_1d_tensor(&meta.name) {
                vecs.insert(meta.name.clone(), decode_f32_vec(&meta, raw)?);
            } else {
                mats.insert(meta.name.clone(), decode_linear_mat(&meta, raw)?);
            }
            Ok(())
        })?;

        let hdr = read_header(in_src, false)?;
        if hdr.cfg.kind != PackKind::LangEnc {
            return Err(String::from("expected LangEnc pack (<lang>_in.ttpack)"));
        }
        if emb_hdr.cfg.lang != hdr.cfg.lang
            || emb_hdr.cfg.vocab_size != hdr.cfg.vocab_size
            || emb_hdr.cfg.d_emb != hdr.cfg.d_emb
            || emb_hdr.cfg.d_model != hdr.cfg.d_model
        {
            return Err(String::from("language/config mismatch between <lang> and <lang>_in packs"));
        }
        stream_tensors(in_src, hdr.n_tensors, |meta, raw| {
            if is_1d_tensor(&meta.name) {
                vecs.insert(meta.name.clone(), decode_f32_vec(&meta, raw)?);
            } else {
                mats.insert(meta.name.clone(), decode_linear_mat(&meta, raw)?);
            }
            Ok(())
        })?;

        let cfg = hdr.cfg;
        let enc_shared_start = cfg.enc_layers - cfg.shared_enc;
        let token_emb = token_emb.ok_or_else(|| String::from("missing token_emb.weight"))?;
        if token_emb.rows() != cfg.vocab_size || token_emb.cols() != cfg.d_emb {
            return Err(String::from("invalid encoder token_emb shape"));
        }
        let emb_in_proj = take_mat(&mut mats, "emb_in_proj.weight")?;
        check_mat_shape(&emb_in_proj, cfg.d_model, cfg.d_emb, "enc.emb_in_proj")?;
        let final_norm = take_vec(&mut vecs, "enc_final_norm.weight")?;
        check_vec_len(&final_norm, cfg.d_model, "enc_final_norm")?;

        let mut priv_layers = Vec::with_capacity(enc_shared_start);
        for li in 0..enc_shared_start {
            let layer = parse_enc_layer(&mut mats, &mut vecs, li, true, cfg.use_qk_norm)?;
            validate_enc_layer(&layer, &cfg, true)?;
            priv_layers.push(layer);
        }

        let mut lang_norms = Vec::with_capacity(cfg.shared_enc);
        let mut lang_loras = Vec::with_capacity(cfg.shared_enc);
        for si in 0..cfg.shared_enc {
            let n0 = take_vec(&mut vecs, &cat_idx("enc_lang_norms.", si, ".0.weight"))?;
            let n1 = take_vec(&mut vecs, &cat_idx("enc_lang_norms.", si, ".1.weight"))?;
            check_vec_len(&n0, cfg.d_model, "enc_lang_norms.0")?;
            check_vec_len(&n1, cfg.d_model, "enc_lang_norms.1")?;
            lang_norms.push([n0, n1]);
            let lora = DepthLoRA {
                norm: take_vec(&mut vecs, &cat_idx("enc_lang_loras.", si, ".norm.weight"))?,
                down: take_mat(&mut mats, &cat_idx("enc_lang_loras.", si, ".down.weight"))?,
                up: take_mat(&mut mats, &cat_idx("enc_lang_loras.", si, ".up.weight"))?,
            };
            validate_lora(&lora, &cfg, "enc_lang_lora")?;
            lang_loras.push(lora);
        }

        let head_dim = cfg.d_model / cfg.n_heads;
        let rope = RopeCache::new(head_dim, cfg.max_len);
        Ok(Self {
            emb_scale: (cfg.d_model as f32).sqrt(),
            cfg,
            tokenizer,
            token_emb,
            emb_in_proj,
            priv_layers,
            final_norm,
            lang_norms,
            lang_loras,
            rope,
        })
    }

    fn tap_indices(&self) -> Vec<usize> {
        if !self.cfg.mix_depth || self.cfg.enc_layers <= 1 {
            return Vec::new();
        }
        let nt = self.cfg.mix_depth_taps.max(2);
        let l = self.cfg.enc_layers;
        (1..nt).map(|k| ((k * l) / nt).clamp(1, l - 1)).collect()
    }

    /// Encode `src_ids` of length `S` into normalized taps (`Vec<Vec<f32>>`, each `S * d_model`).
    pub fn encode(&self, core: &SharedCore, src_ids: &[u32]) -> Vec<Vec<f32>> {
        let s = src_ids.len().min(self.cfg.max_len);
        if s == 0 {
            return Vec::new();
        }
        let src_ids = &src_ids[..s];
        let dm = self.cfg.d_model;
        let de = self.cfg.d_emb;
        let nh = self.cfg.n_heads;
        let nkv = self.cfg.enc_kv_heads;
        let n_rep = nh / nkv;
        let hd = dm / nh;
        let kv_dim = nkv * hd;
        let dff = self.cfg.d_ff;
        let enc_shared_start = self.cfg.enc_layers - self.cfg.shared_enc;
        let inv_sqrt_hd = 1.0f32 / (hd as f32).sqrt();

        // 1. Factorized token embeddings
        let tp = prof::mark();
        let mut emb_seq = pool::any(s * de);
        for (t, &tid) in src_ids.iter().enumerate() {
            if tid == PAD_ID {
                emb_seq[t * de..(t + 1) * de].fill(0.0);
            } else {
                self.token_emb.lookup(tid as usize, &mut emb_seq[t * de..(t + 1) * de]);
            }
        }
        let mut x = pool::any(s * dm);
        self.emb_in_proj.gemm(&emb_seq[..s * de], s, &mut x[..s * dm]);
        pool::give(emb_seq);
        let scale = self.emb_scale;
        for v in &mut x[..s * dm] {
            *v *= scale;
        }
        prof::add(&prof::C.enc_emb, tp);

        // Reusable layer buffers from pool
        let mut h = pool::any(s * dm);
        let mut q = pool::any(s * dm);
        let mut k = pool::any(s * kv_dim);
        let mut v = pool::any(s * kv_dim);
        let mut k_hm = vec![0u16; nkv * s * hd];
        let mut v_hm = vec![0u16; nkv * s * hd];
        let mut attn_out = pool::any(s * dm);
        let mut proj_out = pool::any(s * dm);
        let mut lora_r = pool::any(s * self.cfg.lora_rank.max(1));

        let tap_set = self.tap_indices();
        let mut taps: Vec<Vec<f32>> = Vec::with_capacity(self.cfg.mix_depth_taps);
        let use_int = path() != Path::F32;

        for li in 0..self.cfg.enc_layers {
            let is_shared = li >= enc_shared_start;
            let si = li.saturating_sub(enc_shared_start);
            let layer = if is_shared { &core.enc_layers[si] } else { &self.priv_layers[li] };
            let n1: &[f32] = if is_shared { &self.lang_norms[si][0] } else { layer.norm1.as_deref().unwrap_or(&self.final_norm) };
            let n2: &[f32] = if is_shared { &self.lang_norms[si][1] } else { layer.norm2.as_deref().unwrap_or(&self.final_norm) };

            // --- Self-Attention (fused parallel RMSNorm + Quantize!) ---
            let tp = prof::mark();
            let act_qkv = if use_int && layer.q_proj.group_size() > 0 {
                Some(ActRows::rms_norm_and_quantize(&x[..s * dm], n1, NORM_EPS, s, dm, layer.q_proj.group_size()))
            } else {
                for t in 0..s {
                    rms_norm(&x[t * dm..(t + 1) * dm], n1, NORM_EPS, &mut h[t * dm..(t + 1) * dm]);
                }
                None
            };
            prof::add(&prof::C.enc_quant, tp);
            let tp = prof::mark();
            gemm_qkv_fused(
                &layer.q_proj,
                &layer.k_proj,
                &layer.v_proj,
                &h[..s * dm],
                act_qkv.as_ref(),
                s,
                &mut q[..s * dm],
                &mut k[..s * kv_dim],
                &mut v[..s * kv_dim],
            );
            if let Some(a) = act_qkv {
                a.release();
            }
            prof::add(&prof::C.enc_qkv, tp);

            // Parallel QK-Norm + RoPE + head-major FP16 K/V transpose!
            let tp = prof::mark();
            let qn_ref = layer.q_norm.as_deref();
            let kn_ref = layer.k_norm.as_deref();
            let v_ref = &v[..s * kv_dim];
            if s >= 16 && par::threads() > 1 {
                struct U16Ptr(*mut u16);
                unsafe impl Send for U16Ptr {}
                unsafe impl Sync for U16Ptr {}
                impl U16Ptr { #[inline(always)] fn ptr(&self) -> *mut u16 { self.0 } }
                let eff_rp = par::threads().min(s);
                let base = s / eff_rp;
                let rem = s % eff_rp;
                let qp = OutPtr(q.as_mut_ptr());
                let kp = OutPtr(k.as_mut_ptr());
                let khp = U16Ptr(k_hm.as_mut_ptr());
                let vhp = U16Ptr(v_hm.as_mut_ptr());
                par::run_capped(eff_rp, eff_rp, &|ti| {
                    let t0 = ti * base + ti.min(rem);
                    let t1 = t0 + base + usize::from(ti < rem);
                    for t in t0..t1 {
                        let (cos, sin) = self.rope.get(t);
                        for head in 0..nh {
                            let off = t * dm + head * hd;
                            let qh = unsafe { core::slice::from_raw_parts_mut(qp.ptr().add(off), hd) };
                            if let Some(qn) = qn_ref {
                                rms_norm_inplace(qh, qn, NORM_EPS);
                            }
                            apply_rope_inplace(qh, cos, sin);
                        }
                        for kvh in 0..nkv {
                            let off = t * kv_dim + kvh * hd;
                            let kh = unsafe { core::slice::from_raw_parts_mut(kp.ptr().add(off), hd) };
                            if let Some(kn) = kn_ref {
                                rms_norm_inplace(kh, kn, NORM_EPS);
                            }
                            apply_rope_inplace(kh, cos, sin);
                            let dst = (kvh * s + t) * hd;
                            unsafe {
                                f32_slice_to_f16(kh, core::slice::from_raw_parts_mut(khp.ptr().add(dst), hd));
                                f32_slice_to_f16(&v_ref[off..off + hd], core::slice::from_raw_parts_mut(vhp.ptr().add(dst), hd));
                            }
                        }
                    }
                });
            } else {
                for t in 0..s {
                    let (cos, sin) = self.rope.get(t);
                    for head in 0..nh {
                        let off = t * dm + head * hd;
                        if let Some(qn) = qn_ref {
                            rms_norm_inplace(&mut q[off..off + hd], qn, NORM_EPS);
                        }
                        apply_rope_inplace(&mut q[off..off + hd], cos, sin);
                    }
                    for kvh in 0..nkv {
                        let off = t * kv_dim + kvh * hd;
                        if let Some(kn) = kn_ref {
                            rms_norm_inplace(&mut k[off..off + hd], kn, NORM_EPS);
                        }
                        apply_rope_inplace(&mut k[off..off + hd], cos, sin);
                        let dst = (kvh * s + t) * hd;
                        f32_slice_to_f16(&k[off..off + hd], &mut k_hm[dst..dst + hd]);
                        f32_slice_to_f16(&v_ref[off..off + hd], &mut v_hm[dst..dst + hd]);
                    }
                }
            }
            prof::add(&prof::C.enc_rope_kv, tp);

            // Full bidirectional head-major FP16 self-attention:
            // Head-outer + 4-query batched FHM (`attn_cross_f16_batch4`) keeps each head's K/V hot in L1,
            // streams K 4x fewer times, and runs lock-free across (head, t_tile) with bit-identical determinism!
            let tp = prof::mark();
            let q_ref = &q[..s * dm];
            let kh_ref = &k_hm;
            let vh_ref = &v_hm;
            let t_tile = if s >= 64 { 32 } else { s.max(1) }; // Fixed multiple-of-4 tile -> 100% thread-invariant!
            let n_tiles = s.div_ceil(t_tile);
            let n_tasks = nh * n_tiles;
            let run_enc_task = |task: usize, ao_all: &mut [f32]| {
                let head = task / n_tiles;
                let tile = task % n_tiles;
                let t0 = tile * t_tile;
                let t1 = (t0 + t_tile).min(s);
                let kvh = head / n_rep;
                let base = kvh * s * hd;
                let kh = &kh_ref[base..base + s * hd];
                let vh = &vh_ref[base..base + s * hd];
                let h_off = head * hd;
                let mut t = t0;
                while t + 4 <= t1 {
                    let q0 = &q_ref[t * dm + h_off..t * dm + h_off + hd];
                    let q1 = &q_ref[(t + 1) * dm + h_off..(t + 1) * dm + h_off + hd];
                    let q2 = &q_ref[(t + 2) * dm + h_off..(t + 2) * dm + h_off + hd];
                    let q3 = &q_ref[(t + 3) * dm + h_off..(t + 3) * dm + h_off + hd];
                    let (o0, o1, o2, o3) = unsafe {
                        let p = ao_all.as_mut_ptr();
                        (
                            core::slice::from_raw_parts_mut(p.add(t * dm + h_off), hd),
                            core::slice::from_raw_parts_mut(p.add((t + 1) * dm + h_off), hd),
                            core::slice::from_raw_parts_mut(p.add((t + 2) * dm + h_off), hd),
                            core::slice::from_raw_parts_mut(p.add((t + 3) * dm + h_off), hd),
                        )
                    };
                    attn_cross_f16_batch4(q0, q1, q2, q3, kh, vh, s, hd, inv_sqrt_hd, o0, o1, o2, o3);
                    t += 4;
                }
                if t < t1 {
                    let mut stack_s = [0.0f32; 512];
                    let mut heap_s: Vec<f32> = Vec::new();
                    let scores: &mut [f32] = if s <= 512 {
                        &mut stack_s[..s]
                    } else {
                        heap_s.resize(s, 0.0);
                        &mut heap_s
                    };
                    while t < t1 {
                        let qh = &q_ref[t * dm + h_off..t * dm + h_off + hd];
                        attn_scores_f16(qh, kh, s, hd, inv_sqrt_hd, scores);
                        softmax_inplace(scores);
                        let oh = &mut ao_all[t * dm + h_off..t * dm + h_off + hd];
                        attn_weighted_sum_f16(scores, vh, s, hd, oh);
                        t += 1;
                    }
                }
            };
            {
                let eff_attn = if s >= 12 { par::threads().min(n_tasks) } else { 1 };
                if eff_attn > 1 {
                    let out_p = OutPtr(attn_out.as_mut_ptr());
                    par::run_capped(n_tasks, eff_attn, &|task| {
                        let ao = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), s * dm) };
                        run_enc_task(task, ao);
                    });
                } else {
                    for task in 0..n_tasks {
                        run_enc_task(task, &mut attn_out[..s * dm]);
                    }
                }
            }
            prof::add(&prof::C.enc_attn, tp);

            let tp = prof::mark();
            layer.o_proj.gemm(&attn_out[..s * dm], s, &mut proj_out[..s * dm]);
            add_inplace(&mut x[..s * dm], &proj_out[..s * dm]);
            prof::add(&prof::C.enc_o, tp);

            // --- FFN (SwiGLU) ---
            let tp = prof::mark();
            let act_ffn = if use_int && layer.w_up.group_size() > 0 {
                Some(ActRows::rms_norm_and_quantize(&x[..s * dm], n2, NORM_EPS, s, dm, layer.w_up.group_size()))
            } else {
                for t in 0..s {
                    rms_norm(&x[t * dm..(t + 1) * dm], n2, NORM_EPS, &mut h[t * dm..(t + 1) * dm]);
                }
                None
            };
            prof::add(&prof::C.enc_quant, tp);
            let tp = prof::mark();
            {
                let w_gate = &layer.w_gate;
                let act_down = act_ffn
                    .as_ref()
                    .and_then(|a| gemm_swiglu_quantize_fused(w_gate, &layer.w_up, a, layer.w_down.group_size()));
                if let Some(a_down) = act_down {
                    if let Some(a) = act_ffn {
                        a.release();
                    }
                    prof::add(&prof::C.enc_ffn_gu, tp);
                    let tp = prof::mark();
                    layer.w_down.gemm_shared(&[], Some(&a_down), s, &mut proj_out[..s * dm]);
                    a_down.release();
                    add_inplace(&mut x[..s * dm], &proj_out[..s * dm]);
                    prof::add(&prof::C.enc_ffn_dn, tp);
                } else {
                    let mut gate_seq = pool::any(s * dff);
                    let mut up_seq = pool::any(s * dff);
                    gemm_swiglu_fused(
                        w_gate,
                        &layer.w_up,
                        &h[..s * dm],
                        act_ffn.as_ref(),
                        s,
                        &mut gate_seq[..s * dff],
                        &mut up_seq[..s * dff],
                    );
                    if let Some(a) = act_ffn {
                        a.release();
                    }
                    prof::add(&prof::C.enc_ffn_gu, tp);
                    let tp = prof::mark();
                    layer.w_down.gemm(&gate_seq[..s * dff], s, &mut proj_out[..s * dm]);
                    pool::give(gate_seq);
                    pool::give(up_seq);
                    add_inplace(&mut x[..s * dm], &proj_out[..s * dm]);
                    prof::add(&prof::C.enc_ffn_dn, tp);
                }
            }

            // --- Per-language DepthLoRA on shared layers ---
            if is_shared {
                let tp = prof::mark();
                self.lang_loras[si].apply(&mut x, s, dm, &mut h, &mut lora_r, &mut proj_out);
                prof::add(&prof::C.enc_lora, tp);
            }

            // --- 5-tap depth routing collection ---
            if tap_set.contains(&(li + 1)) {
                let tp = prof::mark();
                let mut tap = vec![0.0f32; s * dm];
                for t in 0..s {
                    rms_norm(&x[t * dm..(t + 1) * dm], &self.final_norm, NORM_EPS, &mut tap[t * dm..(t + 1) * dm]);
                }
                taps.push(tap);
                prof::add(&prof::C.enc_taps, tp);
            }
        }

        // Final tap
        let mut final_tap = vec![0.0f32; s * dm];
        for t in 0..s {
            rms_norm(&x[t * dm..(t + 1) * dm], &self.final_norm, NORM_EPS, &mut final_tap[t * dm..(t + 1) * dm]);
        }
        taps.push(final_tap);

        pool::give(x);
        pool::give(h);
        pool::give(q);
        pool::give(k);
        pool::give(v);
        pool::give(attn_out);
        pool::give(proj_out);
        pool::give(lora_r);

        taps
    }
}

/// Precomputed Cross-Attention KV in head-major FP16 layout: `k[li][head * src_len * hd + pos * hd]`.
/// Shared via `Arc` across all beams (50% less RAM & bandwidth than F32)!
pub struct CrossKV {
    pub src_len: usize,
    pub ckv_heads: usize,
    pub head_dim: usize,
    pub k: Vec<Vec<u16>>, // [dec_layers][ckv_heads * src_len * hd]
    pub v: Vec<Vec<u16>>,
}

/// Flat contiguous head-major FP16 Self-KV cache for ONE beam across all decoder layers.
/// Layout: `((li * n_kv + kvh) * cap_steps + pos) * hd` in a SINGLE `Vec<u16>` (zero 80-Vec heap churn!).
#[derive(Clone)]
struct SelfKV {
    layers: usize,
    n_kv: usize,
    hd: usize,
    cap_steps: usize,
    k: Vec<u16>,
    v: Vec<u16>,
}

impl SelfKV {
    fn new(layers: usize, n_kv: usize, hd: usize, cap_steps: usize) -> Self {
        let cap = cap_steps.max(32);
        let total = layers * n_kv * cap * hd;
        Self {
            layers,
            n_kv,
            hd,
            cap_steps: cap,
            k: vec![0u16; total],
            v: vec![0u16; total],
        }
    }

    fn ensure_cap(&mut self, need_steps: usize) {
        if need_steps <= self.cap_steps {
            return;
        }
        let new_cap = (self.cap_steps * 2).max(need_steps);
        let slots = self.layers * self.n_kv;
        let old_stride = self.cap_steps * self.hd;
        let new_stride = new_cap * self.hd;
        let mut nk = vec![0u16; slots * new_stride];
        let mut nv = vec![0u16; slots * new_stride];
        for s in 0..slots {
            nk[s * new_stride..s * new_stride + old_stride]
                .copy_from_slice(&self.k[s * old_stride..(s + 1) * old_stride]);
            nv[s * new_stride..s * new_stride + old_stride]
                .copy_from_slice(&self.v[s * old_stride..(s + 1) * old_stride]);
        }
        self.k = nk;
        self.v = nv;
        self.cap_steps = new_cap;
    }

    /// Copy only the active prefix `0..used_steps` from `src` into `self` (ZERO allocation when `cap_steps >= used_steps`,
    /// parallelized across warm pool threads when `used_steps >= 48`!).
    fn copy_prefix_from(&mut self, src: &SelfKV, used_steps: usize) {
        self.ensure_cap(used_steps);
        let slots = self.layers * self.n_kv;
        let copy_len = used_steps * self.hd;
        let src_stride = src.cap_steps * src.hd;
        let dst_stride = self.cap_steps * self.hd;
        let eff = if used_steps >= 48 { par::threads().min(6).min(slots) } else { 1 };
        if eff > 1 {
            #[derive(Clone, Copy)]
            struct U16Ptr(*mut u16);
            unsafe impl Send for U16Ptr {}
            unsafe impl Sync for U16Ptr {}
            impl U16Ptr { #[inline(always)] fn p(self) -> *mut u16 { self.0 } }
            #[derive(Clone, Copy)]
            struct U16Const(*const u16);
            unsafe impl Send for U16Const {}
            unsafe impl Sync for U16Const {}
            impl U16Const { #[inline(always)] fn p(self) -> *const u16 { self.0 } }
            let dk = U16Ptr(self.k.as_mut_ptr());
            let dv = U16Ptr(self.v.as_mut_ptr());
            let sk = U16Const(src.k.as_ptr());
            let sv = U16Const(src.v.as_ptr());
            par::run_capped(eff, eff, &|tid| {
                let (s0, s1) = split_range(slots, tid, eff);
                for s in s0..s1 {
                    unsafe {
                        core::ptr::copy_nonoverlapping(sk.p().add(s * src_stride), dk.p().add(s * dst_stride), copy_len);
                        core::ptr::copy_nonoverlapping(sv.p().add(s * src_stride), dv.p().add(s * dst_stride), copy_len);
                    }
                }
            });
            return;
        }
        for s in 0..slots {
            self.k[s * dst_stride..s * dst_stride + copy_len]
                .copy_from_slice(&src.k[s * src_stride..s * src_stride + copy_len]);
            self.v[s * dst_stride..s * dst_stride + copy_len]
                .copy_from_slice(&src.v[s * src_stride..s * src_stride + copy_len]);
        }
    }

    #[inline(always)]
    fn write_step(&mut self, li: usize, kvh: usize, step: usize, k_f32: &[f32], v_f32: &[f32]) {
        let base = ((li * self.n_kv + kvh) * self.cap_steps + step) * self.hd;
        f32_slice_to_f16(k_f32, &mut self.k[base..base + self.hd]);
        f32_slice_to_f16(v_f32, &mut self.v[base..base + self.hd]);
    }

    #[inline(always)]
    fn head_kv(&self, li: usize, kvh: usize, len: usize) -> (&[u16], &[u16]) {
        let base = (li * self.n_kv + kvh) * self.cap_steps * self.hd;
        let n = len * self.hd;
        (&self.k[base..base + n], &self.v[base..base + n])
    }
}

/// Reusable scratch buffers for batched decode (`m = 1..=max_batch`).
struct DecodeScratch {
    max_b: usize,
    emb_rows: Vec<f32>,
    emb_f16: Vec<u16>,
    x: Vec<f32>,
    h: Vec<f32>,
    h_f16: Vec<u16>,
    q: Vec<f32>,
    k: Vec<f32>,
    v: Vec<f32>,
    attn_out: Vec<f32>,
    proj_out: Vec<f32>,
    lora_r: Vec<f32>,
    emb_h: Vec<f32>,
    act1_q: Vec<i8>,
    act1_sa: Vec<f32>,
    act2_q: Vec<i8>,
    act2_sa: Vec<f32>,
    logits: Vec<f32>,
}

impl DecodeScratch {
    fn new(cfg: &ModelConfig, max_b: usize, alloc_logits: bool) -> Self {
        let dm = cfg.d_model;
        let de = cfg.d_emb;
        let dff = cfg.d_ff;
        let hd = dm / cfg.n_heads;
        let kv_dim = cfg.dec_kv_heads * hd;
        let act1_k = dm.max(de);
        Self {
            max_b,
            emb_rows: vec![0.0; max_b * de],
            emb_f16: vec![0u16; max_b * de],
            x: vec![0.0; max_b * dm],
            h: vec![0.0; max_b * dm],
            h_f16: vec![0u16; max_b * dm],
            q: vec![0.0; max_b * dm],
            k: vec![0.0; max_b * kv_dim],
            v: vec![0.0; max_b * kv_dim],
            attn_out: vec![0.0; max_b * dm],
            proj_out: vec![0.0; max_b * dm],
            lora_r: vec![0.0; max_b * cfg.lora_rank.max(1)],
            emb_h: vec![0.0; max_b * de],
            act1_q: vec![0i8; max_b * act1_k],
            act1_sa: vec![0.0; max_b * (act1_k / 16).max(1)],
            act2_q: vec![0i8; max_b * dff],
            act2_sa: vec![0.0; max_b * (dff / 16).max(1)],
            logits: if alloc_logits { vec![0.0; max_b * cfg.vocab_size] } else { Vec::new() },
        }
    }
}

/// Stateful greedy / streaming decode session for one chunk.
pub struct DecodeState {
    pub step: usize,
    pub cross: Arc<CrossKV>,
    self_kv: SelfKV,
    ctrl_vec: Option<Vec<f32>>,
    ctrl_layer_vecs: Option<Vec<f32>>,
    scratch: DecodeScratch,
}

impl DecodeState {
    pub fn logits(&self) -> &[f32] {
        &self.scratch.logits
    }
}

impl LangDecoder {
    pub fn from_bytes(emb_bytes: &[u8], out_bytes: &[u8]) -> Result<Self, String> {
        let mut emb_src = Source::Bytes(emb_bytes, 0);
        let mut out_src = Source::Bytes(out_bytes, 0);
        Self::from_source(&mut emb_src, &mut out_src)
    }

    #[cfg(feature = "std")]
    pub fn from_file(
        emb_path: impl AsRef<std::path::Path>,
        out_path: impl AsRef<std::path::Path>,
    ) -> Result<Self, String> {
        let fe = std::fs::File::open(emb_path).map_err(|_| String::from("open lang emb failed"))?;
        let fo = std::fs::File::open(out_path).map_err(|_| String::from("open lang out failed"))?;
        let mut emb_src = Source::File(std::io::BufReader::with_capacity(64 * 1024, fe));
        let mut out_src = Source::File(std::io::BufReader::with_capacity(64 * 1024, fo));
        Self::from_source(&mut emb_src, &mut out_src)
    }

    #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
    pub fn from_cfile(emb_path: &core::ffi::CStr, out_path: &core::ffi::CStr) -> Result<Self, String> {
        let mut emb_src = Source::CFile(CFileReader::open(emb_path)?);
        let mut out_src = Source::CFile(CFileReader::open(out_path)?);
        Self::from_source(&mut emb_src, &mut out_src)
    }

    fn from_source(emb_src: &mut Source<'_>, out_src: &mut Source<'_>) -> Result<Self, String> {
        // Decoder NEVER encodes text -> skip scores & hash table (saves ~5 MiB RSS & ~10 ms load)!
        let emb_hdr = read_header(emb_src, false)?;
        if emb_hdr.cfg.kind != PackKind::LangEmb {
            return Err(String::from("expected LangEmb pack (<lang>.ttpack)"));
        }
        let tokenizer = Tokenizer::from_arena(
            emb_hdr.piece_arena,
            emb_hdr.piece_offs,
            emb_hdr.scores,
            false,
        );
        let mut mats = BTreeMap::new();
        let mut vecs = BTreeMap::new();
        stream_tensors(emb_src, emb_hdr.n_tensors, |meta, raw| {
            if is_1d_tensor(&meta.name) {
                vecs.insert(meta.name.clone(), decode_f32_vec(&meta, raw)?);
            } else {
                mats.insert(meta.name.clone(), decode_linear_mat(&meta, raw)?);
            }
            Ok(())
        })?;

        let hdr = read_header(out_src, false)?;
        if hdr.cfg.kind != PackKind::LangDec {
            return Err(String::from("expected LangDec pack (<lang>_out.ttpack)"));
        }
        if emb_hdr.cfg.lang != hdr.cfg.lang
            || emb_hdr.cfg.vocab_size != hdr.cfg.vocab_size
            || emb_hdr.cfg.d_emb != hdr.cfg.d_emb
            || emb_hdr.cfg.d_model != hdr.cfg.d_model
        {
            return Err(String::from("language/config mismatch between <lang> and <lang>_out packs"));
        }
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        {
            enum Decoded {
                Vec(String, Vec<f32>),
                Mat(String, LinearMat),
            }
            let nw = std::thread::available_parallelism()
                .map(|v| v.get().saturating_sub(1).clamp(1, 3))
                .unwrap_or(3);
            let items = stream_tensors_parallel(out_src, hdr.n_tensors, nw, |meta, raw| {
                if is_1d_tensor(&meta.name) {
                    Ok(Decoded::Vec(meta.name.clone(), decode_f32_vec(&meta, raw)?))
                } else {
                    Ok(Decoded::Mat(meta.name.clone(), decode_linear_mat(&meta, raw)?))
                }
            })?;
            for item in items {
                match item {
                    Decoded::Vec(k, v) => { vecs.insert(k, v); }
                    Decoded::Mat(k, m) => { mats.insert(k, m); }
                }
            }
        }
        #[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
        stream_tensors(out_src, hdr.n_tensors, |meta, raw| {
            if is_1d_tensor(&meta.name) {
                vecs.insert(meta.name.clone(), decode_f32_vec(&meta, raw)?);
            } else {
                mats.insert(meta.name.clone(), decode_linear_mat(&meta, raw)?);
            }
            Ok(())
        })?;

        let cfg = hdr.cfg;
        let token_emb = take_mat(&mut mats, "token_emb.weight")?;
        check_mat_shape(&token_emb, cfg.vocab_size, cfg.d_emb, "dec.token_emb")?;
        let emb_in_proj = take_mat(&mut mats, "emb_in_proj.weight")?;
        check_mat_shape(&emb_in_proj, cfg.d_model, cfg.d_emb, "dec.emb_in_proj")?;
        let emb_out_proj = take_mat(&mut mats, "emb_out_proj.weight")?;
        check_mat_shape(&emb_out_proj, cfg.d_emb, cfg.d_model, "dec.emb_out_proj")?;
        let final_norm = take_vec(&mut vecs, "dec_final_norm.weight")?;
        check_vec_len(&final_norm, cfg.d_model, "dec_final_norm")?;
        let dec_ctrl_emb = match vecs.remove("dec_ctrl_emb") {
            Some(v) => {
                check_vec_len(&v, cfg.num_ctrl_bits * cfg.d_model, "dec_ctrl_emb")?;
                v
            }
            None => vec![0.0; cfg.num_ctrl_bits * cfg.d_model],
        };
        let dec_ctrl_layer_emb = match vecs.remove("dec_ctrl_layer_emb") {
            Some(v) => {
                check_vec_len(&v, cfg.dec_layers * cfg.num_ctrl_bits * cfg.d_model, "dec_ctrl_layer_emb")?;
                Some(v)
            }
            None => None,
        };

        let depth_weights = if cfg.mix_depth {
            let raw_dl = take_vec(&mut vecs, "depth_logits")?;
            let nt = cfg.mix_depth_taps.max(2);
            check_vec_len(&raw_dl, cfg.dec_layers * nt, "depth_logits")?;
            let mut dw = Vec::with_capacity(cfg.dec_layers);
            for li in 0..cfg.dec_layers {
                let mut row = raw_dl[li * nt..(li + 1) * nt].to_vec();
                softmax_inplace(&mut row);
                dw.push(row);
            }
            dw
        } else {
            (0..cfg.dec_layers).map(|_| vec![1.0]).collect()
        };

        let mut priv_layers = Vec::with_capacity(cfg.dec_layers - cfg.shared_dec);
        for li in cfg.shared_dec..cfg.dec_layers {
            let layer = parse_dec_layer(&mut mats, &mut vecs, li, true, cfg.use_qk_norm)?;
            validate_dec_layer(&layer, &cfg, true)?;
            priv_layers.push(layer);
        }

        let mut lang_norms = Vec::with_capacity(cfg.shared_dec);
        let mut lang_loras = Vec::with_capacity(cfg.shared_dec);
        for li in 0..cfg.shared_dec {
            let n0 = take_vec(&mut vecs, &cat_idx("dec_lang_norms.", li, ".0.weight"))?;
            let n1 = take_vec(&mut vecs, &cat_idx("dec_lang_norms.", li, ".1.weight"))?;
            let n2 = take_vec(&mut vecs, &cat_idx("dec_lang_norms.", li, ".2.weight"))?;
            check_vec_len(&n0, cfg.d_model, "dec_lang_norms.0")?;
            check_vec_len(&n1, cfg.d_model, "dec_lang_norms.1")?;
            check_vec_len(&n2, cfg.d_model, "dec_lang_norms.2")?;
            lang_norms.push([n0, n1, n2]);
            let lora = DepthLoRA {
                norm: take_vec(&mut vecs, &cat_idx("dec_lang_loras.", li, ".norm.weight"))?,
                down: take_mat(&mut mats, &cat_idx("dec_lang_loras.", li, ".down.weight"))?,
                up: take_mat(&mut mats, &cat_idx("dec_lang_loras.", li, ".up.weight"))?,
            };
            validate_lora(&lora, &cfg, "dec_lang_lora")?;
            lang_loras.push(lora);
        }

        let head_dim = cfg.d_model / cfg.n_heads;
        let rope = RopeCache::new(head_dim, cfg.max_len);
        Ok(Self {
            emb_scale: (cfg.d_model as f32).sqrt(),
            cfg,
            tokenizer,
            token_emb,
            emb_in_proj,
            emb_out_proj,
            priv_layers,
            final_norm,
            depth_weights,
            dec_ctrl_emb,
            dec_ctrl_layer_emb,
            lang_norms,
            lang_loras,
            rope,
        })
    }

    fn compute_ctrl_vec(&self, ctrl_mask: u16) -> Option<Vec<f32>> {
        if ctrl_mask == 0 || self.cfg.num_ctrl_bits == 0 {
            return None;
        }
        let dm = self.cfg.d_model;
        let mut cv = vec![0.0f32; dm];
        let mut any = false;
        for b in 0..self.cfg.num_ctrl_bits.min(16) {
            if ((ctrl_mask >> b) & 1) != 0 {
                add_inplace(&mut cv, &self.dec_ctrl_emb[b * dm..(b + 1) * dm]);
                any = true;
            }
        }
        if any { Some(cv) } else { None }
    }

    fn compute_ctrl_layer_vecs(&self, ctrl_mask: u16) -> Option<Vec<f32>> {
        if ctrl_mask == 0 || self.cfg.num_ctrl_bits == 0 {
            return None;
        }
        let tbl = self.dec_ctrl_layer_emb.as_ref()?;
        let n_l = self.cfg.dec_layers;
        let n_c = self.cfg.num_ctrl_bits;
        let dm = self.cfg.d_model;
        let mut out = vec![0.0f32; n_l * dm];
        let mut any = false;
        for b in 0..n_c.min(16) {
            if ((ctrl_mask >> b) & 1) != 0 {
                for li in 0..n_l {
                    let src_off = (li * n_c + b) * dm;
                    add_inplace(&mut out[li * dm..(li + 1) * dm], &tbl[src_off..src_off + dm]);
                }
                any = true;
            }
        }
        if any { Some(out) } else { None }
    }

    /// Precompute per-layer 5-tap blended memory `mem_li` AND head-major FP16 Cross-Attention K/V
    /// in PARALLEL across all 8 decoder layers (ZERO inner thread barriers!).
    pub fn precompute_cross_kv(&self, core: &SharedCore, taps: &[Vec<f32>], src_len: usize) -> Arc<CrossKV> {
        let dm = self.cfg.d_model;
        let ckv = self.cfg.cross_kv_heads;
        let hd = dm / self.cfg.n_heads;
        let ckv_dim = ckv * hd;
        let use_int = path() != Path::F32;
        let n_layers = self.cfg.dec_layers;
        if src_len == 0 || taps.is_empty() || taps[0].len() < src_len * dm {
            return Arc::new(CrossKV {
                src_len: 0,
                ckv_heads: ckv,
                head_dim: hd,
                k: vec![Vec::new(); n_layers],
                v: vec![Vec::new(); n_layers],
            });
        }
        let work = n_layers
            .saturating_mul(2)
            .saturating_mul(src_len)
            .saturating_mul(dm)
            .saturating_mul(ckv_dim);

        // Precompute head-major FP16 CrossKV in parallel; split each layer into 2 token halves when
        // threads > n_layers (e.g. 12 tasks across 8 cores) so all cores stay saturated, reusing `pool::any`!
        let split_halves = par::threads() > n_layers && src_len >= 64;
        let mut cross_k: Vec<Vec<u16>> = (0..n_layers).map(|_| vec![0u16; ckv * src_len * hd]).collect();
        let mut cross_v: Vec<Vec<u16>> = (0..n_layers).map(|_| vec![0u16; ckv * src_len * hd]).collect();

        let run_layer_slice = |li: usize, t0: usize, t1: usize, ck_hm: &mut [u16], cv_hm: &mut [u16]| {
            let layer = if li < self.cfg.shared_dec {
                &core.dec_layers[li]
            } else {
                &self.priv_layers[li - self.cfg.shared_dec]
            };
            let m = t1 - t0;
            let mut mem_buf = pool::any(m * dm);
            let mut ck_tmp = pool::any(m * ckv_dim);
            let mut cv_tmp = pool::any(m * ckv_dim);

            let w = &self.depth_weights[li];
            let w0 = w[0];
            let src0 = &taps[0][t0 * dm..t1 * dm];
            for (d, &s) in mem_buf[..m * dm].iter_mut().zip(src0) {
                *d = s * w0;
            }
            for k_idx in 1..w.len().min(taps.len()) {
                if taps[k_idx].len() >= t1 * dm {
                    axpy_f32(&mut mem_buf[..m * dm], &taps[k_idx][t0 * dm..t1 * dm], w[k_idx]);
                }
            }

            let act = if use_int && layer.ca_k.group_size() > 0 {
                Some(ActRows::quantize(&mem_buf[..m * dm], m, dm, layer.ca_k.group_size()))
            } else {
                None
            };
            layer.ca_k.gemm_shared(&mem_buf[..m * dm], act.as_ref(), m, &mut ck_tmp[..m * ckv_dim]);
            layer.ca_v.gemm_shared(&mem_buf[..m * dm], act.as_ref(), m, &mut cv_tmp[..m * ckv_dim]);
            if let Some(a) = act {
                a.release();
            }

            let mut k_normed = [0.0f32; 128];
            for lt in 0..m {
                let t = t0 + lt;
                for h_i in 0..ckv {
                    let src_off = lt * ckv_dim + h_i * hd;
                    let dst_off = (h_i * src_len + t) * hd;
                    if let Some(kn) = &layer.ca_k_norm {
                        rms_norm(&ck_tmp[src_off..src_off + hd], kn, NORM_EPS, &mut k_normed[..hd]);
                        f32_slice_to_f16(&k_normed[..hd], &mut ck_hm[dst_off..dst_off + hd]);
                    } else {
                        f32_slice_to_f16(&ck_tmp[src_off..src_off + hd], &mut ck_hm[dst_off..dst_off + hd]);
                    }
                    f32_slice_to_f16(&cv_tmp[src_off..src_off + hd], &mut cv_hm[dst_off..dst_off + hd]);
                }
            }
            pool::give(mem_buf);
            pool::give(ck_tmp);
            pool::give(cv_tmp);
        };

        let eff = par::active_threads(work);
        if eff > 1 {
            struct LayerPtrs {
                k: Vec<*mut u16>,
                v: Vec<*mut u16>,
            }
            unsafe impl Send for LayerPtrs {}
            unsafe impl Sync for LayerPtrs {}
            impl LayerPtrs {
                #[inline(always)]
                fn k(&self, li: usize) -> *mut u16 { self.k[li] }
                #[inline(always)]
                fn v(&self, li: usize) -> *mut u16 { self.v[li] }
            }
            let lp = LayerPtrs {
                k: cross_k.iter_mut().map(|v| v.as_mut_ptr()).collect(),
                v: cross_v.iter_mut().map(|v| v.as_mut_ptr()).collect(),
            };
            let n_tasks = if split_halves { n_layers * 2 } else { n_layers };
            let mid = (src_len / 2 + 7) & !7; // Multiple of 8 rows for identical i8mm/r8 batching!
            let total_len = ckv * src_len * hd;
            par::run_capped(n_tasks, eff, &|task| {
                let (li, t0, t1) = if split_halves {
                    let li = task / 2;
                    if task % 2 == 0 { (li, 0, mid) } else { (li, mid, src_len) }
                } else {
                    (task, 0, src_len)
                };
                if t0 < t1 {
                    let ck = unsafe { core::slice::from_raw_parts_mut(lp.k(li), total_len) };
                    let cv = unsafe { core::slice::from_raw_parts_mut(lp.v(li), total_len) };
                    run_layer_slice(li, t0, t1, ck, cv);
                }
            });
        } else {
            for li in 0..n_layers {
                run_layer_slice(li, 0, src_len, &mut cross_k[li], &mut cross_v[li]);
            }
        }
        Arc::new(CrossKV { src_len, ckv_heads: ckv, head_dim: hd, k: cross_k, v: cross_v })
    }

    pub fn init_decode(&self, core: &SharedCore, taps: &[Vec<f32>], src_len: usize, ctrl_mask: u16) -> DecodeState {
        let cross = self.precompute_cross_kv(core, taps, src_len);
        let hd = self.cfg.d_model / self.cfg.n_heads;
        DecodeState {
            step: 0,
            cross,
            self_kv: SelfKV::new(self.cfg.dec_layers, self.cfg.dec_kv_heads, hd, 64),
            ctrl_vec: self.compute_ctrl_vec(ctrl_mask),
            ctrl_layer_vecs: self.compute_ctrl_layer_vecs(ctrl_mask),
            scratch: DecodeScratch::new(&self.cfg, 1, true),
        }
    }

    /// Run ONE batched decode step for `bsz` active beams (`bsz in 1..=scratch.max_b`) up through `emb_out_proj`,
    /// filling `sc.emb_h[..bsz * d_emb]` (ready for fused `gemm_lse_topk`, `gemm_argmax`, or full `logits`).
    fn decode_batch_hidden(
        &self,
        core: &SharedCore,
        cross: &CrossKV,
        ctrl_vec: Option<&[f32]>,
        ctrl_layer_vecs: Option<&[f32]>,
        step: usize,
        cur_toks: &[u32],
        self_kvs: &mut [&mut SelfKV],
        sc: &mut DecodeScratch,
    ) {
        let bsz = cur_toks.len();
        debug_assert!(bsz >= 1 && bsz <= sc.max_b && self_kvs.len() == bsz);
        let dm = self.cfg.d_model;
        let de = self.cfg.d_emb;
        let dff = self.cfg.d_ff;
        let nh = self.cfg.n_heads;
        let nkv = self.cfg.dec_kv_heads;
        let ckv = self.cfg.cross_kv_heads;
        let n_rep = nh / nkv;
        let c_rep = nh / ckv;
        let hd = dm / nh;
        let kv_dim = nkv * hd;
        let inv_sqrt_hd = 1.0f32 / (hd as f32).sqrt();
        let use_int = path() != Path::F32;

        let cur_t = step + 1;
        for b in 0..bsz {
            self_kvs[b].ensure_cap(cur_t);
        }

        // 1. Embeddings + optional control bitmask vector
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if prof::enabled() {
            prof::C.dec_steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let tp = prof::mark();
        for b in 0..bsz {
            let tid = cur_toks[b];
            let er = &mut sc.emb_rows[b * de..(b + 1) * de];
            if tid == PAD_ID {
                er.fill(0.0);
            } else {
                self.token_emb.lookup_row(tid as usize, er);
            }
        }
        self.emb_in_proj.gemm(&sc.emb_rows[..bsz * de], bsz, &mut sc.x[..bsz * dm]);
        let scale = self.emb_scale;
        for v in &mut sc.x[..bsz * dm] {
            *v *= scale;
        }
        if let Some(cv) = ctrl_vec {
            for b in 0..bsz {
                add_inplace(&mut sc.x[b * dm..(b + 1) * dm], cv);
            }
        }
        prof::add(&prof::C.dec_emb, tp);

        let (cos, sin) = self.rope.get(step);
        let s_len = cross.src_len;

        for li in 0..self.cfg.dec_layers {
            if li > 0 {
                if let Some(cv_l) = ctrl_layer_vecs {
                    let sl = &cv_l[(li - 1) * dm..li * dm];
                    for b in 0..bsz {
                        add_inplace(&mut sc.x[b * dm..(b + 1) * dm], sl);
                    }
                }
            }
            let is_shared = li < self.cfg.shared_dec;
            let layer = if is_shared { &core.dec_layers[li] } else { &self.priv_layers[li - self.cfg.shared_dec] };
            let n1: &[f32] = if is_shared { &self.lang_norms[li][0] } else { layer.norm1.as_deref().unwrap_or(&self.final_norm) };
            let n2: &[f32] = if is_shared { &self.lang_norms[li][1] } else { layer.norm2.as_deref().unwrap_or(&self.final_norm) };
            let n3: &[f32] = if is_shared { &self.lang_norms[li][2] } else { layer.norm3.as_deref().unwrap_or(&self.final_norm) };

            // --- 1. Causal GQA Self-Attention (fused RMSNorm + stack-inline Quantize!) ---
            let tp = prof::mark();
            let act_sa = if use_int && layer.sa_q.group_size() > 0 {
                Some(ActRows::rms_norm_and_quantize(&sc.x[..bsz * dm], n1, NORM_EPS, bsz, dm, layer.sa_q.group_size()))
            } else {
                for b in 0..bsz {
                    rms_norm(&sc.x[b * dm..(b + 1) * dm], n1, NORM_EPS, &mut sc.h[b * dm..(b + 1) * dm]);
                }
                None
            };
            gemm_qkv_fused(
                &layer.sa_q,
                &layer.sa_k,
                &layer.sa_v,
                &sc.h[..bsz * dm],
                act_sa.as_ref(),
                bsz,
                &mut sc.q[..bsz * dm],
                &mut sc.k[..bsz * kv_dim],
                &mut sc.v[..bsz * kv_dim],
            );
            if let Some(a) = act_sa {
                a.release();
            }
            prof::add(&prof::C.dec_sa_qkv, tp);

            // Fused parallel QK-Norm + RoPE + SelfKV write + GQA-2 FHM Self-Attention!
            // Partitions `bsz * nkv` KV groups into `eff` Prime/Perf-weighted static chunks (biggest first!),
            // streaming each `(sk, sv)` head ONCE for both GQA query heads (`n_rep == 2`) with zero heap allocs!
            let tp = prof::mark();
            let n_groups = bsz * nkv;
            let q_norm_ref = layer.sa_q_norm.as_deref();
            let k_norm_ref = layer.sa_k_norm.as_deref();
            let v_ref = &sc.v[..bsz * kv_dim];
            {
                let eff_sa = if n_groups > 1 && cur_t >= 12 {
                    par::threads().min(n_groups)
                } else {
                    1
                };
                if eff_sa > 1 {
                    struct KvPtrs {
                        k: Vec<*mut u16>,
                        v: Vec<*mut u16>,
                        cap: Vec<usize>,
                    }
                    unsafe impl Send for KvPtrs {}
                    unsafe impl Sync for KvPtrs {}
                    impl KvPtrs {
                        #[inline(always)]
                        fn k_ptr(&self, b: usize) -> *mut u16 { self.k[b] }
                        #[inline(always)]
                        fn v_ptr(&self, b: usize) -> *mut u16 { self.v[b] }
                        #[inline(always)]
                        fn cap(&self, b: usize) -> usize { self.cap[b] }
                    }
                    let kvp = KvPtrs {
                        k: self_kvs.iter_mut().map(|kv| kv.k.as_mut_ptr()).collect(),
                        v: self_kvs.iter_mut().map(|kv| kv.v.as_mut_ptr()).collect(),
                        cap: self_kvs.iter().map(|kv| kv.cap_steps).collect(),
                    };
                    let q_p = OutPtr(sc.q.as_mut_ptr());
                    let k_p = OutPtr(sc.k.as_mut_ptr());
                    let ao_p = OutPtr(sc.attn_out.as_mut_ptr());
                    let base = n_groups / eff_sa;
                    let rem = n_groups % eff_sa;
                    par::run_capped(eff_sa, eff_sa, &|ti| {
                        let g0 = ti * base + ti.min(rem);
                        let g1 = g0 + base + usize::from(ti < rem);
                        for g_idx in g0..g1 {
                            let b = g_idx / nkv;
                            let kvh = g_idx % nkv;
                            let cap = kvp.cap(b);
                            let kv_base = (li * nkv + kvh) * cap * hd;
                            let step_off = kv_base + step * hd;
                            let (sk, sv) = unsafe {
                                let k_cur = core::slice::from_raw_parts_mut(k_p.ptr().add(b * kv_dim + kvh * hd), hd);
                                if let Some(kn) = k_norm_ref {
                                    rms_norm_inplace(k_cur, kn, NORM_EPS);
                                }
                                apply_rope_inplace(k_cur, cos, sin);
                                let v_cur = &v_ref[b * kv_dim + kvh * hd..b * kv_dim + (kvh + 1) * hd];
                                let sk_dst = core::slice::from_raw_parts_mut(kvp.k_ptr(b).add(step_off), hd);
                                let sv_dst = core::slice::from_raw_parts_mut(kvp.v_ptr(b).add(step_off), hd);
                                f32_slice_to_f16(k_cur, sk_dst);
                                f32_slice_to_f16(v_cur, sv_dst);
                                (
                                    core::slice::from_raw_parts(kvp.k_ptr(b).add(kv_base), cur_t * hd),
                                    core::slice::from_raw_parts(kvp.v_ptr(b).add(kv_base), cur_t * hd),
                                )
                            };
                            let h0 = kvh * n_rep;
                            if n_rep == 2 {
                                let (q0, q1, o0, o1) = unsafe {
                                    let qp = q_p.ptr().add(b * dm + h0 * hd);
                                    let op = ao_p.ptr().add(b * dm + h0 * hd);
                                    let q0 = core::slice::from_raw_parts_mut(qp, hd);
                                    let q1 = core::slice::from_raw_parts_mut(qp.add(hd), hd);
                                    if let Some(qn) = q_norm_ref {
                                        rms_norm_inplace(q0, qn, NORM_EPS);
                                        rms_norm_inplace(q1, qn, NORM_EPS);
                                    }
                                    apply_rope_inplace(q0, cos, sin);
                                    apply_rope_inplace(q1, cos, sin);
                                    (
                                        &*q0,
                                        &*q1,
                                        core::slice::from_raw_parts_mut(op, hd),
                                        core::slice::from_raw_parts_mut(op.add(hd), hd),
                                    )
                                };
                                attn_gqa2_f16(q0, q1, sk, sv, cur_t, hd, inv_sqrt_hd, o0, o1);
                            } else {
                                let mut stack_s = [0.0f32; 512];
                                let mut heap_s: Vec<f32> = Vec::new();
                                let scores: &mut [f32] = if cur_t <= 512 {
                                    &mut stack_s[..cur_t]
                                } else {
                                    heap_s.resize(cur_t, 0.0);
                                    &mut heap_s
                                };
                                for h_sub in 0..n_rep {
                                    let head = h0 + h_sub;
                                    let (qh, oh) = unsafe {
                                        let qp = q_p.ptr().add(b * dm + head * hd);
                                        let qh = core::slice::from_raw_parts_mut(qp, hd);
                                        if let Some(qn) = q_norm_ref {
                                            rms_norm_inplace(qh, qn, NORM_EPS);
                                        }
                                        apply_rope_inplace(qh, cos, sin);
                                        (&*qh, core::slice::from_raw_parts_mut(ao_p.ptr().add(b * dm + head * hd), hd))
                                    };
                                    attn_scores_f16(qh, sk, cur_t, hd, inv_sqrt_hd, scores);
                                    softmax_inplace(scores);
                                    attn_weighted_sum_f16(scores, sv, cur_t, hd, oh);
                                }
                            }
                        }
                    });
                } else {
                    for b in 0..bsz {
                        let qb = &mut sc.q[b * dm..(b + 1) * dm];
                        let kb = &mut sc.k[b * kv_dim..(b + 1) * kv_dim];
                        let vb = &v_ref[b * kv_dim..(b + 1) * kv_dim];
                        let aob = &mut sc.attn_out[b * dm..(b + 1) * dm];
                        for kvh in 0..nkv {
                            let ko = kvh * hd;
                            if let Some(kn) = k_norm_ref {
                                rms_norm_inplace(&mut kb[ko..ko + hd], kn, NORM_EPS);
                            }
                            apply_rope_inplace(&mut kb[ko..ko + hd], cos, sin);
                            self_kvs[b].write_step(li, kvh, step, &kb[ko..ko + hd], &vb[ko..ko + hd]);
                            let (sk, sv) = self_kvs[b].head_kv(li, kvh, cur_t);
                            let h0 = kvh * n_rep;
                            if n_rep == 2 {
                                let o0_off = h0 * hd;
                                let (q0, q1) = qb[o0_off..o0_off + 2 * hd].split_at_mut(hd);
                                if let Some(qn) = q_norm_ref {
                                    rms_norm_inplace(q0, qn, NORM_EPS);
                                    rms_norm_inplace(q1, qn, NORM_EPS);
                                }
                                apply_rope_inplace(q0, cos, sin);
                                apply_rope_inplace(q1, cos, sin);
                                let (o0, o1) = aob[o0_off..o0_off + 2 * hd].split_at_mut(hd);
                                attn_gqa2_f16(q0, q1, sk, sv, cur_t, hd, inv_sqrt_hd, o0, o1);
                            } else {
                                let mut stack_s = [0.0f32; 512];
                                let mut heap_s: Vec<f32> = Vec::new();
                                let scores: &mut [f32] = if cur_t <= 512 {
                                    &mut stack_s[..cur_t]
                                } else {
                                    heap_s.resize(cur_t, 0.0);
                                    &mut heap_s
                                };
                                for h_sub in 0..n_rep {
                                    let ho = (h0 + h_sub) * hd;
                                    if let Some(qn) = q_norm_ref {
                                        rms_norm_inplace(&mut qb[ho..ho + hd], qn, NORM_EPS);
                                    }
                                    apply_rope_inplace(&mut qb[ho..ho + hd], cos, sin);
                                    attn_scores_f16(&qb[ho..ho + hd], sk, cur_t, hd, inv_sqrt_hd, scores);
                                    softmax_inplace(scores);
                                    attn_weighted_sum_f16(scores, sv, cur_t, hd, &mut aob[ho..ho + hd]);
                                }
                            }
                        }
                    }
                }
            }
            prof::add(&prof::C.dec_sa_attn, tp);
            let tp = prof::mark();
            layer.sa_o.gemm(&sc.attn_out[..bsz * dm], bsz, &mut sc.proj_out[..bsz * dm]);
            add_inplace(&mut sc.x[..bsz * dm], &sc.proj_out[..bsz * dm]);
            prof::add(&prof::C.dec_sa_o, tp);

            // --- 2. Cross-Attention using head-major FP16 CrossKV ---
            let tp = prof::mark();
            if use_int && layer.ca_q.group_size() > 0 {
                let act_ca = ActRows::rms_norm_and_quantize(&sc.x[..bsz * dm], n2, NORM_EPS, bsz, dm, layer.ca_q.group_size());
                layer.ca_q.gemm_shared(&[], Some(&act_ca), bsz, &mut sc.q[..bsz * dm]);
                act_ca.release();
            } else {
                for b in 0..bsz {
                    rms_norm(&sc.x[b * dm..(b + 1) * dm], n2, NORM_EPS, &mut sc.h[b * dm..(b + 1) * dm]);
                }
                layer.ca_q.gemm(&sc.h[..bsz * dm], bsz, &mut sc.q[..bsz * dm]);
            }
            prof::add(&prof::C.dec_ca_q, tp);

            let tp = prof::mark();
            if let Some(qn) = &layer.ca_q_norm {
                for b in 0..bsz {
                    let qb = &mut sc.q[b * dm..(b + 1) * dm];
                    for head in 0..nh {
                        let o = head * hd;
                        rms_norm_inplace(&mut qb[o..o + hd], qn, NORM_EPS);
                    }
                }
            }
            let ck_layer = &cross.k[li];
            let cv_layer = &cross.v[li];
            let q_ref = &sc.q[..bsz * dm];
            if bsz == 4 && hd == 64 {
                // Batched 4-beam Cross-Attention: parallel across `nh = 10` heads, streaming each head's
                // CrossKV ONCE for all 4 beams (4x less KV traffic + FHM 4x4 `fmlal` tiling, zero allocs!).
                let run_ca_head4 = |head: usize, ao_all: &mut [f32]| {
                    let h_off = head * hd;
                    let kvh = head / c_rep;
                    let kh_base = kvh * s_len * hd;
                    let ck = &ck_layer[kh_base..kh_base + s_len * hd];
                    let cv = &cv_layer[kh_base..kh_base + s_len * hd];
                    let q0 = &q_ref[h_off..h_off + hd];
                    let q1 = &q_ref[dm + h_off..dm + h_off + hd];
                    let q2 = &q_ref[2 * dm + h_off..2 * dm + h_off + hd];
                    let q3 = &q_ref[3 * dm + h_off..3 * dm + h_off + hd];
                    let (o0, o1, o2, o3) = unsafe {
                        let p = ao_all.as_mut_ptr();
                        (
                            core::slice::from_raw_parts_mut(p.add(h_off), hd),
                            core::slice::from_raw_parts_mut(p.add(dm + h_off), hd),
                            core::slice::from_raw_parts_mut(p.add(2 * dm + h_off), hd),
                            core::slice::from_raw_parts_mut(p.add(3 * dm + h_off), hd),
                        )
                    };
                    attn_cross_f16_batch4(q0, q1, q2, q3, ck, cv, s_len, hd, inv_sqrt_hd, o0, o1, o2, o3);
                };
                {
                    let eff_ca = if s_len >= 20 { par::threads().min(nh) } else { 1 };
                    if eff_ca > 1 {
                        // Partition `nh` heads into `eff_ca` static chunks (biggest first: e.g. 3,3,2,2 on 4T
                        // so 2 Prime cores take 3 heads each and 2 Perf cores take 2 heads each -> ZERO tail stall!).
                        let base = nh / eff_ca;
                        let rem = nh % eff_ca;
                        let out_p = OutPtr(sc.attn_out.as_mut_ptr());
                        par::run_capped(eff_ca, eff_ca, &|ti| {
                            let h0 = ti * base + ti.min(rem);
                            let h1 = h0 + base + usize::from(ti < rem);
                            let ao = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), bsz * dm) };
                            for head in h0..h1 {
                                run_ca_head4(head, ao);
                            }
                        });
                    } else {
                        for head in 0..nh {
                            run_ca_head4(head, &mut sc.attn_out[..bsz * dm]);
                        }
                    }
                }
            } else {
                let n_ca_tasks = bsz * nh;
                let run_ca_one = |task: usize, ao_all: &mut [f32]| {
                    let b = task / nh;
                    let head = task % nh;
                    let h_off = head * hd;
                    let qh = &q_ref[b * dm + h_off..b * dm + h_off + hd];
                    let kvh = head / c_rep;
                    let kh_base = kvh * s_len * hd;
                    let ck = &ck_layer[kh_base..kh_base + s_len * hd];
                    let cv = &cv_layer[kh_base..kh_base + s_len * hd];
                    let mut stack_s = [0.0f32; 512];
                    let mut heap_s: Vec<f32> = Vec::new();
                    let scores: &mut [f32] = if s_len <= 512 {
                        &mut stack_s[..s_len]
                    } else {
                        heap_s.resize(s_len, 0.0);
                        &mut heap_s
                    };
                    attn_scores_f16(qh, ck, s_len, hd, inv_sqrt_hd, scores);
                    softmax_inplace(scores);
                    let oh = &mut ao_all[b * dm + h_off..b * dm + h_off + hd];
                    attn_weighted_sum_f16(scores, cv, s_len, hd, oh);
                };
                {
                    let eff_ca = if n_ca_tasks > 1 && s_len >= 16 {
                        par::threads().min(n_ca_tasks)
                    } else {
                        1
                    };
                    if eff_ca > 1 {
                        let out_p = OutPtr(sc.attn_out.as_mut_ptr());
                        par::run_capped(n_ca_tasks, eff_ca, &|task| {
                            let ao = unsafe { core::slice::from_raw_parts_mut(out_p.ptr(), bsz * dm) };
                            run_ca_one(task, ao);
                        });
                    } else {
                        for task in 0..n_ca_tasks {
                            run_ca_one(task, &mut sc.attn_out[..bsz * dm]);
                        }
                    }
                }
            }
            prof::add(&prof::C.dec_ca_attn, tp);
            let tp = prof::mark();
            layer.ca_o.gemm(&sc.attn_out[..bsz * dm], bsz, &mut sc.proj_out[..bsz * dm]);
            add_inplace(&mut sc.x[..bsz * dm], &sc.proj_out[..bsz * dm]);
            prof::add(&prof::C.dec_ca_o, tp);

            // --- 3. FFN (SwiGLU) ---
            let tp = prof::mark();
            let act_ffn = if use_int && layer.w_up.group_size() > 0 {
                Some(ActRows::rms_norm_and_quantize(&sc.x[..bsz * dm], n3, NORM_EPS, bsz, dm, layer.w_up.group_size()))
            } else {
                for b in 0..bsz {
                    rms_norm(&sc.x[b * dm..(b + 1) * dm], n3, NORM_EPS, &mut sc.h[b * dm..(b + 1) * dm]);
                }
                None
            };
            {
                let w_gate = &layer.w_gate;
                let act_down = act_ffn
                    .as_ref()
                    .and_then(|a| gemm_swiglu_quantize_fused(w_gate, &layer.w_up, a, layer.w_down.group_size()));
                if let Some(a_down) = act_down {
                    if let Some(a) = act_ffn {
                        a.release();
                    }
                    prof::add(&prof::C.dec_ffn_gu, tp);
                    let tp = prof::mark();
                    layer.w_down.gemm_shared(&[], Some(&a_down), bsz, &mut sc.proj_out[..bsz * dm]);
                    a_down.release();
                    add_inplace(&mut sc.x[..bsz * dm], &sc.proj_out[..bsz * dm]);
                    prof::add(&prof::C.dec_ffn_dn, tp);
                } else {
                    let mut gate = pool::any(bsz * dff);
                    let mut up = pool::any(bsz * dff);
                    gemm_swiglu_fused(
                        w_gate,
                        &layer.w_up,
                        &sc.h[..bsz * dm],
                        act_ffn.as_ref(),
                        bsz,
                        &mut gate[..bsz * dff],
                        &mut up[..bsz * dff],
                    );
                    if let Some(a) = act_ffn {
                        a.release();
                    }
                    prof::add(&prof::C.dec_ffn_gu, tp);
                    let tp = prof::mark();
                    layer.w_down.gemm(&gate[..bsz * dff], bsz, &mut sc.proj_out[..bsz * dm]);
                    pool::give(gate);
                    pool::give(up);
                    add_inplace(&mut sc.x[..bsz * dm], &sc.proj_out[..bsz * dm]);
                    prof::add(&prof::C.dec_ffn_dn, tp);
                }
            }

            // --- 4. Per-language DepthLoRA on shared decoder layers ---
            if is_shared {
                let tp = prof::mark();
                self.lang_loras[li].apply(&mut sc.x, bsz, dm, &mut sc.h, &mut sc.lora_r, &mut sc.proj_out);
                prof::add(&prof::C.dec_lora, tp);
            }
        }

        // Final norm -> optional pre-lm_head control steering -> emb_out_proj -> sc.emb_h[..bsz * de]
        let tp = prof::mark();
        let last_cv = ctrl_layer_vecs.map(|cv_l| &cv_l[(self.cfg.dec_layers - 1) * dm..self.cfg.dec_layers * dm]);
        for b in 0..bsz {
            rms_norm(&sc.x[b * dm..(b + 1) * dm], &self.final_norm, NORM_EPS, &mut sc.h[b * dm..(b + 1) * dm]);
            if let Some(cv_last) = last_cv {
                add_inplace(&mut sc.h[b * dm..(b + 1) * dm], cv_last);
            }
        }
        self.emb_out_proj.gemm(&sc.h[..bsz * dm], bsz, &mut sc.emb_h[..bsz * de]);
        prof::add(&prof::C.dec_lm_proj, tp);
    }

    /// Check whether this model + batch can run the ultra-fast Persistent Lockstep Decoder Team
    /// (ONE `par::run_team` for ALL 6 layers + `emb_out_proj` + `lm_head`, zero-RMW `TeamBarrier`,
    /// zero `ActRows` copies, zero `attn_out` round-trips, parallel `ca_q_norm` & `DepthLoRA`!).
    fn can_use_persistent_decoder(&self, core: &SharedCore, bsz: usize) -> bool {
        if path() == Path::F32 || bsz == 0 || bsz > 8 || self.cfg.dec_layers == 0 {
            return false;
        }
        if par::threads() > 1 && !par::can_run_team() {
            return false;
        }
        let dm = self.cfg.d_model;
        let de = self.cfg.d_emb;
        let dff = self.cfg.d_ff;
        let hd = dm / self.cfg.n_heads;
        if hd > 128 || self.emb_in_proj.as_dense().is_none() || self.emb_out_proj.as_dense().is_none() {
            return false;
        }
        let Some(tok_q4) = self.token_emb.as_q4() else {
            return false;
        };
        if tok_q4.group == 0 || de % tok_q4.group != 0 {
            return false;
        }
        for li in 0..self.cfg.dec_layers {
            let layer = if li < self.cfg.shared_dec {
                &core.dec_layers[li]
            } else {
                &self.priv_layers[li - self.cfg.shared_dec]
            };
            let g_sa = layer.sa_q.group_size();
            let g_sao = layer.sa_o.group_size();
            let g_caq = layer.ca_q.group_size();
            let g_cao = layer.ca_o.group_size();
            let w_gate = &layer.w_gate;
            let g_ffn = w_gate.group_size();
            let g_dn = layer.w_down.group_size();
            let ffn_pair_ok = matches!(
                (w_gate, &layer.w_up),
                (LinearMat::Q2Lut(_), LinearMat::Q2Lut(_)) | (LinearMat::Q4(_), LinearMat::Q4(_))
            );
            if !layer.sa_q.is_quant_fast()
                || !layer.sa_k.is_quant_fast()
                || !layer.sa_v.is_quant_fast()
                || !layer.sa_o.is_quant_fast()
                || !layer.ca_q.is_quant_fast()
                || !layer.ca_o.is_quant_fast()
                || !layer.w_down.is_quant_fast()
                || !ffn_pair_ok
                || g_sa == 0
                || layer.sa_k.group_size() != g_sa
                || layer.sa_v.group_size() != g_sa
                || g_sao == 0
                || hd % g_sao != 0
                || g_caq == 0
                || g_cao == 0
                || hd % g_cao != 0
                || g_ffn == 0
                || layer.w_up.group_size() != g_ffn
                || g_dn == 0
                || g_dn > 64
                || g_dn % 16 != 0
                || dff % g_dn != 0
            {
                return false;
            }
        }
        true
    }

    /// Persistent Lockstep Decoder Team: executes embedding projection + ALL `dec_layers` +
    /// `final_norm` + `emb_out_proj` + fused 24-chunk `lm_head` (`TopK` or `Argmax`) inside
    /// ONE SINGLE `par::run_team` using sub-microsecond zero-RMW `TeamBarrier` syncs!
    fn decode_step_persistent(
        &self,
        core: &SharedCore,
        cross: &CrossKV,
        ctrl_vec: Option<&[f32]>,
        ctrl_layer_vecs: Option<&[f32]>,
        step: usize,
        cur_toks: &[u32],
        self_kvs: &mut [&mut SelfKV],
        sc: &mut DecodeScratch,
        k_top: usize,
        stats_out: Option<&mut [LmChunkStat]>,
        bests_out: Option<&mut [(f32, u32)]>,
    ) {
        let bsz = cur_toks.len();
        debug_assert!(bsz >= 1 && bsz <= 8 && bsz <= sc.max_b);
        let dm = self.cfg.d_model;
        let de = self.cfg.d_emb;
        let dff = self.cfg.d_ff;
        let nh = self.cfg.n_heads;
        let nkv = self.cfg.dec_kv_heads;
        let ckv = self.cfg.cross_kv_heads;
        let hd = dm / nh;
        let n_rep = nh / nkv;
        let c_rep = nh / ckv;
        let kv_dim = nkv * hd;
        let inv_sqrt_hd = 1.0 / (hd as f32).sqrt();
        let cur_t = step + 1;
        let s_len = cross.src_len;
        let (cos, sin) = self.rope.get(step);
        let (Some(emb_in), Some(emb_out), Some(tok_q4)) = (
            self.emb_in_proj.as_dense(),
            self.emb_out_proj.as_dense(),
            self.token_emb.as_q4(),
        ) else {
            return;
        };
        let g_emb = tok_q4.group;
        let ng_emb = de / g_emb;
        let n_lm_chunks = tok_q4.lm_n_chunks();
        let np_dm = dm.div_ceil(8);
        let np_kv = kv_dim.div_ceil(8);
        let total_np_qkv = np_dm + 2 * np_kv;
        let r_dim_cap = self.cfg.lora_rank.max(1);

        // Pre-step: token lookup + FP16 conversion + SelfKV capacity check (zero heap!).
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if prof::enabled() {
            prof::C.dec_steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let tp_emb0 = prof::mark();
        for b in 0..bsz {
            self.token_emb.lookup_row(cur_toks[b] as usize, &mut sc.emb_rows[b * de..(b + 1) * de]);
            self_kvs[b].ensure_cap(cur_t);
        }
        f32_slice_to_f16(&sc.emb_rows[..bsz * de], &mut sc.emb_f16[..bsz * de]);

        #[derive(Clone, Copy)]
        struct Ptr<T>(*mut T);
        unsafe impl<T> Send for Ptr<T> {}
        unsafe impl<T> Sync for Ptr<T> {}
        impl<T> Ptr<T> {
            #[inline(always)]
            fn p(&self) -> *mut T { self.0 }
        }

        struct StackKvPtrs {
            k: [*mut u16; 8],
            v: [*mut u16; 8],
            cap: [usize; 8],
        }
        unsafe impl Send for StackKvPtrs {}
        unsafe impl Sync for StackKvPtrs {}
        impl StackKvPtrs {
            #[inline(always)]
            fn k_ptr(&self, b: usize) -> *mut u16 { self.k[b] }
            #[inline(always)]
            fn v_ptr(&self, b: usize) -> *mut u16 { self.v[b] }
            #[inline(always)]
            fn cap(&self, b: usize) -> usize { self.cap[b] }
        }
        let mut kvp = StackKvPtrs {
            k: [core::ptr::null_mut(); 8],
            v: [core::ptr::null_mut(); 8],
            cap: [0; 8],
        };
        for b in 0..bsz {
            kvp.k[b] = self_kvs[b].k.as_mut_ptr();
            kvp.v[b] = self_kvs[b].v.as_mut_ptr();
            kvp.cap[b] = self_kvs[b].cap_steps;
        }

        let emb_f16_ref = &sc.emb_f16[..bsz * de];
        let x_p = Ptr(sc.x.as_mut_ptr());
        let h_p = Ptr(sc.h.as_mut_ptr());
        let hf16_p = Ptr(sc.h_f16.as_mut_ptr());
        let q_p = Ptr(sc.q.as_mut_ptr());
        let k_p = Ptr(sc.k.as_mut_ptr());
        let v_p = Ptr(sc.v.as_mut_ptr());
        let proj_p = Ptr(sc.proj_out.as_mut_ptr());
        let lora_p = Ptr(sc.lora_r.as_mut_ptr());
        let embh_p = Ptr(sc.emb_h.as_mut_ptr());
        let a1q_p = Ptr(sc.act1_q.as_mut_ptr());
        let a1s_p = Ptr(sc.act1_sa.as_mut_ptr());
        let a2q_p = Ptr(sc.act2_q.as_mut_ptr());
        let a2s_p = Ptr(sc.act2_sa.as_mut_ptr());
        let stats_p = Ptr(stats_out.map_or(core::ptr::null_mut(), |s| s.as_mut_ptr()));
        let bests_p = Ptr(bests_out.map_or(core::ptr::null_mut(), |s| s.as_mut_ptr()));
        let want_topk = !stats_p.p().is_null();

        let team_cap = par::threads().min(16);
        let n_layers = self.cfg.dec_layers;
        let first_layer = if 0 < self.cfg.shared_dec { &core.dec_layers[0] } else { &self.priv_layers[0] };
        let first_n1: &[f32] = if 0 < self.cfg.shared_dec { &self.lang_norms[0][0] } else { first_layer.norm1.as_deref().unwrap_or(&self.final_norm) };
        let first_g_sa = first_layer.sa_q.group_size();
        let first_ng_sa = dm / first_g_sa;
        let n_emb_out_grps = de / g_emb;
        // 128B-padded per-thread (packed: 1 single cache line per thread when `max_q_per_t * bsz <= 32`)
        // or per-quad partial sum-of-squares -> 100% bit-identical fixed `0..n_quads` reduction across 1/2/4/6/8T,
        // ZERO stack memset (`MaybeUninit`), ZERO false sharing, and 3.3–5x fewer cross-core cache-line snoops!
        let use_quad_ss = dm % 32 == 0 && dm <= 1024 && bsz <= 8 && np_dm >= 4 * team_cap;
        let n_quads = dm / 32;
        #[repr(align(128))]
        #[allow(dead_code)]
        struct QuadSs([[f32; 32]; 32]);
        let mut quad_ss = core::mem::MaybeUninit::<QuadSs>::uninit();
        let qss_p = Ptr(quad_ss.as_mut_ptr() as *mut f32);

        par::run_team(team_cap, &|tid, actual, bar| {
            let mut phase = 0u64;
            let (b0, b1) = split_range(bsz, tid, actual);
            let mut stack_pack = [0i8; 4096];
            let mut stack_sa = [0.0f32; 128];
            let mut stack_hf16 = [0u16; 4096];
            let packed_qss = use_quad_ss && actual <= 32 && n_quads.div_ceil(actual) * bsz <= 32;
            // On >= 4 threads, normalize+quantize the tiny 2.5 KiB activation buffer directly into each thread's
            // private L1 stack right after `bar.sync` #1 -> ELIMINATES 15 barriers/step (4,110/article!) & all `a1q` snoops!
            let local_norm = use_quad_ss && actual >= 4 && bsz * dm <= stack_pack.len() && bsz * (dm / 16) <= stack_sa.len();
            let mut have_local_a1 = false;
            let mut have_local_hf16 = false;

            // Helper: store quad `q` (offset `lq = q - q0`) for beam `b` into 1 thread-local cache line when `packed_qss`.
            macro_rules! write_quad_ss {
                ($q:expr, $lq:expr, $b:expr, $val:expr) => {
                    let slot = if packed_qss { tid * 32 + $lq * bsz + $b } else { $q * 32 + $b };
                    unsafe { *qss_p.p().add(slot) = $val; }
                };
            }

            // Helper: sum `quad_ss` in exact fixed `q = 0..n_quads` order -> bit-identical `inv_rms[0..bsz]` across 1/2/4/6/8T!
            macro_rules! reduce_quad_ss {
                ($inv_rms:ident) => {
                    let mut $inv_rms = [0.0f32; 8];
                    if packed_qss {
                        for b in 0..bsz {
                            let mut ss = 0.0f32;
                            for t in 0..actual {
                                let (tq0, tq1) = split_range(n_quads, t, actual);
                                let base = t * 32 + b;
                                for lq in 0..(tq1 - tq0) {
                                    ss += unsafe { *qss_p.p().add(base + lq * bsz) };
                                }
                            }
                            $inv_rms[b] = 1.0 / (ss / (dm as f32) + NORM_EPS).sqrt();
                        }
                    } else {
                        for b in 0..bsz {
                            let mut ss = 0.0f32;
                            for q in 0..n_quads {
                                ss += unsafe { *qss_p.p().add(q * 32 + b) };
                            }
                            $inv_rms[b] = 1.0 / (ss / (dm as f32) + NORM_EPS).sqrt();
                        }
                    }
                };
            }

            // Helper: sum fixed-order `quad_ss` -> bit-identical `inv_rms[0..bsz]`, then all `actual` threads
            // normalize + quantize disjoint groups `g0..g1` straight into pre-packed (or unpacked) `act1`!
            macro_rules! norm_quant_from_quad_ss {
                ($norm_w:expr, $g_sz:expr, $ng_sz:expr) => {
                    reduce_quad_ss!(inv_rms);
                    let (ng0, ng1) = split_range($ng_sz, tid, actual);
                    if ng0 < ng1 {
                        let c0 = ng0 * $g_sz;
                        let len = (ng1 - ng0) * $g_sz;
                        let w_sl = &$norm_w[c0..c0 + len];
                        if use_i8mm_packed(bsz, dm, $g_sz) {
                            let pairs = bsz / 2;
                            for p in 0..pairs {
                                let r0 = p * 2;
                                unsafe {
                                    let x0 = core::slice::from_raw_parts(x_p.p().add(r0 * dm + c0), len);
                                    let x1 = core::slice::from_raw_parts(x_p.p().add((r0 + 1) * dm + c0), len);
                                    let qp = core::slice::from_raw_parts_mut(a1q_p.p().add(r0 * dm + 2 * c0), 2 * len);
                                    let s0 = core::slice::from_raw_parts_mut(a1s_p.p().add(r0 * $ng_sz + ng0), ng1 - ng0);
                                    let s1 = core::slice::from_raw_parts_mut(a1s_p.p().add((r0 + 1) * $ng_sz + ng0), ng1 - ng0);
                                    norm_quantize_group_pair_packed(x0, inv_rms[r0], x1, inv_rms[r0 + 1], w_sl, $g_sz, qp, s0, s1);
                                }
                            }
                            if bsz & 1 != 0 {
                                let r = bsz - 1;
                                unsafe {
                                    let xr = core::slice::from_raw_parts(x_p.p().add(r * dm + c0), len);
                                    let qr = core::slice::from_raw_parts_mut(a1q_p.p().add(r * dm + c0), len);
                                    let sr = core::slice::from_raw_parts_mut(a1s_p.p().add(r * $ng_sz + ng0), ng1 - ng0);
                                    norm_quantize_group_row(xr, inv_rms[r], w_sl, $g_sz, qr, sr);
                                }
                            }
                        } else {
                            for b in 0..bsz {
                                unsafe {
                                    let xb = core::slice::from_raw_parts(x_p.p().add(b * dm + c0), len);
                                    let qr = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + c0), len);
                                    let sr = core::slice::from_raw_parts_mut(a1s_p.p().add(b * $ng_sz + ng0), ng1 - ng0);
                                    norm_quantize_group_row(xb, inv_rms[b], w_sl, $g_sz, qr, sr);
                                }
                            }
                        }
                    }
                };
            }

            // Helper: normalize + quantize ALL `0..dm` of `x` straight into THIS thread's private L1 `stack_pack`/`stack_sa`
            // (zero second `bar.sync`, zero cross-core cache-line bouncing, 100% bit-identical across 1/2/4/6/8T!).
            macro_rules! norm_quant_local {
                ($norm_w:expr, $g_sz:expr, $ng_sz:expr) => {{
                    reduce_quad_ss!(inv_rms);
                    let qp_all = &mut stack_pack[..bsz * dm];
                    norm_quant_all_local(x_p.p(), bsz, dm, &inv_rms, $norm_w, $g_sz, qp_all, &mut stack_sa[..bsz * $ng_sz]);
                }};
            }

            // --- Phase 0: emb_in_proj + scale + ctrl + quad_ss + Layer-0 pre-packed RMSNorm+Quantize ---
            if use_quad_ss {
                let (q0, q1) = split_range(n_quads, tid, actual);
                if q0 < q1 {
                    let j0 = q0 * 32;
                    let j1 = q1 * 32;
                    let x_all = unsafe { core::slice::from_raw_parts_mut(x_p.p(), bsz * dm) };
                    emb_in.gemm_f16_col_range(emb_f16_ref, bsz, j0, j1, x_all);
                    for q in q0..q1 {
                        let qc = q * 32;
                        let lq = q - q0;
                        for b in 0..bsz {
                            let val = unsafe {
                                let xq = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + qc), 32);
                                for v in xq.iter_mut() {
                                    *v *= self.emb_scale;
                                }
                                if let Some(cv) = ctrl_vec {
                                    add_inplace(xq, &cv[qc..qc + 32]);
                                }
                                sum_sq_f32(xq)
                            };
                            write_quad_ss!(q, lq, b, val);
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if local_norm {
                    norm_quant_local!(first_n1, first_g_sa, first_ng_sa);
                    have_local_a1 = true;
                } else {
                    norm_quant_from_quad_ss!(first_n1, first_g_sa, first_ng_sa);
                    bar.sync(tid, &mut phase);
                }
            } else {
                let n_emb_in_quads = dm / 4;
                let (q0, q1) = split_range(n_emb_in_quads, tid, actual);
                let j0 = q0 * 4;
                let j1 = if tid + 1 == actual { dm } else { q1 * 4 };
                let x_all = unsafe { core::slice::from_raw_parts_mut(x_p.p(), bsz * dm) };
                emb_in.gemm_f16_col_range(emb_f16_ref, bsz, j0, j1, x_all);
                bar.sync(tid, &mut phase);
                for b in b0..b1 {
                    let xb = unsafe { core::slice::from_raw_parts_mut(x_p.p().add(b * dm), dm) };
                    for v in xb.iter_mut() {
                        *v *= self.emb_scale;
                    }
                    if let Some(cv) = ctrl_vec {
                        add_inplace(xb, cv);
                    }
                    let qr = unsafe { core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm), dm) };
                    let sr = unsafe { core::slice::from_raw_parts_mut(a1s_p.p().add(b * first_ng_sa), first_ng_sa) };
                    rms_norm_and_quantize_row(xb, first_n1, NORM_EPS, first_g_sa, qr, sr);
                }
                bar.sync(tid, &mut phase);
            }
            if tid == 0 {
                prof::add(&prof::C.dec_emb, tp_emb0);
            }

            // --- All 6 Decoder Layers in Lockstep (ZERO pool exits!) ---
            for li in 0..n_layers {
                let is_shared = li < self.cfg.shared_dec;
                let layer = if is_shared { &core.dec_layers[li] } else { &self.priv_layers[li - self.cfg.shared_dec] };
                let n2: &[f32] = if is_shared { &self.lang_norms[li][1] } else { layer.norm2.as_deref().unwrap_or(&self.final_norm) };
                let n3: &[f32] = if is_shared { &self.lang_norms[li][2] } else { layer.norm3.as_deref().unwrap_or(&self.final_norm) };
                let g_sa = layer.sa_q.group_size();
                let ng_sa = dm / g_sa;
                let g_sao = layer.sa_o.group_size();
                let ng_sao = dm / g_sao;
                let g_caq = layer.ca_q.group_size();
                let ng_caq = dm / g_caq;
                let g_cao = layer.ca_o.group_size();
                let ng_cao = dm / g_cao;
                let w_gate = &layer.w_gate;
                let g_ffn = w_gate.group_size();
                let ng_ffn = dm / g_ffn;
                let g_dn = layer.w_down.group_size();
                let ng_dn = dff / g_dn;

                // 1. sa_qkv (128B cache-line-aligned static panel split across Q+K+V, ZERO-vzip pre-packed!)
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let (p0, p1) = split_aligned_panels(total_np_qkv, tid, actual);
                    let qs = unsafe { core::slice::from_raw_parts_mut(q_p.p(), bsz * dm) };
                    let ks = unsafe { core::slice::from_raw_parts_mut(k_p.p(), bsz * kv_dim) };
                    let vs = unsafe { core::slice::from_raw_parts_mut(v_p.p(), bsz * kv_dim) };
                    if have_local_a1 {
                        let packed = unsafe { core::slice::from_raw_parts(stack_pack.as_ptr() as *const i8, bsz * dm) };
                        gemm_qkv_panel_range(&layer.sa_q, &layer.sa_k, &layer.sa_v, packed, &stack_sa[..bsz * ng_sa], bsz, p0, p1, qs, ks, vs);
                        have_local_a1 = false;
                    } else {
                        let a1q_raw = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * dm) };
                        let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_sa) };
                        // After shared-layer DepthLoRA, ctrl_layer_vecs (li > 0 only!), or non-quad fallback, `a1q` is unpacked -> pack 2.5 KiB into L1 in ~20 ns!
                        let need_pack = use_i8mm_packed(bsz, dm, g_sa)
                            && (!use_quad_ss || (li > 0 && (ctrl_layer_vecs.is_some() || (li - 1) < self.cfg.shared_dec)));
                        if need_pack {
                            let mut heap_pack: Vec<i8> = Vec::new();
                            let packed: &mut [i8] = if bsz * dm <= stack_pack.len() {
                                &mut stack_pack[..bsz * dm]
                            } else {
                                heap_pack.resize(bsz * dm, 0);
                                &mut heap_pack
                            };
                            pack_rows_i8mm(a1q_raw, bsz, dm, packed);
                            gemm_qkv_panel_range(&layer.sa_q, &layer.sa_k, &layer.sa_v, packed, a1s, bsz, p0, p1, qs, ks, vs);
                        } else {
                            gemm_qkv_panel_range(&layer.sa_q, &layer.sa_k, &layer.sa_v, a1q_raw, a1s, bsz, p0, p1, qs, ks, vs);
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_sa_qkv, tp);
                }

                // 2. sa_attn: QK-Norm + RoPE + SelfKV write + GQA-2 FHM attn + DIRECT quantize into act1!
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let n_groups = bsz * nkv;
                    let (g0, g1) = split_range(n_groups, tid, actual);
                    let q_norm_ref = layer.sa_q_norm.as_deref();
                    let k_norm_ref = layer.sa_k_norm.as_deref();
                    let s_per_hd = hd / g_sao;
                    let mut o0_buf = [0.0f32; 128];
                    let mut o1_buf = [0.0f32; 128];
                    for g_idx in g0..g1 {
                        let b = g_idx / nkv;
                        let kvh = g_idx % nkv;
                        let cap = kvp.cap(b);
                        let kv_base = (li * nkv + kvh) * cap * hd;
                        let step_off = kv_base + step * hd;
                        let (sk, sv) = unsafe {
                            let k_cur = core::slice::from_raw_parts(k_p.p().add(b * kv_dim + kvh * hd), hd);
                            let v_cur = core::slice::from_raw_parts(v_p.p().add(b * kv_dim + kvh * hd), hd);
                            let sk_dst = core::slice::from_raw_parts_mut(kvp.k_ptr(b).add(step_off), hd);
                            let sv_dst = core::slice::from_raw_parts_mut(kvp.v_ptr(b).add(step_off), hd);
                            rms_norm_rope_to_f16(k_cur, k_norm_ref, NORM_EPS, cos, sin, sk_dst);
                            f32_slice_to_f16(v_cur, sv_dst);
                            (
                                core::slice::from_raw_parts(kvp.k_ptr(b).add(kv_base), cur_t * hd),
                                core::slice::from_raw_parts(kvp.v_ptr(b).add(kv_base), cur_t * hd),
                            )
                        };
                        let h0 = kvh * n_rep;
                        if n_rep == 2 {
                            let (q0, q1) = unsafe {
                                let qp = q_p.p().add(b * dm + h0 * hd);
                                let q0 = core::slice::from_raw_parts_mut(qp, hd);
                                let q1 = core::slice::from_raw_parts_mut(qp.add(hd), hd);
                                if let Some(qn) = q_norm_ref {
                                    rms_norm_rope_inplace(q0, qn, NORM_EPS, cos, sin);
                                    rms_norm_rope_inplace(q1, qn, NORM_EPS, cos, sin);
                                } else {
                                    apply_rope_inplace(q0, cos, sin);
                                    apply_rope_inplace(q1, cos, sin);
                                }
                                (&*q0, &*q1)
                            };
                            attn_gqa2_f16(q0, q1, sk, sv, cur_t, hd, inv_sqrt_hd, &mut o0_buf[..hd], &mut o1_buf[..hd]);
                            unsafe {
                                let qd0 = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + h0 * hd), hd);
                                let sd0 = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_sao + h0 * s_per_hd), s_per_hd);
                                quantize_row(&o0_buf[..hd], g_sao, qd0, sd0);
                                let qd1 = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + (h0 + 1) * hd), hd);
                                let sd1 = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_sao + (h0 + 1) * s_per_hd), s_per_hd);
                                quantize_row(&o1_buf[..hd], g_sao, qd1, sd1);
                            }
                        } else {
                            let mut stack_s = [0.0f32; 512];
                            let mut heap_s: Vec<f32> = Vec::new();
                            let scores: &mut [f32] = if cur_t <= 512 {
                                &mut stack_s[..cur_t]
                            } else {
                                heap_s.resize(cur_t, 0.0);
                                &mut heap_s
                            };
                            for h_sub in 0..n_rep {
                                let head = h0 + h_sub;
                                let qh = unsafe {
                                    let qh = core::slice::from_raw_parts_mut(q_p.p().add(b * dm + head * hd), hd);
                                    if let Some(qn) = q_norm_ref {
                                        rms_norm_inplace(qh, qn, NORM_EPS);
                                    }
                                    apply_rope_inplace(qh, cos, sin);
                                    &*qh
                                };
                                attn_scores_f16(qh, sk, cur_t, hd, inv_sqrt_hd, scores);
                                softmax_inplace(scores);
                                attn_weighted_sum_f16(scores, sv, cur_t, hd, &mut o0_buf[..hd]);
                                unsafe {
                                    let qd = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + head * hd), hd);
                                    let sd = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_sao + head * s_per_hd), s_per_hd);
                                    quantize_row(&o0_buf[..hd], g_sao, qd, sd);
                                }
                            }
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_sa_attn, tp);
                }

                // 3. sa_o -> in-L1 128B-aligned residual add + quad_ss -> ALL-thread pre-packed norm+quant(n2)!
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let (jp0, jp1) = split_aligned_panels(np_dm, tid, actual);
                    if jp0 < jp1 {
                        let a1q_raw = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * dm) };
                        let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_sao) };
                        let po = unsafe { core::slice::from_raw_parts_mut(proj_p.p(), bsz * dm) };
                        if use_i8mm_packed(bsz, dm, g_sao) {
                            let mut heap_pack: Vec<i8> = Vec::new();
                            let packed: &mut [i8] = if bsz * dm <= stack_pack.len() {
                                &mut stack_pack[..bsz * dm]
                            } else {
                                heap_pack.resize(bsz * dm, 0);
                                &mut heap_pack
                            };
                            pack_rows_i8mm(a1q_raw, bsz, dm, packed);
                            layer.sa_o.block_int_range(packed, a1s, bsz, jp0, jp1, po);
                        } else {
                            layer.sa_o.block_int_range(a1q_raw, a1s, bsz, jp0, jp1, po);
                        }
                        if use_quad_ss && jp0 % 4 == 0 && jp1 % 4 == 0 {
                            let q0 = jp0 / 4;
                            let q1 = jp1 / 4;
                            for q in q0..q1 {
                                let qc = q * 32;
                                let lq = q - q0;
                                for b in 0..bsz {
                                    let val = unsafe {
                                        let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + qc), 32);
                                        let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + qc), 32);
                                        add_and_sum_sq_f32(xb, pb)
                                    };
                                    write_quad_ss!(q, lq, b, val);
                                }
                            }
                        } else {
                            let j0 = jp0 * 8;
                            let j1 = (jp1 * 8).min(dm);
                            for b in 0..bsz {
                                unsafe {
                                    let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + j0), j1 - j0);
                                    let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + j0), j1 - j0);
                                    add_inplace(xb, pb);
                                }
                            }
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if !local_norm {
                    if use_quad_ss {
                        norm_quant_from_quad_ss!(n2, g_caq, ng_caq);
                    } else {
                        for b in b0..b1 {
                            unsafe {
                                let xb = core::slice::from_raw_parts(x_p.p().add(b * dm), dm);
                                let qr = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm), dm);
                                let sr = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_caq), ng_caq);
                                rms_norm_and_quantize_row(xb, n2, NORM_EPS, g_caq, qr, sr);
                            }
                        }
                    }
                    bar.sync(tid, &mut phase);
                }
                if tid == 0 {
                    prof::add(&prof::C.dec_sa_o, tp);
                }

                // 4. ca_q -> q (L1-local norm+quant with ZERO barrier #2 when `local_norm`!)
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let (jp0, jp1) = split_aligned_panels(np_dm, tid, actual);
                    let qs = unsafe { core::slice::from_raw_parts_mut(q_p.p(), bsz * dm) };
                    if local_norm {
                        norm_quant_local!(n2, g_caq, ng_caq);
                        let packed = unsafe { core::slice::from_raw_parts(stack_pack.as_ptr() as *const i8, bsz * dm) };
                        layer.ca_q.block_int_range(packed, &stack_sa[..bsz * ng_caq], bsz, jp0, jp1, qs);
                    } else {
                        let a1q_raw = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * dm) };
                        let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_caq) };
                        if !use_quad_ss && use_i8mm_packed(bsz, dm, g_caq) {
                            let mut heap_pack = vec![0i8; bsz * dm];
                            pack_rows_i8mm(a1q_raw, bsz, dm, &mut heap_pack);
                            layer.ca_q.block_int_range(&heap_pack, a1s, bsz, jp0, jp1, qs);
                        } else {
                            layer.ca_q.block_int_range(a1q_raw, a1s, bsz, jp0, jp1, qs);
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_ca_q, tp);
                }

                // 5. PARALLEL ca_q_norm + Cross-Attention + DIRECT pre-packed quantize into act1!
                let tp = if tid == 0 { prof::mark() } else { None };
                let ca_prepacked = bsz == 4 && hd == 64 && use_i8mm_packed(bsz, dm, g_cao);
                {
                    let ck_layer = &cross.k[li];
                    let cv_layer = &cross.v[li];
                    let qn_ref = layer.ca_q_norm.as_deref();
                    let s_per_hd = hd / g_cao;
                    if bsz == 4 && hd == 64 && actual >= 6 && s_len >= 64 {
                        let (t0, t1) = split_range(nh * 2, tid, actual);
                        let mut o0 = [0.0f32; 64];
                        let mut o1 = [0.0f32; 64];
                        for task in t0..t1 {
                            let head = task / 2;
                            let b_base = (task % 2) * 2;
                            let h_off = head * 64;
                            let kvh = head / c_rep;
                            let kh_base = kvh * s_len * 64;
                            let ck = &ck_layer[kh_base..kh_base + s_len * 64];
                            let cv = &cv_layer[kh_base..kh_base + s_len * 64];
                            let (q0, q1) = unsafe {
                                let p = q_p.p();
                                let s0 = core::slice::from_raw_parts_mut(p.add(b_base * dm + h_off), 64);
                                let s1 = core::slice::from_raw_parts_mut(p.add((b_base + 1) * dm + h_off), 64);
                                if let Some(qn) = qn_ref {
                                    rms_norm_inplace(s0, qn, NORM_EPS);
                                    rms_norm_inplace(s1, qn, NORM_EPS);
                                }
                                (&*s0, &*s1)
                            };
                            attn_gqa2_f16(q0, q1, ck, cv, s_len, 64, inv_sqrt_hd, &mut o0, &mut o1);
                            unsafe {
                                let sd0 = core::slice::from_raw_parts_mut(a1s_p.p().add(b_base * ng_cao + head * s_per_hd), s_per_hd);
                                let sd1 = core::slice::from_raw_parts_mut(a1s_p.p().add((b_base + 1) * ng_cao + head * s_per_hd), s_per_hd);
                                if ca_prepacked {
                                    let qp = core::slice::from_raw_parts_mut(a1q_p.p().add(b_base * dm + 2 * h_off), 128);
                                    quantize_row_pair_packed(&o0, &o1, g_cao, qp, sd0, sd1);
                                } else {
                                    let qd0 = core::slice::from_raw_parts_mut(a1q_p.p().add(b_base * dm + h_off), 64);
                                    let qd1 = core::slice::from_raw_parts_mut(a1q_p.p().add((b_base + 1) * dm + h_off), 64);
                                    quantize_row(&o0, g_cao, qd0, sd0);
                                    quantize_row(&o1, g_cao, qd1, sd1);
                                }
                            }
                        }
                    } else if bsz == 4 && hd == 64 {
                        let (h0, h1) = split_range(nh, tid, actual);
                        let mut o0 = [0.0f32; 64];
                        let mut o1 = [0.0f32; 64];
                        let mut o2 = [0.0f32; 64];
                        let mut o3 = [0.0f32; 64];
                        for head in h0..h1 {
                            let h_off = head * 64;
                            let kvh = head / c_rep;
                            let kh_base = kvh * s_len * 64;
                            let ck = &ck_layer[kh_base..kh_base + s_len * 64];
                            let cv = &cv_layer[kh_base..kh_base + s_len * 64];
                            let (q0, q1, q2, q3) = unsafe {
                                let p = q_p.p();
                                let s0 = core::slice::from_raw_parts_mut(p.add(h_off), 64);
                                let s1 = core::slice::from_raw_parts_mut(p.add(dm + h_off), 64);
                                let s2 = core::slice::from_raw_parts_mut(p.add(2 * dm + h_off), 64);
                                let s3 = core::slice::from_raw_parts_mut(p.add(3 * dm + h_off), 64);
                                if let Some(qn) = qn_ref {
                                    rms_norm_inplace(s0, qn, NORM_EPS);
                                    rms_norm_inplace(s1, qn, NORM_EPS);
                                    rms_norm_inplace(s2, qn, NORM_EPS);
                                    rms_norm_inplace(s3, qn, NORM_EPS);
                                }
                                (&*s0, &*s1, &*s2, &*s3)
                            };
                            attn_cross_f16_batch4(q0, q1, q2, q3, ck, cv, s_len, 64, inv_sqrt_hd, &mut o0, &mut o1, &mut o2, &mut o3);
                            if ca_prepacked {
                                unsafe {
                                    let qp0 = core::slice::from_raw_parts_mut(a1q_p.p().add(2 * h_off), 128);
                                    let sd0 = core::slice::from_raw_parts_mut(a1s_p.p().add(head * s_per_hd), s_per_hd);
                                    let sd1 = core::slice::from_raw_parts_mut(a1s_p.p().add(ng_cao + head * s_per_hd), s_per_hd);
                                    quantize_row_pair_packed(&o0, &o1, g_cao, qp0, sd0, sd1);
                                    let qp1 = core::slice::from_raw_parts_mut(a1q_p.p().add(2 * dm + 2 * h_off), 128);
                                    let sd2 = core::slice::from_raw_parts_mut(a1s_p.p().add(2 * ng_cao + head * s_per_hd), s_per_hd);
                                    let sd3 = core::slice::from_raw_parts_mut(a1s_p.p().add(3 * ng_cao + head * s_per_hd), s_per_hd);
                                    quantize_row_pair_packed(&o2, &o3, g_cao, qp1, sd2, sd3);
                                }
                            } else {
                                let outs = [&o0, &o1, &o2, &o3];
                                for b in 0..4 {
                                    unsafe {
                                        let qd = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + h_off), 64);
                                        let sd = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_cao + head * s_per_hd), s_per_hd);
                                        quantize_row(outs[b], g_cao, qd, sd);
                                    }
                                }
                            }
                        }
                    } else {
                        let (t0, t1) = split_range(bsz * nh, tid, actual);
                        let mut oh = [0.0f32; 128];
                        let mut stack_s = [0.0f32; 512];
                        let mut heap_s: Vec<f32> = Vec::new();
                        let scores: &mut [f32] = if s_len <= 512 {
                            &mut stack_s[..s_len]
                        } else {
                            heap_s.resize(s_len, 0.0);
                            &mut heap_s
                        };
                        for task in t0..t1 {
                            let b = task / nh;
                            let head = task % nh;
                            let h_off = head * hd;
                            let kvh = head / c_rep;
                            let kh_base = kvh * s_len * hd;
                            let ck = &ck_layer[kh_base..kh_base + s_len * hd];
                            let cv = &cv_layer[kh_base..kh_base + s_len * hd];
                            let qh = unsafe {
                                let s = core::slice::from_raw_parts_mut(q_p.p().add(b * dm + h_off), hd);
                                if let Some(qn) = qn_ref {
                                    rms_norm_inplace(s, qn, NORM_EPS);
                                }
                                &*s
                            };
                            attn_scores_f16(qh, ck, s_len, hd, inv_sqrt_hd, scores);
                            softmax_inplace(scores);
                            attn_weighted_sum_f16(scores, cv, s_len, hd, &mut oh[..hd]);
                            unsafe {
                                let qd = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm + h_off), hd);
                                let sd = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_cao + head * s_per_hd), s_per_hd);
                                quantize_row(&oh[..hd], g_cao, qd, sd);
                            }
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_ca_attn, tp);
                }

                // 6. ca_o -> in-L1 128B-aligned residual add + quad_ss -> ALL-thread pre-packed norm+quant(n3)!
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let (jp0, jp1) = split_aligned_panels(np_dm, tid, actual);
                    if jp0 < jp1 {
                        let a1q_raw = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * dm) };
                        let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_cao) };
                        let po = unsafe { core::slice::from_raw_parts_mut(proj_p.p(), bsz * dm) };
                        if !ca_prepacked && use_i8mm_packed(bsz, dm, g_cao) {
                            let mut heap_pack: Vec<i8> = Vec::new();
                            let packed: &mut [i8] = if bsz * dm <= stack_pack.len() {
                                &mut stack_pack[..bsz * dm]
                            } else {
                                heap_pack.resize(bsz * dm, 0);
                                &mut heap_pack
                            };
                            pack_rows_i8mm(a1q_raw, bsz, dm, packed);
                            layer.ca_o.block_int_range(packed, a1s, bsz, jp0, jp1, po);
                        } else {
                            layer.ca_o.block_int_range(a1q_raw, a1s, bsz, jp0, jp1, po);
                        }
                        if use_quad_ss && jp0 % 4 == 0 && jp1 % 4 == 0 {
                            let q0 = jp0 / 4;
                            let q1 = jp1 / 4;
                            for q in q0..q1 {
                                let qc = q * 32;
                                let lq = q - q0;
                                for b in 0..bsz {
                                    let val = unsafe {
                                        let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + qc), 32);
                                        let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + qc), 32);
                                        add_and_sum_sq_f32(xb, pb)
                                    };
                                    write_quad_ss!(q, lq, b, val);
                                }
                            }
                        } else {
                            let j0 = jp0 * 8;
                            let j1 = (jp1 * 8).min(dm);
                            for b in 0..bsz {
                                unsafe {
                                    let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + j0), j1 - j0);
                                    let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + j0), j1 - j0);
                                    add_inplace(xb, pb);
                                }
                            }
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if !local_norm {
                    if use_quad_ss {
                        norm_quant_from_quad_ss!(n3, g_ffn, ng_ffn);
                    } else {
                        for b in b0..b1 {
                            unsafe {
                                let xb = core::slice::from_raw_parts(x_p.p().add(b * dm), dm);
                                let qr = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm), dm);
                                let sr = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_ffn), ng_ffn);
                                rms_norm_and_quantize_row(xb, n3, NORM_EPS, g_ffn, qr, sr);
                            }
                        }
                    }
                    bar.sync(tid, &mut phase);
                }
                if tid == 0 {
                    prof::add(&prof::C.dec_ca_o, tp);
                }

                // 7. Fused SwiGLU + pre-packed quantize straight into act2 (L1-local norm+quant with ZERO barrier #2!)
                let tp = if tid == 0 { prof::mark() } else { None };
                {
                    let (fg0, fg1) = split_range(ng_dn, tid, actual);
                    let a2q = unsafe { core::slice::from_raw_parts_mut(a2q_p.p(), bsz * dff) };
                    let a2s = unsafe { core::slice::from_raw_parts_mut(a2s_p.p(), bsz * ng_dn) };
                    if local_norm {
                        norm_quant_local!(n3, g_ffn, ng_ffn);
                        let packed = unsafe { core::slice::from_raw_parts(stack_pack.as_ptr() as *const i8, bsz * dm) };
                        gemm_swiglu_quantize_group_range(
                            w_gate, &layer.w_up, packed, &stack_sa[..bsz * ng_ffn], bsz, dm, g_ffn, g_dn, fg0, fg1, a2q, a2s,
                        );
                    } else {
                        let a1q_raw = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * dm) };
                        let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_ffn) };
                        if !use_quad_ss && use_i8mm_packed(bsz, dm, g_ffn) {
                            let mut heap_pack = vec![0i8; bsz * dm];
                            pack_rows_i8mm(a1q_raw, bsz, dm, &mut heap_pack);
                            gemm_swiglu_quantize_group_range(
                                w_gate, &layer.w_up, &heap_pack, a1s, bsz, dm, g_ffn, g_dn, fg0, fg1, a2q, a2s,
                            );
                        } else {
                            gemm_swiglu_quantize_group_range(
                                w_gate, &layer.w_up, a1q_raw, a1s, bsz, dm, g_ffn, g_dn, fg0, fg1, a2q, a2s,
                            );
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_ffn_gu, tp);
                }

                // 8. w_down -> in-L1 128B-aligned residual add (+ quad_ss on private layers `li >= shared_dec` when ctrl_layer_vecs is None!)
                let tp = if tid == 0 { prof::mark() } else { None };
                let fuse_down_ss = !is_shared && use_quad_ss && ctrl_layer_vecs.is_none();
                {
                    let (jp0, jp1) = split_aligned_panels(np_dm, tid, actual);
                    if jp0 < jp1 {
                        let a2q = unsafe { core::slice::from_raw_parts(a2q_p.p(), bsz * dff) };
                        let a2s = unsafe { core::slice::from_raw_parts(a2s_p.p(), bsz * ng_dn) };
                        let po = unsafe { core::slice::from_raw_parts_mut(proj_p.p(), bsz * dm) };
                        layer.w_down.block_int_range(a2q, a2s, bsz, jp0, jp1, po);
                        if fuse_down_ss && jp0 % 4 == 0 && jp1 % 4 == 0 {
                            let q0 = jp0 / 4;
                            let q1 = jp1 / 4;
                            for q in q0..q1 {
                                let qc = q * 32;
                                let lq = q - q0;
                                for b in 0..bsz {
                                    let val = unsafe {
                                        let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + qc), 32);
                                        let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + qc), 32);
                                        add_and_sum_sq_f32(xb, pb)
                                    };
                                    write_quad_ss!(q, lq, b, val);
                                }
                            }
                        } else {
                            let j0 = jp0 * 8;
                            let j1 = (jp1 * 8).min(dm);
                            for b in 0..bsz {
                                unsafe {
                                    let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm + j0), j1 - j0);
                                    let pb = core::slice::from_raw_parts(proj_p.p().add(b * dm + j0), j1 - j0);
                                    add_inplace(xb, pb);
                                }
                            }
                        }
                    }
                }
                bar.sync(tid, &mut phase);
                if tid == 0 {
                    prof::add(&prof::C.dec_ffn_dn, tp);
                }

                // 9. Parallel DepthLoRA (shared) OR L1-local pre-packed norm / final_norm+f16 (private, ZERO barrier #2!)
                let tp = if tid == 0 { prof::mark() } else { None };
                if fuse_down_ss {
                    if li + 1 < n_layers {
                        let nxt_layer = &self.priv_layers[li + 1 - self.cfg.shared_dec];
                        let nxt_n1: &[f32] = nxt_layer.norm1.as_deref().unwrap_or(&self.final_norm);
                        let nxt_g = nxt_layer.sa_q.group_size();
                        let nxt_ng = dm / nxt_g;
                        if local_norm {
                            norm_quant_local!(nxt_n1, nxt_g, nxt_ng);
                            have_local_a1 = true;
                        } else {
                            norm_quant_from_quad_ss!(nxt_n1, nxt_g, nxt_ng);
                            bar.sync(tid, &mut phase);
                        }
                    } else if local_norm && bsz * dm <= stack_hf16.len() {
                        reduce_quad_ss!(inv_rms);
                        let hf_all = &mut stack_hf16[..bsz * dm];
                        for b in 0..bsz {
                            unsafe {
                                let xb = core::slice::from_raw_parts(x_p.p().add(b * dm), dm);
                                norm_slice_to_f16(xb, inv_rms[b], &self.final_norm[..dm], &mut hf_all[b * dm..(b + 1) * dm]);
                            }
                        }
                        have_local_hf16 = true;
                    } else {
                        reduce_quad_ss!(inv_rms);
                        let (q0, q1) = split_range(n_quads, tid, actual);
                        if q0 < q1 {
                            let c0 = q0 * 32;
                            let len = (q1 - q0) * 32;
                            for b in 0..bsz {
                                unsafe {
                                    let xb = core::slice::from_raw_parts(x_p.p().add(b * dm + c0), len);
                                    let hf = core::slice::from_raw_parts_mut(hf16_p.p().add(b * dm + c0), len);
                                    norm_slice_to_f16(xb, inv_rms[b], &self.final_norm[c0..c0 + len], hf);
                                }
                            }
                        }
                        bar.sync(tid, &mut phase);
                    }
                } else {
                    for b in b0..b1 {
                        unsafe {
                            let xb = core::slice::from_raw_parts_mut(x_p.p().add(b * dm), dm);
                            let pb = core::slice::from_raw_parts_mut(proj_p.p().add(b * dm), dm);
                            if is_shared {
                                let lb = core::slice::from_raw_parts_mut(lora_p.p().add(b * r_dim_cap), r_dim_cap);
                                self.lang_loras[li].apply_row(xb, lb, pb);
                            }
                            if li + 1 < n_layers {
                                if let Some(cv_l) = ctrl_layer_vecs {
                                    add_inplace(xb, &cv_l[li * dm..(li + 1) * dm]);
                                }
                                let nxt_shared = li + 1 < self.cfg.shared_dec;
                                let nxt_layer = if nxt_shared {
                                    &core.dec_layers[li + 1]
                                } else {
                                    &self.priv_layers[li + 1 - self.cfg.shared_dec]
                                };
                                let nxt_n1: &[f32] = if nxt_shared {
                                    &self.lang_norms[li + 1][0]
                                } else {
                                    nxt_layer.norm1.as_deref().unwrap_or(&self.final_norm)
                                };
                                let nxt_g = nxt_layer.sa_q.group_size();
                                let nxt_ng = dm / nxt_g;
                                let qr = core::slice::from_raw_parts_mut(a1q_p.p().add(b * dm), dm);
                                let sr = core::slice::from_raw_parts_mut(a1s_p.p().add(b * nxt_ng), nxt_ng);
                                rms_norm_and_quantize_row(xb, nxt_n1, NORM_EPS, nxt_g, qr, sr);
                            } else {
                                let hb = core::slice::from_raw_parts_mut(h_p.p().add(b * dm), dm);
                                let hf = core::slice::from_raw_parts_mut(hf16_p.p().add(b * dm), dm);
                                rms_norm(xb, &self.final_norm, NORM_EPS, hb);
                                if let Some(cv_l) = ctrl_layer_vecs {
                                    add_inplace(hb, &cv_l[(n_layers - 1) * dm..n_layers * dm]);
                                }
                                f32_slice_to_f16(hb, hf);
                            }
                        }
                    }
                    bar.sync(tid, &mut phase);
                }
                if tid == 0 {
                    prof::add(&prof::C.dec_lora, tp);
                }
            }

            // --- Phase Final: emb_out_proj + DIRECT pre-packed quantize into act1 + 24-chunk fused lm_head! ---
            let tp_proj = if tid == 0 { prof::mark() } else { None };
            {
                let (eg0, eg1) = split_range(n_emb_out_grps, tid, actual);
                if eg0 < eg1 {
                    let j0 = eg0 * g_emb;
                    let j1 = eg1 * g_emb;
                    let len = j1 - j0;
                    let hf_all = if have_local_hf16 {
                        unsafe { core::slice::from_raw_parts(stack_hf16.as_ptr() as *const u16, bsz * dm) }
                    } else {
                        unsafe { core::slice::from_raw_parts(hf16_p.p(), bsz * dm) }
                    };
                    let eh_all = unsafe { core::slice::from_raw_parts_mut(embh_p.p(), bsz * de) };
                    emb_out.gemm_f16_col_range(hf_all, bsz, j0, j1, eh_all);
                    if use_i8mm_packed(bsz, de, g_emb) {
                        let pairs = bsz / 2;
                        for p in 0..pairs {
                            let r0 = p * 2;
                            unsafe {
                                let s0_in = &eh_all[r0 * de + j0..r0 * de + j1];
                                let s1_in = &eh_all[(r0 + 1) * de + j0..(r0 + 1) * de + j1];
                                let qp = core::slice::from_raw_parts_mut(a1q_p.p().add(r0 * de + 2 * j0), 2 * len);
                                let sd0 = core::slice::from_raw_parts_mut(a1s_p.p().add(r0 * ng_emb + eg0), eg1 - eg0);
                                let sd1 = core::slice::from_raw_parts_mut(a1s_p.p().add((r0 + 1) * ng_emb + eg0), eg1 - eg0);
                                quantize_row_pair_packed(s0_in, s1_in, g_emb, qp, sd0, sd1);
                            }
                        }
                        if bsz & 1 != 0 {
                            let r = bsz - 1;
                            let slice = &eh_all[r * de + j0..r * de + j1];
                            unsafe {
                                let qd = core::slice::from_raw_parts_mut(a1q_p.p().add(r * de + j0), len);
                                let sd = core::slice::from_raw_parts_mut(a1s_p.p().add(r * ng_emb + eg0), eg1 - eg0);
                                quantize_row(slice, g_emb, qd, sd);
                            }
                        }
                    } else {
                        for b in 0..bsz {
                            let slice = &eh_all[b * de + j0..b * de + j1];
                            unsafe {
                                let qd = core::slice::from_raw_parts_mut(a1q_p.p().add(b * de + j0), len);
                                let sd = core::slice::from_raw_parts_mut(a1s_p.p().add(b * ng_emb + eg0), eg1 - eg0);
                                quantize_row(slice, g_emb, qd, sd);
                            }
                        }
                    }
                }
            }
            bar.sync(tid, &mut phase);
            if tid == 0 {
                prof::add(&prof::C.dec_lm_proj, tp_proj);
            }

            let tp_lm = if tid == 0 { prof::mark() } else { None };
            {
                let (c0, c1) = split_range(n_lm_chunks, tid, actual);
                if c0 < c1 {
                    let a1q = unsafe { core::slice::from_raw_parts(a1q_p.p(), bsz * de) };
                    let a1s = unsafe { core::slice::from_raw_parts(a1s_p.p(), bsz * ng_emb) };
                    if want_topk {
                        let st_all = unsafe { core::slice::from_raw_parts_mut(stats_p.p(), n_lm_chunks * bsz) };
                        tok_q4.lm_head_chunk_range(a1q, a1s, bsz, c0, c1, k_top, st_all);
                    } else {
                        let bs_all = unsafe { core::slice::from_raw_parts_mut(bests_p.p(), n_lm_chunks) };
                        tok_q4.lm_head_argmax_chunk_range(a1q, a1s, c0, c1, bs_all);
                    }
                }
            }
            if tid == 0 {
                prof::add(&prof::C.dec_lm_head, tp_lm);
            }
        });
    }

    /// Run ONE single-beam decode step, filling `state.logits()`.
    pub fn decode_step_logits(&self, core: &SharedCore, state: &mut DecodeState, cur_tok: u32) {
        let step = state.step;
        let cross = state.cross.clone();
        let mut kvs: [&mut SelfKV; 1] = [&mut state.self_kv];
        self.decode_batch_hidden(
            core,
            &cross,
            state.ctrl_vec.as_deref(),
            state.ctrl_layer_vecs.as_deref(),
            step,
            &[cur_tok],
            &mut kvs,
            &mut state.scratch,
        );
        let de = self.cfg.d_emb;
        if state.scratch.logits.len() < self.cfg.vocab_size {
            state.scratch.logits.resize(self.cfg.vocab_size, 0.0);
        }
        let tp = prof::mark();
        self.token_emb.gemm(&state.scratch.emb_h[..de], 1, &mut state.scratch.logits[..self.cfg.vocab_size]);
        prof::add(&prof::C.dec_lm_head, tp);
        state.step += 1;
    }

    /// Run ONE greedy decode step and return argmax token ID (fused persistent decoder + LM-head argmax, ZERO logits buffer!).
    pub fn decode_step(&self, core: &SharedCore, state: &mut DecodeState, cur_tok: u32) -> u32 {
        let step = state.step;
        let cross = state.cross.clone();
        let mut kvs: [&mut SelfKV; 1] = [&mut state.self_kv];
        if let Some(tok_q4) = self.token_emb.as_q4().filter(|_| self.can_use_persistent_decoder(core, 1)) {
            let n_chunks = tok_q4.lm_n_chunks();
            let mut bests_stack = [(f32::NEG_INFINITY, 2u32); 32];
            let mut bests_heap: Vec<(f32, u32)> = Vec::new();
            let bests: &mut [(f32, u32)] = if n_chunks <= bests_stack.len() {
                &mut bests_stack[..n_chunks]
            } else {
                bests_heap.resize(n_chunks, (f32::NEG_INFINITY, 2u32));
                &mut bests_heap
            };
            self.decode_step_persistent(
                core,
                &cross,
                state.ctrl_vec.as_deref(),
                state.ctrl_layer_vecs.as_deref(),
                step,
                &[cur_tok],
                &mut kvs,
                &mut state.scratch,
                1,
                None,
                Some(bests),
            );
            let mut best_v = f32::NEG_INFINITY;
            let mut best_i = 2u32;
            for &(v, i) in bests.iter() {
                if v > best_v {
                    best_v = v;
                    best_i = i;
                }
            }
            state.step += 1;
            return best_i;
        }
        self.decode_batch_hidden(
            core,
            &cross,
            state.ctrl_vec.as_deref(),
            state.ctrl_layer_vecs.as_deref(),
            step,
            &[cur_tok],
            &mut kvs,
            &mut state.scratch,
        );
        let de = self.cfg.d_emb;
        let tp = prof::mark();
        let best_id = self.token_emb.gemm_argmax_skip_pad(&state.scratch.emb_h[..de]);
        prof::add(&prof::C.dec_lm_head, tp);
        state.step += 1;
        best_id
    }

    /// Greedy generation from precomputed `CrossKV` (allows caller to drop `taps` before decoding!).
    pub fn generate_greedy_from_cross(
        &self,
        core: &SharedCore,
        cross: Arc<CrossKV>,
        max_new_tokens: usize,
        ctrl_mask: u16,
    ) -> Vec<u32> {
        let max_new_tokens = max_new_tokens.min(self.cfg.max_len);
        if cross.src_len == 0 || max_new_tokens == 0 {
            return Vec::new();
        }
        let hd = self.cfg.d_model / self.cfg.n_heads;
        let mut state = DecodeState {
            step: 0,
            cross,
            self_kv: SelfKV::new(self.cfg.dec_layers, self.cfg.dec_kv_heads, hd, 64),
            ctrl_vec: self.compute_ctrl_vec(ctrl_mask),
            ctrl_layer_vecs: self.compute_ctrl_layer_vecs(ctrl_mask),
            scratch: DecodeScratch::new(&self.cfg, 1, false),
        };
        let mut out = Vec::with_capacity(64);
        let mut cur = BOS_ID;
        for _ in 0..max_new_tokens {
            let nxt = self.decode_step(core, &mut state, cur);
            if nxt == EOS_ID {
                break;
            }
            out.push(nxt);
            cur = nxt;
        }
        out
    }

    /// Greedy generation returning token IDs (excluding BOS/EOS).
    pub fn generate_greedy(
        &self,
        core: &SharedCore,
        taps: &[Vec<f32>],
        src_len: usize,
        max_new_tokens: usize,
        ctrl_mask: u16,
    ) -> Vec<u32> {
        let cross = self.precompute_cross_kv(core, taps, src_len);
        self.generate_greedy_from_cross(core, cross, max_new_tokens, ctrl_mask)
    }
}

struct BeamHyp {
    kv_slot: usize,
    toks: Vec<u32>,
    last_tok: u32,
    score: f32,
    finished: bool,
}

/// Incremental batched beam-search state for live token-by-token streaming (`beam = 2..=8`).
pub struct BeamDecodeState {
    cross: Arc<CrossKV>,
    ctrl_vec: Option<Vec<f32>>,
    ctrl_layer_vecs: Option<Vec<f32>>,
    beam_size: usize,
    max_new_tokens: usize,
    length_penalty: f32,
    init_cap: usize,
    step: usize,
    kv_pool: Vec<Option<SelfKV>>,
    free_slots: Vec<usize>,
    beams: Vec<BeamHyp>,
    scratch: DecodeScratch,
    active_idx: Vec<usize>,
    cur_toks: Vec<u32>,
    cands: Vec<(f32, usize, u32)>,
    use_cnt: Vec<usize>,
}

impl BeamDecodeState {
    /// Return the current highest length-normalized hypothesis tokens (zero allocation).
    pub fn best_tokens(&self) -> &[u32] {
        let mut best_norm = f32::NEG_INFINITY;
        let mut best: &[u32] = &[];
        for b in &self.beams {
            let lp = ((5.0 + b.toks.len() as f32) / 6.0).powf(self.length_penalty);
            let ns = b.score / lp.max(1e-6);
            if ns > best_norm {
                best_norm = ns;
                best = &b.toks;
            }
        }
        best
    }

    pub fn into_best_tokens(self) -> Vec<u32> {
        let mut best_norm = f32::NEG_INFINITY;
        let mut best_toks = Vec::new();
        for b in self.beams {
            let lp = ((5.0 + b.toks.len() as f32) / 6.0).powf(self.length_penalty);
            let ns = b.score / lp.max(1e-6);
            if ns > best_norm {
                best_norm = ns;
                best_toks = b.toks;
            }
        }
        best_toks
    }

    pub fn is_done(&self) -> bool {
        self.cross.src_len == 0
            || self.step >= self.max_new_tokens
            || self.beams.iter().all(|b| b.finished)
    }
}

impl LangDecoder {
    /// Initialize incremental batched beam search from precomputed `CrossKV`.
    pub fn init_beam_from_cross(
        &self,
        cross: Arc<CrossKV>,
        beam_size: usize,
        max_new_tokens: usize,
        length_penalty: f32,
        ctrl_mask: u16,
    ) -> BeamDecodeState {
        let max_new_tokens = max_new_tokens.min(self.cfg.max_len);
        let beam_size = beam_size.clamp(1, 8);
        let length_penalty = if length_penalty.is_finite() { length_penalty.clamp(0.0, 5.0) } else { 0.6 };
        let ctrl_vec = self.compute_ctrl_vec(ctrl_mask);
        let ctrl_layer_vecs = self.compute_ctrl_layer_vecs(ctrl_mask);
        let hd = self.cfg.d_model / self.cfg.n_heads;
        let src_len = cross.src_len;
        let init_cap = (src_len + 32).min(max_new_tokens.max(1)).clamp(32, 128);
        let kv_pool: Vec<Option<SelfKV>> = (0..beam_size)
            .map(|_| Some(SelfKV::new(self.cfg.dec_layers, self.cfg.dec_kv_heads, hd, init_cap)))
            .collect();
        let free_slots: Vec<usize> = (1..beam_size).rev().collect();
        let beams = vec![BeamHyp {
            kv_slot: 0,
            toks: Vec::with_capacity(64),
            last_tok: BOS_ID,
            score: 0.0,
            finished: src_len == 0 || max_new_tokens == 0,
        }];
        BeamDecodeState {
            cross,
            ctrl_vec,
            ctrl_layer_vecs,
            beam_size,
            max_new_tokens,
            length_penalty,
            init_cap,
            step: 0,
            kv_pool,
            free_slots,
            beams,
            scratch: DecodeScratch::new(&self.cfg, beam_size, false),
            active_idx: Vec::with_capacity(beam_size),
            cur_toks: Vec::with_capacity(beam_size),
            cands: Vec::with_capacity(beam_size * beam_size),
            use_cnt: vec![0; beam_size],
        }
    }

    /// Run ONE batched beam-search decode step. Returns `true` if a step executed, `false` when complete.
    pub fn beam_step(&self, core: &SharedCore, st: &mut BeamDecodeState) -> bool {
        if st.is_done() {
            return false;
        }
        let step = st.step;
        let hd = self.cfg.d_model / self.cfg.n_heads;
        let de = self.cfg.d_emb;
        let beam_size = st.beam_size;

        st.active_idx.clear();
        st.cur_toks.clear();
        for (i, b) in st.beams.iter().enumerate() {
            if !b.finished {
                st.active_idx.push(i);
                st.cur_toks.push(b.last_tok);
            }
        }
        let n_act = st.active_idx.len();
        if n_act == 0 {
            return false;
        }

        // Borrow the active beams' SelfKV slots disjointly (zero alloc!)
        let mut active_kvs: Vec<SelfKV> = Vec::with_capacity(n_act);
        for &i in &st.active_idx {
            let slot = st.beams[i].kv_slot;
            let kv = st.kv_pool
                .get_mut(slot)
                .and_then(|s| s.take())
                .unwrap_or_else(|| SelfKV::new(self.cfg.dec_layers, self.cfg.dec_kv_heads, hd, st.init_cap));
            active_kvs.push(kv);
        }
        let active_top = if let Some(tok_q4) = self.token_emb.as_q4().filter(|_| self.can_use_persistent_decoder(core, n_act)) {
            let n_chunks = tok_q4.lm_n_chunks();
            let mut stats_stack = [LmChunkStat::EMPTY; 96];
            let mut stats_heap: Vec<LmChunkStat> = Vec::new();
            let stats: &mut [LmChunkStat] = if n_chunks * n_act <= stats_stack.len() {
                &mut stats_stack[..n_chunks * n_act]
            } else {
                stats_heap.resize(n_chunks * n_act, LmChunkStat::EMPTY);
                &mut stats_heap
            };
            {
                let mut kv_refs: Vec<&mut SelfKV> = active_kvs.iter_mut().collect();
                self.decode_step_persistent(
                    core,
                    &st.cross,
                    st.ctrl_vec.as_deref(),
                    st.ctrl_layer_vecs.as_deref(),
                    step,
                    &st.cur_toks,
                    &mut kv_refs,
                    &mut st.scratch,
                    beam_size,
                    Some(stats),
                    None,
                );
            }
            lm_head_merge_stats(stats, n_act, n_chunks, beam_size)
        } else {
            {
                let mut kv_refs: Vec<&mut SelfKV> = active_kvs.iter_mut().collect();
                self.decode_batch_hidden(
                    core,
                    &st.cross,
                    st.ctrl_vec.as_deref(),
                    st.ctrl_layer_vecs.as_deref(),
                    step,
                    &st.cur_toks,
                    &mut kv_refs,
                    &mut st.scratch,
                );
            }
            let tp_lm = prof::mark();
            let res = self.token_emb.gemm_lse_topk(&st.scratch.emb_h[..n_act * de], n_act, beam_size);
            prof::add(&prof::C.dec_lm_head, tp_lm);
            res
        };
        for (&i, kv) in st.active_idx.iter().zip(active_kvs.into_iter()) {
            st.kv_pool[st.beams[i].kv_slot] = Some(kv);
        }

        let tp_sel = prof::mark();
        st.cands.clear();
        let mut act_pos = 0usize;
        for (bi, b) in st.beams.iter().enumerate() {
            if b.finished {
                st.cands.push((b.score, bi, PAD_ID));
            } else {
                let (lse, ref top) = active_top[act_pos];
                act_pos += 1;
                for &(val, tid) in top {
                    st.cands.push((b.score + (val - lse), bi, tid));
                }
            }
        }

        st.cands.sort_by(|a, c| c.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
        st.cands.truncate(beam_size);

        st.use_cnt.clear();
        st.use_cnt.resize(st.beams.len(), 0);
        for &(_, bi, _) in &st.cands {
            st.use_cnt[bi] += 1;
        }
        for (bi, &cnt) in st.use_cnt.iter().enumerate() {
            if cnt == 0 {
                st.free_slots.push(st.beams[bi].kv_slot);
            }
        }

        let cur_t = step + 1;
        let mut old_beams: Vec<Option<BeamHyp>> = core::mem::take(&mut st.beams).into_iter().map(Some).collect();
        let mut next_beams = Vec::with_capacity(st.cands.len());
        for &(sc_val, bi, tid) in &st.cands {
            st.use_cnt[bi] -= 1;
            let mut h = if st.use_cnt[bi] == 0 {
                match old_beams[bi].take() {
                    Some(h) => h,
                    None => continue,
                }
            } else {
                let Some(parent) = old_beams[bi].as_ref() else { continue };
                let dst_slot = match st.free_slots.pop() {
                    Some(s) => s,
                    None => {
                        st.kv_pool.push(Some(SelfKV::new(self.cfg.dec_layers, self.cfg.dec_kv_heads, hd, cur_t)));
                        st.kv_pool.len() - 1
                    }
                };
                if !parent.finished {
                    if let Some(mut dst_kv) = st.kv_pool[dst_slot].take() {
                        if let Some(src_kv) = st.kv_pool.get(parent.kv_slot).and_then(|s| s.as_ref()) {
                            dst_kv.copy_prefix_from(src_kv, cur_t);
                        }
                        st.kv_pool[dst_slot] = Some(dst_kv);
                    }
                }
                BeamHyp {
                    kv_slot: dst_slot,
                    toks: parent.toks.clone(),
                    last_tok: parent.last_tok,
                    score: parent.score,
                    finished: parent.finished,
                }
            };
            h.score = sc_val;
            if !h.finished {
                if tid == EOS_ID {
                    h.finished = true;
                    h.last_tok = EOS_ID;
                } else {
                    h.toks.push(tid);
                    h.last_tok = tid;
                }
            }
            next_beams.push(h);
        }
        st.beams = next_beams;
        st.step += 1;
        prof::add(&prof::C.dec_beam_sel, tp_sel);
        true
    }

    /// Batched Length-Normalized Beam Search from precomputed `CrossKV`, using a fixed pool of
    /// `beam_size` reusable flat FP16 `SelfKV` slots (ZERO per-step `malloc`/`free` churn!).
    pub fn generate_beam_from_cross(
        &self,
        core: &SharedCore,
        cross: Arc<CrossKV>,
        beam_size: usize,
        max_new_tokens: usize,
        length_penalty: f32,
        ctrl_mask: u16,
    ) -> Vec<u32> {
        if beam_size <= 1 {
            return self.generate_greedy_from_cross(core, cross, max_new_tokens, ctrl_mask);
        }
        let max_new_tokens = max_new_tokens.min(self.cfg.max_len);
        if cross.src_len == 0 || max_new_tokens == 0 {
            return Vec::new();
        }
        let mut st = self.init_beam_from_cross(cross, beam_size, max_new_tokens, length_penalty, ctrl_mask);
        while self.beam_step(core, &mut st) {}
        st.into_best_tokens()
    }

    /// Batched Length-Normalized Beam Search (`beam_size=2` or `4`, default `length_penalty=0.6`).
    pub fn generate_beam(
        &self,
        core: &SharedCore,
        taps: &[Vec<f32>],
        src_len: usize,
        beam_size: usize,
        max_new_tokens: usize,
        length_penalty: f32,
        ctrl_mask: u16,
    ) -> Vec<u32> {
        let cross = self.precompute_cross_kv(core, taps, src_len);
        self.generate_beam_from_cross(core, cross, beam_size, max_new_tokens, length_penalty, ctrl_mask)
    }
}
