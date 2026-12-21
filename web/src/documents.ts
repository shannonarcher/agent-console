import { documentHtml, prettyJson } from "./markdown";

const limit = 256 * 1024;

const visible = new IntersectionObserver((entries) => {
  for (const entry of entries) {
    if (!entry.isIntersecting || !entry.target.isConnected) continue;
    visible.unobserve(entry.target);
    const card = entry.target as ChatDocument;
    // The streaming tail can be rebuilt every frame. Let it settle first.
    if (card.closest("#live")) setTimeout(() => { if (card.isConnected) void card.load(); }, 150);
    else void card.load();
  }
}, { rootMargin: "200px" });

class ChatDocument extends HTMLElement {
  connectedCallback() {
    if (!this.firstElementChild) visible.observe(this);
  }

  disconnectedCallback() {
    visible.unobserve(this);
  }

  async load() {
    const path = decodeURIComponent(new URL(this.dataset.url!).pathname);
    const name = path.split("/").pop()!;
    const json = /\.json$/i.test(name);
    const head = document.createElement("div");
    head.className = "doc-head";
    const title = document.createElement("strong");
    title.textContent = this.dataset.title!;
    const meta = document.createElement("span");
    meta.title = path;
    meta.textContent = name;
    head.append(title, meta);
    const body = document.createElement("div");
    body.className = "md doc-content";
    const button = document.createElement("button");
    button.type = "button";
    this.replaceChildren(head, body);

    const show = (bytes: ArrayBuffer, local = false) => {
      if (bytes.byteLength > limit) throw new Error();
      let source = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      if (source.includes("\0")) throw new Error();
      let note = local ? " · Local copy" : "";
      if (json) {
        try { source = prettyJson(source); }
        catch { note += " · Invalid JSON"; }
      }
      meta.textContent = name + note;
      const excerpt = source.slice(0, 800).split("\n", 5).join("\n");
      const render = (open: boolean) => {
        const value = open ? source : excerpt;
        body.replaceChildren();
        if (!value.trim()) body.textContent = source.trim() ? "…" : "Empty document";
        else if (json) {
          const pre = document.createElement("pre");
          pre.textContent = value;
          body.append(pre);
        } else body.innerHTML = documentHtml(value);
        this.classList.toggle("expanded", open);
        button.setAttribute("aria-expanded", String(open));
        button.textContent = open ? "Collapse" : "Expand";
        button.hidden = !open && excerpt === source && body.scrollHeight <= body.clientHeight;
      };
      button.onclick = () => render(!this.classList.contains("expanded"));
      this.append(button);
      render(false);
    };

    try {
      const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(path));
      const id = Array.from(new Uint8Array(hash), (v) => v.toString(16).padStart(2, "0")).join("");
      const res = await fetch("/chat-document/" + id, { mode: "same-origin", redirect: "error" });
      if (!res.ok || !res.headers.get("content-type")?.startsWith("text/plain")) throw new Error();
      if (this.isConnected) show(await res.arrayBuffer());
    } catch {
      meta.textContent = path;
      body.textContent = "Preview unavailable. Missing or not shared.";
      button.textContent = "Choose file for this preview";
      button.onclick = () => {
        const input = document.createElement("input");
        input.type = "file";
        input.accept = json ? ".json" : ".md,.markdown";
        input.onchange = async () => {
          const file = input.files?.[0];
          if (!file) return;
          try {
            if (file.size > limit || file.name !== name) throw new Error();
            show(await file.arrayBuffer(), true);
          } catch {
            body.textContent = "Choose " + name + " in UTF-8, up to 256 KiB.";
          }
        };
        input.click();
      };
      this.append(button);
    }
  }
}

customElements.define("chat-document", ChatDocument);
