// The frontend markdown module (pinned to the vanilla renderer's output) and the
// streaming split it relies on: rendering the settled head and the tail separately must
// equal rendering the whole text, at every point of a stream.
import { expect, test } from "bun:test";
import { md, settledCut, userHtml } from "../web/src/markdown";

const weapons = `| Weapon | Intended behavior |
|---|---|
| Pistol | Accurate nearby, noticeably more variance at distance |
| Rifle | Tight grouping and flatter trajectory |
| Automatic | Moderate spread with less precise sustained fire |
| Shotgun | Expanding pellet pattern with individual trajectories |`;

const CORPUS = [
  "plain answer",
  "Here is what I found for \"x\".\n\n- one\n- two with `code`\n\n```ts\nconst a = 1;\n\nconst b = 2;\n```\n\nDone.",
  "# Title\n## Sub\nText **bold** and *it* and [link](https://example.com).\n\n1. a\n2. b\n\n\n\ntrailing",
  "```\nunclosed fence\n\nstill code\n\nmore",
  "a\n\n```js\nx\n```\n\n```\ny\n\nz\n```\n\nend <script>alert(1)</script> & \"q\"",
  "lines\nwith\nbreaks\n\n* star list\n* again\n\n> quote-ish\n\n   indented",
];

test("settled head + tail renders exactly like the whole text at every prefix", () => {
  for (const t of [...CORPUS, `Intro\n\n${weapons}\n\nDone`, `${weapons}\nNext\n\n${weapons}`])
    for (let i = 0; i <= t.length; i++) {
      const s = t.slice(0, i);
      const c = settledCut(s);
      const split = c < 0 ? md(s) : md(s.slice(0, c)) + md(s.slice(c + 2));
      expect(split).toBe(md(s));
    }
});

test("pasted and assistant tables share accessible headers and four complete rows", () => {
  const html = md(weapons);
  expect(userHtml(weapons.replaceAll("\n", "\r\n"))).toBe(html);
  expect(html).toContain('<table><thead><tr><th scope="col" class="left">Weapon</th>');
  expect(html.match(/<th scope=/g)).toHaveLength(2);
  expect(html.match(/<tr>/g)).toHaveLength(5);
  expect(html).toContain("Expanding pellet pattern with individual trajectories</td></tr></tbody></table>");
  expect(md(`Before\n${weapons}\nAfter`)).toBe(`<p>Before</p>${html}<p>After</p>`);
  expect(md(`${weapons}\n## More | details`)).toBe(`${html}<h2>More | details</h2>`);
});

test("alignment, escaped and code pipes, empty cells, inline markup and escaping", () => {
  const html = md("Name | Value | Link\n:--- | :---: | ---:\n**A**\\|B | `a | b` | [go](https://example.org)\n| <img onerror=x> | | x & y\\|");
  expect(html).toContain('<td class="left"><b>A</b>|B</td><td class="center"><code>a | b</code></td>');
  expect(html).toContain('<td class="right"><a href="https://example.org"');
  expect(html).toContain('&lt;img onerror=x&gt;</td><td class="center"></td><td class="right">x &amp; y|</td>');
  expect(html).not.toContain("<img");
  expect(userHtml("A|B\n---|---\n[x](javascript:alert) | <script>")).not.toMatch(/<a |<script>/);
});

test("literal user prose and fences survive table detection", () => {
  const literal = "  **keep**\n\n- [x](https://example.org)\n`x|y`";
  expect(userHtml(literal)).toBe(literal);
  expect(userHtml(`<b>\n${weapons}\n**end**`)).toBe(`&lt;b&gt;${md(weapons)}**end**`);
  const fenced = "```md\n" + weapons + "\n```";
  expect(userHtml(fenced)).toBe(fenced);
  expect(md(fenced)).toBe(`<pre><code class="lang-md">${weapons}</code></pre>`);
  expect(md("```\n" + weapons)).not.toContain("<table>");
});

test("plain pipes and partial data stay visible during streaming", () => {
  for (const s of ["a | b", "a | b\n---", "a | b\n---|--", "a|b|c\n---|---", "a|b\n---|oops", "a\\|b\n|---|"]) {
    expect(md(s)).not.toContain("<table>");
    expect(userHtml(s)).toBe(s);
  }
  expect(md(weapons + "\n| New")).toEndWith("<p>| New</p>");
  expect(md(weapons + "\n| New | details")).toContain("details</td></tr></tbody>");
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
