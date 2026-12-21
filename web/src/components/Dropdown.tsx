import { createEffect, createMemo, createSignal, For, onCleanup, Show, type JSX } from "solid-js";
import { Icon } from "./icons";

/** One row of a dropdown. Rows with the same `group`, one after the other, share a heading. */
export interface DropItem {
  id: string;
  label: string;
  /** A short muted note on the right. */
  desc?: string;
  group?: string;
  current?: boolean;
  disabled?: boolean;
}

/**
 * The app's own select: a button that opens a dense, themed list (not the OS popup). Arrow keys, Home/End,
 * type-ahead, Enter to pick, Escape to close; the current row is ticked. `variant`: "field" is a bordered
 * field (settings and menus), "bar" is a status-bar button (its content is `label`). The list opens upward
 * when there is more room above.
 */
export function Dropdown(props: {
  id?: string;
  class?: string;
  title?: string;
  label: JSX.Element;
  items: DropItem[];
  search?: string;
  onPick: (id: string) => void;
  disabled?: boolean;
  variant?: "field" | "bar";
  /** Minimum width of the list in px. */
  width?: number;
  /** Open to the left of the button's right edge (status bar) instead of its left edge. */
  right?: boolean;
}) {
  const [open, setOpen] = createSignal(false);
  const [active, setActive] = createSignal(-1);
  const [pos, setPos] = createSignal<JSX.CSSProperties>({});
  const [query, setQuery] = createSignal("");
  const items = createMemo(() => {
    const words = query().toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return props.items;
    return props.items.filter((item) => words.every((word) => item.label.toLowerCase().includes(word)));
  });
  let btn!: HTMLButtonElement;
  let list: HTMLDivElement | undefined;
  let root!: HTMLSpanElement;
  const ok = (i: number) => i >= 0 && i < items().length && !items()[i].disabled;
  const firstOk = (from: number, dir: 1 | -1) => {
    for (let i = from; i >= 0 && i < items().length; i += dir) if (ok(i)) return i;
    return -1;
  };
  const close = (refocus = false) => {
    setOpen(false);
    if (refocus) btn.focus();
  };
  const openMenu = () => {
    setQuery("");
    if (props.disabled || !items().length) return;
    const r = btn.getBoundingClientRect();
    const width = Math.min(innerWidth - 16, Math.max(props.width ?? 220, r.width, props.search ? 380 : 0));
    const below = innerHeight - r.bottom - 8;
    const above = r.top - 8;
    const up = below < 260 && above > below;
    const left = Math.max(8, Math.min(props.right ? r.right - width : r.left, innerWidth - width - 8));
    setPos({ left: left + "px", "min-width": width + "px", "max-height": Math.max(120, Math.min(360, up ? above : below)) + "px", ...(up ? { bottom: innerHeight - r.top + 4 + "px" } : { top: r.bottom + 4 + "px" }) });
    const cur = items().findIndex((x) => x.current);
    setActive(ok(cur) ? cur : firstOk(0, 1));
    setOpen(true);
    queueMicrotask(() => list?.querySelector<HTMLElement>("input, [role=listbox]")?.focus({ preventScroll: true }));
  };
  const pick = (i: number) => {
    if (!ok(i)) return;
    const item = items()[i];
    close(true);
    if (!item.current) props.onPick(item.id);
  };
  createEffect(() => {
    if (!open()) return;
    const down = (e: PointerEvent) => {
      if (!root.contains(e.target as Node)) close();
    };
    const away = () => close();
    document.addEventListener("pointerdown", down, true);
    addEventListener("resize", away);
    addEventListener("blur", away);
    onCleanup(() => {
      document.removeEventListener("pointerdown", down, true);
      removeEventListener("resize", away);
      removeEventListener("blur", away);
    });
  });
  createEffect(() => {
    const a = active();
    if (open() && list) list.querySelector(`[data-i="${a}"]`)?.scrollIntoView({ block: "nearest" });
  });
  const onListKey = (e: KeyboardEvent) => {
    if (props.search && !["ArrowDown", "ArrowUp", "Enter", "Escape", "Tab"].includes(e.key)) return;
    const n = items().length;
    if (e.key === "ArrowDown") setActive(firstOk(active() + 1, 1) >= 0 ? firstOk(active() + 1, 1) : firstOk(0, 1));
    else if (e.key === "ArrowUp") setActive(firstOk(active() - 1, -1) >= 0 ? firstOk(active() - 1, -1) : firstOk(n - 1, -1));
    else if (e.key === "Home") setActive(firstOk(0, 1));
    else if (e.key === "End") setActive(firstOk(n - 1, -1));
    else if (e.key === "Enter" || e.key === " ") pick(active());
    else if (e.key === "Escape") close(true);
    else if (e.key === "Tab") { close(true); return; }
    else if (e.key.length === 1 && /\S/.test(e.key)) {
      const ch = e.key.toLowerCase();
      const order = [...items().keys()];
      const from = order.slice(active() + 1).concat(order.slice(0, active() + 1));
      const hit = from.find((i) => ok(i) && items()[i].label.toLowerCase().startsWith(ch));
      if (hit !== undefined) setActive(hit);
      else return;
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  const heading = (i: number) => items()[i].group && items()[i].group !== items()[i - 1]?.group;
  return (
    <span class="dd" ref={root}>
      <button
        id={props.id}
        ref={btn}
        type="button"
        class={"dd-btn " + (props.variant === "bar" ? "sb-btn" : "dd-field") + (props.class ? " " + props.class : "")}
        title={props.title}
        disabled={props.disabled}
        aria-haspopup="listbox"
        aria-expanded={open()}
        onClick={() => (open() ? close() : openMenu())}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            openMenu();
          }
        }}
      >
        {props.label}
        <Show when={props.variant !== "bar"}>
          <span class="dd-chev" aria-hidden="true" />
        </Show>
      </button>
      <Show when={open()}>
        <div class="dd-pop" ref={list} tabindex="-1" style={pos()} onKeyDown={onListKey}>
          <Show when={props.search}>
            <input
              class="dd-search"
              type="text"
              role="combobox"
              aria-label={props.search}
              aria-expanded="true"
              aria-controls={props.id + "-options"}
              aria-activedescendant={active() < 0 ? undefined : props.id + "-opt-" + active()}
              placeholder={props.search}
              autocomplete="off"
              onInput={(e) => {
                setQuery(e.currentTarget.value);
                setActive(firstOk(0, 1));
                if (list) list.scrollTop = 0;
              }}
            />
            <Show when={!items().length}><div class="dd-group" role="status">No matching models</div></Show>
          </Show>
          <div id={props.id && props.id + "-options"} role="listbox" tabindex="-1" aria-activedescendant={active() < 0 ? undefined : `${props.id ?? "dd"}-opt-${active()}`}>
            <For each={items()}>
              {(it, i) => (
                <>
                  <Show when={heading(i())}>
                    <div class="dd-group">{it.group}</div>
                  </Show>
                  <div
                    id={`${props.id ?? "dd"}-opt-${i()}`}
                    role="option"
                    class="dd-row"
                    classList={{ active: active() === i(), off: !!it.disabled, cur: !!it.current }}
                    data-i={i()}
                    aria-selected={!!it.current}
                    aria-disabled={!!it.disabled}
                    onPointerMove={() => !it.disabled && active() !== i() && setActive(i())}
                    onClick={() => pick(i())}
                  >
                    <span class="dd-ck">{it.current ? <Icon name="check" /> : null}</span>
                    <span class="dd-label">{it.label}</span>
                    <Show when={it.desc}>
                      <span class="dd-desc">{it.desc}</span>
                    </Show>
                  </div>
                </>
              )}
            </For>
          </div>
        </div>
      </Show>
    </span>
  );
}
