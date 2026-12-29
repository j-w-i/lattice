/**
 * The helper that finds a PDF's formulas (pdf-latex/), as one file Node runs
 * with no `node_modules` beside it, in `dist/pdf-latex/`. It runs after the
 * island pages' build, whose output folder it adds to.
 */
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";

const here = path.dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: here,
  publicDir: false,
  build: {
    ssr: path.join(here, "pdf-latex/helper.mjs"),
    outDir: path.join(here, "dist/pdf-latex"),
    emptyOutDir: true,
    target: "node24",
    minify: true,
    rolldownOptions: {
      // PDF.js asks for a canvas to draw with, which this never does.
      external: ["@napi-rs/canvas"],
      output: { entryFileNames: "helper.mjs", codeSplitting: false },
    },
  },
  ssr: { noExternal: true },
});
