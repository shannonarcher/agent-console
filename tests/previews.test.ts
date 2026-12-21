import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { pack, publish } from "../tools/chat-previews";
import { documentHtml, md, prettyJson, settledCut, userHtml, withScreenshots } from "../web/src/markdown";

test("JSON indentation preserves numbers, strings and duplicate keys", () => {
  const raw = '{"id":99999999999999999,"id":1e90,"values":["a, }",{},[]]}';
  expect(prettyJson(raw)).toBe(`{
  "id": 99999999999999999,
  "id": 1e90,
  "values": [
    "a, }",
    {},
    []
  ]
}`);
  expect(() => prettyJson("{bad}")).toThrow();
});

test("document links in both roles and reports respect literal code and escape labels", () => {
  for (const render of [md, userHtml]) {
    const doc = '[A "<b>"](file:///D:/my%20folder/report.md)';
    const result = render(doc);
    expect(result).toContain('<chat-document data-url="file:///D:/my%20folder/report.md" data-title="A &quot;&lt;b&gt;&quot;">');
    expect(render(doc.replace("file:///D:/my%20folder/", "d:\\my folder\\"))).toBe(result);
    expect(render(doc + " · [Index](file:///D:/results/index.json)").match(/<chat-document /g)).toHaveLength(2);
    expect(render("`" + doc + "`\n```md\n" + doc + "\n```")).not.toContain("<chat-document");
    for (const bad of ["file:///D:/../r.md", "file:///a/%2e%2e/x.json", "file://remote/x.md", "file:///D:/a%2fb.md",
      "file:///D:/a.json?x", "https://example.org/x.md", "file:///D:/a%00b.json", "file:///a%5cb.md"]) {
      expect(render("[Test](" + bad + ")")).not.toContain("<chat-document");
    }
  }
});

test("Markdown document contents are inert even inside tables, headings and lists", () => {
  const links = "[Nested](file:///D:/index.json) ![x](file:///D:/a.png) [go](https://example.org) <img src=x>";
  const html = documentHtml("# **Title** " + links + "\n- " + links + "\n\n" + links + "\n\nA|B\n---|---\n" + links + "|ok");
  expect(html).toContain("<h1><b>Title</b>");
  expect(html).toContain("<table>");
  expect(html).not.toMatch(/<a |<img|<chat-/);
  expect(html.match(/&lt;img/g)).toHaveLength(4);
});

const url = "file:///C:/Work/e2e/out/preview%20one.png";
test("captured Unix and Windows screenshots render in prose and child reports", () => {
  const id = "b".repeat(64);
  for (const token of ["![after](/Users/me/a b.png)", "![after](C:\\Work\\a.png)"]) {
    const shot = { token, alt: "after", id };
    const html = md(withScreenshots("before " + token + " end", [shot]));
    expect(html).toContain('before <chat-preview data-id="' + id + '"');
    expect(html).toContain("</chat-preview> end");
    expect(md(withScreenshots("child finished", [shot]))).toContain("<chat-preview");
    expect(md(withScreenshots("", [{ id, alt: '"><img src=x>' }]))).not.toContain("<img");
    expect(withScreenshots("untouched", [{ ...shot, id: "../../secret" }])).toBe("untouched");
  }
});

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
