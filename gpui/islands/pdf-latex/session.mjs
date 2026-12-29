/**
 * Where a PDF's formulas are and what LaTeX writes them, for the GPUI app's
 * copy (crates/lattice-gpui/src/pdf/latex). textglide only finds formulas
 * here; which characters a copy takes is Lattice's own business.
 *
 * textglide and PDF.js read a file nobody vouches for, so this runs in a
 * process of its own that may read nothing but its own folder.
 */
import * as pdfjsWorker from "pdfjs-dist/legacy/build/pdf.worker.mjs";
import { getDocument } from "pdfjs-dist/legacy/build/pdf.mjs";
import { buildPageLayoutFromTextContent } from "textglide";
import { latexCopy } from "textglide/latex";

// PDF.js would otherwise import its worker from a path, which the bundle has no file for.
globalThis.pdfjsWorker = pdfjsWorker;

/** A glyph of a math font that is no letter or digit: PDFium may read it as one. */
function isSign(glyph) {
  return glyph.font.math && !/^[\p{L}\p{N}]+$/u.test(glyph.char);
}

function glyphsOf(glyphs) {
  return Array.from(glyphs, (glyph) => [glyph.x0, glyph.y, isSign(glyph) ? 1 : 0]);
}

async function formulasOn(pdf, number) {
  const page = await pdf.getPage(number);
  // textglide lines its glyphs up with these strings as they are drawn, not as normalized.
  const text = await page.getTextContent({ disableNormalization: true });
  const layout = buildPageLayoutFromTextContent(number, text, page.getViewport({ scale: 1 }));
  let found = { formulas: [], unsure: [] };
  const writer = latexCopy({
    getPage: () => Promise.resolve(page),
    onPage: (result) => {
      found = result;
    },
  });
  try {
    await writer.prepare([layout]);
  } finally {
    page.cleanup();
  }
  return {
    formulas: found.formulas.map(({ tex, display, opens, continues, glyphs }) => ({
      tex,
      display,
      opens,
      continues,
      glyphs: glyphsOf(glyphs),
    })),
    unsure: found.unsure.map(({ glyphs }) => ({ glyphs: glyphsOf(glyphs) })),
  };
}

export function createSession() {
  let pdf = null;
  return {
    async open(data) {
      await pdf?.loadingTask.destroy();
      pdf = null;
      pdf = await getDocument({
        data,
        // textglide reads each font's real name, which tells a formula's letters from prose.
        fontExtraProperties: true,
        disableFontFace: true,
        useSystemFonts: false,
        useWasm: false,
        isOffscreenCanvasSupported: false,
        isImageDecoderSupported: false,
        // Pictures are never read; the one-pixel masks dvips draws rules with still are.
        maxImageSize: 4096,
        verbosity: 0,
      }).promise;
      return { pages: pdf.numPages };
    },
    async page(number) {
      if (!pdf) throw new Error("no document is open");
      return formulasOn(pdf, number);
    },
  };
}
