// Settings > Updates: channel, daily auto-update and its time, check now / update now, the
// running build and what an available update brings. Also the update card in Main's chat.
import { createSignal, For, Show } from "solid-js";
import { connected, send, updateStatus, upgrading } from "../store";
import { keptFlag, setKeptFlag } from "../kept";
import type { Ev } from "../types";
import { buildLine, cardHeadline, CHANNEL_LABEL, statusText } from "../updates";
import { Icon } from "./icons";

let dialog!: HTMLDialogElement;
// Count broadcasts can repeat an old result before the fresh check finishes.
const [previousCheck, setPreviousCheck] = createSignal<number>();
function check() {
  setPreviousCheck(updateStatus()?.last_check);
  send({ op: "update_check" });
}

export function openUpgrade() {
  dialog.showModal();
  const s = updateStatus();
  if (connected() && !upgrading() && !["waiting", "checking", "downloading"].includes(s?.status ?? "")) check();
  else if (connected()) send({ op: "update_get" });
}

export function UpgradeDialog() {
  const s = updateStatus;
  const waiting = () => s()?.status === "waiting";
  const checking = () => previousCheck() !== undefined && previousCheck() === s()?.last_check
    && !waiting() && !upgrading() && s()?.status !== "downloading";
  const restart = () => !s()?.available;
  const confirm = (now: boolean) => send({ op: restart() ? "update_restart" : "update_install", now });
  const busy = () => upgrading() || !connected() || ["checking", "downloading"].includes(s()?.status ?? "");
  const active = () => s()?.active ?? 0;
  const held = () => s()?.held ?? 0;
  const set = (patch: Record<string, unknown>) => send({ op: "update_settings", ...patch });
  const progress = () => {
    if (!connected()) return "Restarting services. Reconnecting automatically\u2026";
    if (checking() && s()?.status !== "checking") return "Checking for updates…";
    if (s()?.recovering) return "Checking the new host and restoring chats\u2026";
    if (waiting()) return held() ? "Waiting for decisions" : s()?.now ? "Preparing to restart" : "Waiting for agents to finish";
    return statusText(s());
  };
  return (
    <dialog id="dlg-upgrade" ref={dialog} aria-labelledby="upgrade-title">
      <div class="up-head">
        <span class="up-icon"><Icon name="restart" /></span>
        <h2 id="upgrade-title">Restart Agent Console</h2>
        <span class="grow" />
        <button type="button" class="icon-btn" aria-label="Close restart" onClick={() => dialog.close()}><Icon name="x" /></button>
      </div>
      <div id="updates" class="updates">
        <div class="up-line">
          <div class="seg-group" role="radiogroup" aria-label="Update channel">
            <For each={["stable", "nightly"]}>{c => (
              <button type="button" role="radio" id={"up-channel-" + c} disabled={busy() || waiting()}
                aria-checked={s()?.settings.channel === c} class={"seg-opt" + (s()?.settings.channel === c ? " sel" : "")}
                onClick={() => { set({ channel: c }); check(); }}>{CHANNEL_LABEL[c]}</button>
            )}</For>
          </div>
          <button type="button" class="btn small" id="up-check" disabled={busy() || waiting()} onClick={check}>Check now</button>
        </div>
        <div class="up-versions">
          <div class="up-version"><span>Running</span><strong id="up-current">{buildLine(s()?.current)}</strong></div>
          <Show when={!checking() && s()?.available}>{a => (
            <div class="up-version" id="up-available"><span>Available</span><strong>{buildLine(a().build)}</strong></div>
          )}</Show>
        </div>
        <Show when={!checking() && s()?.available?.changes.length}>
          <details class="up-notes">
            <summary>What changed</summary>
            <ul class="up-changes"><For each={s()?.available?.changes.slice(0, 12)}>{c => <li>{c}</li>}</For></ul>
          </details>
        </Show>
        <div role="status" class={"up-status " + (s()?.status ?? "")}>
          <Show when={busy() || checking()}><progress aria-label="Restart in progress" /></Show>
          <span id="up-status">{progress()}</span>
        </div>
        <Show when={connected() && !s()?.supports_restart}>
          <p>This engine host can’t restart the current version. Install an available upgrade, or stop both services and start the updated console manually.</p>
        </Show>
        <Show when={!checking() && !upgrading() && (s()?.available || (s()?.supports_restart && ["waiting", "up_to_date", "error"].includes(s()?.status ?? "")))}>
          <div class="up-plan">
            <strong><Icon name="clock" /> {active() ? active() + (active() === 1 ? " agent is working" : " agents are working") : "All agents are idle"}</strong>
            <Show when={restart() && s()?.status === "error"}><p>The latest version is unverified. Restarting will use the installed version.</p></Show>
            <p>Agent Console will back up state, {restart() ? "" : "install the update, "}restart the web server and engine host, then reconnect your chats.</p>
            <Show when={active()}><p>Restarting now interrupts active turns. Agents resume from saved context before processing queued messages. Running tools may stop.</p></Show>
            <Show when={held()}><p>Pending decisions ({held()}) must be resolved first. No approvals are granted automatically.</p></Show>
            <Show when={!s()?.can_apply}><p>Restart requires a fixed web port and a local, bundled engine host.</p></Show>
            <div class="dlg-actions">
              <Show when={waiting()} fallback={
                <Show when={active()}><button id="up-wait" type="button" class="btn" disabled={busy() || !s()?.can_apply} onClick={() => confirm(false)}>Wait until idle</button></Show>
              }>
                <button id="up-cancel" type="button" class="btn" onClick={() => send({op:"update_cancel"})}>Cancel {restart() ? "restart" : "upgrade"}</button>
              </Show>
              <Show when={!waiting() || !s()?.now}>
                <button type="button" class="btn primary" id="up-install" disabled={busy() || !!held() || !s()?.can_apply}
                  onClick={() => confirm(active() > 0)}>{restart() ? "Restart now" : "Update and restart"}</button>
              </Show>
            </div>
          </div>
        </Show>
        <div class="up-line up-schedule">
          <label class="check"><input type="checkbox" id="up-auto" disabled={busy() || waiting()} checked={s()?.settings.auto ?? true} onChange={e => set({auto:e.currentTarget.checked})} /> Auto-upgrade when idle</label>
          <input type="time" aria-label="Daily upgrade time" id="up-time" value={s()?.settings.time ?? "04:00"} disabled={busy() || waiting() || !s()?.settings.auto} onChange={e => set({time:e.currentTarget.value})} />
        </div>
      </div>
    </dialog>
  );
}

/** After an update (or a rollback, or a failed check): a small card in Main's chat. */
export function UpdateCard(p: { ev: Ev }) {
  const k = "update:" + p.ev.seq;
  const open = () => keptFlag(k);
  const setOpen = (v: boolean) => setKeptFlag(k, v);
  const ok = () => p.ev.state === "updated" || p.ev.state === "restarted";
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
