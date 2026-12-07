// Contrast check for the theme presets: `bun run tools/contrast.ts` (exit 1 on a failure).
//
// Reads web/src/themes.css, finds every preset (one block per data-theme, plus the
// light half of "system") and checks the token pairs style.css actually puts on top of
// each other. Text needs 4.5:1 and non-text UI 3:1 (WCAG AA); the hc-* presets need
// 7:1 and 4.5:1 (AAA). No dependencies, no DOM.
import { readFileSync } from "node:fs";
import { join } from "node:path";

type RGB = [number, number, number];
const hex = (c: string): RGB | null => {
  const m = c.trim().match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (!m) return null;
  let h = m[1];
  if (h.length === 3) h = h.split("").map((x) => x + x).join("");
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
};
const lum = ([r, g, b]: RGB) => {
  const f = (v: number) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
};
const ratio = (a: RGB, b: RGB) => {
  const la = lum(a), lb = lum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
};
/** The text colour the app puts on the accent (store.ts applyTheme: black whenever it is the higher-contrast choice, L > 0.179). */
const accentFg = (accent: RGB): RGB => (lum(accent) > 0.179 ? [0, 0, 0] : [255, 255, 255]);

// ---- parse themes.css ----
let css = readFileSync(join(import.meta.dirname, "..", "web", "src", "themes.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const themes = new Map<string, Record<string, RGB>>();
const ALIASES = new Set(["dark", "light", "chrome", "monokai", "one-dark", "catppuccin", "gruvbox"]);
function parseBlocks(text: string, suffix: string) {
  for (const b of text.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selector = b[1].trim();
    const vars: Record<string, RGB> = {};
    for (const [, name, value] of b[2].matchAll(/--([\w-]+)\s*:\s*([^;]+);/g)) {
      const c = hex(value);
      if (c) vars[name] = c;
    }
    if (!Object.keys(vars).length) continue;
    const ids = [...selector.matchAll(/data-theme="([^"]+)"/g)].map((x) => x[1]);
    const id = ids.find((x) => !ALIASES.has(x)) ?? ids[0] ?? "root";
    themes.set(id + suffix, vars);
  }
}
// the light half of "system" lives in a media block; lift it out first
css = css.replace(/@media\s*\([^)]*prefers-color-scheme:\s*light[^)]*\)\s*\{([\s\S]*?\})\s*\}/g, (_, inner) => {
  parseBlocks(inner, " (light)");
  return "";
});
parseBlocks(css, "");
if (themes.size < 18) {
  console.error(`parsed only ${themes.size} presets from themes.css`);
  process.exit(1);
}

// ---- the pairs ----
type Pair = { fg: string; bg: string; kind: "text" | "ui"; note: string };
const PAIRS: Pair[] = [
  // body text and muted "tool ink" on every surface it is drawn on
  ...["bg", "bg-side", "bg-elev", "bg-hover", "code-bg", "user-bg"].map((bg) => ({ fg: "fg", bg, kind: "text" as const, note: "text" })),
  ...["bg", "bg-side", "bg-elev", "bg-hover", "code-bg"].map((bg) => ({ fg: "fg-muted", bg, kind: "text" as const, note: "muted text" })),
  // coloured text: status chips, failed/error rows, approval reasons, links
  { fg: "amber", bg: "bg", kind: "text", note: "waiting status, approval reason" },
  { fg: "amber", bg: "bg-elev", kind: "text", note: "approval reason on a card" },
  { fg: "red", bg: "bg", kind: "text", note: "error rows, failed tools" },
  { fg: "red", bg: "bg-elev", kind: "text", note: "deny / delete buttons" },
  { fg: "accent", bg: "bg", kind: "text", note: "links, working status" },
  { fg: "accent-fg", bg: "accent", kind: "text", note: "label on a primary button" },
  // non-text UI: input borders, focus ring, status dots, the send button
  { fg: "border", bg: "bg", kind: "ui", note: "input borders" },
  { fg: "border", bg: "bg-elev", kind: "ui", note: "input borders on cards" },
  { fg: "accent", bg: "bg-elev", kind: "ui", note: "focus ring on the composer" },
  { fg: "green", bg: "bg-side", kind: "ui", note: "connection dot" },
  { fg: "amber", bg: "bg-side", kind: "ui", note: "waiting dot" },
];

let failures = 0;
const rows: string[] = [];
for (const [id, t] of themes) {
  const hc = id.startsWith("hc-");
  const need = { text: hc ? 7 : 4.5, ui: hc ? 4.5 : 3 };
  const vars = { ...t, "accent-fg": accentFg(t.accent) };
  const bad: string[] = [];
  let worst = Infinity;
  for (const p of PAIRS) {
    const a = vars[p.fg], b = vars[p.bg];
    if (!a || !b) {
      bad.push(`${p.fg}/${p.bg} missing`);
      continue;
    }
    const r = ratio(a, b);
    worst = Math.min(worst, r / need[p.kind]);
    if (r < need[p.kind]) bad.push(`${p.fg} on ${p.bg} ${r.toFixed(2)}:1 < ${need[p.kind]} (${p.note})`);
  }
  failures += bad.length;
  rows.push(`${bad.length ? "FAIL" : " ok "}  ${id.padEnd(24)} margin ${worst.toFixed(2)}x${bad.length ? "\n      " + bad.join("\n      ") : ""}`);
}
console.log(rows.join("\n"));
console.log(failures ? `\n${failures} failing pair(s)` : `\nall ${themes.size} presets pass`);
process.exit(failures ? 1 : 0);
