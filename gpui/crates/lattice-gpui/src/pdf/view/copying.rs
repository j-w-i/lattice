//! ⌘C and ⇧⌘C on a selection of the pages. Formulas are looked for as soon
//! as a selection ends, so that a copy has them; a copy that comes first
//! puts the text on the clipboard at once and the LaTeX when it is known.

use std::{collections::HashMap, time::Duration};

use futures::{FutureExt as _, future::join_all};
use lattice_ui::components::ToastLevel;
use serde::{Deserialize, Serialize};

use super::pointer::SelectedParts;
use super::*;
use crate::notices::{self, Notice, NoticeAction};
use crate::pdf::copy_text::Copied;
use crate::pdf::latex::{self, PageFormulas, Reading, Replacements};

gpui::actions!(
    lattice_pdf,
    [
        /// Copy the selected text with its formulas as the page's own
        /// characters.
        CopyWithoutLatex
    ]
);

/// Pages of one selection whose formulas are looked for.
const MOST_PAGES: usize = 30;
/// How long a copy waits to trade its text for LaTeX.
const WAIT: Duration = Duration::from_secs(3);
/// Long enough to read the count and press the button.
const NOTICE_FOR: Duration = Duration::from_secs(8);
const NOTICE: &str = "pdf-copy-latex";

/// What the clipboard carries beside a copy from a PDF, for a paste into
/// LaTeX source (`editor_panel.rs`).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PdfCopy {
    pub pdf_escaped: String,
}

/// The formulas of the document shown.
#[derive(Default)]
pub(super) struct Formulas {
    document: Option<Arc<latex::Document>>,
    pages: HashMap<usize, Reading>,
    /// How many copies were asked for: a later one ends an earlier's wait.
    copies: u64,
    /// The unrecognized formulas of the last copy while its notice shows, by
    /// page, with the document they are of.
    missed: Option<(Arc<latex::Document>, Vec<(usize, [f32; 4])>)>,
}

impl PdfView {
    fn latex_document(&self) -> Option<Arc<latex::Document>> {
        let document = latex::Document {
            path: self.source.clone()?,
            digest: self.shown_digest.clone()?,
        };
        Some(Arc::new(document))
    }

    /// Asks for the formulas of the selection's pages not yet read.
    pub(super) fn recognize_selection(&mut self) -> Vec<(usize, Reading)> {
        let Some(selection) = self.selection.filter(|selection| !selection.is_empty()) else {
            return Vec::new();
        };
        let Some(document) = self.latex_document() else {
            return Vec::new();
        };
        if self.formulas.document.as_ref() != Some(&document) {
            self.formulas.document = Some(document.clone());
            self.formulas.pages.clear();
        }
        let ((from, _), (to, _)) = selection.ordered();
        (from..(to + 1).min(from + MOST_PAGES))
            .map(|page| {
                // One that failed, a slow page on a busy machine say, is
                // tried again.
                let failed =
                    self.formulas.pages.get(&page).is_some_and(|reading| {
                        matches!(reading.clone().now_or_never(), Some(None))
                    });
                if failed {
                    self.formulas.pages.remove(&page);
                }
                let reading = self
                    .formulas
                    .pages
                    .entry(page)
                    .or_insert_with(|| latex::recognize(document.clone(), page));
                (page, reading.clone())
            })
            .collect()
    }

    /// Puts the selection's paragraphs (`copy_text`) on the clipboard, once
    /// the pages it takes its words from have been read: its formulas as
    /// LaTeX, or with `plain` as the page's own characters.
    pub fn copy_selection(&mut self, plain: bool, cx: &mut Context<Self>) {
        let Some(parts) = self.selected_parts_task(cx) else {
            return;
        };
        let document = self.word_pages_task(cx);
        let readings = if plain {
            Vec::new()
        } else {
            self.recognize_selection()
        };
        self.formulas.copies += 1;
        let asked = self.formulas.copies;
        let shown = self.latex_document();
        cx.spawn(async move |this, cx| {
            let (parts, document) = (Arc::new(parts.await), Arc::new(document.await));
            let ready: Vec<_> = readings
                .iter()
                .map(|(page, reading)| (*page, reading.clone().now_or_never().flatten()))
                .collect();
            let waiting = readings
                .iter()
                .any(|(_, reading)| reading.clone().now_or_never().is_none());
            let executor = cx.background_executor().clone();
            let compose = |found: Vec<(usize, Option<Arc<PageFormulas>>)>| {
                let (parts, document) = (parts.clone(), document.clone());
                executor.spawn(async move { compose(&parts, &document, &found) })
            };
            let first = compose(if waiting { Vec::new() } else { ready }).await;
            let current = |this: &gpui::WeakEntity<PdfView>, cx: &mut gpui::AsyncApp| {
                this.read_with(cx, |this, _| this.formulas.copies == asked)
                    .unwrap_or(false)
            };
            if first.copied.text.is_empty() || !current(&this, cx) {
                return;
            }
            cx.update(|cx| write(&first.copied, cx));
            let last = if waiting {
                let all = join_all(readings.iter().map(|(_, reading)| reading.clone()));
                let timer = cx.background_executor().timer(WAIT);
                futures::future::select(all, timer).await;
                let found = readings
                    .iter()
                    .map(|(page, reading)| (*page, reading.clone().now_or_never().flatten()))
                    .collect();
                let last = compose(found).await;
                // The user has copied something else since.
                let untouched = cx.update(|cx| {
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .is_some_and(|text| text == first.copied.text)
                });
                if !untouched || !current(&this, cx) {
                    return;
                }
                cx.update(|cx| write(&last.copied, cx));
                last
            } else {
                first
            };
            if plain {
                return;
            }
            this.update(cx, |this, cx| {
                let missed = shown.map(|shown| (shown, last.missed.clone()));
                this.formulas.missed = missed.filter(|(_, boxes)| !boxes.is_empty());
                cx.notify();
                this.say_copied(&parts, last.formulas, last.missed_count, cx);
            })
            .ok();
        })
        .detach();
    }

    fn say_copied(
        &mut self,
        parts: &Arc<SelectedParts>,
        formulas: usize,
        missed: usize,
        cx: &mut Context<Self>,
    ) {
        let title = match (formulas, missed) {
            (0, 0) => {
                notices::dismiss(NOTICE, cx);
                return;
            }
            (_, 0) => t!("Copied. Formulas as LaTeX: {0}", formulas),
            (0, _) => t!("Copied as text. Formulas not recognized: {0}", missed),
            _ => t!(
                "Copied. Formulas as LaTeX: {0}, not recognized: {1}",
                formulas,
                missed
            ),
        };
        let view = cx.entity().downgrade();
        let mut notice = Notice::new(ToastLevel::Info, title)
            .source(t!("Clipboard"))
            .key(NOTICE)
            .timeout(NOTICE_FOR)
            .on_dismiss({
                let view = view.clone();
                move |cx| {
                    view.update(cx, |this, cx| this.clear_missed(cx)).ok();
                }
            });
        if formulas > 0 {
            let parts = parts.clone();
            let document = self.word_pages_task(cx).shared();
            notice = notice.action(NoticeAction::new(t!("Copy text only"), move |_, cx| {
                view.update(cx, |this, cx| {
                    this.formulas.copies += 1;
                    this.clear_missed(cx);
                })
                .ok();
                let (parts, document) = (parts.clone(), document.clone());
                cx.spawn(async move |cx| {
                    let document = document.await;
                    let plain = cx
                        .background_spawn(async move { compose(&parts, &document, &[]) })
                        .await;
                    cx.update(|cx| write(&plain.copied, cx));
                })
                .detach();
            }));
        }
        notices::show(notice, cx);
    }

    fn clear_missed(&mut self, cx: &mut Context<Self>) {
        if self.formulas.missed.take().is_some() {
            cx.notify();
        }
    }

    /// The boxes of page `ix`'s unrecognized formulas, in points.
    pub(in crate::pdf) fn missed_formulas(&self, ix: usize) -> Vec<[f32; 4]> {
        match &self.formulas.missed {
            Some((document, boxes)) if self.latex_document().as_ref() == Some(document) => boxes
                .iter()
                .filter(|(page, _)| *page == ix)
                .map(|&(_, rect)| rect)
                .collect(),
            _ => Vec::new(),
        }
    }
}

struct Composed {
    copied: Copied,
    formulas: usize,
    missed_count: usize,
    /// One box for each line of each formula not recognized.
    missed: Vec<(usize, [f32; 4])>,
}

fn compose(
    parts: &SelectedParts,
    document: &[Arc<PageText>],
    found: &[(usize, Option<Arc<PageFormulas>>)],
) -> Composed {
    let replacements: Vec<Replacements> = parts
        .iter()
        .map(|(at, text, range)| {
            found
                .iter()
                .find(|(page, _)| page == at)
                .and_then(|(_, found)| found.as_deref())
                .map(|found| latex::replacements(text, range, found))
                .unwrap_or_default()
        })
        .collect();
    let ranges: Vec<_> = parts
        .iter()
        .map(|(_, text, range)| (text.clone(), range.clone()))
        .collect();
    let missed = parts
        .iter()
        .zip(&replacements)
        .flat_map(|((at, text, _), replacements)| {
            replacements.missed.iter().flat_map(|range| {
                let boxes = text.highlight(range.clone());
                boxes.into_iter().map(|rect| (*at, rect))
            })
        })
        .collect();
    Composed {
        copied: copy_text(&ranges, document, &replacements),
        formulas: replacements.iter().map(|found| found.count).sum(),
        missed_count: replacements.iter().map(|found| found.missed.len()).sum(),
        missed,
    }
}

fn write(copied: &Copied, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
        copied.text.clone(),
        PdfCopy {
            pdf_escaped: copied.escaped.clone(),
        },
    ));
}
