/**
 * The helper process's loop. A request is one line of JSON on stdin, followed
 * for `open` by the PDF's bytes; each is answered by one line on stdout, in
 * order. The process leaves when stdin closes or nothing has asked for a while.
 */
import { Buffer } from "node:buffer";
import process from "node:process";
import { clearTimeout, setTimeout } from "node:timers";
import { createSession } from "./session.mjs";

/** How long it waits for the next request before it frees its memory by leaving. */
const IDLE_MS = 90_000;

// Node's permission model does not cover the network. Taking away the global network APIs
// narrows what a hostile PDF could reach; it is no ban on connecting.
for (const name of ["fetch", "WebSocket", "XMLHttpRequest", "EventSource"]) delete globalThis[name];
// Only answers go to stdout.
for (const name of ["log", "info", "warn", "debug"]) globalThis.console[name] = () => {};

const session = createSession();
let idle = setTimeout(() => process.exit(0), IDLE_MS);

async function answer(request, body) {
  try {
    const result = request.op === "open" ? await session.open(body) : await session.page(request.page);
    return { id: request.id, ok: true, ...result };
  } catch (error) {
    return { id: request.id, ok: false, error: String(error?.message ?? error) };
  }
}

let chunks = [];
let held = 0;
let header = null;
let queue = Promise.resolve();

/** The first `length` bytes received, taken off the front. */
function take(length) {
  const all = Buffer.concat(chunks, held);
  chunks = [all.subarray(length)];
  held -= length;
  return all.subarray(0, length);
}

function read() {
  for (;;) {
    if (!header) {
      const all = Buffer.concat(chunks, held);
      chunks = [all];
      const end = all.indexOf(10);
      if (end < 0) return;
      header = JSON.parse(take(end + 1).toString("utf8"));
    }
    const length = header.length ?? 0;
    if (held < length) return;
    const request = header;
    // A copy: PDF.js takes over the buffer it is given.
    const body = length ? new Uint8Array(take(length)) : null;
    header = null;
    idle.refresh();
    queue = queue.then(async () => {
      clearTimeout(idle);
      process.stdout.write(`${JSON.stringify(await answer(request, body))}\n`);
      idle = setTimeout(() => process.exit(0), IDLE_MS);
    });
  }
}

process.stdin.on("data", (chunk) => {
  chunks.push(chunk);
  held += chunk.length;
  read();
});
process.stdin.on("end", () => process.exit(0));
