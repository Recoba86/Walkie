//! Script-only variants use the original translation and convert prose before
//! entity restoration. The model can otherwise mix scripts or paraphrase.
use alloc::string::String;

pub(super) fn mask(lang: &str, ctrl: u16) -> u16 {
    if matches!(lang, "sr" | "uz") && (ctrl >> 7) & 7 == 1 {
        ctrl & !(7 << 7)
    } else {
        ctrl
    }
}

pub(super) fn render(lang: &str, id: u16, text: &str, out: &mut String) {
    for piece in text.split_inclusive(char::is_whitespace) {
        if piece.contains("://")
            || piece.contains('@')
            || piece.contains('_')
            || piece.contains('\\')
            || piece.contains('#')
            || piece.contains('`')
        {
            out.push_str(piece);
            continue;
        }
        if lang == "de" && id == 2 {
            for c in piece.chars() {
                match c {
                    'ß' => out.push_str("ss"),
                    'ẞ' => out.push_str("SS"),
                    _ => out.push(c),
                }
            }
            continue;
        }
        let mut start = 0;
        for (i, c) in piece.char_indices() {
            if !c.is_alphabetic() && c != 'ʼ' {
                word(lang, &piece[start..i], out);
                out.push(c);
                start = i + c.len_utf8();
            }
        }
        word(lang, &piece[start..], out);
    }
}
fn word(lang: &str, s: &str, out: &mut String) {
    if s.is_empty() {
        return;
    }
    let caps = s.chars().count() > 1 && s.chars().all(char::is_uppercase);
    if lang == "sr" {
        for c in s.chars() {
            let lower = c.to_lowercase().next().unwrap_or(c);
            let Some(pos) = "абвгдђежзијклљмнњопрстћуфхцчџш"
                .chars()
                .position(|a| a == lower)
            else {
                out.push(c);
                continue;
            };
            let letters = [
                "a", "b", "v", "g", "d", "đ", "e", "ž", "z", "i", "j", "k", "l", "lj", "m", "n",
                "nj", "o", "p", "r", "s", "t", "ć", "u", "f", "h", "c", "č", "dž", "š",
            ][pos];
            for (i, x) in letters.chars().enumerate() {
                if caps || (i == 0 && c.is_uppercase()) {
                    out.extend(x.to_uppercase())
                } else {
                    out.push(x)
                }
            }
        }
        return;
    }
    // Preserve acronyms and foreign or mixed-case identifiers.
    if caps
        || s.chars().skip(1).any(char::is_uppercase)
        || !s
            .chars()
            .all(|c| "abdefghijklmnopqrstuvxyzçşöğʼ".contains(c.to_lowercase().next().unwrap_or(c)))
    {
        out.push_str(s);
        return;
    }
    let mut chars = s.chars().peekable();
    let mut prev = None;
    while let Some(c) = chars.next() {
        let lower = c.to_lowercase().next().unwrap_or(c);
        let after_vowel = prev.is_none() || "aeiouöʼ".contains(prev.unwrap_or(' '));
        let mut letter = match lower {
            'a' => 'а',
            'b' => 'б',
            'd' => 'д',
            'e' => {
                if after_vowel {
                    'э'
                } else {
                    'е'
                }
            }
            'f' => 'ф',
            'g' => 'г',
            'h' => 'ҳ',
            'i' => 'и',
            'j' => 'ж',
            'k' => 'к',
            'l' => 'л',
            'm' => 'м',
            'n' => 'н',
            'o' => 'о',
            'p' => 'п',
            'q' => 'қ',
            'r' => 'р',
            's' => 'с',
            't' => 'т',
            'u' => 'у',
            'v' => 'в',
            'x' => 'х',
            'y' => 'й',
            'z' => 'з',
            'ç' => 'ч',
            'ş' => 'ш',
            'ö' => 'ў',
            'ğ' => 'ғ',
            'ʼ' => 'ъ',
            _ => c,
        };
        prev = Some(lower);
        if lower == 'y' {
            if let Some(&n @ ('a' | 'e' | 'o' | 'u')) = chars.peek() {
                letter = match n {
                    'a' => 'я',
                    'e' => 'е',
                    'o' => 'ё',
                    _ => 'ю',
                };
                prev = chars.next();
            }
        }
        if c.is_uppercase() {
            out.extend(letter.to_uppercase())
        } else {
            out.push(letter)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letters() {
        for (l, a, b) in [
            ("sr", "Љиљана ЊЕГОШ Џез", "Ljiljana NJEGOŠ Džez"),
            (
                "uz",
                "Özbek tilida yoziş. Ertaga yomğir yoğadi. @ism",
                "Ўзбек тилида ёзиш. Эртага ёмғир ёғади. @ism",
            ),
            ("de", "Weiße Straße", "Weisse Strasse"),
        ] {
            let mut s = String::new();
            render(l, if l == "de" { 2 } else { 1 }, a, &mut s);
            assert_eq!(b, s);
        }
    }
}
