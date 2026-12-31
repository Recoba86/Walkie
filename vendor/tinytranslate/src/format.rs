//! Streaming zero-dependency `TTPACK03` reader (supports both in-memory bytes and disk streaming).
//!
//! Streaming from disk reads ONE tensor at a time into a reusable scratch buffer and packs it directly
//! into its runtime `LinearMat` / `RawEmb` / `Vec<f32>`, so the raw uncompressed file is never held
//! in RAM alongside the packed weights (matching `tinyasr::model::Model::from_file`).
//! Vocabulary pieces are streamed directly into a single flat byte arena (zero per-piece `String` allocs).

use alloc::string::String;
use alloc::vec::Vec;

use crate::compat::{cat2, cat_idx};
use crate::kernels::{f16_to_f32, DenseF16, LinearMat, Quant2Lut, Quant4, Quant8, RawEmb};

pub const MAGIC_V3: &[u8; 8] = b"TTPACK03";

const MAX_PIECES: usize = 512_000;
const MAX_PIECE_ARENA_BYTES: usize = 64 * 1024 * 1024;
const MAX_TENSORS: usize = 16_384;
const MAX_TENSOR_NAME_BYTES: usize = 1024;
const MAX_TENSOR_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackKind {
    SharedCore = 1,
    LangEnc = 2,
    LangDec = 3,
    LangEmb = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DType {
    F32 = 0,
    F16 = 1,
    Q8G = 2,
    Q4G = 3,
    Q3G = 4,
    Q2LutG = 5,
}

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub kind: PackKind,
    pub lang: String,
    pub vocab_size: usize,
    pub d_emb: usize,
    pub d_model: usize,
    pub d_ff: usize,
    pub enc_layers: usize,
    pub dec_layers: usize,
    pub shared_enc: usize,
    pub shared_dec: usize,
    pub n_heads: usize,
    pub enc_kv_heads: usize,
    pub dec_kv_heads: usize,
    pub cross_kv_heads: usize,
    pub max_len: usize,
    pub mix_depth: bool,
    pub mix_depth_taps: usize,
    pub use_qk_norm: bool,
    pub lora_rank: usize,
    pub num_ctrl_bits: usize,
    /// True when the trained SentencePiece model uses `nmt_nfkc` + `remove_extra_whitespaces`.
    pub spm_nmt_nfkc: bool,
}

impl ModelConfig {
    /// Validate all structural invariants at pack load time so inference can never divide-by-zero,
    /// underflow, or overflow fixed-size stack scratch buffers.
    pub fn validate(&self) -> Result<(), String> {
        if self.vocab_size < 4 || self.vocab_size > MAX_PIECES {
            return Err(String::from("invalid vocab_size"));
        }
        if self.d_emb < 16 || self.d_emb > 8192 || self.d_emb % 16 != 0 {
            return Err(String::from("invalid d_emb"));
        }
        if self.d_model < 16 || self.d_model > 8192 || self.d_model % 16 != 0 {
            return Err(String::from("invalid d_model"));
        }
        if self.d_ff < 16 || self.d_ff > 32768 || self.d_ff % 16 != 0 {
            return Err(String::from("invalid d_ff"));
        }
        if self.enc_layers == 0 || self.enc_layers > 128 || self.shared_enc > self.enc_layers {
            return Err(String::from("invalid enc_layers/shared_enc"));
        }
        if self.dec_layers == 0 || self.dec_layers > 128 || self.shared_dec > self.dec_layers {
            return Err(String::from("invalid dec_layers/shared_dec"));
        }
        if self.n_heads == 0 || self.d_model % self.n_heads != 0 {
            return Err(String::from("invalid n_heads"));
        }
        let hd = self.d_model / self.n_heads;
        if hd < 2 || hd > 128 || hd % 2 != 0 {
            return Err(String::from("invalid head_dim (must be even in 2..=128)"));
        }
        if self.enc_kv_heads == 0 || self.n_heads % self.enc_kv_heads != 0 {
            return Err(String::from("invalid enc_kv_heads"));
        }
        if self.dec_kv_heads == 0 || self.n_heads % self.dec_kv_heads != 0 {
            return Err(String::from("invalid dec_kv_heads"));
        }
        if self.cross_kv_heads == 0 || self.n_heads % self.cross_kv_heads != 0 {
            return Err(String::from("invalid cross_kv_heads"));
        }
        if self.max_len < 4 || self.max_len > 16384 {
            return Err(String::from("invalid max_len"));
        }
        if self.mix_depth && (self.mix_depth_taps < 2 || self.mix_depth_taps > 32) {
            return Err(String::from("invalid mix_depth_taps"));
        }
        if self.lora_rank > 512 {
            return Err(String::from("invalid lora_rank"));
        }
        if self.num_ctrl_bits > 64 {
            return Err(String::from("invalid num_ctrl_bits"));
        }
        Ok(())
    }
}
#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
pub struct CFileReader {
    fp: *mut core::ffi::c_void,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
}

#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
impl CFileReader {
    pub fn open(path: &core::ffi::CStr) -> Result<Self, String> {
        extern "C" {
            fn fopen(path: *const core::ffi::c_char, mode: *const core::ffi::c_char) -> *mut core::ffi::c_void;
        }
        let fp = unsafe { fopen(path.as_ptr(), b"rb\0".as_ptr() as *const core::ffi::c_char) };
        if fp.is_null() {
            return Err(String::from("open file failed"));
        }
        Ok(Self { fp, buf: vec![0u8; 64 * 1024], pos: 0, len: 0 })
    }

    fn read_exact(&mut self, mut dst: &mut [u8]) -> Result<(), String> {
        extern "C" {
            fn fread(ptr: *mut u8, size: usize, nmemb: usize, stream: *mut core::ffi::c_void) -> usize;
        }
        while !dst.is_empty() {
            if self.pos < self.len {
                let take = (self.len - self.pos).min(dst.len());
                dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
                dst = &mut dst[take..];
            } else if dst.len() >= self.buf.len() {
                let got = unsafe { fread(dst.as_mut_ptr(), 1, dst.len(), self.fp) };
                if got == 0 {
                    return Err(String::from("unexpected EOF"));
                }
                dst = &mut dst[got..];
            } else {
                let got = unsafe { fread(self.buf.as_mut_ptr(), 1, self.buf.len(), self.fp) };
                if got == 0 {
                    return Err(String::from("unexpected EOF"));
                }
                self.pos = 0;
                self.len = got;
            }
        }
        Ok(())
    }
}

#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
impl Drop for CFileReader {
    fn drop(&mut self) {
        extern "C" {
            fn fclose(stream: *mut core::ffi::c_void) -> i32;
        }
        if !self.fp.is_null() {
            unsafe { fclose(self.fp) };
        }
    }
}

pub enum Source<'a> {
    Bytes(&'a [u8], usize),
    #[cfg(feature = "std")]
    File(std::io::BufReader<std::fs::File>),
    #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
    CFile(CFileReader),
}

impl<'a> Source<'a> {
    fn read_exact(&mut self, dst: &mut [u8]) -> Result<(), String> {
        match self {
            Source::Bytes(buf, pos) => {
                if buf.len().saturating_sub(*pos) < dst.len() {
                    return Err(String::from("unexpected EOF"));
                }
                dst.copy_from_slice(&buf[*pos..*pos + dst.len()]);
                *pos += dst.len();
                Ok(())
            }
            #[cfg(feature = "std")]
            Source::File(r) => {
                use std::io::Read;
                r.read_exact(dst).map_err(|_| String::from("io error"))
            }
            #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
            Source::CFile(r) => r.read_exact(dst),
        }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let mut b = [0u8; 1];
        self.read_exact(&mut b)?;
        Ok(b[0])
    }
    fn read_u16(&mut self) -> Result<u16, String> {
        let mut b = [0u8; 2];
        self.read_exact(&mut b)?;
        Ok(u16::from_le_bytes(b))
    }
    fn read_u32(&mut self) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn read_u64(&mut self) -> Result<u64, String> {
        let mut b = [0u8; 8];
        self.read_exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn read_f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.read_u32()?))
    }
    fn read_string(&mut self, len: usize) -> Result<String, String> {
        let mut b = vec![0u8; len];
        self.read_exact(&mut b)?;
        String::from_utf8(b).map_err(|_| String::from("invalid utf8"))
    }
}

pub struct Header {
    pub cfg: ModelConfig,
    /// Flat UTF-8 arena of all vocabulary pieces.
    pub piece_arena: Vec<u8>,
    /// Byte offsets into `piece_arena` (length `n_pieces + 1`).
    pub piece_offs: Vec<u32>,
    /// Piece Unigram scores (empty when `read_scores == false`).
    pub scores: Vec<f32>,
    pub n_tensors: usize,
}

const QK_NORM: u8 = 1;
const MIX_DEPTH: u8 = 2;
const SPM_NMT_NFKC: u8 = 4;

pub fn read_header(src: &mut Source<'_>, read_scores: bool) -> Result<Header, String> {
    let mut magic = [0u8; 8];
    src.read_exact(&mut magic)?;
    if &magic != MAGIC_V3 {
        return Err(String::from("invalid ttpack magic (expected TTPACK03)"));
    }
    let kind = match src.read_u8()? {
        1 => PackKind::SharedCore,
        2 => PackKind::LangEnc,
        3 => PackKind::LangDec,
        4 => PackKind::LangEmb,
        k => return Err(cat_idx("unknown PackKind: ", k as usize, "")),
    };
    let flags = src.read_u8()?;
    // Reject unknown layouts before interpreting their vocabulary or tensors.
    if flags & !(QK_NORM | MIX_DEPTH | SPM_NMT_NFKC) != 0 {
        return Err(cat_idx("unsupported ttpack flags: ", flags as usize, ""));
    }
    let use_qk_norm = flags & QK_NORM != 0;
    let mix_depth = flags & MIX_DEPTH != 0;
    let spm_nmt_nfkc = flags & SPM_NMT_NFKC != 0;
    let lang_len = src.read_u8()? as usize;
    let lang = src.read_string(lang_len)?;

    let vocab_size = src.read_u32()? as usize;
    let d_emb = src.read_u32()? as usize;
    let d_model = src.read_u32()? as usize;
    let d_ff = src.read_u32()? as usize;
    let enc_layers = src.read_u16()? as usize;
    let dec_layers = src.read_u16()? as usize;
    let shared_enc = src.read_u16()? as usize;
    let shared_dec = src.read_u16()? as usize;
    let n_heads = src.read_u16()? as usize;
    let enc_kv_heads = src.read_u16()? as usize;
    let dec_kv_heads = src.read_u16()? as usize;
    let cross_kv_heads = src.read_u16()? as usize;
    let max_len = src.read_u16()? as usize;
    let mix_depth_taps = src.read_u16()? as usize;
    let lora_rank = src.read_u16()? as usize;
    let num_ctrl_bits = src.read_u16()? as usize;
    let n_pieces = src.read_u32()? as usize;
    let n_tensors = src.read_u32()? as usize;

    let cfg = ModelConfig {
        kind,
        lang,
        vocab_size,
        d_emb,
        d_model,
        d_ff,
        enc_layers,
        dec_layers,
        shared_enc,
        shared_dec,
        n_heads,
        enc_kv_heads,
        dec_kv_heads,
        cross_kv_heads,
        max_len,
        mix_depth,
        mix_depth_taps,
        use_qk_norm,
        lora_rank,
        num_ctrl_bits,
        spm_nmt_nfkc,
    };
    cfg.validate()?;
    if n_pieces > MAX_PIECES {
        return Err(String::from("n_pieces exceeds limit"));
    }
    if n_tensors > MAX_TENSORS {
        return Err(String::from("n_tensors exceeds limit"));
    }

    // Stream all pieces directly into ONE flat byte arena (zero per-piece heap allocations!)
    let init_cap = n_pieces.saturating_mul(10).min(MAX_PIECE_ARENA_BYTES);
    let mut piece_arena = Vec::with_capacity(init_cap);
    let mut piece_offs = Vec::with_capacity(n_pieces + 1);
    let mut scores = if read_scores { Vec::with_capacity(n_pieces) } else { Vec::new() };
    piece_offs.push(0u32);
    for _ in 0..n_pieces {
        let plen = src.read_u16()? as usize;
        let old = piece_arena.len();
        let new_len = old.checked_add(plen).ok_or_else(|| String::from("piece arena overflow"))?;
        if new_len > MAX_PIECE_ARENA_BYTES {
            return Err(String::from("piece arena exceeds limit"));
        }
        piece_arena.resize(new_len, 0);
        src.read_exact(&mut piece_arena[old..new_len])?;
        piece_offs.push(new_len as u32);
        let sc = src.read_f32()?;
        if read_scores {
            scores.push(if sc.is_finite() { sc } else { -100.0 });
        }
    }
    piece_arena.shrink_to_fit();

    Ok(Header { cfg, piece_arena, piece_offs, scores, n_tensors })
}

pub struct TensorMeta {
    pub name: String,
    pub dtype: DType,
    pub group_size: usize,
    pub rows: usize,
    pub cols: usize,
    pub byte_len: usize,
}

/// Stream every tensor sequentially from `src`, reusing ONE scratch buffer for minimal peak RSS!
pub fn stream_tensors<F>(src: &mut Source<'_>, n_tensors: usize, mut on_tensor: F) -> Result<(), String>
where
    F: FnMut(TensorMeta, &[u8]) -> Result<(), String>,
{
    let mut scratch: Vec<u8> = Vec::new();
    let mut name_buf: Vec<u8> = Vec::with_capacity(128);
    for _ in 0..n_tensors {
        let nlen = src.read_u16()? as usize;
        if nlen > MAX_TENSOR_NAME_BYTES {
            return Err(String::from("tensor name too long"));
        }
        name_buf.resize(nlen, 0);
        src.read_exact(&mut name_buf)?;
        let name = String::from_utf8(name_buf.clone()).map_err(|_| String::from("invalid utf8"))?;
        let dtype = match src.read_u8()? {
            0 => DType::F32,
            1 => DType::F16,
            2 => DType::Q8G,
            3 => DType::Q4G,
            4 => DType::Q3G,
            5 => DType::Q2LutG,
            _ => return Err(cat2("unknown dtype for ", &name)),
        };
        let group_size = src.read_u16()? as usize;
        let rows = src.read_u32()? as usize;
        let cols = src.read_u32()? as usize;
        let byte_len_u64 = src.read_u64()?;
        if byte_len_u64 > MAX_TENSOR_BYTES as u64 {
            return Err(cat2("tensor byte_len exceeds limit for ", &name));
        }
        let byte_len = byte_len_u64 as usize;
        scratch.resize(byte_len, 0);
        src.read_exact(&mut scratch)?;
        on_tensor(
            TensorMeta { name, dtype, group_size, rows, cols, byte_len },
            &scratch,
        )?;
    }
    Ok(())
}

/// Pipelined multi-threaded tensor stream loader: 1 reader thread streams raw buffers into a bounded queue
/// consumed by `n_workers` persistent worker threads (zero per-tensor thread spawn, < 3 MiB scratch RAM!).
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub fn stream_tensors_parallel<R, F>(
    src: &mut Source<'_>,
    n_tensors: usize,
    n_workers: usize,
    decode: F,
) -> Result<Vec<R>, String>
where
    R: Send,
    F: Fn(TensorMeta, &[u8]) -> Result<R, String> + Sync,
{
    if n_workers <= 1 || n_tensors <= 2 {
        let mut out = Vec::with_capacity(n_tensors);
        stream_tensors(src, n_tensors, |meta, raw| {
            out.push(decode(meta, raw)?);
            Ok(())
        })?;
        return Ok(out);
    }

    use std::sync::{mpsc, Mutex};
    let (tx, rx) = mpsc::sync_channel::<(TensorMeta, Vec<u8>)>(n_workers * 2);
    let rx = Mutex::new(rx);
    let pool: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::with_capacity(n_workers * 2 + 2));
    let results: Mutex<Result<Vec<R>, String>> = Mutex::new(Ok(Vec::with_capacity(n_tensors)));

    let read_res: Result<(), String> = std::thread::scope(|sc| {
        for _ in 0..n_workers {
            let rx_ref = &rx;
            let pool_ref = &pool;
            let res_ref = &results;
            let dec_ref = &decode;
            sc.spawn(move || loop {
                let item = {
                    let g = rx_ref.lock().unwrap_or_else(|e| e.into_inner());
                    g.recv()
                };
                let Ok((meta, buf)) = item else { break };
                let r = dec_ref(meta, &buf);
                if buf.capacity() <= 1024 * 1024 {
                    pool_ref.lock().unwrap_or_else(|e| e.into_inner()).push(buf);
                }
                let mut g = res_ref.lock().unwrap_or_else(|e| e.into_inner());
                match (&mut *g, r) {
                    (Ok(vec), Ok(val)) => vec.push(val),
                    (Ok(_), Err(e)) => *g = Err(e),
                    _ => {}
                }
            });
        }

        let mut name_buf: Vec<u8> = Vec::with_capacity(128);
        let mut reader_err: Result<(), String> = Ok(());
        for _ in 0..n_tensors {
            let step = (|| -> Result<(TensorMeta, Vec<u8>), String> {
                let nlen = src.read_u16()? as usize;
                if nlen > MAX_TENSOR_NAME_BYTES {
                    return Err(String::from("tensor name too long"));
                }
                name_buf.resize(nlen, 0);
                src.read_exact(&mut name_buf)?;
                let name = String::from_utf8(name_buf.clone()).map_err(|_| String::from("invalid utf8"))?;
                let dtype = match src.read_u8()? {
                    0 => DType::F32,
                    1 => DType::F16,
                    2 => DType::Q8G,
                    3 => DType::Q4G,
                    4 => DType::Q3G,
                    5 => DType::Q2LutG,
                    _ => return Err(cat2("unknown dtype for ", &name)),
                };
                let group_size = src.read_u16()? as usize;
                let rows = src.read_u32()? as usize;
                let cols = src.read_u32()? as usize;
                let byte_len_u64 = src.read_u64()?;
                if byte_len_u64 > MAX_TENSOR_BYTES as u64 {
                    return Err(cat2("tensor byte_len exceeds limit for ", &name));
                }
                let byte_len = byte_len_u64 as usize;
                let mut buf = pool
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pop()
                    .unwrap_or_default();
                buf.resize(byte_len, 0);
                src.read_exact(&mut buf)?;
                Ok((TensorMeta { name, dtype, group_size, rows, cols, byte_len }, buf))
            })();
            match step {
                Ok(pair) => {
                    if tx.send(pair).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    reader_err = Err(e);
                    break;
                }
            }
        }
        drop(tx);
        reader_err
    });
    read_res?;
    results.into_inner().unwrap_or_else(|e| e.into_inner())
}

pub fn decode_f32_vec(meta: &TensorMeta, raw: &[u8]) -> Result<Vec<f32>, String> {
    let n = meta.rows.checked_mul(meta.cols).ok_or_else(|| cat2("shape overflow for ", &meta.name))?;
    match meta.dtype {
        DType::F16 => {
            if n.checked_mul(2) != Some(raw.len()) {
                return Err(cat2("bad f16 len for ", &meta.name));
            }
            let mut out = Vec::with_capacity(n);
            for ch in raw.chunks_exact(2) {
                out.push(f16_to_f32(u16::from_le_bytes([ch[0], ch[1]])));
            }
            Ok(out)
        }
        DType::F32 => {
            if n.checked_mul(4) != Some(raw.len()) {
                return Err(cat2("bad f32 len for ", &meta.name));
            }
            let mut out = Vec::with_capacity(n);
            for ch in raw.chunks_exact(4) {
                out.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
            }
            Ok(out)
        }
        _ => Err(cat2("expected F16/F32 for ", &meta.name)),
    }
}

pub fn decode_linear_mat(meta: &TensorMeta, raw: &[u8]) -> Result<LinearMat, String> {
    match meta.dtype {
        DType::Q4G => Quant4::from_q4_raw(meta.rows, meta.cols, meta.group_size, raw).map(LinearMat::Q4),
        DType::Q3G => Quant4::from_q3_raw(meta.rows, meta.cols, meta.group_size, raw).map(LinearMat::Q4),
        DType::Q2LutG => Quant2Lut::from_q2lut_raw(meta.rows, meta.cols, meta.group_size, raw).map(LinearMat::Q2Lut),
        DType::Q8G => Quant8::from_q8_raw(meta.rows, meta.cols, meta.group_size, raw).map(LinearMat::Q8),
        DType::F16 => DenseF16::from_f16_raw(meta.rows, meta.cols, raw).map(LinearMat::Dense),
        DType::F32 => DenseF16::from_f32_raw(meta.rows, meta.cols, raw).map(LinearMat::Dense),
    }
}

pub fn decode_raw_emb(meta: &TensorMeta, raw: &[u8]) -> Result<RawEmb, String> {
    let (rows, cols, group) = (meta.rows, meta.cols, meta.group_size);
    if rows == 0 || cols == 0 {
        return Err(cat2("empty emb shape for ", &meta.name));
    }
    match meta.dtype {
        DType::Q4G => {
            if group == 0 || group % 16 != 0 || cols % group != 0 || cols % 2 != 0 {
                return Err(cat2("bad Q4 emb group for ", &meta.name));
            }
            let expected = rows
                .checked_mul(cols / group)
                .and_then(|v| v.checked_mul(2))
                .and_then(|s| rows.checked_mul(cols / 2).and_then(|c| s.checked_add(c)));
            if expected != Some(raw.len()) {
                return Err(cat2("bad Q4 emb len for ", &meta.name));
            }
            Ok(RawEmb::Q4 { rows, cols, group, data: raw.to_vec() })
        }
        DType::Q3G => {
            if group == 0 || group % 16 != 0 || cols % group != 0 || cols % 8 != 0 {
                return Err(cat2("bad Q3 emb group for ", &meta.name));
            }
            let expected = rows
                .checked_mul(cols / group)
                .and_then(|v| v.checked_mul(2))
                .and_then(|s| rows.checked_mul(cols).map(|nk| (nk / 8).checked_mul(3)).flatten().and_then(|c| s.checked_add(c)));
            if expected != Some(raw.len()) {
                return Err(cat2("bad Q3 emb len for ", &meta.name));
            }
            Ok(RawEmb::Q3 { rows, cols, group, data: raw.to_vec() })
        }
        DType::Q8G => {
            if group == 0 || group % 16 != 0 || cols % group != 0 {
                return Err(cat2("bad Q8 emb group for ", &meta.name));
            }
            let expected = rows
                .checked_mul(cols / group)
                .and_then(|v| v.checked_mul(2))
                .and_then(|s| rows.checked_mul(cols).and_then(|c| s.checked_add(c)));
            if expected != Some(raw.len()) {
                return Err(cat2("bad Q8 emb len for ", &meta.name));
            }
            Ok(RawEmb::Q8 { rows, cols, group, data: raw.to_vec() })
        }
        DType::F16 => {
            if rows.checked_mul(cols).and_then(|v| v.checked_mul(2)) != Some(raw.len()) {
                return Err(cat2("bad F16 emb len for ", &meta.name));
            }
            Ok(RawEmb::F16 { rows, cols, data: raw.to_vec() })
        }
        _ => Err(cat2("unsupported emb dtype for ", &meta.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_pack_flags_are_rejected_before_reading_tensors() {
        for bit in [8, 16, 32, 64, 128] {
            let mut header = *b"TTPACK03\x01\x03";
            header[9] |= bit;
            let result = read_header(&mut Source::Bytes(&header, 0), false);
            assert!(matches!(result, Err(e) if e.contains("unsupported ttpack flags")));
        }
    }
}
