//! What a formula's TeX puts on the page, and whether it is only a formula.

use std::collections::BTreeMap;

use unicode_normalization::UnicodeNormalization as _;

use super::super::text::TextChar;

/// `tex` without its equation number, and the number: `\tag` is an error in
/// `$$ … $$`.
pub(super) fn without_tag(tex: &str) -> (String, Option<String>) {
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
pub(super) enum Token<'a> {
    Command(&'a str),
    Char(char),
}

pub(super) fn tokens(tex: &str) -> impl Iterator<Item = Token<'_>> {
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

/// Whether `tex` puts on the page the letters and digits `shown` has, those
/// of each baseline in the order they stand. A letter PDFium can only read as
/// a control code is one of TeX's Greek ones (`cmmi` without a Unicode map),
/// and `tex` must have one for each.
pub(super) fn same_letters<'a>(tex: &str, shown: impl Iterator<Item = &'a TextChar>) -> bool {
    let shown: Vec<&TextChar> = shown.collect();
    let in_tex = letters_of_tex(tex);
    let mut written: BTreeMap<char, usize> = BTreeMap::new();
    for &letter in &in_tex {
        *written.entry(letter).or_insert(0) += 1;
    }
    for letter in letters_of(shown.iter().map(|ch| ch.ch)) {
        match written.get_mut(&letter) {
            Some(left) if *left > 0 => *left -= 1,
            _ => return false,
        }
    }
    written.retain(|_, left| *left > 0);
    let unreadable = shown.iter().filter(|ch| ch.ch.is_control()).count();
    written.keys().all(|letter| !letter.is_ascii())
        && written.values().sum::<usize>() == unreadable
        && in_order(&in_tex, shown)
}

/// TeX writes a line from left to right, so what stands on one baseline
/// comes in `tex` in that order: "x = 21" is not "x = 12".
fn in_order(in_tex: &[char], mut shown: Vec<&TextChar>) -> bool {
    shown.sort_by(|a, b| a.base.total_cmp(&b.base));
    shown.chunk_by(|a, b| b.base - a.base < 0.5).all(|line| {
        let mut line = line.to_vec();
        line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut rest = in_tex.iter();
        letters_of(line.iter().map(|ch| ch.ch)).all(|letter| rest.any(|&written| written == letter))
    })
}

/// The Latin and Greek letters and the digits among `chars`, however each
/// is drawn.
fn letters_of(chars: impl Iterator<Item = char>) -> impl Iterator<Item = char> {
    chars
        .flat_map(|ch| std::iter::once(ch).nfkd())
        .map(|ch| match ch {
            'ϵ' => 'ε',
            'ϕ' => 'φ',
            'ϑ' => 'θ',
            'ϰ' => 'κ',
            'ϖ' => 'π',
            'ϱ' => 'ρ',
            '∆' => 'Δ',
            ch => ch,
        })
        .filter(|&ch| ch.is_ascii_alphanumeric() || (('\u{391}'..='\u{3c9}').contains(&ch)))
}

/// The letters and digits `tex` puts on the page, in the order it writes them.
fn letters_of_tex(tex: &str) -> Vec<char> {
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
    letters_of(shown.chars()).collect()
}

/// Whether `tex` is only a formula. It comes from a file nobody vouches for
/// (a tagged PDF carries its own), and goes into the user's document: it may
/// not define, read or write anything, nor break out of its dollars.
pub(super) fn is_safe(tex: &str) -> bool {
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
