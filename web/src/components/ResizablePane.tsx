import { createEffect, createSignal, onCleanup, onMount, type JSX } from "solid-js";

const defaults = { sidebar: 300, tasks: 360, rail: 360 };
type Pane = keyof typeof defaults;
const limits = { sidebar: 600, tasks: 720, rail: 720 };
const minimum = { sidebar: 220, tasks: 300, rail: 300 };
const key = (id: Pane) => "ac.width." + id;

function saved(id: Pane) {
  try {
    const width = Number(localStorage.getItem(key(id)));
    if (Number.isInteger(width) && width >= minimum[id] && width <= limits[id]) return width;
  } catch {}
  return defaults[id];
}

// Keep preferred widths separate from the temporary limits of a smaller window.
const [preferred, setPreferred] = createSignal({ sidebar: saved("sidebar"), tasks: saved("tasks"), rail: saved("rail") });
const [visible, setVisible] = createSignal({ sidebar: false, tasks: false, rail: false });
const [viewport, setViewport] = createSignal(window.innerWidth);
const docked = () => viewport() > 1100;
const right = () => visible().tasks ? "tasks" : visible().rail ? "rail" : null;
const room = () => viewport() - 440; // Leave enough space to use the chat.
const leftWidth = () => Math.min(preferred().sidebar, room() - (docked() && right() ? 300 : 0));
const rightMax = () => docked() ? room() - (visible().sidebar ? leftWidth() : 0) : viewport() - 48;

export function ResizablePane(p: { id: Pane; label: string; hidden: boolean; children: JSX.Element }) {
  const id = p.id;
  const left = id === "sidebar";
  const min = minimum[id];
  const max = () => {
    const other = right();
    const available = left
      ? room() - (docked() && other ? Math.min(preferred()[other], rightMax()) : 0)
      : rightMax();
    return Math.max(min, Math.min(limits[id], available));
  };
  const width = () => Math.min(preferred()[id], max());
  function change(value: number) {
    if (value === preferred()[id]) return;
    setPreferred(prev => ({ ...prev, [id]: value }));
  }
  function resize(value: number) {
    change(Math.max(min, Math.min(max(), Math.round(value))));
  }
  function save() {
    try { localStorage.setItem(key(id), String(preferred()[id])); } catch {}
  }

  let drag: { pointer: number; x: number; start: number; previous: number } | undefined;
  let handle!: HTMLDivElement;
  function finish(cancel = false) {
    if (!drag) return;
    const { pointer, previous } = drag;
    drag = undefined;
    if (cancel) change(previous);
    else save();
    if (handle.hasPointerCapture(pointer)) handle.releasePointerCapture(pointer);
    handle.classList.remove("dragging");
    document.body.classList.remove("resizing-pane");
  }
  function reset() {
    change(defaults[id]);
    save();
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && drag) finish(true);
    else if (drag || e.altKey || e.ctrlKey || e.metaKey) return;
    else if (e.key === "Enter") reset();
    else if (e.key === "Home") resize(min);
    else if (e.key === "End") resize(max());
    else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      const direction = (e.key === "ArrowRight") === left ? 1 : -1;
      resize(width() + direction * (e.shiftKey ? 40 : 10));
    } else return;
    e.preventDefault();
    e.stopPropagation();
    save();
  }

  createEffect(() => {
    const show = !p.hidden;
    if (!show) finish(true);
    setVisible(prev => ({ ...prev, [id]: show }));
  });
  onMount(() => {
    const update = () => setViewport(window.innerWidth);
    const cancel = () => finish(true);
    window.addEventListener("resize", update);
    window.addEventListener("blur", cancel);
    onCleanup(() => {
      cancel();
      window.removeEventListener("resize", update);
      window.removeEventListener("blur", cancel);
    });
  });

  return (
    <aside id={id} aria-label={p.label} hidden={p.hidden} style={{ "--pane-width": width() + "px" }}>
      <div
        class="pane-resizer" role="separator" tabindex="0" ref={handle}
        aria-label={"Resize " + p.label} aria-controls={id} aria-orientation="vertical"
        aria-valuemin={min} aria-valuemax={max()} aria-valuenow={width()} aria-valuetext={width() + " pixels"}
        title="Drag or use arrow keys to resize. Double-click or press Enter to reset."
        onKeyDown={onKey}
        onDblClick={reset}
        onPointerDown={e => {
          if (e.button !== 0 || !e.isPrimary || drag) return;
          e.preventDefault();
          handle.focus({ preventScroll: true });
          handle.setPointerCapture(e.pointerId);
          drag = { pointer: e.pointerId, x: e.clientX, start: width(), previous: preferred()[id] };
          handle.classList.add("dragging");
          document.body.classList.add("resizing-pane");
        }}
        onPointerMove={e => {
          if (drag?.pointer === e.pointerId) resize(drag.start + (e.clientX - drag.x) * (left ? 1 : -1));
        }}
        onPointerUp={e => { if (drag?.pointer === e.pointerId) finish(); }}
        onPointerCancel={e => { if (drag?.pointer === e.pointerId) finish(true); }}
        onLostPointerCapture={e => { if (drag?.pointer === e.pointerId) finish(); }}
      />
      {p.children}
    </aside>
  );
}
