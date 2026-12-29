//! A copy's text as it leaves the paragraphs (`copy_text`): the formulas
//! marked among them, and the prose a paste into LaTeX escapes.

/// Around an inline formula and around a display one while the paragraphs
/// are put together: Unicode noncharacters, which no page's text means.
pub(super) const INLINE: char = '\u{fdd1}';
pub(super) const DISPLAY: char = '\u{fdd0}';

/// What a copy writes, and where LaTeX would take its prose for its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Copied {
    pub text: String,
    /// The byte offsets in `text` of the prose's `%`, `&`, `#` and `_`.
    pub escapes: Vec<usize>,
}

impl Copied {
    pub(super) fn of(marked: &str) -> Self {
        let mut copied = Self::default();
        let (mut inline, mut display) = (false, false);
        for ch in marked.chars() {
            match ch {
                INLINE => inline = !inline,
                DISPLAY => display = !display,
                _ => {
                    if !inline && !display && matches!(ch, '%' | '&' | '#' | '_') {
                        copied.escapes.push(copied.text.len());
                    }
                    copied.text.push(ch);
                }
            }
        }
        copied
    }
}

/// `text` as LaTeX source takes it: a backslash before each of `escapes`.
/// `None` where they are not offsets, in order, of characters to escape, as
/// with a clipboard some other program wrote.
pub fn escaped(text: &str, escapes: &[usize]) -> Option<String> {
    let mut out = String::with_capacity(text.len() + escapes.len());
    let mut from = 0;
    for &at in escapes {
        let special = text.get(at..)?.starts_with(['%', '&', '#', '_']);
        if at < from || !special {
            return None;
        }
        out.push_str(&text[from..at]);
        out.push('\\');
        out.push_str(&text[at..at + 1]);
        from = at + 1;
    }
    out.push_str(&text[from..]);
    Some(out)
}

/// A formula as it goes into the marked paragraphs.
pub(super) fn marked(tex: &str, display: bool) -> String {
    match display {
        true => format!("{DISPLAY}$${tex}$${DISPLAY}"),
        false => format!("{INLINE}${tex}${INLINE}"),
    }
}
