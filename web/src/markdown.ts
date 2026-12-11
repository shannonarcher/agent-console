// Small, safe markdown subset. Pure functions: string in, HTML string out.
// Same output as the vanilla app's md() so the transcript renders identically.

export const esc = (s: unknown): string =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);

// Code spans are literal: emphasis and links apply only to the text between them.
export function inline(s: string): string {
  return esc(s)
    .split(/(`[^`]+`)/)
    .map((part, i) => (i % 2 ? `<code>${part.slice(1, -1)}</code>` : emphasis(part)))
    .join("");
}

function emphasis(s: string): string {
  s = s.replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");
  s = s.replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,;:!?]|$)/g, "$1<i>$2</i>");
  s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>');
  return s;
}

export function md(text: string): string {
  const out: string[] = [];
  const lines = String(text).split("\n");
  let i = 0;
  while (i < lines.length) {
    const l = lines[i];
    const fence = l.match(/^```(\w*)/);
    if (fence) {
      const buf: string[] = [];
      i++;
      while (i < lines.length && !/^```/.test(lines[i])) buf.push(lines[i++]);
      i++;
      out.push(`<pre><code class="lang-${esc(fence[1])}">${esc(buf.join("\n"))}</code></pre>`);
      continue;
    }
    const h = l.match(/^(#{1,3})\s+(.*)/);
    if (h) {
      out.push(`<h${h[1].length}>${inline(h[2])}</h${h[1].length}>`);
      i++;
      continue;
    }
    if (/^\s*([-*]|\d+\.)\s+/.test(l)) {
      const ordered = /^\s*\d+\./.test(l);
      const items: string[] = [];
      while (i < lines.length && /^\s*([-*]|\d+\.)\s+/.test(lines[i])) items.push(lines[i++].replace(/^\s*([-*]|\d+\.)\s+/, ""));
      out.push(`<${ordered ? "ol" : "ul"}>${items.map((x) => `<li>${inline(x)}</li>`).join("")}</${ordered ? "ol" : "ul"}>`);
      continue;
    }
    if (!l.trim()) {
      i++;
      continue;
    }
    const para: string[] = [];
    while (i < lines.length && lines[i].trim() && !/^```|^#{1,3}\s|^\s*([-*]|\d+\.)\s+/.test(lines[i])) para.push(lines[i++]);
    out.push(`<p>${para.map(inline).join("<br>")}</p>`);
  }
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
