import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { antigravityUsage, codexUsage, connected, engines, quotaOnline, send } from "../store";
import { countdown, duration, quotaStatus, ringWindow } from "../quota";
import type { QuotaWindow } from "../types";
import { Icon } from "./icons";

const local = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "long" });
const providers = [
  { id: "codex", name: "Codex", usage: codexUsage },
  { id: "antigravity", name: "Google Antigravity", usage: antigravityUsage },
] as const;
type Provider = typeof providers[number];

function Mark(p: { provider: Provider }) {
  return (
    <svg class="quota-mark" viewBox="-13 -13 26 26" aria-hidden="true">
      <Show when={p.provider.id === "codex"} fallback={
        <path fill="currentColor" d="M0-13Q1-2 13 0Q1 2 0 13Q-1 2-13 0Q-1-2 0-13Z" />
      }>
        <g fill="none" stroke="currentColor" stroke-width="1.85" stroke-linejoin="round" stroke-linecap="round">
          <For each={[0, 60, 120, 180, 240, 300]}>{(angle) =>
            <path transform={`rotate(${angle})`} d="M-3.5 2.02V-5.78L1.4-8.61A6 6 0 0 1 9.85-.9" />
          }</For>
        </g>
      </Show>
    </svg>
  );
}

function remaining(w: QuotaWindow) {
  return 100 - w.used;
}

// Match the context meter's 70% and 90% used thresholds.
function level(w: QuotaWindow | undefined) {
  if (!w) return;
  const left = remaining(w);
  return left <= 10 ? "critical" : left <= 30 ? "low" : undefined;
}

function UsageWindow(p: { window: QuotaWindow; slot: string; now: number; selected: boolean }) {
  const expired = () => p.window.reset !== null && p.window.reset <= p.now;
  return (
    <div class="quota-window" data-level={expired() ? undefined : level(p.window)}>
      <div>
        <strong>{duration(p.window, p.slot)}<Show when={p.selected}><span class="quota-source">Ring</span></Show></strong>
        <Show when={!expired()} fallback={<span>Awaiting update</span>}>
          <span class="quota-track" aria-hidden="true"><span style={{ width: remaining(p.window) + "%" }} /></span>
          <span><b>{remaining(p.window)}% left</b> · {p.window.used}% used</span>
        </Show>
      </div>
      <p>
        {p.window.reset === null ? "Reset time unavailable" : expired()
          ? "Scheduled reset passed at " + local(p.window.reset)
          : "Resets in " + countdown(p.window.reset, p.now) + " at " + local(p.window.reset)}
      </p>
    </div>
  );
}

function ProviderUsage(p: { provider: Provider; now: number; open: boolean; show: () => void; hide: () => void }) {
  const { id, name, usage } = p.provider;
  const engine = createMemo(() => engines().find((e) => e.name === id));
  // The agy usage command is independent of availability of the model catalog.
  const enabled = () => !!engine() && (id === "antigravity" || !!engine()?.available);
  const online = () => quotaOnline() && connected();
  createEffect(() => {
    if (!enabled() || !online()) return;
    const watch = () => {
      if (!document.hidden) send({ op: id + "_usage_watch" });
    };
    watch();
    const timer = window.setInterval(watch, 240_000);
    document.addEventListener("visibilitychange", watch);
    onCleanup(() => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", watch);
    });
  });

  const status = createMemo(() => quotaStatus(usage(), online(), p.now, enabled()));
  const ring = createMemo(() => status() ? undefined : ringWindow(usage(), p.now));
  const headline = () => {
    const w = ring();
    const pool = usage()?.pools[0];
    if (!w || !pool) return status() || "Awaiting update";
    return `${remaining(w)}% left, ${pool.label}, ${duration(w, w === pool.primary ? "Primary" : "Secondary")}`;
  };

  let root!: HTMLDivElement;
  let button!: HTMLButtonElement;
  let pinned = false;
  let leaveTimer: number | undefined;
  const close = (refocus = false) => {
    if (refocus) button.focus({ preventScroll: true });
    p.hide();
  };
  const cancelLeave = () => clearTimeout(leaveTimer);
  const leave = () => {
    cancelLeave();
    leaveTimer = window.setTimeout(() => {
      if (!pinned && root && !root.contains(document.activeElement)) close();
    }, 160);
  };
  onCleanup(cancelLeave);
  createEffect(() => {
    if (!p.open) return;
    const outside = (e: Event) => {
      if (!root.contains(e.target as Node)) close();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") close(root.contains(document.activeElement));
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", escape);
    onCleanup(() => {
      pinned = false;
      cancelLeave();
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", escape);
    });
  });
  const position = (panel: HTMLDivElement) => {
    const place = () => {
      const rect = button.getBoundingClientRect();
      const top = rect.bottom + 5;
      panel.style.top = top + "px";
      panel.style.maxHeight = Math.max(0, innerHeight - top - 8) + "px";
      panel.style.left = Math.max(8, Math.min(rect.right - panel.offsetWidth, innerWidth - panel.offsetWidth - 8)) + "px";
    };
    queueMicrotask(place);
    window.addEventListener("resize", place);
    onCleanup(() => window.removeEventListener("resize", place));
  };

  return (
    <Show when={engine()}>
      <div ref={root} class={"quota-provider " + id} onPointerEnter={cancelLeave} onPointerLeave={leave}>
        <button
          ref={button} type="button" class="quota-button" aria-haspopup="dialog" aria-expanded={p.open}
          aria-controls={p.open ? id + "-usage" : undefined} aria-label={name + " account usage, " + headline()}
          onPointerEnter={(e) => { if (e.pointerType !== "touch") p.show(); }}
          onFocus={p.show}
          onClick={() => {
            if (pinned) close();
            else {
              pinned = true;
              p.show();
            }
          }}
        >
          <svg class="quota-ring" data-level={level(ring())} viewBox="0 0 28 28" aria-hidden="true">
            <circle cx="14" cy="14" r="12" class="quota-base" stroke-dasharray={ring() ? undefined : "2 3"} />
            <Show when={ring()}>{(w) =>
              <circle cx="14" cy="14" r="12" pathLength="100" transform="rotate(-90 14 14)" stroke-dasharray={remaining(w()) + " 100"} />
            }</Show>
          </svg>
          <Mark provider={p.provider} />
        </button>
        <Show when={p.open}>
          <div ref={position} id={id + "-usage"} class="quota-dialog" role="dialog" aria-label={name + " account usage"}>
            <header>
              <Mark provider={p.provider} />
              <h2>{name}</h2>
              <button type="button" class="icon-btn" aria-label="Close usage details" onClick={() => close(true)}><Icon name="x" /></button>
            </header>
            <Show when={!ring()}>
              <p class="quota-note">{headline()}{status() === "Offline" || status() === "Stale" ? " · Last reported values" : ""}</p>
            </Show>
            <Show when={usage()?.allowed === false}>
              <p class="quota-note">Included usage was unavailable at the last check.</p>
            </Show>
            <For each={usage()?.pools}>{(group) => (
              <section>
                <h3>{group.label}</h3>
                <Show when={group.primary}>{(w) => <UsageWindow window={w()} slot="Primary" now={p.now} selected={w() === ring()} />}</Show>
                <Show when={group.secondary}>{(w) => <UsageWindow window={w()} slot="Secondary" now={p.now} selected={w() === ring()} />}</Show>
              </section>
            )}</For>
            <Show when={usage()?.checkedAt}>{(time) => <p class="quota-asof">Last checked {local(time())}</p>}</Show>
          </div>
        </Show>
      </div>
    </Show>
  );
}

export function AccountUsage() {
  const [active, setActive] = createSignal<Provider>();
  const [now, setNow] = createSignal(Date.now());
  createEffect(() => {
    if (!providers.some((provider) => provider.usage()?.pools.length)) return;
    setNow(Date.now());
    const tick = () => setNow(Date.now());
    const timer = window.setInterval(tick, 1000);
    document.addEventListener("visibilitychange", tick);
    onCleanup(() => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", tick);
    });
  });
  return (
    <div class="quota-buttons">
      <For each={providers}>{(provider) =>
        <ProviderUsage provider={provider} now={now()} open={active() === provider}
          show={() => setActive(provider)} hide={() => { if (active() === provider) setActive(undefined); }} />
      }</For>
    </div>
  );
}
