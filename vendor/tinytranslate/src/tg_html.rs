//! Zero-dependency Unified 119-Token Telegram HTML Codec.
//! Handles `<b>`, `<i>`, `<u>`, `<s>`, `<spoiler>`, `<blockquote>`, `<blockquote expandable>`,
//! `<a href="...">`, `<code>`, `<pre><code class="...">`, `<emoji doc-id="...">`, Unicode emojis,
//! and host-marked standalone links (`<a href="123" />`).

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::compat::tag_tok;

pub const NL_TOKEN: &str = "<nl>";

#[derive(Debug, Default, Clone)]
pub struct EntityMap {
    pub atomic: Vec<(String, String)>,
    pub paired: Vec<(String, String)>,
    /// Next free `<eN>` atomic slot (`0..32`), shared between `encode_for_model` and `protect_oov_unicode`.
    pub next_e: usize,
}

fn is_unicode_horizontal_space(c: char) -> bool {
    let u = c as u32;
    u == 0x00A0
        || u == 0x1680
        || (0x2000..=0x200A).contains(&u)
        || u == 0x202F
        || u == 0x205F
}

fn is_invisible_junk(c: char) -> bool {
    let u = c as u32;
    // Strip stray invisibles / BiDi controls / C0-C1 controls outside <code>/<pre>.
    // Explicitly KEEP U+200C (ZWNJ for Persian/Indic) and U+200D (ZWJ for Indic; emoji ZWJ already extracted).
    u == 0x00AD
        || u == 0x034F
        || u == 0x061C
        || u == 0x200B
        || u == 0x200E
        || u == 0x200F
        || (0x202A..=0x202E).contains(&u)
        || (0x2060..=0x2069).contains(&u)
        || u == 0xFEFF
        || (0xE0000..=0xE007F).contains(&u)
        || (u < 0x20 && u != 0x0A && u != 0x09)
        || (0x7F..=0x9F).contains(&u)
}

fn is_unicode_emoji_start(c: char) -> bool {
    let u = c as u32;
    (0x1F000..=0x1FAFF).contains(&u)
        || (0x2600..=0x27BF).contains(&u)
        || (0x2B00..=0x2BFF).contains(&u)
}

/// Decorative / non-prose Unicode symbol blocks (box-drawing, block elements, geometric shapes,
/// enclosed alphanumerics, misc technical, Braille, PUA, musical/game symbols).
fn is_decorative_symbol(c: char) -> bool {
    let u = c as u32;
    (0x2300..=0x23FF).contains(&u)
        || (0x2460..=0x24FF).contains(&u)
        || (0x2500..=0x25FF).contains(&u)
        || (0x27C0..=0x27FF).contains(&u)
        || (0x2800..=0x28FF).contains(&u)
        || (0x2900..=0x297F).contains(&u)
        || (0x3200..=0x33FF).contains(&u)
        || (0xE000..=0xF8FF).contains(&u)
        || (0x1D000..=0x1D3FF).contains(&u)
}

/// Complete Unicode 15.1 General Category `Mn | Mc` combining-mark ranges (313 sorted ranges, `<2.5 KiB`).
/// Matches Python `unicodedata.category(c) in ("Mn", "Mc")` bit-for-bit across all 1,114,112 code points,
/// preserving Kannada, Tamil, Malayalam, Telugu, Gujarati, Gurmukhi, Odia, Sinhala, Khmer, Burmese,
/// Devanagari, Bengali, Thai, Arabic, Hebrew, and Latin diacritics without ever splitting native graphemes (P0-7).
const COMBINING_RANGES: &[(u32, u32)] = &[
    (0x0300, 0x036F), (0x0483, 0x0487), (0x0591, 0x05BD), (0x05BF, 0x05BF), (0x05C1, 0x05C2), (0x05C4, 0x05C5),
    (0x05C7, 0x05C7), (0x0610, 0x061A), (0x064B, 0x065F), (0x0670, 0x0670), (0x06D6, 0x06DC), (0x06DF, 0x06E4),
    (0x06E7, 0x06E8), (0x06EA, 0x06ED), (0x0711, 0x0711), (0x0730, 0x074A), (0x07A6, 0x07B0), (0x07EB, 0x07F3),
    (0x07FD, 0x07FD), (0x0816, 0x0819), (0x081B, 0x0823), (0x0825, 0x0827), (0x0829, 0x082D), (0x0859, 0x085B),
    (0x0898, 0x089F), (0x08CA, 0x08E1), (0x08E3, 0x0903), (0x093A, 0x093C), (0x093E, 0x094F), (0x0951, 0x0957),
    (0x0962, 0x0963), (0x0981, 0x0983), (0x09BC, 0x09BC), (0x09BE, 0x09C4), (0x09C7, 0x09C8), (0x09CB, 0x09CD),
    (0x09D7, 0x09D7), (0x09E2, 0x09E3), (0x09FE, 0x09FE), (0x0A01, 0x0A03), (0x0A3C, 0x0A3C), (0x0A3E, 0x0A42),
    (0x0A47, 0x0A48), (0x0A4B, 0x0A4D), (0x0A51, 0x0A51), (0x0A70, 0x0A71), (0x0A75, 0x0A75), (0x0A81, 0x0A83),
    (0x0ABC, 0x0ABC), (0x0ABE, 0x0AC5), (0x0AC7, 0x0AC9), (0x0ACB, 0x0ACD), (0x0AE2, 0x0AE3), (0x0AFA, 0x0AFF),
    (0x0B01, 0x0B03), (0x0B3C, 0x0B3C), (0x0B3E, 0x0B44), (0x0B47, 0x0B48), (0x0B4B, 0x0B4D), (0x0B55, 0x0B57),
    (0x0B62, 0x0B63), (0x0B82, 0x0B82), (0x0BBE, 0x0BC2), (0x0BC6, 0x0BC8), (0x0BCA, 0x0BCD), (0x0BD7, 0x0BD7),
    (0x0C00, 0x0C04), (0x0C3C, 0x0C3C), (0x0C3E, 0x0C44), (0x0C46, 0x0C48), (0x0C4A, 0x0C4D), (0x0C55, 0x0C56),
    (0x0C62, 0x0C63), (0x0C81, 0x0C83), (0x0CBC, 0x0CBC), (0x0CBE, 0x0CC4), (0x0CC6, 0x0CC8), (0x0CCA, 0x0CCD),
    (0x0CD5, 0x0CD6), (0x0CE2, 0x0CE3), (0x0CF3, 0x0CF3), (0x0D00, 0x0D03), (0x0D3B, 0x0D3C), (0x0D3E, 0x0D44),
    (0x0D46, 0x0D48), (0x0D4A, 0x0D4D), (0x0D57, 0x0D57), (0x0D62, 0x0D63), (0x0D81, 0x0D83), (0x0DCA, 0x0DCA),
    (0x0DCF, 0x0DD4), (0x0DD6, 0x0DD6), (0x0DD8, 0x0DDF), (0x0DF2, 0x0DF3), (0x0E31, 0x0E31), (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E), (0x0EB1, 0x0EB1), (0x0EB4, 0x0EBC), (0x0EC8, 0x0ECE), (0x0F18, 0x0F19), (0x0F35, 0x0F35),
    (0x0F37, 0x0F37), (0x0F39, 0x0F39), (0x0F3E, 0x0F3F), (0x0F71, 0x0F84), (0x0F86, 0x0F87), (0x0F8D, 0x0F97),
    (0x0F99, 0x0FBC), (0x0FC6, 0x0FC6), (0x102B, 0x103E), (0x1056, 0x1059), (0x105E, 0x1060), (0x1062, 0x1064),
    (0x1067, 0x106D), (0x1071, 0x1074), (0x1082, 0x108D), (0x108F, 0x108F), (0x109A, 0x109D), (0x135D, 0x135F),
    (0x1712, 0x1715), (0x1732, 0x1734), (0x1752, 0x1753), (0x1772, 0x1773), (0x17B4, 0x17D3), (0x17DD, 0x17DD),
    (0x180B, 0x180D), (0x180F, 0x180F), (0x1885, 0x1886), (0x18A9, 0x18A9), (0x1920, 0x192B), (0x1930, 0x193B),
    (0x1A17, 0x1A1B), (0x1A55, 0x1A5E), (0x1A60, 0x1A7C), (0x1A7F, 0x1A7F), (0x1AB0, 0x1ABD), (0x1ABF, 0x1ACE),
    (0x1B00, 0x1B04), (0x1B34, 0x1B44), (0x1B6B, 0x1B73), (0x1B80, 0x1B82), (0x1BA1, 0x1BAD), (0x1BE6, 0x1BF3),
    (0x1C24, 0x1C37), (0x1CD0, 0x1CD2), (0x1CD4, 0x1CE8), (0x1CED, 0x1CED), (0x1CF4, 0x1CF4), (0x1CF7, 0x1CF9),
    (0x1DC0, 0x1DFF), (0x20D0, 0x20DC), (0x20E1, 0x20E1), (0x20E5, 0x20F0), (0x2CEF, 0x2CF1), (0x2D7F, 0x2D7F),
    (0x2DE0, 0x2DFF), (0x302A, 0x302F), (0x3099, 0x309A), (0xA66F, 0xA66F), (0xA674, 0xA67D), (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1), (0xA802, 0xA802), (0xA806, 0xA806), (0xA80B, 0xA80B), (0xA823, 0xA827), (0xA82C, 0xA82C),
    (0xA880, 0xA881), (0xA8B4, 0xA8C5), (0xA8E0, 0xA8F1), (0xA8FF, 0xA8FF), (0xA926, 0xA92D), (0xA947, 0xA953),
    (0xA980, 0xA983), (0xA9B3, 0xA9C0), (0xA9E5, 0xA9E5), (0xAA29, 0xAA36), (0xAA43, 0xAA43), (0xAA4C, 0xAA4D),
    (0xAA7B, 0xAA7D), (0xAAB0, 0xAAB0), (0xAAB2, 0xAAB4), (0xAAB7, 0xAAB8), (0xAABE, 0xAABF), (0xAAC1, 0xAAC1),
    (0xAAEB, 0xAAEF), (0xAAF5, 0xAAF6), (0xABE3, 0xABEA), (0xABEC, 0xABED), (0xFB1E, 0xFB1E), (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F), (0x101FD, 0x101FD), (0x102E0, 0x102E0), (0x10376, 0x1037A), (0x10A01, 0x10A03), (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F), (0x10A38, 0x10A3A), (0x10A3F, 0x10A3F), (0x10AE5, 0x10AE6), (0x10D24, 0x10D27), (0x10EAB, 0x10EAC),
    (0x10EFD, 0x10EFF), (0x10F46, 0x10F50), (0x10F82, 0x10F85), (0x11000, 0x11002), (0x11038, 0x11046), (0x11070, 0x11070),
    (0x11073, 0x11074), (0x1107F, 0x11082), (0x110B0, 0x110BA), (0x110C2, 0x110C2), (0x11100, 0x11102), (0x11127, 0x11134),
    (0x11145, 0x11146), (0x11173, 0x11173), (0x11180, 0x11182), (0x111B3, 0x111C0), (0x111C9, 0x111CC), (0x111CE, 0x111CF),
    (0x1122C, 0x11237), (0x1123E, 0x1123E), (0x11241, 0x11241), (0x112DF, 0x112EA), (0x11300, 0x11303), (0x1133B, 0x1133C),
    (0x1133E, 0x11344), (0x11347, 0x11348), (0x1134B, 0x1134D), (0x11357, 0x11357), (0x11362, 0x11363), (0x11366, 0x1136C),
    (0x11370, 0x11374), (0x11435, 0x11446), (0x1145E, 0x1145E), (0x114B0, 0x114C3), (0x115AF, 0x115B5), (0x115B8, 0x115C0),
    (0x115DC, 0x115DD), (0x11630, 0x11640), (0x116AB, 0x116B7), (0x1171D, 0x1172B), (0x1182C, 0x1183A), (0x11930, 0x11935),
    (0x11937, 0x11938), (0x1193B, 0x1193E), (0x11940, 0x11940), (0x11942, 0x11943), (0x119D1, 0x119D7), (0x119DA, 0x119E0),
    (0x119E4, 0x119E4), (0x11A01, 0x11A0A), (0x11A33, 0x11A39), (0x11A3B, 0x11A3E), (0x11A47, 0x11A47), (0x11A51, 0x11A5B),
    (0x11A8A, 0x11A99), (0x11C2F, 0x11C36), (0x11C38, 0x11C3F), (0x11C92, 0x11CA7), (0x11CA9, 0x11CB6), (0x11D31, 0x11D36),
    (0x11D3A, 0x11D3A), (0x11D3C, 0x11D3D), (0x11D3F, 0x11D45), (0x11D47, 0x11D47), (0x11D8A, 0x11D8E), (0x11D90, 0x11D91),
    (0x11D93, 0x11D97), (0x11EF3, 0x11EF6), (0x11F00, 0x11F01), (0x11F03, 0x11F03), (0x11F34, 0x11F3A), (0x11F3E, 0x11F42),
    (0x13440, 0x13440), (0x13447, 0x13455), (0x16AF0, 0x16AF4), (0x16B30, 0x16B36), (0x16F4F, 0x16F4F), (0x16F51, 0x16F87),
    (0x16F8F, 0x16F92), (0x16FE4, 0x16FE4), (0x16FF0, 0x16FF1), (0x1BC9D, 0x1BC9E), (0x1CF00, 0x1CF2D), (0x1CF30, 0x1CF46),
    (0x1D165, 0x1D169), (0x1D16D, 0x1D172), (0x1D17B, 0x1D182), (0x1D185, 0x1D18B), (0x1D1AA, 0x1D1AD), (0x1D242, 0x1D244),
    (0x1DA00, 0x1DA36), (0x1DA3B, 0x1DA6C), (0x1DA75, 0x1DA75), (0x1DA84, 0x1DA84), (0x1DA9B, 0x1DA9F), (0x1DAA1, 0x1DAAF),
    (0x1E000, 0x1E006), (0x1E008, 0x1E018), (0x1E01B, 0x1E021), (0x1E023, 0x1E024), (0x1E026, 0x1E02A), (0x1E08F, 0x1E08F),
    (0x1E130, 0x1E136), (0x1E2AE, 0x1E2AE), (0x1E2EC, 0x1E2EF), (0x1E4EC, 0x1E4EF), (0x1E8D0, 0x1E8D6), (0x1E944, 0x1E94A),
    (0xE0100, 0xE01EF),
];

fn is_combining_mark(c: char) -> bool {
    let u = c as u32;
    if u < 0x0300 {
        return false;
    }
    COMBINING_RANGES
        .binary_search_by(|&(lo, hi)| {
            if u < lo {
                core::cmp::Ordering::Greater
            } else if u > hi {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn consume_emoji(s: &str) -> usize {
    let mut chars = s.char_indices();
    let Some((_, first)) = chars.next() else {
        return 0;
    };
    let f_len = first.len_utf8();
    // 1. Keycap emoji sequences: [0-9#*] + optional U+FE0F + U+20E3
    if matches!(first, '0'..='9' | '#' | '*') {
        let rest = &s[f_len..];
        if let Some(c2) = rest.chars().next() {
            let u2 = c2 as u32;
            if u2 == 0x20E3 {
                return f_len + c2.len_utf8();
            }
            if u2 == 0xFE0F {
                let r2 = &rest[c2.len_utf8()..];
                if let Some(c3) = r2.chars().next() {
                    if (c3 as u32) == 0x20E3 {
                        return f_len + c2.len_utf8() + c3.len_utf8();
                    }
                }
            }
        }
        return 0;
    }
    // 2. Emoji-presentation selector U+FE0F right after any non-ASCII base char (e.g. ©️, ™️, ‼️, ❄️)
    let has_vs16 = s[f_len..].chars().next().is_some_and(|c| (c as u32) == 0xFE0F);
    if !is_unicode_emoji_start(first) && !is_decorative_symbol(first) && !(has_vs16 && !first.is_ascii()) {
        return 0;
    }
    // 3. Group contiguous decorative runs (e.g. "━━━━━", "███", "▪️▪️") into one atomic slot!
    if is_decorative_symbol(first) && !is_unicode_emoji_start(first) {
        let mut end = f_len;
        while end < s.len() {
            let Some(c) = s[end..].chars().next() else { break };
            let u = c as u32;
            if is_decorative_symbol(c) || u == 0xFE0F || u == 0xFE0E {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        return end;
    }
    let mut end = f_len;
    while end < s.len() {
        let rest = &s[end..];
        let Some(c) = rest.chars().next() else {
            break;
        };
        let u = c as u32;
        if u == 0xFE0F
            || u == 0x200D
            || (0x1F3FB..=0x1F3FF).contains(&u)
            || (0xE0020..=0xE007F).contains(&u)
        {
            end += c.len_utf8();
            if u == 0x200D {
                if let Some(next_c) = s[end..].chars().next() {
                    end += next_c.len_utf8();
                }
            }
        } else if (0x1F1E6..=0x1F1FF).contains(&u)
            && (0x1F1E6..=0x1F1FF).contains(&(first as u32))
            && end == f_len
        {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    end
}

pub fn encode_for_model(text: &str, is_html: bool) -> (String, EntityMap) {
    let mut emap = EntityMap::default();
    let mut rev_e: BTreeMap<String, String> = BTreeMap::new();
    let mut next_a = 0usize;
    let mut next_p = 0usize;
    let mut next_e = 0usize;
    let mut next_u = 0usize;

    let mut s = text.replace("\r\n", "\n").replace('\r', "\n");

    if is_html {
        // 1. Replace <emoji doc-id="...">...</emoji> with <e0..31>
        let mut out = String::with_capacity(s.len());
        let mut i = 0usize;
        while i < s.len() {
            if s[i..].starts_with("<emoji ") {
                if let Some(close_rel) = s[i..].find("</emoji>") {
                    let full_end = i + close_rel + "</emoji>".len();
                    let full = &s[i..full_end];
                    if let Some(tok) = rev_e.get(full) {
                        out.push_str(tok);
                    } else if next_e < 32 {
                        let tok = tag_tok(false, 'e', next_e);
                        next_e += 1;
                        emap.atomic.push((tok.clone(), full.to_string()));
                        rev_e.insert(full.to_string(), tok.clone());
                        out.push_str(&tok);
                    } else {
                        out.push_str(full);
                    }
                    i = full_end;
                    continue;
                }
            }
            let Some(c) = s[i..].chars().next() else { break };
            out.push(c);
            i += c.len_utf8();
        }
        s = out;

        // 2. Replace <pre><code class="...">...</code></pre> with <p0..7>...</p0..7>
        let mut out2 = String::with_capacity(s.len());
        i = 0;
        while i < s.len() {
            if s[i..].starts_with("<pre><code class=\"") {
                if let Some(gt_rel) = s[i..].find("\">") {
                    let open_end = i + gt_rel + 2;
                    if let Some(close_rel) = s[open_end..].find("</code></pre>") {
                        let inner = &s[open_end..open_end + close_rel];
                        let full_end = open_end + close_rel + "</code></pre>".len();
                        if next_p < 8 {
                            let o_tok = tag_tok(false, 'p', next_p);
                            let c_tok = tag_tok(true, 'p', next_p);
                            next_p += 1;
                            emap.paired.push((o_tok.clone(), s[i..open_end].to_string()));
                            emap.paired.push((c_tok.clone(), "</code></pre>".to_string()));
                            out2.push_str(&o_tok);
                            out2.push_str(inner);
                            out2.push_str(&c_tok);
                        } else {
                            out2.push_str(&s[i..full_end]);
                        }
                        i = full_end;
                        continue;
                    }
                }
            }
            let Some(c) = s[i..].chars().next() else { break };
            out2.push(c);
            i += c.len_utf8();
        }
        s = out2;

        // 3. Replace <a href="...">...</a> with <a0..15>...</a0..15>
        let mut out3 = String::with_capacity(s.len());
        i = 0;
        while i < s.len() {
            if s[i..].starts_with("<a href=\"") {
                let value_start = i + r#"<a href=""#.len();
                if let Some(end) = s[value_start..].find('"') {
                    let rest = &s[value_start + end + 1..];
                    let suffix = rest.trim_start();
                    let open_end = s.len() - suffix.len();
                    // Standalone links use the model's atomic slots, so they need no closing tag.
                    if suffix.starts_with("/>") {
                        let full_end = open_end + 2;
                        let link = &s[i..full_end];
                        if next_u < 16 {
                            let tok = tag_tok(false, 'u', next_u);
                            next_u += 1;
                            out3.push_str(&tok);
                            emap.atomic.push((tok, link.to_string()));
                        } else {
                            out3.push_str(link);
                        }
                        i = full_end;
                        continue;
                    }
                    if let Some(label) = suffix.strip_prefix('>') {
                        if let Some(close_rel) = label.find("</a>") {
                            let open_end = open_end + 1;
                            let inner = &s[open_end..open_end + close_rel];
                            let full_end = open_end + close_rel + "</a>".len();
                            if next_a < 16 {
                                let o_tok = tag_tok(false, 'a', next_a);
                                let c_tok = tag_tok(true, 'a', next_a);
                                next_a += 1;
                                emap.paired.push((o_tok.clone(), s[i..open_end].to_string()));
                                emap.paired.push((c_tok.clone(), "</a>".to_string()));
                                out3.push_str(&o_tok);
                                out3.push_str(inner);
                                out3.push_str(&c_tok);
                            } else {
                                out3.push_str(&s[i..full_end]);
                            }
                            i = full_end;
                            continue;
                        }
                    }
                }
            }
            let Some(c) = s[i..].chars().next() else { break };
            out3.push(c);
            i += c.len_utf8();
        }
        s = out3;

        // 3b. Replace <tg-hashtag orig="...">...</tg-hashtag> with <t0..15>...</t0..15>
        let mut out3b = String::with_capacity(s.len());
        let mut next_t = 0usize;
        i = 0;
        while i < s.len() {
            if s[i..].starts_with("<tg-hashtag orig=\"") {
                if let Some(gt_rel) = s[i..].find("\">") {
                    let open_end = i + gt_rel + 2;
                    if let Some(close_rel) = s[open_end..].find("</tg-hashtag>") {
                        let inner = &s[open_end..open_end + close_rel];
                        let full_end = open_end + close_rel + "</tg-hashtag>".len();
                        if next_t < 16 {
                            let o_tok = tag_tok(false, 't', next_t);
                            let c_tok = tag_tok(true, 't', next_t);
                            next_t += 1;
                            emap.paired.push((o_tok.clone(), s[i..open_end].to_string()));
                            emap.paired.push((c_tok.clone(), "</tg-hashtag>".to_string()));
                            out3b.push_str(&o_tok);
                            out3b.push_str(inner);
                            out3b.push_str(&c_tok);
                        } else {
                            // Overflow >16 hashtags: never leak raw <tg-hashtag ...> markup into model stream
                            out3b.push_str(inner);
                        }
                        i = full_end;
                        continue;
                    }
                }
            }
            let Some(c) = s[i..].chars().next() else { break };
            out3b.push(c);
            i += c.len_utf8();
        }
        s = out3b;

        // 4. Replace <blockquote expandable>...</blockquote> with <bqe>...</bqe>
        let mut out4 = String::with_capacity(s.len());
        i = 0;
        while i < s.len() {
            if s[i..].starts_with("<blockquote expandable") {
                if let Some(gt_rel) = s[i..].find('>') {
                    let open_end = i + gt_rel + 1;
                    if let Some(close_rel) = s[open_end..].find("</blockquote>") {
                        out4.push_str("<bqe>");
                        out4.push_str(&s[open_end..open_end + close_rel]);
                        out4.push_str("</bqe>");
                        i = open_end + close_rel + "</blockquote>".len();
                        continue;
                    }
                }
            }
            let Some(c) = s[i..].chars().next() else { break };
            out4.push(c);
            i += c.len_utf8();
        }
        s = out4;
    }

    // 5. Protect Unicode emoji and decorative runs.
    let mut final_out = String::with_capacity(s.len() + 16);
    let mut i = 0usize;
    let mut code_depth = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(gt_rel) = s[i..].find('>') {
                let tag = &s[i..i + gt_rel + 1];
                if is_html {
                    match tag {
                        "<code>" | "<pre>" => code_depth += 1,
                        "</code>" | "</pre>" => code_depth = code_depth.saturating_sub(1),
                        _ if tag.starts_with("<p") && tag.len()==4 && tag.as_bytes()[2].is_ascii_digit() => code_depth += 1,
                        _ if tag.starts_with("</p") && tag.len()==5 && tag.as_bytes()[3].is_ascii_digit() => code_depth = code_depth.saturating_sub(1),
                        _ => (),
                    }
                }
                final_out.push_str(tag);
                i += gt_rel + 1;
                continue;
            }
        }
        if bytes[i] == b'\n' {
            final_out.push_str(NL_TOKEN);
            i += 1;
            continue;
        }
        if code_depth > 0 {
            let Some(c) = s[i..].chars().next() else { break };
            final_out.push(c);
            i += c.len_utf8();
            continue;
        }
        // Unicode emojis & decorative symbols (merge consecutive ones, even across horizontal spaces, into ONE <eN>!)
        let elen = consume_emoji(&s[i..]);
        if elen > 0 {
            let mut merged = String::from(&s[i..i + elen]);
            let mut end = i + elen;
            while end < bytes.len() {
                let mut sp_end = end;
                let mut sp_norm = String::new();
                while sp_end < bytes.len() {
                    let Some(sc) = s[sp_end..].chars().next() else { break };
                    if sc == ' ' || is_unicode_horizontal_space(sc) {
                        sp_norm.push(' ');
                        sp_end += sc.len_utf8();
                    } else if is_invisible_junk(sc) {
                        sp_end += sc.len_utf8();
                    } else {
                        break;
                    }
                }
                if sp_end < bytes.len() && bytes[sp_end] != b'\n' && bytes[sp_end] != b'<' {
                    let next_e_len = consume_emoji(&s[sp_end..]);
                    if next_e_len > 0 {
                        merged.push_str(&sp_norm);
                        merged.push_str(&s[sp_end..sp_end + next_e_len]);
                        end = sp_end + next_e_len;
                        continue;
                    }
                }
                break;
            }
            if let Some(tok) = rev_e.get(&merged) {
                final_out.push_str(tok);
            } else if next_e < 32 {
                let tok = tag_tok(false, 'e', next_e);
                next_e += 1;
                emap.atomic.push((tok.clone(), merged.clone()));
                rev_e.insert(merged, tok.clone());
                final_out.push_str(&tok);
            } else {
                final_out.push_str(&merged);
            }
            i = end;
            continue;
        }

        let Some(c) = s[i..].chars().next() else { break };
        if is_unicode_horizontal_space(c) {
            final_out.push(' ');
        } else if !is_invisible_junk(c) {
            final_out.push(c);
        }
        i += c.len_utf8();
    }

    emap.next_e = next_e;
    (final_out, emap)
}

fn is_apos(c: char) -> bool {
    matches!(
        c,
        '\'' | '\u{2019}' | '\u{2018}' | '\u{02BB}' | '\u{02BC}' | '`' | '\u{00B4}' | '\u{2032}'
            | '\u{02B9}' | '\u{FF07}' | '\u{201B}' | '\u{055A}'
    )
}

fn is_cyrl_letter(c: char) -> bool {
    matches!(
        c,
        '\u{0410}'..='\u{044F}'
            | '\u{0401}' | '\u{0451}'
            | '\u{0404}' | '\u{0454}'
            | '\u{0406}' | '\u{0456}'
            | '\u{0407}' | '\u{0457}'
            | '\u{0490}' | '\u{0491}'
            | '\u{040E}' | '\u{045E}'
            | '\u{049A}' | '\u{049B}'
            | '\u{0492}' | '\u{0493}'
            | '\u{04B2}' | '\u{04B3}'
    )
}

fn is_latn_letter(c: char) -> bool {
    matches!(
        c,
        'A'..='Z' | 'a'..='z'
            | '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00F6}' | '\u{00F8}'..='\u{00FF}'
            | '\u{0100}'..='\u{017E}' | '\u{01A0}' | '\u{01A1}' | '\u{01AF}' | '\u{01B0}'
    )
}

/// Deterministic universal Unicode apostrophe normalizer matching `train/apostrophe_norm.py`.
/// Applied ONLY on non-code prose AFTER HTML/emoji placeholder extraction.
pub fn normalize_input_apostrophes(encoded_text: &str, src_lang: &str) -> String {
    if !encoded_text.chars().any(is_apos) {
        return encoded_text.to_string();
    }
    let lang_base = src_lang.split('-').next().unwrap_or("").to_ascii_lowercase();
    let is_uz = lang_base == "uz";
    let edge_latn = matches!(
        lang_base.as_str(),
        "en" | "fr" | "it" | "ca" | "nl" | "ga" | "cy" | "tr" | ""
    );

    let chars: Vec<char> = encoded_text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(encoded_text.len());
    let mut code_depth = 0usize;
    let mut i = 0usize;

    while i < n {
        if chars[i] == '<' {
            // Preserve placeholder/HTML tags verbatim and track <code>/<pre>/<pN> depth
            if let Some(rel_gt) = chars[i..].iter().position(|&c| c == '>') {
                let tag: String = chars[i..=i + rel_gt].iter().collect();
                match tag.as_str() {
                    "<code>" | "<pre>" => code_depth += 1,
                    "</code>" | "</pre>" => code_depth = code_depth.saturating_sub(1),
                    t if t.starts_with("<p") && t.len() == 4 && t.as_bytes()[2].is_ascii_digit() => code_depth += 1,
                    t if t.starts_with("</p") && t.len() == 5 && t.as_bytes()[3].is_ascii_digit() => code_depth = code_depth.saturating_sub(1),
                    _ => {}
                }
                out.push_str(&tag);
                i += rel_gt + 1;
                continue;
            }
        }
        let c = chars[i];
        if code_depth == 0 && is_apos(c) {
            let prev = if i > 0 { Some(chars[i - 1]) } else { None };
            let next = if i + 1 < n { Some(chars[i + 1]) } else { None };
            if prev.is_some_and(is_cyrl_letter) && next.is_some_and(is_cyrl_letter) {
                out.push('\u{02BC}');
            } else if is_uz {
                if prev.is_some_and(|p| matches!(p, 'O' | 'o' | 'G' | 'g')) && next.is_some_and(is_latn_letter) {
                    out.push('\u{02BB}');
                } else if prev.is_some_and(is_latn_letter) && next.is_some_and(is_latn_letter) {
                    out.push('\u{02BC}');
                } else {
                    out.push(c);
                }
            } else if prev.is_some_and(is_latn_letter) && next.is_some_and(is_latn_letter) {
                out.push('\'');
            } else if edge_latn
                && ((prev.is_some_and(is_latn_letter)
                    && next.map_or(true, |nx| nx.is_whitespace() || matches!(nx, '.' | ',' | '!' | '?' | ';' | ':')))
                    || (prev.map_or(true, |pr| pr.is_whitespace()) && next.is_some_and(is_latn_letter)))
            {
                out.push('\'');
            } else {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

fn is_cjk_ideograph(c: char) -> bool {
    let u = c as u32;
    (0x3400..=0x4DBF).contains(&u) || (0x4E00..=0x9FFF).contains(&u) || (0xF900..=0xFAFF).contains(&u)
}

fn is_hangul_syllable(c: char) -> bool {
    (0xAC00..=0xD7AF).contains(&(c as u32))
}

fn is_native_oov_exempt(c: char, src_lang: &str) -> bool {
    let base = src_lang.split('-').next().unwrap_or("");
    (matches!(base, "zh" | "ja" | "yue") && is_cjk_ideograph(c))
        || (base == "ko" && is_hangul_syllable(c))
}

fn is_translatable_punctuation(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x00A1 | 0x00AB | 0x00B7 | 0x00BB | 0x00BF | 0x30FB | 0x060C | 0x061B | 0x061F | 0x06D4 | 0x0589 | 0x058A | 0x0E2F | 0x0E46)
        || (0x055A..=0x055F).contains(&u)
        || (0x066A..=0x066D).contains(&u)
        || (0x0964..=0x0965).contains(&u)
        || (0x0E5A..=0x0E5B).contains(&u)
        || (0x104A..=0x104F).contains(&u)
        || (0x1360..=0x1368).contains(&u)
        || (0x17D4..=0x17DA).contains(&u)
        || (0x2010..=0x2027).contains(&u)
        || (0x2030..=0x205E).contains(&u)
        || (0x3001..=0x303F).contains(&u)
        || (0xFE10..=0xFE19).contains(&u)
        || (0xFE30..=0xFE6B).contains(&u)
        || (0xFF01..=0xFF0F).contains(&u)
        || (0xFF1A..=0xFF20).contains(&u)
        || (0xFF3B..=0xFF40).contains(&u)
        || (0xFF5B..=0xFF65).contains(&u)
}

/// Tokenizer-aware catch-all pass-through guard for any remaining non-ASCII Unicode characters
/// outside the learned character space of `(src_tok, tgt_tok)`:
/// - Any non-alphanumeric symbol (currency/math/arrow/misc, excluding combining marks and native
///   translatable punctuation already in `src_tok` like `。`, `、`, `،`, `؟`, `«`, `»`) missing
///   from EITHER `src_tok` or `tgt_tok` (e.g. `₴` in `uk->en`, `₽` in `ru->uk`), OR
/// - Any non-ASCII character missing from BOTH `src_tok` and `tgt_tok` (e.g. fancy math fonts `𝐁𝐨𝐥𝐝`,
///   exotic scripts, unlisted symbols; excluding rare native CJK/Hangul for CJK/Korean sources).
/// Wraps contiguous runs into unused `<eN>` atomic slots (`<32`) so they pass verbatim with zero artifacts.
pub fn protect_oov_unicode(
    encoded_text: &str,
    emap: &mut EntityMap,
    src_tok: &crate::tokenizer::Tokenizer,
    tgt_tok: &crate::tokenizer::Tokenizer,
    src_lang: &str,
) -> String {
    let lang_base = src_lang.split('-').next().unwrap_or("").to_ascii_lowercase();
    let norm_ideographic_space = !matches!(lang_base.as_str(), "zh" | "ja" | "yue" | "ko");

    let needs_oov = |c: char| -> bool {
        if c.is_ascii() || is_combining_mark(c) || c == '\u{200C}' || c == '\u{200D}' {
            return false;
        }
        let in_src = src_tok.has_char(c);
        let in_tgt = tgt_tok.has_char(c);
        if !c.is_alphanumeric() {
            // Native source punctuation (e.g. Japanese `。`/`、`, Arabic `،`/`؟`, French `«`/`»`)
            // known to `src_tok` must be translated by the model, NEVER passthrough-copied as `<eN>`!
            if in_src && is_translatable_punctuation(c) {
                return false;
            }
            // Non-letter symbol (currency, math, arrows, misc) missing from either source or target vocab
            !in_src || !in_tgt
        } else {
            // Any non-ASCII letter/digit missing from source vocab (except native CJK/Hangul)
            // would emit raw <0x..> UTF-8 byte fallback tokens into the encoder and risk decode loops.
            !in_src && !is_native_oov_exempt(c, &lang_base)
        }
    };

    // Fast path: skip allocation when nothing needs OOV protection, ideographic-space normalization, or adjacent <eN> merging
    let mut any_work = false;
    let mut prev_was_e = false;
    {
        let b = encoded_text.as_bytes();
        let mut k = 0usize;
        while k < b.len() {
            if b[k] == b'<' {
                if let Some(gt) = encoded_text[k..].find('>') {
                    let tag = &encoded_text[k..k + gt + 1];
                    let is_e_tag = tag.starts_with("<e")
                        && tag.len() >= 4
                        && tag.len() <= 5
                        && tag.as_bytes()[2..tag.len() - 1].iter().all(|x| x.is_ascii_digit());
                    if is_e_tag {
                        if prev_was_e {
                            any_work = true;
                            break;
                        }
                        prev_was_e = true;
                    } else {
                        prev_was_e = false;
                    }
                    k += gt + 1;
                    continue;
                }
            }
            let Some(c) = encoded_text[k..].chars().next() else { break };
            if (norm_ideographic_space && c == '\u{3000}') || needs_oov(c) {
                any_work = true;
                break;
            }
            if c != ' ' {
                prev_was_e = false;
            }
            k += c.len_utf8();
        }
    }
    if !any_work {
        return encoded_text.to_string();
    }

    let mut e_lookup: BTreeMap<String, String> = BTreeMap::new();
    let mut rev_e: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in &emap.atomic {
        if k.starts_with("<e") {
            e_lookup.insert(k.clone(), v.clone());
            rev_e.insert(v.clone(), k.clone());
        }
    }

    let is_e_tag_fn = |tag: &str| -> bool {
        tag.starts_with("<e")
            && tag.len() >= 4
            && tag.len() <= 5
            && tag.as_bytes()[2..tag.len() - 1].iter().all(|x| x.is_ascii_digit())
    };

    let consume_oov_or_e = |pos: usize| -> Option<(usize, String, bool)> {
        if pos >= encoded_text.len() {
            return None;
        }
        let b = encoded_text.as_bytes();
        if b[pos] == b'<' {
            if let Some(gt) = encoded_text[pos..].find('>') {
                let tag = &encoded_text[pos..pos + gt + 1];
                if is_e_tag_fn(tag) {
                    if let Some(orig) = e_lookup.get(tag) {
                        return Some((pos + gt + 1, orig.clone(), true));
                    }
                }
            }
            return None;
        }
        let c = encoded_text[pos..].chars().next()?;
        if !needs_oov(c) {
            return None;
        }
        let mut end = pos + c.len_utf8();
        while end < b.len() {
            if b[end] == b'<' {
                break;
            }
            let Some(nc) = encoded_text[end..].chars().next() else { break };
            if needs_oov(nc) || is_combining_mark(nc) {
                end += nc.len_utf8();
            } else {
                break;
            }
        }
        Some((end, encoded_text[pos..end].to_string(), false))
    };

    let mut out = String::with_capacity(encoded_text.len() + 16);
    let bytes = encoded_text.as_bytes();
    let mut i = 0usize;
    let mut code_depth = 0usize;

    while i < bytes.len() {
        if code_depth == 0 {
            if let Some((mut end, mut merged, mut was_single_existing_e)) = consume_oov_or_e(i) {
                let orig_tag = if was_single_existing_e { &encoded_text[i..end] } else { "" };
                let mut merged_count = 1usize;
                while end < bytes.len() {
                    let mut sp_end = end;
                    while sp_end < bytes.len() && bytes[sp_end] == b' ' {
                        sp_end += 1;
                    }
                    if let Some((next_end, next_val, _)) = consume_oov_or_e(sp_end) {
                        merged.push_str(&encoded_text[end..sp_end]);
                        merged.push_str(&next_val);
                        end = next_end;
                        merged_count += 1;
                        was_single_existing_e = false;
                        continue;
                    }
                    break;
                }
                if was_single_existing_e && merged_count == 1 {
                    out.push_str(orig_tag);
                } else if let Some(tok) = rev_e.get(&merged) {
                    out.push_str(tok);
                } else if emap.next_e < 32 {
                    let tok = tag_tok(false, 'e', emap.next_e);
                    emap.next_e += 1;
                    emap.atomic.push((tok.clone(), merged.clone()));
                    rev_e.insert(merged, tok.clone());
                    out.push_str(&tok);
                } else {
                    out.push_str(&encoded_text[i..end]);
                }
                i = end;
                continue;
            }
        }
        if bytes[i] == b'<' {
            if let Some(gt_rel) = encoded_text[i..].find('>') {
                let tag = &encoded_text[i..i + gt_rel + 1];
                match tag {
                    "<code>" | "<pre>" => code_depth += 1,
                    "</code>" | "</pre>" => code_depth = code_depth.saturating_sub(1),
                    _ if tag.starts_with("<p") && tag.len() == 4 && tag.as_bytes()[2].is_ascii_digit() => code_depth += 1,
                    _ if tag.starts_with("</p") && tag.len() == 5 && tag.as_bytes()[3].is_ascii_digit() => code_depth = code_depth.saturating_sub(1),
                    _ => {}
                }
                out.push_str(tag);
                i += gt_rel + 1;
                continue;
            }
        }
        let Some(c) = encoded_text[i..].chars().next() else { break };
        if code_depth == 0 && norm_ideographic_space && c == '\u{3000}' {
            out.push(' ');
            i += c.len_utf8();
            continue;
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Single-pass placeholder decoder: scans `<...>` tags once and appends original text verbatim
/// without EVER rescanning restored content (immune to recursive placeholder collisions, P1-21).
pub fn decode_from_model(s: &str, emap: &EntityMap) -> String {
    let mut out = String::with_capacity(s.len() + 32);
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(gt) = s[i..].find('>') {
                let tag = &s[i..i + gt + 1];
                if tag == NL_TOKEN {
                    out.push('\n');
                    i += gt + 1;
                    continue;
                } else if tag == "<bqe>" {
                    out.push_str("<blockquote expandable>");
                    i += gt + 1;
                    continue;
                } else if tag == "</bqe>" {
                    out.push_str("</blockquote>");
                    i += gt + 1;
                    continue;
                } else if let Some((_, v)) = emap.paired.iter().find(|(k, _)| k == tag) {
                    out.push_str(v);
                    i += gt + 1;
                    continue;
                } else if let Some((_, v)) = emap.atomic.iter().find(|(k, _)| k == tag) {
                    out.push_str(v);
                    i += gt + 1;
                    continue;
                }
            }
        }
        let Some(c) = s[i..].chars().next() else { break };
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Split a long document/post into HTML-tag-safe chunks of at most ~`max_chars` characters,
/// returning `(chunk_text, trailing_separator)` pairs so paragraph breaks (`\n\n`, `\n`) and
/// spaces are preserved verbatim while keeping every chunk inside the model's trained context
/// window (fast O(S^2) encode, <200ms TTFT, zero end-of-post degradation!).
pub fn split_into_chunks(text: &str, is_html: bool, max_chars: usize) -> Vec<(String, String)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // 1. Split on newline runs (\n, \n\n, ...) where HTML tag nesting depth == 0
    let mut paras: Vec<(String, String)> = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut tag_depth: i32 = 0;

    while i < bytes.len() {
        if is_html && bytes[i] == b'<' {
            if let Some(gt_rel) = trimmed[i..].find('>') {
                let inner = trimmed[i + 1..i + gt_rel].trim();
                if inner.starts_with('/') {
                    tag_depth = (tag_depth - 1).max(0);
                } else if !inner.ends_with('/') && !inner.is_empty() {
                    let first = inner.as_bytes()[0];
                    if first.is_ascii_alphabetic() {
                        tag_depth += 1;
                    }
                }
                i += gt_rel + 1;
                continue;
            }
        }
        if bytes[i] == b'\n' && tag_depth == 0 {
            let mut sep_end = i;
            while sep_end < bytes.len() && bytes[sep_end] == b'\n' {
                sep_end += 1;
            }
            let body = trimmed[start..i].trim();
            let sep = trimmed[i..sep_end].to_string();
            if !body.is_empty() {
                paras.push((body.to_string(), sep));
            } else if let Some(last) = paras.last_mut() {
                last.1.push_str(&sep);
            }
            start = sep_end;
            i = sep_end;
            continue;
        }
        let cl = trimmed[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += cl;
    }
    if start < bytes.len() {
        let body = trimmed[start..].trim();
        if !body.is_empty() {
            paras.push((body.to_string(), String::new()));
        }
    }

    // 2. Further split any oversized paragraph (> max_chars) at sentence boundaries when tag_depth == 0
    let mut split_units: Vec<(String, String)> = Vec::new();
    for (p, p_sep) in paras {
        if p.chars().count() <= max_chars {
            split_units.push((p, p_sep));
            continue;
        }
        let mut sub_start = 0usize;
        let mut cur_chars = 0usize;
        let mut last_sent_break: Option<usize> = None;
        let mut last_space_break: Option<usize> = None;
        let mut depth: i32 = 0;
        let pb = p.as_bytes();
        let mut j = 0usize;
        let mut pieces: Vec<String> = Vec::new();

        while j < pb.len() {
            if is_html && pb[j] == b'<' {
                if let Some(gt_rel) = p[j..].find('>') {
                    let inner = p[j + 1..j + gt_rel].trim();
                    if inner.starts_with('/') {
                        depth = (depth - 1).max(0);
                    } else if !inner.ends_with('/') && !inner.is_empty() && inner.as_bytes()[0].is_ascii_alphabetic() {
                        depth += 1;
                    }
                    cur_chars += p[j..j + gt_rel + 1].chars().count();
                    j += gt_rel + 1;
                    continue;
                }
            }
            let Some(ch) = p[j..].chars().next() else { break };
            let next_j = j + ch.len_utf8();
            cur_chars += 1;

            if depth == 0 && ch == ' ' {
                last_space_break = Some(j);
                // Check if preceded by sentence-ending punctuation
                if j > sub_start {
                    let prev = p[sub_start..j].chars().next_back().unwrap_or(' ');
                    if matches!(prev, '.' | '!' | '?' | '…' | '»' | '"' | ')') {
                        // Avoid splitting right after very short abbreviations like "г." or "т."
                        let lookback = p[sub_start..j].trim_end_matches(|c| matches!(c, '.' | '»' | '"' | ')'));
                        let last_word_len = lookback.split_whitespace().next_back().map(|w| w.chars().count()).unwrap_or(0);
                        if prev != '.' || last_word_len >= 3 {
                            last_sent_break = Some(j);
                        }
                    }
                }
            }

            if cur_chars >= max_chars {
                if let Some(brk) = last_sent_break.or(last_space_break) {
                    if brk > sub_start {
                        let piece = p[sub_start..brk].trim();
                        if !piece.is_empty() {
                            pieces.push(piece.to_string());
                        }
                        sub_start = brk + 1;
                        while sub_start < pb.len() && pb[sub_start] == b' ' {
                            sub_start += 1;
                        }
                        cur_chars = p[sub_start..next_j.max(sub_start)].chars().count();
                        last_sent_break = None;
                        last_space_break = None;
                        if j < sub_start {
                            j = sub_start;
                            continue;
                        }
                    }
                }
            }
            j = next_j;
        }
        if sub_start < pb.len() {
            let tail = p[sub_start..].trim();
            if !tail.is_empty() {
                pieces.push(tail.to_string());
            }
        }
        let n_p = pieces.len();
        for (idx, piece) in pieces.into_iter().enumerate() {
            let sep = if idx + 1 == n_p { p_sep.clone() } else { " ".to_string() };
            split_units.push((piece, sep));
        }
    }

    // 3. Greedily pack consecutive short paragraphs together up to `max_chars` so multi-paragraph
    // quotes & related context stay in the SAME chunk (preserving exact \n\n inside via <nl>!).
    let mut out: Vec<(String, String)> = Vec::new();
    let mut acc_text = String::new();
    let mut acc_chars = 0usize;
    let mut acc_sep = String::new();

    for (u_text, u_sep) in split_units {
        let u_chars = u_text.chars().count();
        if acc_text.is_empty() {
            acc_text = u_text;
            acc_chars = u_chars;
            acc_sep = u_sep;
        } else if acc_chars + acc_sep.len() + u_chars <= max_chars {
            acc_text.push_str(&acc_sep);
            acc_text.push_str(&u_text);
            acc_chars += acc_sep.len() + u_chars;
            acc_sep = u_sep;
        } else {
            out.push((acc_text, acc_sep));
            acc_text = u_text;
            acc_chars = u_chars;
            acc_sep = u_sep;
        }
    }
    if !acc_text.is_empty() {
        out.push((acc_text, acc_sep));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_links_round_trip_and_follow_translated_order() {
        let src = r#"<a href="123" /> <a href="456">site</a> <a href="789"/>"#;
        assert_eq!(encode_for_model(src, false).0, src);
        let (encoded, map) = encode_for_model(src, true);
        assert_eq!(encoded, "<u0> <a0>site</a0> <u1>");
        assert_eq!(decode_from_model(&encoded, &map), src);
        assert_eq!(decode_from_model("<u1> <a0>сайт</a0> <u0>", &map),
            r#"<a href="789"/> <a href="456">сайт</a> <a href="123" />"#);
        let text = (0..18).map(|i| format!(r#"<a href="{i}" />"#)).collect::<Vec<_>>().join(" ");
        let (encoded, map) = encode_for_model(&text, true);
        assert!(encoded.ends_with(r#"<u15> <a href="16" /> <a href="17" />"#));
        assert_eq!(decode_from_model(&encoded, &map), text);
    }

    #[test]
    fn bare_entities_are_prose() {
        let src = "https://example.org @helper_bot #news /start a@example.org";
        for html in [true, false] {
            assert_eq!(encode_for_model(src, html).0, src);
        }
    }

    #[test]
    fn unicode_spaces_invisibles_symbols_and_oov_passthrough() {
        // 1. NNBSP (U+202F), NBSP (U+00A0), thin space (U+2009), ZWSP (U+200B), soft hyphen (U+00AD)
        let num = "7\u{202F}000–8\u{00A0}000\u{200B} AED\u{00AD} <code>7\u{202F}000</code>";
        let (enc, map) = encode_for_model(num, true);
        assert_eq!(enc, "7 000–8 000 AED <code>7\u{202F}000</code>");
        assert_eq!(decode_from_model(&enc, &map), "7 000–8 000 AED <code>7\u{202F}000</code>");

        // 2. Persian ZWNJ (U+200C) is preserved verbatim!
        let fa = "می\u{200C}خواهم";
        assert_eq!(encode_for_model(fa, false).0, fa);

        // 3. Keycap emojis, box-drawing runs, geometric bullets, PUA -> adjacent runs merged into ONE <eN>!
        let deco = "1\u{FE0F}\u{20E3} ━━━━━ ▪ Item ⌘🔥";
        let (enc2, map2) = encode_for_model(deco, false);
        assert_eq!(enc2, "<e0> Item <e1>");
        assert_eq!(decode_from_model(&enc2, &map2), deco);

        // 4. Tokenizer-aware OOV guard: consecutive OOV symbols + <eN> (even across spaces!) merge into ONE <eN>
        let make_tok = |pieces: &[&str]| {
            let mut arena = Vec::new();
            let mut offs = vec![0u32];
            for _ in 0..crate::tokenizer::NUM_RESERVED {
                offs.push(arena.len() as u32);
            }
            for p in pieces {
                arena.extend_from_slice(p.as_bytes());
                offs.push(arena.len() as u32);
            }
            let scores = vec![0.0f32; offs.len() - 1];
            crate::tokenizer::Tokenizer::from_arena(arena, offs, scores, false)
        };
        let src_tok = make_tok(&["▁Прив", "ет", "▁цена", "₽"]);
        let tgt_tok = make_tok(&["▁Hello", "▁price", "€"]);
        let msg = "🔥 🚀 Привет 500 ₽ 𝐁𝐨𝐥𝐝 ᚛ᚐ ━━━━ <code>₽𝐁</code>";
        let (enc3, mut map3) = encode_for_model(msg, true);
        // 🔥 🚀 merged into <e0>, ━━━━ is <e1>
        assert_eq!(enc3, "<e0> Привет 500 ₽ 𝐁𝐨𝐥𝐝 ᚛ᚐ <e1> <code>₽𝐁</code>");
        let guarded = protect_oov_unicode(&enc3, &mut map3, &src_tok, &tgt_tok, "ru");
        // ₽ 𝐁𝐨𝐥𝐝 ᚛ᚐ <e1>(━━━━) ALL coalesce into ONE single <e2>!
        assert_eq!(guarded, "<e0> Привет 500 <e2> <code>₽𝐁</code>");
        assert_eq!(decode_from_model(&guarded, &map3), msg);

        // 5. P0-7 Indic combining marks (Kannada, Tamil, Malayalam) MUST NOT be split from base letters!
        let kn_tok = make_tok(&["▁ಕ", "ಿ", "▁கி", "▁കി"]);
        let en_tok = make_tok(&["▁hello", "▁world"]);
        for sample in ["ಕಿ", "கி", "കി"] {
            let (e_in, mut m_in) = encode_for_model(sample, false);
            let g_in = protect_oov_unicode(&e_in, &mut m_in, &kn_tok, &en_tok, "kn");
            assert_eq!(g_in, sample, "Native Indic grapheme {} was corrupted into {}", sample, g_in);
        }

        // 6. P1-21 Single-pass decode_from_model MUST NOT recursively re-expand placeholders inside restored values!
        let mut tricky_map = EntityMap::default();
        tricky_map.atomic.push(("<e0>".to_string(), "<e1>".to_string()));
        tricky_map.atomic.push(("<e1>".to_string(), "BOOM".to_string()));
        assert_eq!(decode_from_model("<e0> <e1>", &tricky_map), "<e1> BOOM");

        // 7. Native source punctuation (Japanese 。、, Arabic ،؟, French «») MUST NOT be passthrough-copied as <eN>
        // when known to src_tok, whereas currency symbols (¥) missing from tgt_tok MUST still be protected!
        let ja_tok = make_tok(&["▁ご指摘", "の点", "について", "、", "確認", "しました", "。", "¥"]);
        let pt_tok = make_tok(&["▁Sobre", "▁o", "▁ponto", ",", "."]);
        let ja_msg = "ご指摘の点について、確認しました。";
        let (e_ja, mut m_ja) = encode_for_model(ja_msg, false);
        let g_ja = protect_oov_unicode(&e_ja, &mut m_ja, &ja_tok, &pt_tok, "ja");
        assert_eq!(g_ja, ja_msg, "Japanese punctuation 。/、 must NOT be wrapped into <eN>: got {}", g_ja);
        let (e_yen, mut m_yen) = encode_for_model("500 ¥。", false);
        let g_yen = protect_oov_unicode(&e_yen, &mut m_yen, &ja_tok, &pt_tok, "ja");
        assert_eq!(g_yen, "500 <e0>。", "Currency ¥ should still be protected while 。 stays translatable");
    }
}
