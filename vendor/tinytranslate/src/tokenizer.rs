//! SentencePiece Unigram Viterbi tokenizer with 119 reserved IDs and byte fallback by piece spelling.
//!
//! Ultra-low-RAM flat arena layout:
//!   - All 24,576 pieces live in ONE contiguous `Vec<u8>` (`~220 KiB`) + `Vec<u32>` offsets (`96 KiB`).
//!   - The piece->id open-addressed hash table is ONLY built for `LangEncoder`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const PAD_ID: u32 = 0;
pub const BOS_ID: u32 = 1;
pub const EOS_ID: u32 = 2;
pub const UNK_ID: u32 = 3;
pub const NUM_RESERVED: usize = 119;

const EMPTY_SLOT: u32 = u32::MAX;

#[inline(always)]
fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub struct Tokenizer {
    /// Contiguous UTF-8 bytes of all pieces (`~220 KiB`).
    arena: Vec<u8>,
    /// Byte offsets into `arena`: piece `i` is `&arena[offs[i]..offs[i+1]]` (len = n_pieces + 1).
    offs: Vec<u32>,
    /// Unigram log-prob scores (only populated when `need_encode = true`; empty on decoders!).
    scores: Vec<f32>,
    /// Open-addressed hash table mapping piece bytes -> piece id (power-of-two len, empty on decoders).
    hash_table: Vec<u32>,
    hash_mask: usize,
    /// User-defined control symbols (`4..118`), sorted longest-first as `(id, byte_len)`.
    user_syms: Vec<(u32, u16)>,
    byte_to_id: [u32; 256],
    max_piece_bytes: usize,
    dummy_space_id: Option<u32>,
    /// Sorted, deduplicated set of non-ASCII chars covered by non-byte-fallback pieces (`~1–20 KiB`).
    known_non_ascii: Vec<char>,
    /// True for SentencePiece models trained with `nmt_nfkc` + `remove_extra_whitespaces=true` (Tier 2-5 langs).
    nmt_nfkc: bool,
}

impl Tokenizer {
    /// Pass `need_encode = false` for target decoders to skip building the lookup hash table & drop scores.
    pub fn from_arena(
        arena: Vec<u8>,
        offs: Vec<u32>,
        mut scores: Vec<f32>,
        need_encode: bool,
    ) -> Self {
        let n_pieces = offs.len().saturating_sub(1);
        let mut byte_to_id = [UNK_ID; 256];
        let mut user_syms: Vec<(u32, u16)> = Vec::new();
        let mut max_piece_bytes = 1usize;

        let mut hash_table = Vec::new();
        let mut hash_mask = 0usize;
        let mut known_non_ascii: Vec<char> = Vec::with_capacity(512);

        for i in NUM_RESERVED..n_pieces {
            let s = offs[i] as usize;
            let e = offs[i + 1] as usize;
            if s > e || e > arena.len() {
                continue;
            }
            let p = &arena[s..e];
            if p.len() == 6 && p.starts_with(b"<0x") && p.ends_with(b">") {
                continue;
            }
            if let Ok(ps) = core::str::from_utf8(p) {
                for ch in ps.chars() {
                    if !ch.is_ascii() && ch != '\u{2581}' {
                        known_non_ascii.push(ch);
                    }
                }
            }
        }
        known_non_ascii.sort_unstable();
        known_non_ascii.dedup();
        known_non_ascii.shrink_to_fit();

        if need_encode && n_pieces > 0 {
            let cap = (n_pieces * 2).next_power_of_two();
            hash_table = vec![EMPTY_SLOT; cap];
            hash_mask = cap - 1;

            for i in 0..n_pieces {
                let s = offs[i] as usize;
                let e = offs[i + 1] as usize;
                if s > e || e > arena.len() {
                    continue;
                }
                let p = &arena[s..e];
                let id = i as u32;

                let mut slot = (fnv1a_32(p) as usize) & hash_mask;
                loop {
                    let cur = hash_table[slot];
                    if cur == EMPTY_SLOT {
                        hash_table[slot] = id;
                        break;
                    }
                    let cs = offs[cur as usize] as usize;
                    let ce = offs[cur as usize + 1] as usize;
                    if &arena[cs..ce] == p {
                        hash_table[slot] = id;
                        break;
                    }
                    slot = (slot + 1) & hash_mask;
                }

                if i >= 4 && i < NUM_RESERVED && !p.is_empty() && p.len() <= u16::MAX as usize {
                    user_syms.push((id, p.len() as u16));
                } else if p.len() == 6 && p.starts_with(b"<0x") && p.ends_with(b">") {
                    if let Ok(hex) = core::str::from_utf8(&p[3..5]) {
                        if let Ok(b) = u8::from_str_radix(hex, 16) {
                            byte_to_id[b as usize] = id;
                        }
                    }
                } else if p.len() > max_piece_bytes {
                    max_piece_bytes = p.len();
                }
            }
            user_syms.sort_by(|a, b| b.1.cmp(&a.1));
        } else {
            scores.clear();
            scores.shrink_to_fit();
        }

        let mut tok = Self {
            arena,
            offs,
            scores,
            hash_table,
            hash_mask,
            user_syms,
            byte_to_id,
            max_piece_bytes,
            dummy_space_id: None,
            known_non_ascii,
            nmt_nfkc: false,
        };
        if need_encode {
            tok.dummy_space_id = tok.lookup_bytes("\u{2581}".as_bytes());
        }
        tok
    }

    #[inline(always)]
    pub fn vocab_size(&self) -> usize {
        self.offs.len().saturating_sub(1)
    }

    /// Returns true if `c` is ASCII or appears inside at least one non-byte-fallback vocabulary piece.
    #[inline(always)]
    pub fn has_char(&self, c: char) -> bool {
        c.is_ascii() || self.known_non_ascii.binary_search(&c).is_ok()
    }

    #[inline(always)]
    pub fn piece_bytes(&self, id: usize) -> Option<&[u8]> {
        if id + 1 < self.offs.len() {
            let s = self.offs[id] as usize;
            let e = self.offs[id + 1] as usize;
            if s <= e && e <= self.arena.len() {
                return Some(&self.arena[s..e]);
            }
        }
        None
    }

    #[inline(always)]
    pub fn piece_str(&self, id: usize) -> Option<&str> {
        self.piece_bytes(id).and_then(|b| core::str::from_utf8(b).ok())
    }

    #[inline(always)]
    fn lookup_bytes(&self, key: &[u8]) -> Option<u32> {
        if self.hash_table.is_empty() {
            return None;
        }
        let mut slot = (fnv1a_32(key) as usize) & self.hash_mask;
        loop {
            let cur = self.hash_table[slot];
            if cur == EMPTY_SLOT {
                return None;
            }
            let cs = self.offs[cur as usize] as usize;
            let ce = self.offs[cur as usize + 1] as usize;
            if &self.arena[cs..ce] == key {
                return Some(cur);
            }
            slot = (slot + 1) & self.hash_mask;
        }
    }

    /// Viterbi encoder.
    fn viterbi_encode(&self, seg: &str, out: &mut Vec<u32>) {
        let bytes = seg.as_bytes();
        let n = bytes.len();
        if n == 0 {
            return;
        }
        let mut best_score = vec![f64::NEG_INFINITY; n + 1];
        let mut best_prev = vec![0usize; n + 1];
        let mut best_id = vec![u32::MAX; n + 1];
        best_score[0] = 0.0;

        let mut i = 0usize;
        while i < n {
            if !seg.is_char_boundary(i) {
                i += 1;
                continue;
            }
            let base_sc = best_score[i];
            if base_sc == f64::NEG_INFINITY {
                i += 1;
                continue;
            }
            let limit = (i + self.max_piece_bytes).min(n);
            let mut end = i + 1;
            let mut matched_any = false;
            while end <= limit {
                if seg.is_char_boundary(end) {
                    if let Some(id) = self.lookup_bytes(&bytes[i..end]) {
                        if (id as usize) >= NUM_RESERVED {
                            let sc = base_sc + (self.scores.get(id as usize).copied().unwrap_or(0.0) as f64);
                            if sc > best_score[end] {
                                best_score[end] = sc;
                                best_prev[end] = i;
                                best_id[end] = id;
                            }
                            matched_any = true;
                        }
                    }
                }
                end += 1;
            }
            let ch_len = seg[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            let next_i = i + ch_len;
            if !matched_any || best_score[next_i] == f64::NEG_INFINITY {
                let sc = base_sc - 100.0;
                if sc > best_score[next_i] {
                    best_score[next_i] = sc;
                    best_prev[next_i] = i;
                    best_id[next_i] = u32::MAX;
                }
            }
            i = next_i;
        }

        let mut rev = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let prev = best_prev[pos];
            if prev >= pos {
                break;
            }
            let id = best_id[pos];
            if id != u32::MAX {
                rev.push(id);
            } else {
                for &b in bytes[prev..pos].iter().rev() {
                    rev.push(self.byte_to_id[b as usize]);
                }
            }
            pos = prev;
        }
        for &id in rev.iter().rev() {
            out.push(id);
        }
    }

    /// Enable legacy SentencePiece `nmt_nfkc` + `remove_extra_whitespaces` compatibility mode.
    #[inline(always)]
    pub fn set_nmt_nfkc(&mut self, enabled: bool) {
        self.nmt_nfkc = enabled;
    }

    /// Normalize a plain text segment.
    fn normalize_seg(&self, raw: &str, trim_start: bool, trim_end: bool) -> String {
        if !self.nmt_nfkc {
            return raw.replace(' ', "\u{2581}");
        }
        let mut out = String::with_capacity(raw.len() + 8);
        let mut prev_sp = trim_start;
        for c in raw.chars() {
            let mapped = match c as u32 {
                0x3000 => ' ',
                0xFF01..=0xFF5E => char::from_u32((c as u32) - 0xFEE0).unwrap_or(c),
                _ => c,
            };
            if mapped == ' ' || mapped == '\t' {
                if !prev_sp {
                    out.push('\u{2581}');
                    prev_sp = true;
                }
            } else {
                out.push(mapped);
                prev_sp = false;
            }
        }
        if trim_end && out.ends_with('\u{2581}') {
            let new_len = out.len() - '\u{2581}'.len_utf8();
            out.truncate(new_len);
        }
        out
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        let text = if self.nmt_nfkc { text.trim_matches(|c| c == ' ' || c == '\t') } else { text };
        let mut out = Vec::with_capacity(text.len() / 3 + 4);
        let mut pos = 0usize;
        let mut seg_start = 0usize;
        let mut is_first = true;
        let bytes = text.as_bytes();

        while pos < bytes.len() {
            let mut matched_sym: Option<(usize, u32)> = None;
            if bytes[pos] == b'<' {
                let rem = &bytes[pos..];
                for &(uid, slen) in &self.user_syms {
                    let sl = slen as usize;
                    if rem.len() >= sl {
                        let s = self.offs[uid as usize] as usize;
                        if &rem[..sl] == &self.arena[s..s + sl] {
                            matched_sym = Some((sl, uid));
                            break;
                        }
                    }
                }
            }
            if let Some((slen, uid)) = matched_sym {
                if pos > seg_start {
                    let mut seg = self.normalize_seg(&text[seg_start..pos], is_first, false);
                    if is_first {
                        if !seg.starts_with('\u{2581}') {
                            seg.insert(0, '\u{2581}');
                        }
                        is_first = false;
                    }
                    self.viterbi_encode(&seg, &mut out);
                } else if is_first {
                    if let Some(sp_id) = self.dummy_space_id {
                        out.push(sp_id);
                    }
                    is_first = false;
                }
                out.push(uid);
                pos += slen;
                seg_start = pos;
            } else {
                let ch_len = text[pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                pos += ch_len;
            }
        }
        if seg_start < bytes.len() {
            let mut seg = self.normalize_seg(&text[seg_start..], is_first, self.nmt_nfkc);
            if is_first && !seg.is_empty() && !seg.starts_with('\u{2581}') {
                seg.insert(0, '\u{2581}');
            }
            self.viterbi_encode(&seg, &mut out);
        }
        out
    }

    /// Strict decoder: rejects out-of-range IDs and invalid UTF-8 byte-fallback sequences
    pub fn decode_strict(&self, ids: &[u32]) -> Result<String, String> {
        let mut out = String::with_capacity(ids.len() * 4);
        let mut byte_buf: Vec<u8> = Vec::new();
        let flush_bytes = |buf: &mut Vec<u8>, dst: &mut String| -> Result<(), String> {
            if !buf.is_empty() {
                let s = core::str::from_utf8(buf).map_err(|_| String::from("invalid UTF-8 byte sequence"))?;
                dst.push_str(s);
                buf.clear();
            }
            Ok(())
        };
        let n = self.offs.len().saturating_sub(1);
        for &id in ids {
            let idx = id as usize;
            if id <= UNK_ID {
                continue;
            }
            if idx >= n {
                return Err(String::from("token id out of range"));
            }
            let p = self.piece_str(idx).ok_or_else(|| String::from("missing piece"))?;
            if p.len() == 6 && p.starts_with("<0x") && p.ends_with('>') {
                if let Ok(b) = u8::from_str_radix(&p[3..5], 16) {
                    byte_buf.push(b);
                    continue;
                }
            }
            flush_bytes(&mut byte_buf, &mut out)?;
            out.push_str(p);
        }
        flush_bytes(&mut byte_buf, &mut out)?;
        let replaced = out.replace('\u{2581}', " ");
        if let Some(stripped) = replaced.strip_prefix(' ') {
            Ok(stripped.to_string())
        } else {
            Ok(replaced)
        }
    }

    pub fn decode(&self, ids: &[u32]) -> String {
        let mut out = String::with_capacity(ids.len() * 4);
        let mut byte_buf: Vec<u8> = Vec::new();
        let flush_bytes = |buf: &mut Vec<u8>, dst: &mut String| {
            if !buf.is_empty() {
                dst.push_str(&String::from_utf8_lossy(buf));
                buf.clear();
            }
        };
        for &id in ids {
            if id <= UNK_ID {
                continue;
            }
            let Some(p) = self.piece_str(id as usize) else {
                continue;
            };
            if p.len() == 6 && p.starts_with("<0x") && p.ends_with('>') {
                if let Ok(b) = u8::from_str_radix(&p[3..5], 16) {
                    byte_buf.push(b);
                    continue;
                }
            }
            flush_bytes(&mut byte_buf, &mut out);
            out.push_str(p);
        }
        flush_bytes(&mut byte_buf, &mut out);
        let replaced = out.replace('\u{2581}', " ");
        if let Some(stripped) = replaced.strip_prefix(' ') {
            stripped.to_string()
        } else {
            replaced
        }
    }
}
