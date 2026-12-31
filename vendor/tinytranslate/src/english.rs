//! Conservative UK spelling fallback. The decoder's regional control is a soft
//! preference. Apply only unambiguous spelling pairs before restoring literals.
use alloc::string::String;

const SPELLINGS: &[(&str, &str)] = &[
    ("canceled", "cancelled"),
    ("canceling", "cancelling"),
    ("traveled", "travelled"),
    ("traveling", "travelling"),
    ("traveler", "traveller"),
    ("travelers", "travellers"),
    ("labeled", "labelled"),
    ("labeling", "labelling"),
    ("modeled", "modelled"),
    ("modeling", "modelling"),
    ("color", "colour"),
    ("colors", "colours"),
    ("colored", "coloured"),
    ("coloring", "colouring"),
    ("colorful", "colourful"),
    ("colorless", "colourless"),
    ("gray", "grey"),
    ("favorite", "favourite"),
    ("favorites", "favourites"),
    ("favor", "favour"),
    ("favors", "favours"),
    ("flavor", "flavour"),
    ("flavors", "flavours"),
    ("behavior", "behaviour"),
    ("behaviors", "behaviours"),
    ("neighbor", "neighbour"),
    ("neighbors", "neighbours"),
    ("neighborhood", "neighbourhood"),
    ("neighborhoods", "neighbourhoods"),
    ("honor", "honour"),
    ("honored", "honoured"),
    ("humor", "humour"),
    ("labor", "labour"),
    ("rumor", "rumour"),
    ("rumors", "rumours"),
    ("center", "centre"),
    ("centers", "centres"),
    ("centered", "centred"),
    ("theater", "theatre"),
    ("theaters", "theatres"),
    ("liter", "litre"),
    ("liters", "litres"),
    ("kilometer", "kilometre"),
    ("kilometers", "kilometres"),
    ("fiber", "fibre"),
    ("defense", "defence"),
    ("offense", "offence"),
    ("analyze", "analyse"),
    ("analyzed", "analysed"),
    ("analyzing", "analysing"),
    ("jewelry", "jewellery"),
];

fn prose(text: &str, out: &mut String) {
    for part in text.split_inclusive(char::is_whitespace) {
        let punct = |c: char| c.is_whitespace() || ".,!?;:()[]{}‘’“”\"'…—".contains(c);
        let tail = part.trim_start_matches(punct);
        let word = tail.trim_end_matches(punct);
        // Leave identifiers, compound tokens, names like Gray and mixed case alone.
        if word.len() < 4 || !word.bytes().all(|b| b.is_ascii_alphabetic()) || word == "Gray" {
            out.push_str(part);
            continue;
        }
        let upper = word.bytes().all(|b| b.is_ascii_uppercase());
        if !upper && !word[1..].bytes().all(|b| b.is_ascii_lowercase()) {
            out.push_str(part);
            continue;
        }
        if let Some(&(_, uk)) = SPELLINGS
            .iter()
            .find(|(us, _)| word.eq_ignore_ascii_case(us))
        {
            out.push_str(&part[..part.len() - tail.len()]);
            let start = out.len();
            out.push_str(uk);
            if upper {
                out[start..].make_ascii_uppercase();
            } else if word.as_bytes()[0].is_ascii_uppercase() {
                out[start..start + 1].make_ascii_uppercase();
            }
            out.push_str(&tail[word.len()..]);
        } else {
            out.push_str(part);
        }
    }
}

pub(super) fn localized(mut raw: &str, lang: &str, id: u16) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0usize;
    while !raw.is_empty() {
        if raw.starts_with('<') {
            let Some(end) = raw.find('>') else {
                out.push_str(raw);
                break;
            };
            let tag = &raw[..=end];
            // The Telegram codec encodes preformatted code as <p0> ... </p0>.
            let name = tag[1..end].trim_start_matches('/');
            if matches!(name, "code" | "pre") || matches!(name.as_bytes(), [b'p', b'0'..=b'7']) {
                if tag.starts_with("</") {
                    depth = depth.saturating_sub(1);
                } else {
                    depth += 1;
                }
            }
            out.push_str(tag);
            raw = &raw[end + 1..];
        } else {
            let end = raw.find('<').unwrap_or(raw.len());
            if depth == 0 {
                if lang == "en" {
                    prose(&raw[..end], &mut out);
                } else {
                    crate::script::render(lang, id, &raw[..end], &mut out);
                }
            } else {
                out.push_str(&raw[..end]);
            }
            raw = &raw[end..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn british(raw: &str) -> String {
        localized(raw, "en", 1)
    }

    #[test]
    fn uk_spellings() {
        assert_eq!(
            british("canceled! Canceling. CANCELED\n<b>favorite color</b>"),
            "cancelled! Cancelling. CANCELLED\n<b>favourite colour</b>"
        );
        assert_eq!(
            british("cancelled cancellation uncanceled"),
            "cancelled cancellation uncanceled"
        );
    }

    #[test]
    fn preserves_literals() {
        let raw = "<code>is canceled</code> <p0>color</p0> @color #color https://a/color color.org color_id eColor цветcolor <e1> Gray";
        assert_eq!(british(raw), raw);
    }
}
