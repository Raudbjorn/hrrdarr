//! Text from outside sources that people read before they act on it.
use std::borrow::Cow;

/// Lower-case a title and replace accented Latin letters with their plain form.
pub(crate) fn fold_latin(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for c in title.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' | 'ð' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ĥ' | 'ħ' => out.push('h'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
            'ĵ' => out.push('j'),
            'ķ' => out.push('k'),
            'ĺ' | 'ļ' | 'ľ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
            'ŕ' | 'ŗ' | 'ř' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
            'ţ' | 'ť' | 'ŧ' | 'ț' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'ŵ' => out.push('w'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'þ' => out.push_str("th"),
            'ß' => out.push_str("ss"),
            // Lower-casing İ leaves a combining dot behind.
            '\u{300}'..='\u{36f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Canonical clean title: letters and digits, omitting interior English articles/conjunctions.
pub(crate) fn clean_title(title: &str) -> String {
    let folded = fold_latin(title).replace(['\'', '’'], "");
    let words = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let last = words.len().saturating_sub(1);
    words
        .iter()
        .enumerate()
        .filter(|(i, word)| {
            *i == 0 || *i == last || !matches!(**word, "a" | "an" | "the" | "and" | "or" | "of")
        })
        .map(|(_, word)| *word)
        .collect()
}

/// Invisible characters that change the direction of the text after them.
fn is_direction_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}
/// Whether text can be displayed in an order other than the one it is stored in.
pub(crate) fn has_direction_controls(value: &str) -> bool {
    value.chars().any(is_direction_control)
}
pub(crate) fn strip_direction_controls(value: &str) -> Cow<'_, str> {
    if has_direction_controls(value) {
        Cow::Owned(
            value
                .chars()
                .filter(|c| !is_direction_control(*c))
                .collect(),
        )
    } else {
        Cow::Borrowed(value)
    }
}
/// Writes each direction control as a visible `⟨U+202E⟩`, so a name such as
/// `x\u{202E}vkm.exe` cannot be displayed as `xexe.mkv`.
pub(crate) fn show_direction_controls(value: &str) -> Cow<'_, str> {
    if !has_direction_controls(value) {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len() + 16);
    for c in value.chars() {
        if is_direction_control(c) {
            out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direction_controls_become_visible() {
        assert_eq!(
            show_direction_controls("GRP\u{202E}vkm.exe"),
            "GRP⟨U+202E⟩vkm.exe"
        );
        assert_eq!(show_direction_controls("مرحبا שלום"), "مرحبا שלום");
        assert_eq!(strip_direction_controls("a\u{202E}b"), "ab");
        assert!(has_direction_controls("a\u{2067}b"));
    }
}
