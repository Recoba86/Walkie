//! # tinytranslate
//!
//! Zero-dependency on-device neural machine translation library for TinyTranslate
//! (native multi-threaded ARM64 NEON/`dotprod`, x86_64, and WebAssembly).
//!
//! ## Modular Pack Architecture (uncompressed `.ttpack`; host unzips `.ttpack.gz`)
//! - `core.ttpack`: shared upper encoder (`4..13`) + shared lower decoder (`0..4`), shared across all languages.
//! - `<lang>.ttpack`: SentencePiece vocab, Q4 `token_emb` embeddings, and `emb_in_proj` (downloaded ONCE per language, reused for both input & output!).
//! - `<src>_in.ttpack`: private lower encoder (`0..3`), `enc_final_norm`, per-lang RMSNorms & `r=128` LoRAs.
//! - `<tgt>_out.ttpack`: `emb_out_proj`, private upper decoder (`5..7`), 5-tap `depth_logits`, `dec_ctrl_emb`, per-lang RMSNorms & `r=128` LoRAs.

#![cfg_attr(all(not(feature = "std"), not(test)), no_std)]

#[macro_use]
extern crate alloc;

mod compat;
mod english;
mod script;
pub mod format;
pub mod kernels;
pub mod model;
#[cfg(all(not(feature = "std"), not(target_arch = "wasm32"), not(test)))]
mod no_std_runtime;
pub mod par;
pub mod pool;
pub mod tg_html;
pub mod tokenizer;

#[cfg(feature = "c-api")]
pub mod ffi;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub use model::{BeamDecodeState, DecodeState, LangDecoder, LangEncoder, SharedCore};
use tg_html::{decode_from_model, encode_for_model, normalize_input_apostrophes, protect_oov_unicode, split_into_chunks, EntityMap};
use tokenizer::{BOS_ID, EOS_ID};

/// Library and `TTPACK03` format version.
pub const VERSION: u32 = 3;
/// Default beam search width (`1` = greedy, `2` = fast beam, `4` = benchmark quality).
pub const DEFAULT_BEAM: usize = 4;
/// Default length penalty matching `tiny_model.py`.
pub const DEFAULT_LENGTH_PENALTY: f32 = 0.6;

const CHUNK_MAX_CHARS: usize = 520;

pub fn version() -> u32 {
    VERSION
}

/// Translation options for one request.
#[derive(Debug, Clone, Copy)]
pub struct TranslateOptions {
    /// Parse and preserve Telegram HTML tags (`<b>`, `<i>`, `<a href>`, `<spoiler>`, `<code>`, `<pre>`, `<emoji>`).
    /// Hosts mark standalone links with `<a href="123" />` and labeled links with
    /// `<a href="123">text</a>`. The runtime restores the original tags after translation.
    pub is_html: bool,
    /// Beam width: `1` = greedy (fastest), `2` = fast batched beam, `4` = best quality batched beam.
    pub beam: usize,
    /// Length penalty exponent `((5 + len) / 6)^alpha` (default `0.6`).
    pub length_penalty: f32,
    /// Max output tokens per chunk (`0` = automatic `min(512, src_len * 2.2 + 32)`).
    pub max_tokens_per_chunk: usize,
    /// Control bitmask (`dec_ctrl_emb`):
    /// bit 0 = speaker_female, bit 1 = informal, bit 2 = formal, bit 3 = plural_you, bit 4 = addressee_female,
    /// bit 5 = speaker_male, bit 6 = addressee_male, bits 7..9 = regional/script variant.
    pub ctrl_mask: u16,
}

impl Default for TranslateOptions {
    fn default() -> Self {
        Self {
            is_html: false,
            beam: DEFAULT_BEAM,
            length_penalty: DEFAULT_LENGTH_PENALTY,
            max_tokens_per_chunk: 0,
            ctrl_mask: 0,
        }
    }
}

/// Canonical regional/script variant bitmask (`bits 7..9`) for a BCP-47 target locale.
/// Returns `0` for each language's primary default (`pt-BR`, `en-US`, `zh-Hans`, `es-419`, `sr-Cyrl`, `de-DE`, `fr-FR`, `ar-MSA`, `uz-Latn`).
pub fn ctrl_mask_for_locale(tgt_locale: &str) -> u16 {
    let norm = tgt_locale.trim().to_ascii_lowercase().replace('_', "-");
    let vid: u16 = match norm.as_str() {
        "uz-cyrl" => 1,
        "en-gb" => 1,
        "en-au" => 2,
        "en-ca" => 3,
        "zh-hant" | "zh-hant-tw" | "zh-tw" => 1,
        "zh-hant-hk" | "zh-hk" => 2,
        "es-es" => 1,
        "es-ar" => 2,
        "ar-eg" => 1,
        "ar-lev" | "ar-lb" | "ar-sy" | "ar-jo" | "ar-ps" => 2,
        "ar-glf" | "ar-ae" | "ar-sa" | "ar-kw" | "ar-qa" | "ar-bh" | "ar-om" => 3,
        "de-at" => 1,
        "de-ch" => 2,
        "fr-ca" => 1,
        "pt-pt" => 1,
        "sr-latn" => 1,
        _ => 0,
    };
    (vid & 0b111) << 7
}

/// Directed translator pair (`src -> tgt`) holding a shared `Arc<SharedCore>`,
/// source `LangEncoder`, target `LangDecoder`, and an optional multi-threaded executor.
pub struct Translator {
    pub core: Arc<SharedCore>,
    pub enc: LangEncoder,
    pub dec: LangDecoder,
    #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
    exec: Option<Arc<par::Exec>>,
}

pub fn auto_token_budget(src_len: usize, user_cap: usize, max_len: usize) -> usize {
    if max_len == 0 {
        return 0;
    }
    let auto = (((src_len as f32) * 2.2) as usize).saturating_add(32).min(max_len).max(64.min(max_len));
    if user_cap > 0 {
        user_cap.min(max_len)
    } else {
        auto
    }
}

fn restore_direction(tr: &Translator, raw: &str, map: &EntityMap, ctrl_mask: u16) -> String {
    let id = (ctrl_mask >> 7) & 7;
    let lang = tr.tgt_lang();
    if matches!((lang,id), ("en",1) | ("de",2) | ("sr" | "uz",1)) {
        return decode_from_model(&english::localized(raw,lang,id), map);
    }
    decode_from_model(raw, map)
}

/// Subdivide any chunk whose encoded token count exceeds `max_body_toks` at safe boundaries so
/// long space-free or byte-fallback-heavy inputs NEVER silently drop their suffix (P0-8).
fn subdivide_chunks_by_tokens(
    tr: &Translator,
    chunks: Vec<(String, String)>,
    is_html: bool,
) -> Vec<(String, String)> {
    let max_body = tr.enc.cfg.max_len.saturating_sub(2).min(480);
    let mut out = Vec::with_capacity(chunks.len());
    let mut stack: Vec<(String, String)> = chunks.into_iter().rev().collect();
    while let Some((ch, sep)) = stack.pop() {
        let (encoded, mut emap) = encode_for_model(&ch, is_html);
        let norm = normalize_input_apostrophes(&encoded, &tr.enc.cfg.lang);
        let guarded = protect_oov_unicode(&norm, &mut emap, &tr.enc.tokenizer, &tr.dec.tokenizer, &tr.enc.cfg.lang);
        let body = tr.enc.tokenizer.encode(&guarded);
        if body.len() <= max_body || ch.chars().count() <= 8 {
            out.push((ch, sep));
            continue;
        }
        // Find a safe split point near the middle: prefer space at HTML tag_depth == 0, then char at depth == 0,
        // then space/char inside an open HTML tag (cleanly closing & reopening open tags so even a 600-tok `<b>...</b>` never truncates!).
        let target_byte = ch.len() / 2;
        let bytes = ch.as_bytes();
        let mut best_space: Option<usize> = None;
        let mut best_safe_char: Option<usize> = None;
        let mut best_inner_space: Option<(usize, Vec<String>)> = None;
        let mut best_inner_char: Option<(usize, Vec<String>)> = None;
        let mut open_tags: Vec<String> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if is_html && bytes[i] == b'<' {
                if let Some(gt) = ch[i..].find('>') {
                    let full_tag = &ch[i..i + gt + 1];
                    let inner = ch[i + 1..i + gt].trim();
                    if inner.starts_with('/') {
                        open_tags.pop();
                    } else if !inner.ends_with('/') && !inner.is_empty() && inner.as_bytes()[0].is_ascii_alphabetic() {
                        open_tags.push(String::from(full_tag));
                    }
                    i += gt + 1;
                    continue;
                }
            }
            let Some(c) = ch[i..].chars().next() else { break };
            if i > 0 && i < bytes.len() {
                if open_tags.is_empty() {
                    if c == ' ' {
                        if best_space.map_or(true, |b| i.abs_diff(target_byte) < b.abs_diff(target_byte)) {
                            best_space = Some(i);
                        }
                    } else if best_safe_char.map_or(true, |b| i.abs_diff(target_byte) < b.abs_diff(target_byte)) {
                        best_safe_char = Some(i);
                    }
                } else if c == ' ' {
                    if best_inner_space.as_ref().map_or(true, |(b, _)| i.abs_diff(target_byte) < b.abs_diff(target_byte)) {
                        best_inner_space = Some((i, open_tags.clone()));
                    }
                } else if best_inner_char.as_ref().map_or(true, |(b, _)| i.abs_diff(target_byte) < b.abs_diff(target_byte)) {
                    best_inner_char = Some((i, open_tags.clone()));
                }
            }
            i += c.len_utf8();
        }
        if let Some(sp) = best_space {
            let left = String::from(ch[..sp].trim_end());
            let right = String::from(ch[sp + 1..].trim_start());
            if !left.is_empty() && !right.is_empty() {
                stack.push((right, sep));
                stack.push((left, String::from(" ")));
                continue;
            }
        }
        if let Some(pos) = best_safe_char {
            if pos > 0 && pos < ch.len() {
                let left = String::from(&ch[..pos]);
                let right = String::from(&ch[pos..]);
                if !left.is_empty() && !right.is_empty() {
                    stack.push((right, sep));
                    stack.push((left, String::new()));
                    continue;
                }
            }
        }
        if let Some((pos, tags, is_sp)) = best_inner_space
            .map(|(p, t)| (p, t, true))
            .or_else(|| best_inner_char.map(|(p, t)| (p, t, false)))
        {
            let mut close_s = String::new();
            let mut reopen_s = String::new();
            for ot in tags.iter().rev() {
                let name = ot[1..ot.len() - 1].split_whitespace().next().unwrap_or("");
                if !name.is_empty() {
                    close_s.push_str("</");
                    close_s.push_str(name);
                    close_s.push('>');
                }
            }
            for ot in &tags {
                reopen_s.push_str(ot);
            }
            let l_body = if is_sp { ch[..pos].trim_end() } else { &ch[..pos] };
            let r_body = if is_sp { ch[pos + 1..].trim_start() } else { &ch[pos..] };
            let mut left = String::with_capacity(l_body.len() + close_s.len());
            left.push_str(l_body);
            left.push_str(&close_s);
            let mut right = String::with_capacity(reopen_s.len() + r_body.len());
            right.push_str(&reopen_s);
            right.push_str(r_body);
            if left.len() < ch.len() && right.len() < ch.len() {
                stack.push((right, sep));
                stack.push((left, if is_sp { String::from(" ") } else { String::new() }));
                continue;
            }
        }
        // Only unreachable degenerate inputs (e.g. a single 500-token HTML attribute) reach here
        out.push((ch, sep));
    }
    out
}

fn encode_chunk_ids(tr: &Translator, text: &str, is_html: bool) -> (Vec<u32>, EntityMap) {
    let (encoded, mut emap) = encode_for_model(text, is_html);
    let norm = normalize_input_apostrophes(&encoded, &tr.enc.cfg.lang);
    let guarded = protect_oov_unicode(&norm, &mut emap, &tr.enc.tokenizer, &tr.dec.tokenizer, &tr.enc.cfg.lang);
    let mut src_ids = Vec::with_capacity(64);
    src_ids.push(BOS_ID);
    let mut body = tr.enc.tokenizer.encode(&guarded);
    let max_body = tr.enc.cfg.max_len.saturating_sub(2).min(480);
    body.truncate(max_body);
    src_ids.extend_from_slice(&body);
    src_ids.push(EOS_ID);
    (src_ids, emap)
}

impl Translator {
    /// Load all packs (`core`, `<src>`, `<src>_in`, `<tgt>`, `<tgt>_out`) from memory.
    pub fn from_bytes(
        core_bytes: &[u8],
        src_emb_bytes: &[u8],
        src_in_bytes: &[u8],
        tgt_emb_bytes: &[u8],
        tgt_out_bytes: &[u8],
    ) -> Result<Self, String> {
        let core = Arc::new(SharedCore::from_bytes(core_bytes)?);
        Self::from_shared_and_bytes(core, src_emb_bytes, src_in_bytes, tgt_emb_bytes, tgt_out_bytes)
    }

    /// Load `<src>.ttpack` + `<src>_in.ttpack` and `<tgt>.ttpack` + `<tgt>_out.ttpack` from memory, reusing an existing `Arc<SharedCore>`.
    pub fn from_shared_and_bytes(
        core: Arc<SharedCore>,
        src_emb_bytes: &[u8],
        src_in_bytes: &[u8],
        tgt_emb_bytes: &[u8],
        tgt_out_bytes: &[u8],
    ) -> Result<Self, String> {
        let enc = LangEncoder::from_bytes(src_emb_bytes, src_in_bytes)?;
        let dec = LangDecoder::from_bytes(tgt_emb_bytes, tgt_out_bytes)?;
        Self::finish_init(core, enc, dec)
    }

    /// Stream `core`, `<src>`+`<src>_in`, and `<tgt>`+`<tgt>_out` concurrently from disk (fast cold load, minimal peak RAM!).
    #[cfg(feature = "std")]
    pub fn load_files(
        core_path: impl AsRef<std::path::Path>,
        src_emb_path: impl AsRef<std::path::Path>,
        src_in_path: impl AsRef<std::path::Path>,
        tgt_emb_path: impl AsRef<std::path::Path>,
        tgt_out_path: impl AsRef<std::path::Path>,
    ) -> Result<Self, String> {
        let cp = core_path.as_ref();
        let sep = src_emb_path.as_ref();
        let sip = src_in_path.as_ref();
        let tep = tgt_emb_path.as_ref();
        let top = tgt_out_path.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        let (core_r, enc_r, dec_r) = std::thread::scope(|sc| {
            let hc = sc.spawn(move || SharedCore::from_file(cp));
            let he = sc.spawn(move || LangEncoder::from_file(sep, sip));
            let dec_r = LangDecoder::from_file(tep, top);
            (
                hc.join().map_err(|_| "SharedCore load panicked".to_string()).and_then(|r| r),
                he.join().map_err(|_| "LangEncoder load panicked".to_string()).and_then(|r| r),
                dec_r,
            )
        });
        #[cfg(target_arch = "wasm32")]
        let (core_r, enc_r, dec_r) = (
            SharedCore::from_file(cp),
            LangEncoder::from_file(sep, sip),
            LangDecoder::from_file(tep, top),
        );
        Self::finish_init(Arc::new(core_r?), enc_r?, dec_r?)
    }

    /// Stream `<src>`+`<src>_in` and `<tgt>`+`<tgt>_out` concurrently from disk, reusing an existing `Arc<SharedCore>`.
    #[cfg(feature = "std")]
    pub fn load_with_core(
        core: Arc<SharedCore>,
        src_emb_path: impl AsRef<std::path::Path>,
        src_in_path: impl AsRef<std::path::Path>,
        tgt_emb_path: impl AsRef<std::path::Path>,
        tgt_out_path: impl AsRef<std::path::Path>,
    ) -> Result<Self, String> {
        let sep = src_emb_path.as_ref();
        let sip = src_in_path.as_ref();
        let tep = tgt_emb_path.as_ref();
        let top = tgt_out_path.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        let (enc_r, dec_r) = std::thread::scope(|sc| {
            let he = sc.spawn(move || LangEncoder::from_file(sep, sip));
            let dec_r = LangDecoder::from_file(tep, top);
            (
                he.join().map_err(|_| "LangEncoder load panicked".to_string()).and_then(|r| r),
                dec_r,
            )
        });
        #[cfg(target_arch = "wasm32")]
        let (enc_r, dec_r) = (LangEncoder::from_file(sep, sip), LangDecoder::from_file(tep, top));
        Self::finish_init(core, enc_r?, dec_r?)
    }

    /// Stream `<src>`+`<src>_in` and `<tgt>`+`<tgt>_out` from C-path strings in `no_std` Android/Linux builds.
    #[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
    pub fn load_with_core_cstr(
        core: Arc<SharedCore>,
        src_emb_path: &core::ffi::CStr,
        src_in_path: &core::ffi::CStr,
        tgt_emb_path: &core::ffi::CStr,
        tgt_out_path: &core::ffi::CStr,
    ) -> Result<Self, String> {
        let enc = LangEncoder::from_cfile(src_emb_path, src_in_path)?;
        let dec = LangDecoder::from_cfile(tgt_emb_path, tgt_out_path)?;
        Self::finish_init(core, enc, dec)
    }

    fn finish_init(core: Arc<SharedCore>, enc: LangEncoder, dec: LangDecoder) -> Result<Self, String> {
        let (cc, ec, dc) = (&core.cfg, &enc.cfg, &dec.cfg);
        if cc.d_model != ec.d_model || cc.d_model != dc.d_model {
            return Err(String::from("d_model mismatch across core/enc/dec"));
        }
        if cc.d_ff != ec.d_ff || cc.d_ff != dc.d_ff {
            return Err(String::from("d_ff mismatch across core/enc/dec"));
        }
        if cc.enc_layers != ec.enc_layers || cc.shared_enc != ec.shared_enc {
            return Err(String::from("enc_layers/shared_enc mismatch between core and enc"));
        }
        if cc.dec_layers != dc.dec_layers || cc.shared_dec != dc.shared_dec {
            return Err(String::from("dec_layers/shared_dec mismatch between core and dec"));
        }
        if cc.n_heads != ec.n_heads || cc.n_heads != dc.n_heads {
            return Err(String::from("n_heads mismatch across core/enc/dec"));
        }
        if cc.enc_kv_heads != ec.enc_kv_heads || cc.dec_kv_heads != dc.dec_kv_heads || cc.cross_kv_heads != dc.cross_kv_heads {
            return Err(String::from("kv_heads mismatch across core/enc/dec"));
        }
        if cc.use_qk_norm != ec.use_qk_norm || cc.use_qk_norm != dc.use_qk_norm {
            return Err(String::from("use_qk_norm mismatch across core/enc/dec"));
        }
        if ec.mix_depth != dc.mix_depth || (ec.mix_depth && ec.mix_depth_taps != dc.mix_depth_taps) {
            return Err(String::from("mix_depth mismatch between enc and dec"));
        }
        Ok(Self {
            core,
            enc,
            dec,
            #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
            exec: None,
        })
    }

    pub fn src_lang(&self) -> &str {
        &self.enc.cfg.lang
    }

    pub fn tgt_lang(&self) -> &str {
        &self.dec.cfg.lang
    }

    /// Run bigger steps across up to `threads` threads (same deterministic semantics as `tinyasr`).
    #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
    pub fn set_threads(&mut self, threads: usize) {
        let t = threads.clamp(1, 16);
        self.exec = (t > 1).then(|| Arc::new(par::Exec::Pool(par::Pool::new(t))));
    }

    /// Delegate parallel steps to a host-managed thread pool (Android/iOS GCD/WASM-MT).
    #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
    pub fn set_parallel_for(
        &mut self,
        threads: usize,
        f: impl Fn(usize, &(dyn Fn(usize) + Sync)) + Send + Sync + 'static,
    ) {
        let t = threads.clamp(1, 16);
        self.exec = (t > 1).then(|| Arc::new(par::Exec::Host(Box::new(f), t)));
    }

    pub fn with_threads<R>(&self, f: impl FnOnce() -> R) -> R {
        #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
        let r = par::enter(self.exec.as_ref(), f);
        #[cfg(not(any(feature = "std", target_os = "android", target_os = "linux")))]
        let r = f();
        pool::clear();
        r
    }

    /// Translate text with full options (`beam=1` greedy, `beam=2/4` batched beam search, HTML, ctrl_mask).
    pub fn translate_with_options(&self, text: &str, opt: TranslateOptions) -> String {
        let max_ch = CHUNK_MAX_CHARS;
        let chunks = subdivide_chunks_by_tokens(self, split_into_chunks(text, opt.is_html, max_ch), opt.is_html);
        if chunks.is_empty() {
            return String::new();
        }
        self.with_threads(|| {
            let mut out = String::new();
            for (ch_txt, sep) in chunks {
                let (src_ids, emap) = encode_chunk_ids(self, &ch_txt, opt.is_html);
                let src_len = src_ids.len();
                let taps = self.enc.encode(&self.core, &src_ids);
                let cross = self.dec.precompute_cross_kv(&self.core, &taps, src_len);
                drop(taps); // Free 5-tap encoder buffers immediately before allocating SelfKV!
                let budget = auto_token_budget(src_len, opt.max_tokens_per_chunk, self.dec.cfg.max_len);
                let oids = if opt.beam <= 1 {
                    self.dec.generate_greedy_from_cross(&self.core, cross, budget, script::mask(self.tgt_lang(),opt.ctrl_mask))
                } else {
                    self.dec.generate_beam_from_cross(
                        &self.core,
                        cross,
                        opt.beam,
                        budget,
                        opt.length_penalty,
                        script::mask(self.tgt_lang(),opt.ctrl_mask),
                    )
                };
                let raw = self.dec.tokenizer.decode(&oids);
                out.push_str(&restore_direction(self, &raw, &emap, opt.ctrl_mask));
                out.push_str(&sep);
            }
            out
        })
    }

    /// Translate with default options (beam=4, plain or HTML).
    pub fn translate(&self, text: &str, is_html: bool) -> String {
        self.translate_with_options(text, TranslateOptions { is_html, ..Default::default() })
    }

    /// Translate directly from pre-encoded source token IDs (for parity benchmarks & diagnostics).
    pub fn translate_ids(&self, src_ids: &[u32], beam: usize, max_new_tokens: usize, ctrl_mask: u16) -> Vec<u32> {
        self.with_threads(|| {
            let taps = self.enc.encode(&self.core, src_ids);
            let cross = self.dec.precompute_cross_kv(&self.core, &taps, src_ids.len());
            drop(taps);
            if beam <= 1 {
                self.dec.generate_greedy_from_cross(&self.core, cross, max_new_tokens, ctrl_mask)
            } else {
                self.dec.generate_beam_from_cross(
                    &self.core,
                    cross,
                    beam,
                    max_new_tokens,
                    DEFAULT_LENGTH_PENALTY,
                    ctrl_mask,
                )
            }
        })
    }

    /// Start a streaming translation session yielding progressive text updates token by token
    /// (supports greedy `beam = 1` AND live batched beam search `beam = 2..=8`).
    pub fn start_stream(&self, text: &str, opt: TranslateOptions) -> StreamSession<'_> {
        let max_ch = CHUNK_MAX_CHARS;
        let chunks = subdivide_chunks_by_tokens(self, split_into_chunks(text, opt.is_html, max_ch), opt.is_html);
        let mut sess = StreamSession {
            tr: self,
            opt,
            chunks,
            chunk_idx: 0,
            prefix: String::new(),
            state: StreamState::None,
            emap: EntityMap::default(),
            cur_tok: BOS_ID,
            out_ids: Vec::with_capacity(64),
            chunk_max_tokens: 384,
            total_tokens: 0,
            done: false,
        };
        if sess.chunks.is_empty() {
            sess.done = true;
        } else {
            sess.init_current_chunk();
        }
        sess
    }
}

enum StreamState {
    None,
    Greedy(DecodeState),
    Beam(BeamDecodeState),
}

pub struct StreamSession<'a> {
    tr: &'a Translator,
    opt: TranslateOptions,
    chunks: Vec<(String, String)>,
    chunk_idx: usize,
    prefix: String,
    state: StreamState,
    emap: EntityMap,
    cur_tok: u32,
    out_ids: Vec<u32>,
    chunk_max_tokens: usize,
    total_tokens: usize,
    done: bool,
}

impl<'a> StreamSession<'a> {
    fn init_current_chunk(&mut self) {
        if self.chunk_idx >= self.chunks.len() {
            self.done = true;
            self.state = StreamState::None;
            return;
        }
        let ch = &self.chunks[self.chunk_idx].0;
        let beam = self.opt.beam.clamp(1, 8);
        let (st, emap, max_tok) = self.tr.with_threads(|| {
            let (src_ids, emap) = encode_chunk_ids(self.tr, ch, self.opt.is_html);
            let max_tok = auto_token_budget(src_ids.len(), self.opt.max_tokens_per_chunk, self.tr.dec.cfg.max_len);
            let taps = self.tr.enc.encode(&self.tr.core, &src_ids);
            let st = if beam <= 1 {
                StreamState::Greedy(self.tr.dec.init_decode(&self.tr.core, &taps, src_ids.len(), script::mask(self.tr.tgt_lang(),self.opt.ctrl_mask)))
            } else {
                let cross = self.tr.dec.precompute_cross_kv(&self.tr.core, &taps, src_ids.len());
                drop(taps);
                StreamState::Beam(self.tr.dec.init_beam_from_cross(
                    cross,
                    beam,
                    max_tok,
                    self.opt.length_penalty,
                    script::mask(self.tr.tgt_lang(),self.opt.ctrl_mask),
                ))
            };
            (st, emap, max_tok)
        });
        self.state = st;
        self.emap = emap;
        self.cur_tok = BOS_ID;
        self.out_ids.clear();
        self.chunk_max_tokens = max_tok;
    }

    fn format_tokens(&self, toks: &[u32]) -> String {
        let raw = self.tr.dec.tokenizer.decode(toks);
        let cur = restore_direction(self.tr, &raw, &self.emap, self.opt.ctrl_mask);
        if self.prefix.is_empty() {
            cur
        } else {
            let mut s = String::with_capacity(self.prefix.len() + cur.len());
            s.push_str(&self.prefix);
            s.push_str(&cur);
            s
        }
    }

    fn finish_chunk(&mut self, final_toks: &[u32]) -> Option<String> {
        let raw = self.tr.dec.tokenizer.decode(final_toks);
        let chunk_str = restore_direction(self.tr, &raw, &self.emap, self.opt.ctrl_mask);
        self.prefix.push_str(&chunk_str);
        self.prefix.push_str(&self.chunks[self.chunk_idx].1);
        self.chunk_idx += 1;
        if self.chunk_idx >= self.chunks.len() {
            self.done = true;
            self.state = StreamState::None;
            pool::clear();
            return Some(self.prefix.clone());
        }
        self.init_current_chunk();
        Some(self.prefix.clone())
    }

    pub fn next_step(&mut self) -> Option<String> {
        if self.done {
            return None;
        }
        match &mut self.state {
            StreamState::None => {
                self.done = true;
                None
            }
            StreamState::Greedy(ds) => {
                let hit_cap = self.out_ids.len() >= self.chunk_max_tokens;
                let next = if hit_cap {
                    EOS_ID
                } else {
                    let cur_tok = self.cur_tok;
                    let tr = self.tr;
                    #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
                    let r = par::enter(tr.exec.as_ref(), || tr.dec.decode_step(&tr.core, ds, cur_tok));
                    #[cfg(not(any(feature = "std", target_os = "android", target_os = "linux")))]
                    let r = tr.dec.decode_step(&tr.core, ds, cur_tok);
                    r
                };
                if next == EOS_ID {
                    let toks = core::mem::take(&mut self.out_ids);
                    self.finish_chunk(&toks)
                } else {
                    self.out_ids.push(next);
                    self.cur_tok = next;
                    self.total_tokens += 1;
                    Some(self.format_tokens(&self.out_ids))
                }
            }
            StreamState::Beam(bs) => {
                let tr = self.tr;
                #[cfg(any(feature = "std", target_os = "android", target_os = "linux"))]
                let ran = par::enter(tr.exec.as_ref(), || tr.dec.beam_step(&tr.core, bs));
                #[cfg(not(any(feature = "std", target_os = "android", target_os = "linux")))]
                let ran = tr.dec.beam_step(&tr.core, bs);
                if !ran || bs.is_done() {
                    let final_toks = bs.best_tokens().to_vec();
                    self.finish_chunk(&final_toks)
                } else {
                    self.total_tokens += 1;
                    let toks = bs.best_tokens().to_vec();
                    Some(self.format_tokens(&toks))
                }
            }
        }
    }

    pub fn token_count(&self) -> usize {
        self.total_tokens
    }
}

#[cfg(test)]
mod tests {
    use super::tg_html::*;

    #[test]
    fn test_tg_html_and_apostrophes() {
        let src = r#"<b>Hello</b> <a href="https://t.me/test">don’t click</a> <emoji doc-id="5368324170671202286">🔥</emoji> <code>can’t_touch</code> @durov"#;
        let (enc, emap) = encode_for_model(src, true);
        let norm = normalize_input_apostrophes(&enc, "en");
        assert!(norm.contains("don't click"));
        assert!(norm.contains("<code>can’t_touch</code>")); // code untouched!
        let dec = decode_from_model(&enc, &emap);
        assert_eq!(dec, src);

        assert_eq!(normalize_input_apostrophes("O'zbekiston va ma’nosi", "uz"), "O\u{02BB}zbekiston va ma\u{02BC}nosi");
        assert_eq!(normalize_input_apostrophes("комп'ютер і м’яч", "uk"), "комп\u{02BC}ютер і м\u{02BC}яч");
    }

    #[test]
    fn test_corrupt_packs_and_edge_inputs_never_panic() {
        use super::*;
        use super::kernels::{DenseF16, Quant2Lut, Quant4, Quant8, RawEmb};

        // 1. Empty / bad magic / truncated buffers return Err, never panic
        assert!(SharedCore::from_bytes(&[]).is_err());
        assert!(SharedCore::from_bytes(b"NOT_TTPACK").is_err());
        assert!(LangEncoder::from_bytes(b"TTPACK03", b"TTPACK03").is_err());
        assert!(LangDecoder::from_bytes(b"TTPACK03\x04\x00\x02en", b"TTPACK03\x03\x00\x02en").is_err());

        // 2. Malicious header with absurd counts / divide-by-zero n_heads / shared > layers
        let mut bad_hdr = Vec::new();
        bad_hdr.extend_from_slice(b"TTPACK03");
        bad_hdr.push(1); // SharedCore
        bad_hdr.push(3); // flags
        bad_hdr.push(0); // lang_len
        bad_hdr.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // vocab_size
        bad_hdr.extend_from_slice(&640u32.to_le_bytes()); // d_emb
        bad_hdr.extend_from_slice(&640u32.to_le_bytes()); // d_model
        bad_hdr.extend_from_slice(&1600u32.to_le_bytes()); // d_ff
        for _ in 0..12 {
            bad_hdr.extend_from_slice(&0u16.to_le_bytes()); // n_heads=0, enc_layers=0, etc.
        }
        bad_hdr.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // n_pieces
        bad_hdr.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // n_tensors
        assert!(SharedCore::from_bytes(&bad_hdr).is_err());

        // 3. Corrupt quantized tensor shapes & raw lengths return Err, never assert/panic
        assert!(Quant4::from_q4_raw(0, 64, 64, &[]).is_err());
        assert!(Quant4::from_q4_raw(8, 64, 0, &[]).is_err());
        assert!(Quant4::from_q4_raw(8, 64, 64, &[0u8; 5]).is_err());
        assert!(Quant4::from_q3_raw(8, 64, 64, &[0u8; 5]).is_err());
        assert!(Quant2Lut::from_q2lut_raw(8, 64, 64, &[0u8; 5]).is_err());
        assert!(Quant8::from_q8_raw(8, 64, 64, &[0u8; 5]).is_err());
        assert!(DenseF16::from_f16_raw(8, 64, &[0u8; 5]).is_err());
        assert!(DenseF16::from_f32_raw(8, 64, &[0u8; 5]).is_err());

        // 4. Out-of-bounds token lookup clamps safely without panicking
        let emb = RawEmb::F16 { rows: 4, cols: 16, data: vec![0u8; 4 * 16 * 2] };
        let mut row = vec![1.0f32; 16];
        emb.lookup(999_999, &mut row);
        assert_eq!(row[0], 0.0);

        // 5. auto_token_budget handles max_len == 0 and max_len < 64 safely
        assert_eq!(auto_token_budget(100, 0, 0), 0);
        assert_eq!(auto_token_budget(100, 0, 16), 16);
        assert_eq!(auto_token_budget(1, 0, 16), 16);

        // 6. Malformed HTML & extreme chunking never panic
        let weird = "<<<a href=\"unclosed <emoji doc-id=\"123\">🔥\0\0\n\n<b><i><code>unclosed";
        let (e, m) = encode_for_model(weird, true);
        let _ = decode_from_model(&e, &m);
        let _ = split_into_chunks(weird, true, 16);
        let _ = split_into_chunks("", true, 16);

        // 7. C FFI null / bogus lengths / invalid UTF-8 return NULL safely
        #[cfg(feature = "c-api")]
        unsafe {
            let mut err_buf = [0i8; 128];
            assert!(ffi::tinytranslate_core_load(core::ptr::null(), 0, err_buf.as_mut_ptr(), err_buf.len()).is_null());
            assert!(ffi::tinytranslate_core_load(b"bad".as_ptr(), usize::MAX, err_buf.as_mut_ptr(), err_buf.len()).is_null());
            assert!(ffi::tinytranslate_core_load_file(core::ptr::null(), err_buf.as_mut_ptr(), err_buf.len()).is_null());
            assert!(ffi::tinytranslate_load(core::ptr::null(), core::ptr::null(), 0, core::ptr::null(), 0, core::ptr::null(), 0, core::ptr::null(), 0, err_buf.as_mut_ptr(), err_buf.len()).is_null());
            assert!(ffi::tinytranslate_translate(core::ptr::null(), core::ptr::null(), 0, 0, 999, 0, core::ptr::null_mut()).is_null());
            assert!(ffi::tinytranslate_stream_new(core::ptr::null(), core::ptr::null(), 0, 0, 4, 0).is_null());
            assert!(ffi::tinytranslate_stream_next(core::ptr::null_mut()).is_null());
            ffi::tinytranslate_string_free(core::ptr::null_mut());
            ffi::tinytranslate_free(core::ptr::null_mut());
            ffi::tinytranslate_core_free(core::ptr::null_mut());
            ffi::tinytranslate_stream_free(core::ptr::null_mut());
            ffi::tinytranslate_set_threads(core::ptr::null_mut(), 9999);
        }
    }
}
