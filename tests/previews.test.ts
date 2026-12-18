import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { pack, publish } from "../tools/chat-previews";
import { md, settledCut, userHtml } from "../web/src/markdown";

const url = "file:///C:/Work/e2e/out/preview%20one.png";
const link = `[Desktop preview](${url})`;

test("Windows video links normalize to the same local snapshot id", () => {
  for (const render of [md, userHtml]) {
    const expected = render("[Clip](file:///D:/my%20clip.mp4)");
    expect(expected).toContain('<chat-preview data-url="file:///D:/my%20clip.mp4"');
    expect(render("[Clip](D:/my clip.mp4)")).toBe(expected);
    expect(render("![Clip](D:\\my clip.mp4)")).toBe(expected);
    for (const path of ["D:/../other.mp4", "D:/%2e%2e/other.mp4", "\\\\host\\path.mp4", "https://example.org/a.mp4"])
      expect(render(`[Clip](${path})`)).not.toContain("<chat-preview");
  }
});

test("local links and Markdown images render only through snapshot lookup", () => {
  for (const render of [md, userHtml]) {
    expect(render(link)).toContain(`<chat-preview data-url="${url}" data-alt="Desktop preview">`);
    expect(render("!" + link)).toBe(render(link));
    expect(render(`![Desktop preview](${url} "Full size")`)).toBe(render(link));
    expect(render("![](" + url + ")")).toContain("Image (preview unavailable)");
    expect(render(`!["<img>&](${url})`)).toContain('data-alt="&quot;&lt;img&gt;&amp;"');
    expect(render("`" + link + "`")).not.toContain("<chat-preview");
    expect(render("```\n!" + link + "\n```")).not.toContain("<chat-preview");
    expect(render(link.slice(0, -1))).not.toContain("<chat-preview");
    expect(render(`Label|Preview\n---|---\nOne|!${link}`)).toContain("<chat-preview");
  }
  const stream = "Before\n\n" + link + "\n\n!" + link;
  for (let i = 0; i <= stream.length; i++) {
    const s = stream.slice(0, i);
    const cut = settledCut(s);
    if (cut >= 0) expect(md(s.slice(0, cut)) + md(s.slice(cut + 2))).toBe(md(s));
  }
});

test("remote images are click-only and unsafe destinations never create image requests", () => {
  for (const render of [md, userHtml]) {
    expect(render("![preview](https://example.org/a.png)")).toContain('<a href="https://example.org/a.png"');
    for (const bad of ["file:///a/../b.png", "file:///a/%2e%2e/b.png", "file:///a%2fb.png", "file://host/a.png",
      "file:///x.svg", "file:///x.png?query", "javascript:alert", "data:image/svg+xml,test", "//example.org/img.png"]) {
      expect(render(`![preview](${bad})`)).not.toMatch(/<chat-preview|<img|<a /);
    }
  }
});

test("offline bundle pins PNG bytes and opaque ids, excluding links and non-PNGs", () => {
  const dir = mkdtempSync(join(tmpdir(), "chat-previews-"));
  try {
    const file = join(dir, "preview one.png");
    const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    writeFileSync(file, Buffer.from(png, "base64"));
    const snapshots = pack([file]);
    const out = join(dir, "private.pack");
    publish(out, [file]);
    const original = readFileSync(out);
    expect(original.subarray(0, 8).toString()).toBe("ACMEDIA1");
    expect(original.includes(file)).toBe(false);
    const clip = join(dir, "clip.mp4");
    writeFileSync(clip, "<svg/>");
    expect(() => publish(out, [clip])).toThrow("Invalid MP4");
    expect(readFileSync(out)).toEqual(original);
    publish(out, []);
    expect(readFileSync(out).length).toBe(8);
    const alias = join(dir, "link");
    symlinkSync(dir, alias, process.platform === "win32" ? "junction" : "dir");
    expect(() => pack([join(alias, "preview one.png")])).toThrow();
    const oversized = Buffer.from(png, "base64");
    oversized.writeUInt32BE(8193, 16);
    writeFileSync(file, oversized);
    expect(() => pack([file])).toThrow("dimensions");
    writeFileSync(file, "<svg onload='alert(1)'/>");
    expect(() => pack([file])).toThrow();
    expect(snapshots).toEqual({ [createHash("sha256").update(pathToFileURL(file).href).digest("hex")]: png });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
