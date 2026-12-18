// Settings > Updates: channel, daily auto-update and its time, check now / update now, the
// running build and what an available update brings. Also the update card in Main's chat.
import { For, Show } from "solid-js";
import { send, updateStatus } from "../store";
import { keptFlag, setKeptFlag } from "../kept";
import type { Ev } from "../types";
import { buildLine, cardHeadline, CHANNEL_LABEL, statusText } from "../updates";
import { Icon } from "./icons";

export function UpdatesSection() {
  const s = updateStatus;
  const busy = () => ["checking", "downloading", "applying"].includes(s()?.status ?? "");
  const set = (patch: Record<string, unknown>) => send({ op: "update_settings", ...patch });
  return (
    <div id="updates" class="updates">
      <div class="up-current">
        <span class="lbl">Running</span>
        <span id="up-current">{buildLine(s()?.current)}</span>
      </div>
      <div class="row2">
        <label>
          Channel
          <div class="seg-group" role="radiogroup" aria-label="Update channel">
            <For each={["stable", "nightly"]}>
              {(c) => (
                <button
                  type="button"
                  role="radio"
                  id={`up-channel-${c}`}
                  aria-checked={s()?.settings.channel === c}
                  class={"seg-opt" + (s()?.settings.channel === c ? " sel" : "")}
                  onClick={() => set({ channel: c })}
                  title={c === "stable" ? "Releases from main (version tags)" : "Built from the nightly branch every time it changes"}
                >
                  {CHANNEL_LABEL[c]}
                </button>
              )}
            </For>
          </div>
        </label>
        <label class="up-time">
          Daily at
          <input type="time" id="up-time" value={s()?.settings.time ?? "04:00"} disabled={!s()?.settings.auto} onChange={(e) => set({ time: e.currentTarget.value })} />
        </label>
      </div>
      <label class="check">
        <input type="checkbox" id="up-auto" checked={s()?.settings.auto ?? true} onChange={(e) => set({ auto: e.currentTarget.checked })} /> Update automatically every day
      </label>
      <div class={"up-status " + (s()?.status ?? "")}>
        <span id="up-status">{statusText(s())}</span>
        <span class="grow" />
        <Show when={s()?.available && s()?.status !== "applying"}>
          <button type="button" class="btn small primary" id="up-install" disabled={busy() || !s()?.can_apply} onClick={() => send({ op: "update_install" })} title={s()?.can_apply ? "" : "This console was started without a fixed PORT and cannot restart itself"}>
            Update now
          </button>
        </Show>
        <button type="button" class="btn small" id="up-check" disabled={busy()} onClick={() => send({ op: "update_check" })}>
          Check now
        </button>
      </div>
      <Show when={s()?.available}>
        <div class="up-avail" id="up-available">
          <div>
            <b>{buildLine(s()!.available!.build)}</b>
            <span class="hint">{s()!.available!.how === "source" ? " · built from source (no prebuilt download for this computer)" : " · prebuilt download, checksum verified"}</span>
          </div>
          <ul class="up-changes">
            <For each={s()!.available!.changes.slice(0, 12)} fallback={<li class="hint">No change list.</li>}>
              {(c) => <li>{c}</li>}
            </For>
          </ul>
        </div>
      </Show>
      <p class="hint">Updates install when no agent is in a turn; agents, chats, routines and skills stay. If the new build does not start, the old one is put back.</p>
    </div>
  );
}

/** After an update (or a rollback, or a failed check): a small card in Main's chat. */
export function UpdateCard(p: { ev: Ev }) {
  const k = "update:" + p.ev.seq;
  const open = () => keptFlag(k);
  const setOpen = (v: boolean) => setKeptFlag(k, v);
  const ok = () => p.ev.state === "updated";
  const changes = () => (p.ev.changes as string[] | undefined) ?? [];
  return (
    <div class={"row slim update-card " + String(p.ev.state ?? "")} data-seq={p.ev.seq} data-state={String(p.ev.state ?? "")}>
      <span class={"slim-ic " + (ok() ? "ok" : "bad")}>
        <Icon name={ok() ? "up" : "st-failed"} />
      </span>
      <span class="what">
        <b>{cardHeadline(p.ev)}</b>
        <Show when={!ok() && p.ev.message}>{` · ${String(p.ev.message)}`}</Show>
      </span>
      <Show when={changes().length}>
        <button type="button" class="more" onClick={() => setOpen(!open())}>
          {open() ? "Hide changes" : "Changes"}
        </button>
      </Show>
      <Show when={open()}>
        <ul class="up-changes">
          <For each={changes()}>{(c) => <li>{c}</li>}</For>
        </ul>
      </Show>
    </div>
  );
}
