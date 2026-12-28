//! Text from outside sources that people read before they act on it.
use std::borrow::Cow;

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
