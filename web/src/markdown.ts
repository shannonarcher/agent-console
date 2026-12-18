// Small, safe markdown subset. Pure functions: string in, HTML string out.

export const esc = (s: unknown): string =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);

// The URL identifies a registered snapshot. It is never an image src or a file request.
function snapshotUrl(raw: string): string | undefined {
  if (raw.length > 2048) return;
  raw = raw.replaceAll("\\", "/");
  if (/^[a-z]:\//i.test(raw)) raw = "file:///" + raw;
  raw = raw.replace(/^file:\/\/\/([a-z]):\//i, (_, drive) => `file:///${drive.toUpperCase()}:/`).replaceAll(" ", "%20");
  if (!/^file:\/\/\/[^/].*\.(?:png|mp4)$/i.test(raw) || /[?#]|%(?:2f|5c|25)/i.test(raw)) return;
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
function links(s: string, literal: boolean): string {
  const plain = (v: string) => literal ? esc(v) : emphasis(esc(v));
  let html = "";
  let start = 0;
  for (const m of s.matchAll(/`[^`]+`|(!?)\[([^[\]\n]*)\]\(((?:file:\/\/\/|[a-z]:[\\/])[^()\n]*?\.(?:png|mp4)|[^()\s]+)(?:\s+"[^"\n]*")?\)/gi)) {
    const [token, image, label, href] = m;
    html += plain(s.slice(start, m.index));
    start = m.index + token.length;
    if (token.startsWith("`")) {
      html += literal ? esc(token) : `<code>${esc(token.slice(1, -1))}</code>`;
      continue;
    }
    const url = snapshotUrl(href);
    const alt = esc(label.trim() || "Image");
    if (url) {
      html += `<chat-preview data-url="${esc(url)}" data-alt="${alt}">${alt} (preview unavailable)</chat-preview>`;
    } else if ((!literal || image) && /^https?:\/\//i.test(href)) {
      html += `<a href="${esc(href)}" target="_blank" rel="noopener${image ? " noreferrer" : ""}">${image ? alt : emphasis(esc(label))}</a>`;
    } else {
      html += image ? `${alt} (preview unavailable)` : esc(token);
    }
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

function tableAt(lines: string[], i: number) {
  const divider = lines[i + 1];
  if (!divider?.includes("|") || !lines[i].includes("|") || !/^[\s|:-]+$/.test(divider)) return;
  const markers = cells(divider);
  if (!markers.length || !markers.every((s) => /^:?-{3,}:?$/.test(s))) return;
  const header = cells(lines[i]);
  if (header.length !== markers.length || !header.some(Boolean)) return;
  const alignment = markers.map((s) => s.endsWith(":") ? (s.startsWith(":") ? "center" : "right") : "left");
  const row = (values: string[], tag: "th" | "td") => {
    const scope = tag === "th" ? ' scope="col"' : "";
    return "<tr>" + values.map((v, j) => `<${tag}${scope} class="${alignment[j]}">${inline(v)}</${tag}>`).join("") + "</tr>";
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

export function md(text: string): string {
  return render(text, false);
}

function render(text: string, literal: boolean): string {
  const out: string[] = [];
  const lines = String(text).split("\n");
  let para: string[] = [];
  const flush = () => {
    if (para.length) out.push(literal ? para.join("\n") : `<p>${para.map(inline).join("<br>")}</p>`);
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
    const table = tableAt(lines, i);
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
      out.push(`<h${h[1].length}>${inline(h[2])}</h${h[1].length}>`);
      i++;
      continue;
    }
    if (/^\s*([-*]|\d+\.)\s+/.test(l)) {
      flush();
      const ordered = /^\s*\d+\./.test(l);
      const items: string[] = [];
      while (i < lines.length && /^\s*([-*]|\d+\.)\s+/.test(lines[i])) items.push(lines[i++].replace(/^\s*([-*]|\d+\.)\s+/, ""));
      out.push(`<${ordered ? "ol" : "ul"}>${items.map((x) => `<li>${inline(x)}</li>`).join("")}</${ordered ? "ol" : "ul"}>`);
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
