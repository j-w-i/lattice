//! `formulas.pdf` is `formulas.tex` compiled, and `formulas.json` is what the
//! helper finds on it (`gpui/islands/pdf-latex/session.test.ts` holds it to
//! that). `pages.json` holds the lines around formulas of arXiv papers, as
//! PDFium read them, with what textglide made of them.

use std::sync::Arc;

use super::super::copied::escaped;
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
    /// The formulas after the first, where the excerpt has more.
    #[serde(default)]
    more: Vec<Formula>,
}

/// The excerpt `name`: its page, what was found on it, and what it is.
fn page_of(name: &str) -> (Arc<PageText>, PageFormulas, String) {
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
    let what = excerpt.paper + ": " + &excerpt.formula.tex;
    let page = PageText {
        chars,
        links: Vec::new(),
    };
    let found = PageFormulas {
        formulas: std::iter::once(excerpt.formula)
            .chain(excerpt.more)
            .collect(),
        unsure: Vec::new(),
    };
    (Arc::new(page), found, what)
}

/// What the whole excerpt `name` copies as, and how it was taken.
fn excerpt(name: &str) -> (String, Replacements, String) {
    let (page, found, what) = page_of(name);
    let taken = replacements(&page, &(0..page.chars.len()), &found);
    (taken.written(0, &page.chars), taken, what)
}

/// What ⌘C writes for the whole of `page`.
fn copied(page: &Arc<PageText>, found: &PageFormulas) -> (String, Replacements) {
    let range = 0..page.chars.len();
    let taken = replacements(page, &range, found);
    let text = copy_text(&[(page.clone(), range.clone())], &[page.clone()], &[taken]).text;
    (text, replacements(page, &range, found))
}

// The ask: where textglide is known to read a page wrongly, the page's own
// characters are copied. Each of these was read off arXiv papers. An eighth,
// a blackboard E written as a bold one, is not held: PDFium reads both faces
// as "E", so nothing here tells them apart.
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
    .map(page_of)
    .filter(|(page, found, _)| {
        let range = 0..page.chars.len();
        let taken = replacements(page, &range, found);
        let own: String = page.chars.iter().map(|ch| ch.ch).collect();
        (taken.count, taken.missed.len()) != (0, 1) || taken.written(0, &page.chars) != own
    })
    .map(|(_, _, what)| what)
    .collect();
    assert!(written.is_empty(), "{written:#?}");
}

// The ask: only a formula selected and read whole is replaced, one that a
// line break cut too.
#[test]
fn a_formula_cut_by_a_line_break_is_written_only_whole() {
    let (page, found, what) = page_of("broken");
    let (written, taken) = copied(&page, &found);
    assert!(
        written.contains(r"$t \sim \mathcal{U}[0, 1]$"),
        "{what}: {written}"
    );
    assert_eq!((taken.count, taken.missed.len()), (1, 0), "{what}");
    for broken in 0..2 {
        let mut found = found.clone();
        found.formulas[broken].tex.push('9');
        let taken = replacements(&page, &(0..page.chars.len()), &found);
        assert_eq!(
            (taken.count, taken.missed.len()),
            (0, 1),
            "{what}: {broken}"
        );
    }
    // Where the first half ends.
    let cut = (0..page.chars.len())
        .find(|&at| page.chars[at].base > page.chars[0].base + 5.)
        .unwrap();
    for range in [0..cut, cut..page.chars.len()] {
        let taken = replacements(&page, &range, &found);
        assert_eq!(taken.count, 0, "{what}: {range:?}");
    }
}

// The ask: a display formula is written without its number, and only its own:
// a list's label in the next column, or another equation's number, stays.
#[test]
fn a_number_in_the_next_column_stays_in_the_copy() {
    let (page, found, what) = page_of("columns");
    let (written, taken) = copied(&page, &found);
    assert!(written.contains("$$a + b = c$$"), "{what}: {written}");
    assert!(written.contains("$$u + v = w$$"), "{what}: {written}");
    assert!(
        written.contains("(2) The second item."),
        "{what}: {written}"
    );
    assert!(written.contains("(7)"), "{what}: {written}");
    assert_eq!(taken.missed.len(), 0, "{what}");
}

// The ask: a copy loses no character. A math font without a Unicode map puts
// a letter on its slot's code, and γ's is a line end's: the "greek" excerpt
// with its ε, read as code 15, made the γ of code 13.
#[test]
fn a_formula_that_begins_on_a_line_ends_code_is_copied() {
    let (mut page, mut found, what) = page_of("greek");
    let lead = page
        .chars
        .iter()
        .position(|ch| ch.ch == '\u{f}' && !ch.generated)
        .expect("the excerpt's ε");
    Arc::make_mut(&mut page).chars[lead].ch = '\r';
    found.formulas[0].tex = found.formulas[0].tex.replace("epsilon", "gamma");
    let (written, _) = copied(&page, &found);
    assert!(
        written.contains(r"$\boldsymbol{\gamma} \sim \mathcal{N}(\mathbf{0}, \mathbf{I})$"),
        "{what}: {written:?}"
    );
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
    assert_eq!(
        escaped(&copied.text, &copied.escapes),
        Some(expected("\\%", "\\&", "\\_", "\\#"))
    );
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

/// The fixture's formulas as a copy writes them.
const WRITTEN: [&str; 5] = [
    r"$\beta_t = \frac{1}{2}$",
    r"$\alpha_t = 1 - \beta_t$",
    "$x_t$",
    r"$$q(x_t\; \mid\, x_0) = \mathcal{N}(x_t; \sqrt{\bar{\alpha}_t}\, x_0, (1 - \bar{\alpha}_t)I),$$",
    r"$t \in \{1, \dots, T\}$",
];

// The asks, over every selection of a page: a formula is written as LaTeX
// when, and only when, all of it is selected (its number may be left out), and
// every character that is no written formula's is copied as it stands.
#[test]
fn a_selection_takes_only_the_formulas_it_holds_whole() {
    let (page, found) = fixture();
    let own = glyph_characters(&page, &found);
    assert_eq!(own.len(), WRITTEN.len());
    assert!(own.iter().all(|chars| !chars.is_empty()));
    // The display's number, which textglide does not list.
    let number = (0..page.chars.len() - 2)
        .find(|&at| {
            (at..at + 3)
                .map(|index| page.chars[index].ch)
                .eq("(1)".chars())
        })
        .unwrap();
    let display = 3;
    let length = page.chars.len();
    for range in (0..=length).flat_map(|from| (from..=length).map(move |to| from..to)) {
        let taken = replacements(&page, &range, &found);
        let whole: Vec<usize> = (0..own.len())
            .filter(|&at| own[at].iter().all(|index| range.contains(index)))
            .collect();
        assert_eq!(taken.count, whole.len(), "{range:?}");

        let written = taken.written(range.start, &page.chars[range.clone()]);
        let mut rest = written.as_str();
        let mut kept = String::new();
        for &at in &whole {
            let marked = match WRITTEN[at].strip_prefix("$$") {
                Some(tex) => marked(tex.strip_suffix("$$").unwrap(), true),
                None => marked(WRITTEN[at].trim_matches('$'), false),
            };
            let (before, after) = rest
                .split_once(&marked)
                .unwrap_or_else(|| panic!("{range:?} lacks {}", WRITTEN[at]));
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
        assert_eq!(visible(&kept), visible(&prose), "{range:?}");
    }
}

// The ask: the LaTeX's letters and digits are the page's. A formula whose
// text has any one of them changed, added or dropped is not written.
#[test]
fn latex_whose_letters_are_not_the_pages_is_not_written() {
    let (page, found) = fixture();
    let all = 0..page.chars.len();
    let formulas = found.formulas.len();
    for at in 0..formulas {
        let (tex, _) = without_tag(&found.formulas[at].tex);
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
        for place in places {
            let old = &tex[place..=place];
            let changed = ["k", "z", "7", "9"]
                .into_iter()
                .filter(|&new| new != old)
                .flat_map(|new| {
                    let mut replaced = tex.clone();
                    replaced.replace_range(place..=place, new);
                    let mut added = tex.clone();
                    added.insert_str(place, new);
                    [replaced, added]
                })
                .chain([format!("{}{}", &tex[..place], &tex[place + 1..])]);
            for changed in changed {
                let mut found = found.clone();
                found.formulas[at].tex = changed.clone();
                let taken = replacements(&page, &all, &found);
                assert_eq!(
                    (taken.count, taken.missed.len()),
                    (formulas - 1, 1),
                    "{changed}"
                );
            }
        }
    }
}

// The ask: nor are they in another order, "21" for "12".
#[test]
fn latex_with_the_pages_letters_in_another_order_is_not_written() {
    for (name, tex) in [
        ("composed", r"i \ne j"),
        (
            "greek",
            r"\boldsymbol{\epsilon} \sim \mathcal{N}(\mathbf{I}, \mathbf{0})",
        ),
    ] {
        let (page, mut found, what) = page_of(name);
        found.formulas[0].tex = tex.into();
        let taken = replacements(&page, &(0..page.chars.len()), &found);
        assert_eq!((taken.count, taken.missed.len()), (0, 1), "{what}: {tex}");
    }
}

// The ask: a paste adds backslashes to the text on the clipboard and nothing
// else, whatever some other program wrote beside it.
#[test]
fn a_paste_only_escapes_the_text_on_the_clipboard() {
    assert_eq!(escaped("a%b_", &[1, 3]), Some(r"a\%b\_".into()));
    for (text, escapes) in [
        ("abc", vec![1]),
        ("a%b", vec![3]),
        ("a%b", vec![9]),
        ("a%b_", vec![3, 1]),
        ("a%", vec![1, 1]),
        ("é%", vec![1]),
    ] {
        assert_eq!(escaped(text, &escapes), None, "{text} {escapes:?}");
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
