//! ⌘C and ⇧⌘C on a selection of the pages. Formulas are looked for as soon
//! as a selection ends, so that a copy has them; a copy that comes first
//! puts the text on the clipboard at once and the LaTeX when it is known.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use futures::{FutureExt as _, future::join_all};
use lattice_ui::components::ToastLevel;
use serde::{Deserialize, Serialize};

use super::pointer::SelectedParts;
use super::*;
use crate::notices::{self, Notice, NoticeAction};
use crate::pdf::copied::Copied;
use crate::pdf::latex::{self, PAGE_TIMEOUT, PageFormulas, Reading, Replacements};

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
/// Long enough to read the count and press the button.
const NOTICE_FOR: Duration = Duration::from_secs(8);
const NOTICE: &str = "pdf-copy-latex";

/// How many copies of a PDF's text were asked for, in any view: only the
/// last may still write.
static COPIES: AtomicU64 = AtomicU64::new(0);

/// What the clipboard carries beside a copy from a PDF, for a paste into
/// LaTeX source (`editor_panel.rs`).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PdfCopy {
    /// Where in the copied text a paste into LaTeX puts a backslash.
    pub pdf_escapes: Vec<usize>,
}

/// One request to copy, and the clipboard as it left it.
struct Request {
    number: u64,
    change: Option<i64>,
    held: Option<ClipboardItem>,
}

impl Request {
    fn new(cx: &App) -> Self {
        Self {
            number: COPIES.fetch_add(1, Ordering::Relaxed) + 1,
            change: crate::native::clipboard_change_count(),
            held: cx.read_from_clipboard(),
        }
    }

    /// Writes `copied`, unless a later copy was asked for or something else,
    /// the same words even, has reached the clipboard since.
    fn write(&mut self, copied: &Copied, cx: &mut App) -> bool {
        if COPIES.load(Ordering::Relaxed) != self.number
            || crate::native::clipboard_change_count() != self.change
            || cx.read_from_clipboard() != self.held
        {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
            copied.text.clone(),
            PdfCopy {
                pdf_escapes: copied.escapes.clone(),
            },
        ));
        self.change = crate::native::clipboard_change_count();
        self.held = cx.read_from_clipboard();
        true
    }
}

/// The formulas of the document shown.
#[derive(Default)]
pub(super) struct Formulas {
    document: Option<Arc<latex::Document>>,
    pages: HashMap<usize, Reading>,
    /// The unrecognized formulas of a copy while its notice shows.
    missed: Option<Missed>,
}

struct Missed {
    /// The request whose notice these belong to.
    number: u64,
    document: Arc<latex::Document>,
    /// By page.
    boxes: Vec<(usize, [f32; 4])>,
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
        let pages = from..(to + 1).min(from + MOST_PAGES);
        // Readings still queued for pages no longer selected are not wanted.
        self.formulas.pages.retain(|page, reading| {
            pages.contains(page) || reading.clone().now_or_never().is_some()
        });
        pages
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
        let mut request = Request::new(cx);
        // The notice and its dashed lines are an earlier copy's.
        notices::dismiss(NOTICE, cx);
        let shown = self.latex_document();
        cx.spawn(async move |this, cx| {
            let (parts, document) = (Arc::new(parts.await), Arc::new(document.await));
            let found = || -> Vec<_> {
                readings
                    .iter()
                    .map(|(page, reading)| (*page, reading.clone().now_or_never()))
                    .collect()
            };
            let ready = found();
            let pending = ready.iter().filter(|(_, found)| found.is_none()).count();
            let executor = cx.background_executor().clone();
            let compose = |found: Vec<(usize, Option<Option<Arc<PageFormulas>>>)>| {
                let (parts, document) = (parts.clone(), document.clone());
                let found: Vec<_> = found
                    .into_iter()
                    .map(|(page, found)| (page, found.flatten()))
                    .collect();
                executor.spawn(async move { compose(&parts, &document, &found) })
            };
            let first = compose(if pending > 0 { Vec::new() } else { ready }).await;
            if first.copied.text.is_empty() || !cx.update(|cx| request.write(&first.copied, cx)) {
                return;
            }
            let last = if pending > 0 {
                // A page takes a second at most, its turn in the queue
                // included; one that is later keeps its characters.
                let all = join_all(readings.iter().map(|(_, reading)| reading.clone()));
                let timer = cx
                    .background_executor()
                    .timer(PAGE_TIMEOUT * u32::try_from(pending).unwrap_or(u32::MAX));
                futures::future::select(all, timer).await;
                let found = found();
                this.update(cx, |this, _| {
                    for (page, _) in found.iter().filter(|(_, found)| found.is_none()) {
                        this.formulas.pages.remove(page);
                    }
                })
                .ok();
                let last = compose(found).await;
                if !cx.update(|cx| request.write(&last.copied, cx)) {
                    return;
                }
                last
            } else {
                first
            };
            if plain {
                return;
            }
            this.update(cx, |this, cx| {
                this.formulas.missed =
                    shown
                        .filter(|_| !last.missed.is_empty())
                        .map(|document| Missed {
                            number: request.number,
                            document,
                            boxes: last.missed,
                        });
                cx.notify();
                this.say_copied(&parts, request.number, last.formulas, last.missed_count, cx);
            })
            .ok();
        })
        .detach();
    }

    fn say_copied(
        &mut self,
        parts: &Arc<SelectedParts>,
        number: u64,
        formulas: usize,
        missed: usize,
        cx: &mut Context<Self>,
    ) {
        let title = match (formulas, missed) {
            (0, 0) => return,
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
            .on_leave({
                let view = view.clone();
                move |cx| {
                    view.update(cx, |this, cx| this.clear_missed(number, cx))
                        .ok();
                }
            });
        if formulas > 0 {
            let parts = parts.clone();
            let document = self.word_pages_task(cx).shared();
            notice = notice.action(NoticeAction::new(t!("Copy text only"), move |_, cx| {
                let mut request = Request::new(cx);
                let (parts, document) = (parts.clone(), document.clone());
                cx.spawn(async move |cx| {
                    let document = document.await;
                    let plain = cx
                        .background_spawn(async move { compose(&parts, &document, &[]) })
                        .await;
                    cx.update(|cx| request.write(&plain.copied, cx));
                })
                .detach();
            }));
        }
        notices::show(notice, cx);
    }

    fn clear_missed(&mut self, number: u64, cx: &mut Context<Self>) {
        if self
            .formulas
            .missed
            .take_if(|missed| missed.number == number)
            .is_some()
        {
            cx.notify();
        }
    }

    /// The boxes of page `ix`'s unrecognized formulas, in points.
    pub(in crate::pdf) fn missed_formulas(&self, ix: usize) -> Vec<[f32; 4]> {
        match &self.formulas.missed {
            Some(Missed {
                document, boxes, ..
            }) if self.latex_document().as_ref() == Some(document) => boxes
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
