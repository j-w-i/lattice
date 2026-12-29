//! `formulas.pdf` is `formulas.tex` compiled, and `formulas.json` is what the
//! helper finds on it (`gpui/islands/pdf-latex/session.test.ts` holds it to
//! that). `pages.json` holds the lines around formulas of arXiv papers, as
//! PDFium read them, with what textglide made of them.

use std::sync::Arc;

use super::super::copy_text::copy_text;
use super::super::text::{PageText, TextChar};
use super::*;
use crate::pdf::engine::tests::engine;

fn fixture() -> (Arc<PageText>, PageFormulas) {
    let bytes = include_bytes!("formulas.pdf").to_vec();
    let document = engine().new_document();
    let info = futures::executor::block_on(engine().open(document, bytes))
        .unwrap()
        .unwrap();
    let page = futures::executor::block_on(engine().text(document, info.generation, 0))
        .unwrap()
        .unwrap();
    let found = serde_json::from_str(include_str!("formulas.json")).unwrap();
    (page, found)
}

/// `(character, x0, y0, x1, y1, size, baseline, origin x, origin y, generated)`
type Row = (u32, f32, f32, f32, f32, f32, f32, f32, f32, u8);

#[derive(Deserialize)]
struct Excerpt {
    name: String,
    paper: String,
    chars: Vec<Row>,
    formula: Formula,
}

/// What the whole excerpt `name` copies as, and how it was taken.
fn excerpt(name: &str) -> (String, Replacements, String) {
    let excerpts: Vec<Excerpt> = serde_json::from_str(include_str!("pages.json")).unwrap();
    let excerpt = excerpts.into_iter().find(|one| one.name == name).unwrap();
    let chars = excerpt
        .chars
        .into_iter()
        .map(
            |(ch, x0, y0, x1, y1, size, base, x, y, generated)| TextChar {
                ch: char::from_u32(ch).unwrap(),
                x0,
                y0,
                x1,
                y1,
                size,
                base,
                origin: (x, y),
                generated: generated != 0,
            },
        )
        .collect();
    let page = PageText {
        chars,
        links: Vec::new(),
    };
    let found = PageFormulas {
        formulas: vec![excerpt.formula],
        unsure: Vec::new(),
    };
    let taken = replacements(&page, &(0..page.chars.len()), &found);
    (
        taken.written(0, &page.chars),
        taken,
        excerpt.paper + ": " + &found.formulas[0].tex,
    )
}

// The ask: where textglide is known to read a page wrongly, the page's own
// characters are copied. Each of these was read off arXiv papers.
#[test]
fn the_known_misreadings_keep_the_pages_characters() {
    let written: Vec<String> = [
        // "5.6 −.06", two numbers, as a subtraction.
        "sign",
        // A table's row of column heads, as one display formula.
        "row",
        // A footnote's number, as an exponent of the name before it.
        "footnote",
        // The rule between two rows of a table, as a fraction's bar.
        "rule",
        // An algorithm's comment mark, pointing the other way.
        "triangle",
        // Cells of a table, as a fraction of two rows.
        "table",
        // A formula whose large parentheses textglide left out.
        "delimiters",
    ]
    .into_iter()
    .map(excerpt)
    .filter(|(_, taken, _)| (taken.count, taken.missed.len()) != (0, 1))
    .map(|(_, _, what)| what)
    .collect();
    assert!(written.is_empty(), "{written:#?}");
}

// The ask: an older paper's math fonts give PDFium control codes for Greek
// letters, and a sign built of two glyphs stands on one point. Both are
// formulas all the same.
#[test]
fn a_formula_pdfium_reads_poorly_is_still_written() {
    for (name, tex) in [
        (
            "greek",
            r"$\boldsymbol{\epsilon} \sim \mathcal{N}(\mathbf{0}, \mathbf{I})$",
        ),
        ("composed", r"$j \ne i$"),
    ] {
        let (written, taken, what) = excerpt(name);
        assert_eq!((taken.count, taken.missed.len()), (1, 0), "{what}");
        assert!(written.contains(tex), "{what}: {written}");
    }
}

// The ask: formulas become LaTeX and the prose stays as it is, an inline one in
// `$…$`, a display one as a paragraph of its own in `$$…$$` without its
// number; pasted into LaTeX source, the prose's `%`, `&`, `_` and `#` are
// escaped.
#[test]
fn a_page_copies_with_its_formulas_as_latex() {
    let (page, found) = fixture();
    let range = 0..page.chars.len();
    let taken = replacements(&page, &range, &found);
    let copied = copy_text(&[(page.clone(), range)], &[page], &[taken]);
    let display = r"$$q(x_t\; \mid\, x_0) = \mathcal{N}(x_t; \sqrt{\bar{\alpha}_t}\, x_0, (1 - \bar{\alpha}_t)I),$$";
    let expected = |percent: &str, and: &str, under: &str, hash: &str| {
        format!(
            "A step keeps 50{percent} of the noise when $\\beta_t = \\frac{{1}}{{2}}$ holds1 in the R{and}D runs. \
             We write $\\alpha_t = 1 - \\beta_t$ and draw $x_t$ from\n\n\
             {display}\n\n\
             for every step $t \\in \\{{1, \\dots, T\\}}$, as in item{under}3, {hash}4.\n\n\
             1The note is here."
        )
    };
    assert_eq!(copied.text, expected("%", "&", "_", "#"));
    assert_eq!(copied.escaped, expected("\\%", "\\&", "\\_", "\\#"));
}

/// A seeded generator, so that a failing case comes again.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

/// The characters each formula's glyphs are drawn from.
fn glyph_characters(page: &PageText, found: &PageFormulas) -> Vec<Vec<usize>> {
    found
        .formulas
        .iter()
        .map(|formula| {
            (0..page.chars.len())
                .filter(|&index| {
                    let ch = &page.chars[index];
                    !ch.generated
                        && ch.ch != ' '
                        && formula.glyphs.iter().any(|glyph| {
                            (ch.origin.0 - glyph.0).abs() < 0.5
                                && (ch.origin.1 - glyph.1).abs() < 0.5
                        })
                })
                .collect()
        })
        .collect()
}

const CASES: usize = 4000;

// The asks, over any selection of a page: a formula is written as LaTeX when,
// and only when, all of it is selected (its number may be left out), and every
// character that is no written formula's is copied as it stands.
#[test]
fn a_selection_takes_only_the_formulas_it_holds_whole() {
    let (page, found) = fixture();
    let own = glyph_characters(&page, &found);
    assert!(own.iter().all(|chars| !chars.is_empty()));
    // The display's number, which textglide does not list.
    let number = (0..page.chars.len() - 2)
        .find(|&at| {
            (at..at + 3)
                .map(|index| page.chars[index].ch)
                .eq("(1)".chars())
        })
        .unwrap();
    let display = found.formulas.iter().position(|one| one.display).unwrap();
    let mut random = Random(0x1a77_1ce0);
    let length = page.chars.len();
    for case in 0..CASES {
        // Half the ends fall at or beside a formula's, where the rule turns.
        let mut end = || match random.below(2) {
            0 => random.below(length + 1),
            _ => {
                let chars = &own[random.below(own.len())];
                let edge = [chars[0], chars[chars.len() - 1] + 1][random.below(2)];
                (edge + random.below(3)).saturating_sub(1).min(length)
            }
        };
        let (a, b) = (end(), end());
        let range = a.min(b)..a.max(b);
        let taken = replacements(&page, &range, &found);
        let whole: Vec<usize> = (0..own.len())
            .filter(|&at| own[at].iter().all(|index| range.contains(index)))
            .collect();
        assert_eq!(taken.count, whole.len(), "case {case}: {range:?}");

        let written = taken.written(range.start, &page.chars[range.clone()]);
        let mut rest = written.as_str();
        let mut kept = String::new();
        for &at in &whole {
            let (tex, _) = without_tag(&found.formulas[at].tex);
            let marked = marked(&tex, found.formulas[at].display);
            let (before, after) = rest
                .split_once(&marked)
                .unwrap_or_else(|| panic!("case {case}: {range:?} lacks {tex}"));
            kept.push_str(before);
            rest = after;
        }
        kept.push_str(rest);
        let prose: String = range
            .clone()
            .filter(|index| !whole.iter().any(|&at| own[at].contains(index)))
            .filter(|index| !(whole.contains(&display) && (number..number + 3).contains(index)))
            .map(|index| page.chars[index].ch)
            .collect();
        // The blanks inside a formula leave with it.
        let visible = |text: &str| text.split_whitespace().collect::<String>();
        assert_eq!(visible(&kept), visible(&prose), "case {case}: {range:?}");
    }
}

// The ask: the LaTeX's letters and digits are the page's. A formula whose
// text has any one of them changed, added or dropped is not written.
#[test]
fn latex_whose_letters_are_not_the_pages_is_not_written() {
    let (page, found) = fixture();
    let all = 0..page.chars.len();
    let mut random = Random(0x0d15_ea5e);
    for case in 0..CASES {
        let mut found = found.clone();
        let formulas = found.formulas.len();
        let formula = &mut found.formulas[random.below(formulas)];
        let (tex, _) = without_tag(&formula.tex);
        // Letters and digits that stand for themselves, not a command's name.
        let mut command = false;
        let places: Vec<usize> = tex
            .char_indices()
            .filter(|&(_, ch)| {
                command = ch == '\\' || (command && ch.is_ascii_alphabetic());
                !command && ch.is_ascii_alphanumeric()
            })
            .map(|(at, _)| at)
            .collect();
        let place = places[random.below(places.len())];
        let old = tex.as_bytes()[place] as char;
        let new = ['k', 'z', '7', '9']
            .into_iter()
            .filter(|&ch| ch != old)
            .nth(random.below(3))
            .unwrap();
        let mut changed = tex.clone();
        match random.below(3) {
            0 => changed.replace_range(place..place + 1, &new.to_string()),
            1 => changed.insert(place, new),
            _ => {
                changed.remove(place);
            }
        }
        formula.tex = changed.clone();
        let taken = replacements(&page, &all, &found);
        assert_eq!(
            (taken.count, taken.missed.len()),
            (formulas - 1, 1),
            "case {case}: {changed}"
        );
    }
}

// The ask: text from a file nobody vouches for reaches the user's document only
// as a formula.
#[test]
fn latex_that_is_more_than_a_formula_is_not_safe() {
    for tex in [
        r"\input{secrets}",
        r"\write18{rm}",
        r"\def\x{y}",
        r"x$ \jobname $",
        r"x % y",
        r"x^^5c",
        r"a} b {c",
        r"\begin{filecontents}{a}x\end{filecontents}",
        "a\n\nb",
    ] {
        assert!(!is_safe(tex), "{tex}");
    }
    assert!(is_safe(
        r"\begin{aligned} \{x\} &= \left(\frac{1}{2}\right) \\ y &= \text{if} \end{aligned}"
    ));
}
