import type { Screenshot } from "./types";

// Small, safe markdown subset. Pure functions: string in, HTML string out.

export const esc = (s: unknown): string =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);

// The URL identifies a registered snapshot. It is never an image src or a file request.
function snapshotUrl(raw: string): string | undefined {
  if (raw.length > 2048) return;
  raw = raw.replaceAll("\\", "/");
  if (/^[a-z]:\//i.test(raw)) raw = "file:///" + raw;
  raw = raw.replace(/^file:\/\/\/([a-z]):\//i, (_, drive) => `file:///${drive.toUpperCase()}:/`).replaceAll(" ", "%20");
  if (!/^file:\/\/\/[^/].*\.(?:png|mp4|md|markdown|json)$/i.test(raw) || /[?#]|%(?:2f|5c|25)/i.test(raw)) return;
  try {
    const url = new URL(raw);
    if (url.host || url.href !== raw || /\p{Cc}/u.test(decodeURIComponent(raw))) return;
    return url.href;
  } catch {
    return;
  }
}

// Recognize links before formatting text so labels and destinations cannot inject
// markup. Preserve literal code spans and ordinary user text.
function links(s: string, literal: boolean, inert = false): string {
  const plain = (v: string) => literal ? esc(v) : emphasis(esc(v));
  let html = "";
  let start = 0;
  for (const m of s.matchAll(/`[^`]+`|(!?)\[([^[\]\n]*)\]\(((?:file:\/\/\/|[a-z]:[\\/])[^()\n]*?\.(?:png|mp4|md|markdown|json)|[^()\s]+)(?:\s+"[^"\n]*")?\)/gi)) {
    const [token, image, label, href] = m;
    html += plain(s.slice(start, m.index));
    start = m.index + token.length;
    if (token.startsWith("`")) {
      html += literal ? esc(token) : `<code>${esc(token.slice(1, -1))}</code>`;
      continue;
    }
    if (inert) {
      html += esc(token);
      continue;
    }
    const url = snapshotUrl(href);
    const alt = esc(label.trim() || "Image");
    if (image && /^attachment:[a-f0-9]{64}$/.test(href)) {
      html += '<chat-preview data-id="' + href.slice(11) + '" data-alt="' + alt + '">' + alt + ' (preview unavailable)</chat-preview>';
    } else if (url && /\.(?:md|markdown|json)$/i.test(url)) {
      const title = esc(label.trim() || decodeURIComponent(url.split("/").at(-1)!));
      html += `<chat-document data-url="${esc(url)}" data-title="${title}">${title} (preview unavailable)</chat-document>`;
    } else if (url) {
      html += `<chat-preview data-url="${esc(url)}" data-alt="${alt}">${alt} (preview unavailable)</chat-preview>`;
    } else if ((!literal || image) && /^https?:\/\//i.test(href)) {
      html += `<a href="${esc(href)}" target="_blank" rel="noopener${image ? " noreferrer" : ""}">${image ? alt : emphasis(esc(label))}</a>`;
    } else {
      html += image ? `${alt} (preview unavailable)` : esc(token);
    }
  }
  // Stacked cards need no separator line between them.
  if (html.includes("</chat-document>")) {
    html = html.replace(/<\/chat-document>\s*·\s*(?=<chat-document )/g, "</chat-document>");
  }
  return html + plain(s.slice(start));
}

export function inline(s: string): string {
  return links(s, false);
}

function emphasis(s: string): string {
  s = s.replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");
  s = s.replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,;:!?]|$)/g, "$1<i>$2</i>");
  return s;
}

// Keep escaped pipes and inline code together. Only actual delimiters count as
// optional borders (a trailing escaped pipe is part of the last cell).
function cells(line: string): string[] {
  const row = line.trim();
  const parts: string[] = [];
  let start = 0;
  for (const m of row.matchAll(/\\[\\|]|`[^`]+`|\|/g)) {
    if (m[0] !== "|") continue;
    if (m.index !== 0) parts.push(row.slice(start, m.index).trim());
    start = m.index + 1;
  }
  if (!start) return []; // All pipes were escaped or inside code.
  if (start < row.length) parts.push(row.slice(start).trim());
  return parts.map((s) => s.replace(/\\\|/g, "|"));
}

function tableAt(lines: string[], i: number, format: typeof inline) {
  const divider = lines[i + 1];
  if (!divider?.includes("|") || !lines[i].includes("|") || !/^[\s|:-]+$/.test(divider)) return;
  const markers = cells(divider);
  if (!markers.length || !markers.every((s) => /^:?-{3,}:?$/.test(s))) return;
  const header = cells(lines[i]);
  if (header.length !== markers.length || !header.some(Boolean)) return;
  const alignment = markers.map((s) => s.endsWith(":") ? (s.startsWith(":") ? "center" : "right") : "left");
  const row = (values: string[], tag: "th" | "td") => {
    const scope = tag === "th" ? ' scope="col"' : "";
    return "<tr>" + values.map((v, j) => `<${tag}${scope} class="${alignment[j]}">${format(v)}</${tag}>`).join("") + "</tr>";
  };
  const body: string[] = [];
  let end = i + 2;
  while (lines[end]?.includes("|") && !/^```|^#{1,3}\s|^\s*([-*]|\d+\.)\s+/.test(lines[end])) {
    const values = cells(lines[end]);
    // Leave incomplete or mismatched lines visible as text until more arrives.
    if (values.length !== header.length) break;
    body.push(row(values, "td"));
    end++;
  }
  const html = `<div class="md-table" tabindex="0" role="region" aria-label="Table"><table><thead>${row(header, "th")}</thead><tbody>${body.join("")}</tbody></table></div>`;
  return { html, end };
}

// User messages keep literal whitespace and syntax everywhere outside tables.
export function userHtml(text: string): string {
  return render(text, true);
}

// Resolve a captured image in place. A separate tool attachment or one from
// earlier in a child's turn follows the text, even when the report was clipped.
export function withScreenshots(text: string, shots?: Screenshot[]): string {
  const shown = new Set<string>();
  for (const { id, alt, token } of shots ?? []) {
    if (!/^[a-f0-9]{64}$/.test(id)) continue;
    const label = alt.replace(/[\[\]\r\n|\x60]/g, " ").trim() || "Screenshot";
    const image = "![" + label + "](attachment:" + id + ")";
    if (token && text.includes(token)) text = text.replaceAll(token, () => image);
    else if (!shown.has(id)) text += "\n\n" + image;
    shown.add(id);
  }
  return text;
}

export function md(text: string): string {
  return render(text, false);
}

// Validate first, then indent the original tokens so even large IDs, duplicate
// keys and exponential notation survive. Bound indentation on deep inputs.
export function prettyJson(source: string): string {
  JSON.parse(source);
  let text = "";
  let depth = 0;
  let prev = "";
  const newline = () => "\n" + "  ".repeat(Math.min(depth, 16));
  for (const [token] of source.matchAll(/"(?:\\.|[^"\\])*"|[^\s{}[\],:"]+|\S/g)) {
    const close = token === "}" || token === "]";
    if (close) depth--;
    if (prev === "," || (prev === "{" || prev === "[") !== close) text += newline();
    text += token === ":" ? ": " : token;
    if (token === "{" || token === "[") depth++;
    prev = token;
  }
  return text;
}

// No navigable links, image requests or recursive previews inside documents.
export function documentHtml(text: string): string {
  return render(text, false, (s) => links(s, false, true));
}

function render(text: string, literal: boolean, format = inline): string {
  const out: string[] = [];
  const lines = String(text).split("\n");
  let para: string[] = [];
  const flush = () => {
    if (para.length) out.push(literal ? para.join("\n") : `<p>${para.map(format).join("<br>")}</p>`);
    para = [];
  };
  let i = 0;
  while (i < lines.length) {
    const l = lines[i];
    const fence = l.match(/^```(\w*)/);
    if (fence) {
      const start = i++;
      while (i < lines.length && !lines[i].startsWith("```")) i++;
      const end = i;
      if (i < lines.length) i++;
      if (literal) para.push(esc(lines.slice(start, i).join("\n")));
      else {
        flush();
        out.push(`<pre><code class="lang-${esc(fence[1])}">${esc(lines.slice(start + 1, end).join("\n"))}</code></pre>`);
      }
      continue;
    }
    const table = tableAt(lines, i, format);
    if (table) {
      flush();
      out.push(table.html);
      i = table.end;
      continue;
    }
    if (literal) {
      para.push(links(lines[i++], true));
      continue;
    }
    const h = l.match(/^(#{1,3})\s+(.*)/);
    if (h) {
      flush();
      out.push(`<h${h[1].length}>${format(h[2])}</h${h[1].length}>`);
      i++;
      continue;
    }
    if (/^\s*([-*]|\d+\.)\s+/.test(l)) {
      flush();
      const ordered = /^\s*\d+\./.test(l);
      const items: string[] = [];
      while (i < lines.length && /^\s*([-*]|\d+\.)\s+/.test(lines[i])) items.push(lines[i++].replace(/^\s*([-*]|\d+\.)\s+/, ""));
      out.push(`<${ordered ? "ol" : "ul"}>${items.map((x) => `<li>${format(x)}</li>`).join("")}</${ordered ? "ol" : "ul"}>`);
      continue;
    }
    if (!l.trim()) {
      flush();
      i++;
      continue;
    }
    para.push(lines[i++]);
  }
  flush();
  return out.join("");
}

/**
 * Where a streaming text can be cut so that md(head) + md(tail) === md(text):
 * the last blank line ("\n\n") that is not inside an open code fence. Returns -1 when
 * there is no such point. Every block md() emits ends at a blank line outside a fence,
 * so everything before the cut is final and only the tail needs re-rendering per frame.
 */
export function settledCut(text: string): number {
  let idx = text.lastIndexOf("\n\n");
  while (idx >= 0) {
    const fences = text.slice(0, idx).match(/^```/gm)?.length ?? 0;
    if (fences % 2 === 0) return idx;
    // inside an open fence: retry before the fence's opening line
    const open = text.lastIndexOf("\n```", idx);
    if (open < 0) return -1;
    idx = text.lastIndexOf("\n\n", open);
  }
  return -1;
}
