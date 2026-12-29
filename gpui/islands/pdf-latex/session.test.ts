import { readFile } from "node:fs/promises";
import { describe, expect, it } from "vitest";
// @ts-expect-error The helper is plain JavaScript, bundled by its own build.
import { createSession } from "./session.mjs";

// A page compiled from `formulas.tex`, and the answer the Rust side's tests
// match against its characters.
const fixture = new URL("../../crates/lattice-gpui/src/pdf/latex/", import.meta.url);

describe("the formula helper", () => {
  // The ask: textglide finds a page's formulas and writes their LaTeX.
  it("reads the formulas of a compiled page", async () => {
    const session = createSession();
    const data = new Uint8Array(await readFile(new URL("formulas.pdf", fixture)));
    expect(await session.open(data)).toEqual({ pages: 1 });
    const found = await session.page(1);
    expect(found.formulas.map((formula: { tex: string }) => formula.tex)).toEqual([
      "\\beta_t = \\frac{1}{2}",
      "\\alpha_t = 1 - \\beta_t",
      "x_t",
      "q(x_t\\; \\mid\\, x_0) = \\mathcal{N}(x_t; \\sqrt{\\bar{\\alpha}_t}\\, x_0, (1 - \\bar{\\alpha}_t)I),",
      "t \\in \\{1, \\dots, T\\}",
    ]);
    expect(found).toEqual(JSON.parse(await readFile(new URL("formulas.json", fixture), "utf8")));
  });
});
