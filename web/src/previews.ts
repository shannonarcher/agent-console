import "./documents";

// Markdown can be replaced on each stream frame or history remount. The custom
// element follows the lifetime of that HTML, including in table cells.
class ChatPreview extends HTMLElement {
  async connectedCallback() {
    const { url, alt, id: shot } = this.dataset;
    if (!alt || this.querySelector("button, video")) return;
    let id: string;
    if (shot && /^[a-f0-9]{64}$/.test(shot)) {
      id = "png-" + shot;
    } else {
      if (!url || !crypto.subtle) return;
      const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(url));
      if (!this.isConnected) return;
      id = Array.from(new Uint8Array(digest), (v) => v.toString(16).padStart(2, "0")).join("");
    }
    if (url && /\.mp4$/i.test(url)) {
      const video = document.createElement("video");
      video.setAttribute("aria-label", alt);
      video.playsInline = true;
      video.controls = true;
      video.preload = "metadata";
      const caption = document.createElement("span");
      caption.textContent = alt;
      video.onerror = () => this.replaceChildren(`${alt} (video unavailable)`);
      this.replaceChildren(caption, video);
      video.src = `/chat-preview/${id}`;
      return;
    }
    const image = new Image();
    image.alt = alt;
    image.referrerPolicy = "no-referrer";
    image.onload = () => {
      if (!this.isConnected) return;
      const button = document.createElement("button");
      button.type = "button";
      button.setAttribute("aria-label", `Expand ${alt}`);
      button.setAttribute("aria-haspopup", "dialog");
      button.append(image);
      button.onclick = () => expand(image);
      this.replaceChildren(button);
    };
    // Leave the readable fallback in place on missing registration or decode failure.
    image.src = `/chat-preview/${id}`;
  }
}

function expand(image: HTMLImageElement) {
  const dialog = document.createElement("dialog");
  dialog.className = "preview-detail";
  dialog.setAttribute("aria-label", image.alt);
  const close = document.createElement("button");
  close.type = "button";
  close.className = "btn";
  close.textContent = "Close";
  close.onclick = () => dialog.close();
  const view = document.createElement("div");
  view.tabIndex = 0;
  const full = image.cloneNode() as HTMLImageElement;
  full.width = image.naturalWidth * 2;
  view.append(full);
  dialog.append(close, view);
  dialog.onclose = () => dialog.remove();
  document.body.append(dialog);
  dialog.showModal();
}

customElements.define("chat-preview", ChatPreview);
