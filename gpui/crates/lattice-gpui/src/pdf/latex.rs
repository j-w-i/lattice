//! Which of a selection's characters a copy writes as LaTeX.
//!
//! textglide finds a page's formulas and writes them (`helper.rs`, a process
//! of its own); here each of its glyphs is matched to PDFium's character
//! drawn from the same point, and only those characters are replaced. Where
//! anything does not add up, the page's characters stand.

mod helper;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

use serde::Deserialize;
use unicode_normalization::UnicodeNormalization as _;

pub(super) use helper::{Document, Reading, recognize};

use super::copy_text::marked;
use super::text::{PageText, TextChar};

/// A glyph as textglide reports it: where it is drawn from, and whether it
/// is a math font's sign, which PDFium may read as a letter.
#[derive(Clone, Copy, Debug, Deserialize)]
pub(super) struct Glyph(pub f32, pub f32, pub u8);

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Formula {
    pub tex: String,
    pub display: bool,
    /// The formula may go on on the next line, or goes on from the last one.
    pub opens: bool,
    pub continues: bool,
    pub glyphs: Vec<Glyph>,
}

/// What could not be read as a formula.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct Unsure {
    pub glyphs: Vec<Glyph>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct PageFormulas {
    pub formulas: Vec<Formula>,
    pub unsure: Vec<Unsure>,
}

/// What a copy of one page's selection writes in place of its characters.
#[derive(Debug, Default)]
pub(super) struct Replacements {
    /// A formula's LaTeX, at the first of its characters selected.
    at: HashMap<usize, String>,
    /// Every other character a formula stands for.
    drop: HashSet<usize>,
    /// How many formulas are written as LaTeX.
    pub count: usize,
    /// The characters of each formula selected that stays as it is.
    pub missed: Vec<Range<usize>>,
}

impl Replacements {
    /// `chars`, which start at `from` on the page, as the copy takes them.
    pub fn written(&self, from: usize, chars: &[TextChar]) -> String {
        let mut out = String::new();
        for (index, ch) in (from..).zip(chars) {
            if let Some(tex) = self.at.get(&index) {
                out.push_str(tex);
            } else if !self.drop.contains(&index) {
                out.push(ch.ch);
            }
        }
        out
    }
}

/// How far, in points, a glyph's origin may be from PDFium's.
const NEAR: f32 = 1.0;

/// Whether `ch` stands for no glyph. TeX's math fonts without a Unicode map
/// put letters and delimiter pieces on control codes, which count as glyphs.
fn blank(ch: &TextChar) -> bool {
    ch.generated || (ch.ch.is_whitespace() && !ch.ch.is_control())
}

/// The page's characters by where they are drawn from.
struct Origins {
    /// `(x, y, index)`, in order of `x`.
    by_x: Vec<(f32, f32, usize)>,
}

impl Origins {
    fn of(page: &PageText) -> Self {
        let mut by_x: Vec<_> = page
            .chars
            .iter()
            .enumerate()
            .filter(|(_, ch)| !blank(ch))
            .map(|(index, ch)| (ch.origin.0, ch.origin.1, index))
            .collect();
        by_x.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self { by_x }
    }

    /// The characters not yet `taken` that `glyph` draws: the nearest, and
    /// any drawn from that very point, as a ligature's letters are.
    fn under(&self, glyph: Glyph, taken: &HashSet<usize>) -> Vec<usize> {
        let start = self.by_x.partition_point(|&(x, ..)| x < glyph.0 - NEAR);
        let near: Vec<_> = self.by_x[start..]
            .iter()
            .take_while(|&&(x, ..)| x <= glyph.0 + NEAR)
            .filter(|&&(_, y, index)| (y - glyph.1).abs() <= NEAR && !taken.contains(&index))
            .collect();
        let away = |&&(x, y, _): &&(f32, f32, usize)| (x - glyph.0).hypot(y - glyph.1);
        let Some(&&(x, y, _)) = near.iter().min_by(|a, b| away(a).total_cmp(&away(b))) else {
            return Vec::new();
        };
        near.iter()
            .filter(|&&&(other_x, other_y, _)| {
                (other_x - x).abs() < 0.05 && (other_y - y).abs() < 0.05
            })
            .map(|&&(.., index)| index)
            .collect()
    }
}

/// Accents as PDFium reads the ones TeX sets apart from their letter.
const ACCENTS: &[char] = &[
    '^', 'ˆ', '~', '˜', '¯', '˙', '¨', '´', '`', 'ˇ', '˘', '→', '⃗',
];

/// A formula's characters on the page.
struct Claim {
    /// Ascending, each with whether it is a sign.
    chars: BTreeMap<usize, bool>,
    /// Glyphs no character was found for, and how many of them are signs.
    lost: usize,
    lost_letters: usize,
    glyphs: usize,
}

impl Claim {
    fn of(glyphs: &[Glyph], origins: &Origins, taken: &mut HashSet<usize>) -> Self {
        let mut claim = Self {
            chars: BTreeMap::new(),
            lost: 0,
            lost_letters: 0,
            glyphs: glyphs.len(),
        };
        for &glyph in glyphs {
            let found = origins.under(glyph, taken);
            // A sign built of two glyphs on one point, as `\ne` is, has both
            // characters claimed by the first.
            let held = || {
                let all = origins.under(glyph, &HashSet::new());
                all.iter().any(|index| claim.chars.contains_key(index))
            };
            if found.is_empty() && !held() {
                claim.lost += 1;
                claim.lost_letters += usize::from(glyph.2 == 0);
            }
            for index in found {
                taken.insert(index);
                claim.chars.insert(index, glyph.2 != 0);
            }
        }
        claim
    }

    fn span(&self) -> Option<Range<usize>> {
        let first = *self.chars.keys().next()?;
        let last = *self.chars.keys().next_back()?;
        Some(first..last + 1)
    }

    /// Takes in the accents textglide did not list, those within the
    /// formula's own box.
    fn absorb(&mut self, page: &PageText, taken: &mut HashSet<usize>) {
        let Some(span) = self.span() else {
            return;
        };
        let held = self.chars.keys().map(|&index| &page.chars[index]);
        let (x0, y0, x1, y1) = held.fold(
            (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
            |(x0, y0, x1, y1), ch| (x0.min(ch.x0), y0.min(ch.y0), x1.max(ch.x1), y1.max(ch.y1)),
        );
        for index in span {
            let ch = &page.chars[index];
            let (x, y) = ((ch.x0 + ch.x1) / 2., (ch.y0 + ch.y1) / 2.);
            if !taken.contains(&index)
                && !ch.generated
                && ACCENTS.contains(&ch.ch)
                && x > x0 - 1.
                && x < x1 + 1.
                && y > y0 - 1.
                && y < y1 + 1.
            {
                taken.insert(index);
                self.chars.insert(index, true);
            }
        }
    }

    /// Whether nothing that is not the formula's stands between its
    /// characters.
    fn whole(&self, page: &PageText, numbers: &HashSet<usize>) -> bool {
        self.span().is_some_and(|mut span| {
            span.all(|index| {
                let ch = &page.chars[index];
                self.chars.contains_key(&index) || numbers.contains(&index) || blank(ch)
            })
        })
    }

    /// The equation numbers beside a display formula that textglide did not
    /// take for part of it: "(4)" set apart at the right of one of its lines.
    fn numbers_beside(&self, page: &PageText, claimed: &HashSet<usize>) -> HashSet<usize> {
        let held = || self.chars.keys().map(|&index| &page.chars[index]);
        let right = held().map(|ch| ch.x1).fold(f32::MIN, f32::max);
        let top = held().map(|ch| ch.base).fold(f32::MAX, f32::min);
        let bottom = held().map(|ch| ch.base).fold(f32::MIN, f32::max);
        let mut beside: Vec<(usize, &TextChar)> = page
            .chars
            .iter()
            .enumerate()
            .filter(|&(index, ch)| {
                !blank(ch)
                    && !claimed.contains(&index)
                    && ch.x0 > right
                    && ch.base > top - ch.size
                    && ch.base < bottom + ch.size
            })
            .collect();
        beside.sort_by(|(_, a), (_, b)| a.base.total_cmp(&b.base).then(a.x0.total_cmp(&b.x0)));
        // Words set close together are read as one, so that a "(2)" in the
        // next column's prose is not taken.
        beside
            .chunk_by(|(_, a), (_, b)| (b.base - a.base).abs() < 0.5 && b.x0 - a.x1 < a.size)
            .filter(|word| is_equation_number(word.iter().map(|(_, ch)| ch.ch)))
            .flat_map(|word| word.iter().map(|&(index, _)| index))
            .collect()
    }

    /// The characters that write the equation number `tag`.
    fn number(&self, page: &PageText, tag: &str) -> HashSet<usize> {
        let wanted: Vec<char> = format!("({tag})")
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let held: Vec<(usize, char)> = self
            .chars
            .keys()
            .map(|&index| (index, page.chars[index].ch))
            .collect();
        held.windows(wanted.len())
            .rev()
            .find(|window| window.iter().map(|&(_, ch)| ch).eq(wanted.iter().copied()))
            .map(|window| window.iter().map(|&(index, _)| index).collect())
            .unwrap_or_default()
    }
}

/// A formula ready to be written: its LaTeX without a number, the characters
/// it stands for and the ones of its number.
struct Sound {
    tex: String,
    claim: Claim,
    number: HashSet<usize>,
    display: bool,
    opens: bool,
    continues: bool,
}

/// `claim`'s characters as `formula` writes them, or `None` where the two do
/// not agree.
fn checked(
    formula: &Formula,
    mut claim: Claim,
    page: &PageText,
    claimed: &HashSet<usize>,
) -> Result<Sound, Claim> {
    let (tex, tag) = without_tag(&formula.tex);
    let mut number = tag.map(|tag| claim.number(page, &tag)).unwrap_or_default();
    let beside = if formula.display {
        claim.numbers_beside(page, claimed)
    } else {
        HashSet::new()
    };
    number.extend(&beside);
    let shown = claim
        .chars
        .iter()
        .filter(|&(index, &sign)| !sign && !number.contains(index))
        .map(|(&index, _)| page.chars[index].ch);
    let sound = claim.lost_letters == 0
        && claim.lost * 10 <= claim.glyphs
        && claim.whole(page, &beside)
        && !misread(&tex, formula.display, &claim, page, claimed)
        && is_safe(&tex)
        && same_letters(&tex, shown);
    if !sound {
        claim.chars.retain(|index, _| !number.contains(index));
        return Err(claim);
    }
    Ok(Sound {
        tex,
        claim,
        number,
        display: formula.display,
        opens: formula.opens,
        continues: formula.continues,
    })
}

/// The ways textglide is known to read what is no formula, or another one,
/// with every letter in place. Each is measured on arXiv papers, so each is
/// narrow.
fn misread(
    tex: &str,
    display: bool,
    claim: &Claim,
    page: &PageText,
    claimed: &HashSet<usize>,
) -> bool {
    let chars: Vec<(usize, &TextChar)> = claim
        .chars
        .keys()
        .map(|&index| (index, &page.chars[index]))
        .collect();
    // An algorithm's comment mark, which it writes pointing the other way.
    if matches!(
        tex.trim(),
        "\\triangleleft" | "\\vartriangleleft" | "\\triangleright" | "\\vartriangleright"
    ) {
        return true;
    }
    footnote_mark(tex, &chars, page)
        || sign_as_subtraction(&chars)
        || (tex.starts_with("\\frac") && table_rule(&chars, page, claimed))
        || ((!display || tex.starts_with("\\frac")) && columns(&chars))
        || (display && cells(tex))
}

/// A table's row read as a display formula: many gaps, and none of the
/// punctuation that separates equations set side by side.
fn cells(tex: &str) -> bool {
    let gaps = tokens(tex)
        .filter(|token| matches!(token, Token::Command("quad" | "qquad")))
        .count();
    gaps >= 3 && !tex.contains(',') && !tex.contains("\\begin{")
}

/// A footnote's number read as an exponent: hyperref links it, and without
/// that it is a number raised on a number that a word runs into, "Grok-1³".
fn footnote_mark(tex: &str, chars: &[(usize, &TextChar)], page: &PageText) -> bool {
    let linked = chars.iter().any(|(_, ch)| {
        let (x, y) = ((ch.x0 + ch.x1) / 2., (ch.y0 + ch.y1) / 2.);
        page.links.iter().any(|link| {
            link.contains(x, y)
                && link
                    .name
                    .as_deref()
                    .is_some_and(|name| name.contains("footnote"))
        })
    });
    let digits = |text: &str| !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit());
    let raised = tex.split_once('^').is_some_and(|(base, mark)| {
        digits(base) && digits(mark.trim_start_matches('{').trim_end_matches('}'))
    });
    let glued = chars.first().is_some_and(|&(index, first)| {
        index > 0 && {
            let before = &page.chars[index - 1];
            (before.ch.is_alphabetic() || before.ch == '-')
                && first.x0 - before.x1 < 0.1 * first.size
        }
    });
    linked || (raised && glued)
}

/// "5.6 −.06", two numbers, read as one taken from the other: TeX spaces a
/// subtraction alike on both sides, and a sign touches its number.
fn sign_as_subtraction(chars: &[(usize, &TextChar)]) -> bool {
    let number = |ch: char| ch.is_ascii_digit() || ch == '.';
    chars.windows(3).any(|window| {
        let [(_, before), (_, sign), (_, after)] = [window[0], window[1], window[2]];
        matches!(sign.ch, '−' | '-')
            && number(before.ch)
            && number(after.ch)
            && (sign.x0 - before.x1) - (after.x0 - sign.x1) > 0.18 * sign.size
    })
}

/// A rule between two rows of a table read as a fraction's bar: text that is
/// no formula's stands beside the upper row and beside the lower one.
fn table_rule(chars: &[(usize, &TextChar)], page: &PageText, claimed: &HashSet<usize>) -> bool {
    let Some(&(_, first)) = chars.first() else {
        return false;
    };
    let size = first.size;
    let left = chars.iter().map(|(_, ch)| ch.x0).fold(f32::MAX, f32::min);
    let right = chars.iter().map(|(_, ch)| ch.x1).fold(f32::MIN, f32::max);
    let top = chars.iter().map(|(_, ch)| ch.base).fold(f32::MAX, f32::min);
    let bottom = chars.iter().map(|(_, ch)| ch.base).fold(f32::MIN, f32::max);
    if bottom - top < 0.8 * size {
        return false;
    }
    let beside = |base: f32| {
        page.chars.iter().enumerate().any(|(index, ch)| {
            !claimed.contains(&index)
                && !blank(ch)
                && (ch.base - base).abs() < 0.5
                && (ch.x1 < left && left - ch.x1 < 4. * size
                    || ch.x0 > right && ch.x0 - right < 4. * size)
        })
    };
    beside(top) && beside(bottom)
}

/// Cells of a table's row read as one formula: wider apart than TeX sets
/// anything within a line.
fn columns(chars: &[(usize, &TextChar)]) -> bool {
    chars.windows(2).any(|pair| {
        let (a, b) = (pair[0].1, pair[1].1);
        (a.base - b.base).abs() < 0.5 && b.x0 - a.x1 > 2. * a.size.max(b.size)
    })
}

/// Makes one formula of the two halves a line break made of it.
fn join(formulas: &mut Vec<Sound>, page: &PageText) {
    let mut at = 1;
    while at < formulas.len() {
        let (a, b) = (&formulas[at - 1], &formulas[at]);
        let broken = !a.display && !b.display && (a.opens || b.continues) && {
            let (Some(first), Some(second)) = (a.claim.span(), b.claim.span()) else {
                unreachable!("a sound formula holds characters");
            };
            let apart =
                first.end <= second.start && page.chars[first.end..second.start].iter().all(blank);
            let (last, next) = (&page.chars[first.end - 1], &page.chars[second.start]);
            apart && next.base > last.base + 0.5 * last.size
        };
        if !broken {
            at += 1;
            continue;
        }
        let b = formulas.remove(at);
        let a = &mut formulas[at - 1];
        a.tex = format!("{} {}", a.tex, b.tex);
        a.claim.chars.extend(b.claim.chars);
        a.number.extend(b.number);
        a.opens = b.opens;
    }
}

/// What a copy of `range` on a page writes, by the formulas found on it.
pub(super) fn replacements(
    page: &PageText,
    range: &Range<usize>,
    found: &PageFormulas,
) -> Replacements {
    let origins = Origins::of(page);
    let mut taken = HashSet::new();
    let mut sound = Vec::new();
    let mut unsound = Vec::new();
    // All are claimed before any is judged: what stands beside one may be
    // another formula's.
    let mut claims = Vec::new();
    for formula in &found.formulas {
        let mut claim = Claim::of(&formula.glyphs, &origins, &mut taken);
        claim.absorb(page, &mut taken);
        if claim.chars.is_empty() {
            continue;
        }
        claims.push((formula, claim));
    }
    for (formula, claim) in claims {
        match checked(formula, claim, page, &taken) {
            Ok(formula) => sound.push(formula),
            Err(claim) => unsound.push(claim),
        }
    }
    unsound.extend(
        found
            .unsure
            .iter()
            .map(|unsure| Claim::of(&unsure.glyphs, &origins, &mut taken))
            .filter(|claim| !claim.chars.is_empty()),
    );
    join(&mut sound, page);

    // Only a formula selected whole is replaced; its number may be left out.
    let whole = |claim: &Claim, number: &HashSet<usize>| {
        claim
            .chars
            .keys()
            .all(|index| range.contains(index) || number.contains(index))
    };
    let mut out = Replacements::default();
    for Sound {
        tex,
        claim,
        number,
        display,
        ..
    } in sound
    {
        if !whole(&claim, &number) {
            continue;
        }
        let Some(span) = claim.span() else {
            continue;
        };
        let end = span.end.min(range.end);
        let Some(&first) = claim.chars.keys().find(|&&index| index >= range.start) else {
            continue;
        };
        out.drop.extend((first..end).filter(|index| {
            let ch = &page.chars[*index];
            claim.chars.contains_key(index) || blank(ch)
        }));
        // The number may stand outside the formula's characters.
        out.drop
            .extend(number.iter().copied().filter(|index| range.contains(index)));
        out.at.insert(first, marked(&tex, display));
        out.count += 1;
    }
    out.missed = unsound
        .iter()
        .filter(|claim| whole(claim, &HashSet::new()))
        .filter_map(Claim::span)
        .collect();
    out
}

/// "(4)", "(2.13)", "(7a)" or "(A.3)".
fn is_equation_number(word: impl Iterator<Item = char>) -> bool {
    let word: String = word.collect();
    let Some(label) = word
        .strip_prefix('(')
        .and_then(|word| word.strip_suffix(')'))
    else {
        return false;
    };
    let label = match label.split_once('.') {
        Some((letter, number)) if letter.len() == 1 && letter.starts_with(char::is_uppercase) => {
            number
        }
        _ => label,
    };
    let label = label
        .strip_suffix(|ch: char| ch.is_ascii_lowercase())
        .unwrap_or(label);
    label.split('.').count() <= 2
        && label
            .split('.')
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `tex` without its equation number, and the number: `\tag` is an error in
/// `$$ … $$`.
fn without_tag(tex: &str) -> (String, Option<String>) {
    let Some(start) = tex.find("\\tag") else {
        return (tex.to_string(), None);
    };
    let rest = &tex[start + 4..];
    let rest = rest.strip_prefix('*').unwrap_or(rest);
    let Some(inner) = rest.strip_prefix('{') else {
        return (tex.to_string(), None);
    };
    let mut depth = 1;
    let end = inner.char_indices().find(|&(_, ch)| {
        depth += match ch {
            '{' => 1,
            '}' => -1,
            _ => 0,
        };
        depth == 0
    });
    let Some((end, _)) = end else {
        return (tex.to_string(), None);
    };
    let without = format!("{}{}", &tex[..start], &inner[end + 1..]);
    (without.trim().to_string(), Some(inner[..end].to_string()))
}

/// One piece of TeX.
enum Token<'a> {
    Command(&'a str),
    Char(char),
}

fn tokens(tex: &str) -> impl Iterator<Item = Token<'_>> {
    let mut rest = tex;
    std::iter::from_fn(move || {
        let mut chars = rest.chars();
        let ch = chars.next()?;
        if ch != '\\' {
            rest = chars.as_str();
            return Some(Token::Char(ch));
        }
        let after = chars.as_str();
        let mut end = after
            .find(|ch: char| !ch.is_ascii_alphabetic())
            .unwrap_or(after.len());
        // A command of one sign, as `\{` or `\\`.
        if end == 0 {
            end = after.chars().next().map_or(0, char::len_utf8);
        }
        rest = &after[end..];
        Some(Token::Command(&after[..end]))
    })
}

/// The letters a command puts on the page.
fn command_letters(name: &str) -> &str {
    match name {
        "arccos" | "arcsin" | "arctan" | "arg" | "cos" | "cosh" | "cot" | "coth" | "csc"
        | "deg" | "det" | "dim" | "exp" | "gcd" | "hom" | "inf" | "ker" | "lg" | "lim"
        | "liminf" | "limsup" | "ln" | "log" | "max" | "min" | "Pr" | "sec" | "sin" | "sinh"
        | "sup" | "tan" | "tanh" => name,
        "bmod" | "pmod" | "mod" => "mod",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" | "varkappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "ell" => "l",
        "Re" => "R",
        "Im" => "I",
        _ => "",
    }
}

/// Whether `tex` puts on the page the letters and digits `shown` has. A
/// letter PDFium can only read as a control code is one of TeX's Greek ones
/// (`cmmi` without a Unicode map), and `tex` must have one for each.
fn same_letters(tex: &str, shown: impl Iterator<Item = char> + Clone) -> bool {
    let mut written = letters_of_tex(tex);
    let unreadable = shown.clone().filter(|ch| ch.is_control()).count();
    for (letter, count) in letters_of(shown) {
        match written.get_mut(&letter) {
            Some(left) if *left >= count => *left -= count,
            _ => return false,
        }
    }
    written.retain(|_, left| *left > 0);
    written.keys().all(|letter| !letter.is_ascii()) && written.values().sum::<usize>() == unreadable
}

/// The Latin and Greek letters and the digits among `chars`, however each
/// is drawn, with how often each comes.
fn letters_of(chars: impl Iterator<Item = char>) -> BTreeMap<char, usize> {
    let mut letters = BTreeMap::new();
    for ch in chars.flat_map(|ch| std::iter::once(ch).nfkd()) {
        let ch = match ch {
            'ϵ' => 'ε',
            'ϕ' => 'φ',
            'ϑ' => 'θ',
            'ϰ' => 'κ',
            'ϖ' => 'π',
            'ϱ' => 'ρ',
            '∆' => 'Δ',
            ch => ch,
        };
        if ch.is_ascii_alphanumeric() || (('\u{391}'..='\u{3c9}').contains(&ch)) {
            *letters.entry(ch).or_insert(0) += 1;
        }
    }
    letters
}

fn letters_of_tex(tex: &str) -> BTreeMap<char, usize> {
    let mut shown = String::new();
    let mut tokens = tokens(tex).peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Char(ch) => shown.push(ch),
            // An environment's name, and the columns of an array, are not
            // on the page.
            Token::Command(name @ ("begin" | "end")) => {
                let mut environment = String::new();
                for token in tokens.by_ref() {
                    match token {
                        Token::Char('{') => {}
                        Token::Char('}') | Token::Command(_) => break,
                        Token::Char(ch) => environment.push(ch),
                    }
                }
                if name == "begin"
                    && matches!(environment.as_str(), "array" | "alignedat")
                    && matches!(tokens.peek(), Some(Token::Char('{')))
                {
                    for token in tokens.by_ref() {
                        if matches!(token, Token::Char('}')) {
                            break;
                        }
                    }
                }
            }
            Token::Command(name) => shown.push_str(command_letters(name)),
        }
    }
    letters_of(shown.chars())
}

/// Whether `tex` is only a formula. It comes from a file nobody vouches for
/// (a tagged PDF carries its own), and goes into the user's document: it may
/// not define, read or write anything, nor break out of its dollars.
fn is_safe(tex: &str) -> bool {
    const FORBIDDEN: &[&str] = &[
        "catcode",
        "closeout",
        "csname",
        "def",
        "directlua",
        "documentclass",
        "edef",
        "errmessage",
        "expandafter",
        "futurelet",
        "gdef",
        "immediate",
        "include",
        "input",
        "let",
        "loop",
        "makeatletter",
        "message",
        "newcommand",
        "newenvironment",
        "openin",
        "openout",
        "providecommand",
        "read",
        "renewcommand",
        "special",
        "usepackage",
        "verb",
        "write",
        "xdef",
    ];
    const ENVIRONMENTS: &[&str] = &[
        "Bmatrix",
        "Vmatrix",
        "aligned",
        "alignedat",
        "array",
        "bmatrix",
        "cases",
        "gathered",
        "matrix",
        "pmatrix",
        "smallmatrix",
        "split",
        "substack",
        "vmatrix",
    ];
    if tex.trim().is_empty() || tex.contains("^^") || tex.contains("\n\n") {
        return false;
    }
    let environments_known = tex
        .split("\\begin{")
        .skip(1)
        .chain(tex.split("\\end{").skip(1))
        .all(|after| {
            let name = after.split('}').next().unwrap_or_default();
            ENVIRONMENTS.contains(&name)
        });
    let mut depth = 0_i32;
    for token in tokens(tex) {
        match token {
            Token::Command(name) if FORBIDDEN.contains(&name) => return false,
            Token::Command("" | "[" | "]" | "(" | ")") => return false,
            Token::Char('{') => depth += 1,
            Token::Char('}') => depth -= 1,
            Token::Char('$' | '%' | '#') => return false,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    depth == 0 && environments_known
}

#[cfg(test)]
mod tests;
