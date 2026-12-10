// The frontend markdown module (pinned to the vanilla renderer's output) and the
// streaming split it relies on: rendering the settled head and the tail separately must
// equal rendering the whole text, at every point of a stream.
import { expect, test } from "bun:test";
import { md, settledCut } from "../web/src/markdown";

const CORPUS = [
  "plain answer",
  "Here is what I found for \"x\".\n\n- one\n- two with `code`\n\n```ts\nconst a = 1;\n\nconst b = 2;\n```\n\nDone.",
  "# Title\n## Sub\nText **bold** and *it* and [link](https://example.com).\n\n1. a\n2. b\n\n\n\ntrailing",
  "```\nunclosed fence\n\nstill code\n\nmore",
  "a\n\n```js\nx\n```\n\n```\ny\n\nz\n```\n\nend <script>alert(1)</script> & \"q\"",
  "lines\nwith\nbreaks\n\n* star list\n* again\n\n> quote-ish\n\n   indented",
];

test("settled head + tail renders exactly like the whole text at every prefix", () => {
  for (const t of CORPUS)
    for (let i = 0; i <= t.length; i++) {
      const s = t.slice(0, i);
      const c = settledCut(s);
      const split = c < 0 ? md(s) : md(s.slice(0, c)) + md(s.slice(c + 2));
      expect(split).toBe(md(s));
    }
});

// Pinned output (taken when it matched the vanilla renderer), so the check survives the
// vanilla app.js being replaced by the Solid build.
test("md output snapshot", () => {
  expect(CORPUS.map((t) => md(t))).toMatchSnapshot();
});

test("code spans are literal: no emphasis inside or across them", () => {
  const html = md("It computed `value * table[to] / table[from]` and now computes `value * table[from] / table[to]`.");
  expect(html).toBe("<p>It computed <code>value * table[to] / table[from]</code> and now computes <code>value * table[from] / table[to]</code>.</p>");
  expect(md("`**not bold**` but **bold** and `[x](https://e.com)`")).toBe('<p><code>**not bold**</code> but <b>bold</b> and <code>[x](https://e.com)</code></p>');
});
