import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { codexUsage, connected, engines, quotaOnline, send } from "../store";
import { countdown, duration, quotaStatus } from "../quota";
import type { QuotaWindow } from "../types";
import { Icon } from "./icons";

const local = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "long" });

function UsageWindow(p: { window: QuotaWindow; slot: string; now: number }) {
  const expired = () => p.window.reset !== null && p.window.reset <= p.now;
  return (
    <div class="quota-window">
      <div>
        <strong>{duration(p.window, p.slot)}</strong>
        <span>{expired() ? "Awaiting update" : `${p.window.used}% used / ${100 - p.window.used}% remaining`}</span>
      </div>
      <Show when={!expired()}>
        <span class="quota-track" aria-hidden="true"><span style={{ width: p.window.used + "%" }} /></span>
      </Show>
      <p>
        {p.window.reset === null ? "Reset time unavailable" : expired()
          ? "Scheduled reset passed at " + local(p.window.reset)
          : "Resets in " + countdown(p.window.reset, p.now) + " at " + local(p.window.reset)}
      </p>
    </div>
  );
}

export function AccountUsage() {
  const engine = createMemo(() => engines().find((e) => e.name === "codex"));
  const [now, setNow] = createSignal(Date.now());
  let details!: HTMLDialogElement;
  createEffect(() => {
    if (!engine()?.available || !connected() || !quotaOnline()) return;
    // Only renew interest while visible. All tabs share one host-side cache.
    const watch = () => {
      if (!document.hidden) {
        setNow(Date.now());
        send({ op: "codex_usage_watch" });
      }
    };
    watch();
    const timer = window.setInterval(watch, 240_000);
    document.addEventListener("visibilitychange", watch);
    onCleanup(() => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", watch);
    });
  });
  createEffect(() => {
    if (!codexUsage()?.pools.length) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    onCleanup(() => clearInterval(timer));
  });

  const status = () => quotaStatus(codexUsage(), quotaOnline() && connected(), now(), !!engine()?.available);
  const pool = () => codexUsage()?.pools[0];
  const first = () => pool()?.primary ?? pool()?.secondary;
  const period = () => {
    const w = first();
    return w ? duration(w, "") : "";
  };
  const headline = () => {
    const w = first();
    if (status() || !w) return status();
    return w.reset !== null && w.reset <= now() ? "Awaiting update" : "";
  };
  const remaining = () => countdown(first()?.reset ?? null, now());
  const label = () => {
    const name = pool()?.label;
    return !name || name.toLowerCase() === "codex" ? "Codex" : "Codex / " + name;
  };
  const description = () => label() + " account usage, " + (headline() ||
    `${period() ? period() + ", " : ""}${first()?.used}% used, ${remaining() ? "resets in " + remaining() : "reset time unavailable"}`);
  return (
    <Show when={engine()}>
      <button
        type="button" class="quota-button" aria-haspopup="dialog" aria-label={description()} title={description()}
        onClick={() => details.showModal()}
      >
        <span class="quota-name">{label()}</span>
        <Show when={!headline()} fallback={<span>{headline()}</span>}>
          <Show when={period()}><span>{period()}</span></Show>
          <span class="quota-track" aria-hidden="true"><span style={{ width: first()!.used + "%" }} /></span>
          <strong>{first()!.used}% used</strong>
          <Icon name="clock" />
          <span><Show when={remaining()} fallback="Reset unknown"><span class="quota-prefix">Resets in </span>{remaining()}</Show></span>
        </Show>
      </button>
      <dialog class="quota-dialog" aria-labelledby="quota-title" ref={details}>
        <header>
          <h2 id="quota-title">Codex account usage</h2>
          <button type="button" class="icon-btn" aria-label="Close usage details" onClick={() => details.close()}><Icon name="x" /></button>
        </header>
        <p>Shared across chats for the console's ChatGPT login. Each chat has a separate context meter.</p>
        <Show when={status()}>
          <p class="quota-note">
            {status() === "Offline" ? "Disconnected. Any values below are from the last check." :
              status() === "Stale" ? "Usage is stale. The last reported values are shown below." :
              status() === "Checking" ? "Checking subscription usage..." :
              "Usage unavailable. The Codex CLI may be offline, signed out or unable to report subscription limits."}
          </p>
        </Show>
        <Show when={codexUsage()?.allowed === false}>
          <p class="quota-note">Codex reported that included usage was unavailable at the last check.</p>
        </Show>
        <For each={codexUsage()?.pools}>{(group) => (
          <section>
            <h3>{group.label}</h3>
            <Show when={group.primary}>{(w) => <UsageWindow window={w()} slot="Primary" now={now()} />}</Show>
            <Show when={group.secondary}>{(w) => <UsageWindow window={w()} slot="Secondary" now={now()} />}</Show>
          </section>
        )}</For>
        <Show when={codexUsage()?.checkedAt}>{(time) => <p class="quota-asof">Last checked {local(time())}</p>}</Show>
      </dialog>
    </Show>
  );
}
