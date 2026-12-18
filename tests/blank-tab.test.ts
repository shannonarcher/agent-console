import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

// A bare open() that no local "open" shadows is the browser's window.open(): it opens a
// blank tab. ReportCard had one, so showing a parent's chat with a child's report card
// (Friday burn root) opened a blank tab whenever the card rendered.
const root = join(import.meta.dir, "..", "web", "src");
function files(dir: string): string[] {
  return readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    return statSync(p).isDirectory() ? files(p) : /\.(tsx?|jsx?)$/.test(n) ? [p] : [];
  });
}

/** Blank out comments so only code is scanned. */
function stripComments(src: string): string {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "))
    .replace(/(^|[^:])\/\/[^\n]*/g, (m, p) => p + " ".repeat(m.length - p.length));
}

const BARE_OPEN = /(^|[^\w.$?])open\s*\(/;
const declaresOpen = (src: string) =>
  /\b(?:const|let|var)\s+(?:open\b|\{[^}]*\bopen\b[^}]*\}|\[[^\]]*\bopen\b[^\]]*\])/.test(src) ||
  /\bfunction\s+open\b/.test(src) ||
  /\bopen\s*:\s*(?:Accessor|boolean|\()/.test(src) ||
  /[(,]\s*open\s*[,):=]/.test(src);

describe("no accidental window.open()", () => {
  test("every bare open() call in the web UI refers to a local open signal", () => {
    const bad: string[] = [];
    for (const f of files(root)) {
      const code = stripComments(readFileSync(f, "utf8"));
      if (declaresOpen(code)) continue;
      code.split("\n").forEach((line, i) => {
        if (BARE_OPEN.test(line) && !/\bwindow\.open\s*\(/.test(line)) bad.push(f.slice(root.length + 1) + ":" + (i + 1) + ": " + line.trim());
      });
    }
    expect(bad).toEqual([]);
  });

  test("the child report card does not call open()", () => {
    const src = readFileSync(join(root, "components", "rows.tsx"), "utf8");
    const start = src.indexOf("function ReportCard(");
    expect(start).toBeGreaterThan(0);
    const body = stripComments(src.slice(start, src.indexOf("\n}\n", start)));
    expect(body).not.toMatch(BARE_OPEN);
  });
});
