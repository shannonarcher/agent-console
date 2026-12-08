// Native <dialog> elements, as in the vanilla app (showModal gives focus trapping,
// Escape to close and inert background for free).
import { createSignal, For, Show } from "solid-js";
import { accentWarn, engines, expectNewAgent, health, notifySettings, send, setTheme, theme, tree } from "../store";
import { ago } from "../routines";
import { swatchColor, themeId, THEMES } from "../themes";
import type { Avatar } from "../types";
import { AvatarPicker, rulesOf } from "./Profile";

let dlgNew!: HTMLDialogElement;
let formNew!: HTMLFormElement;
let dlgSettings!: HTMLDialogElement;
let dlgConfirm!: HTMLDialogElement;

const [newTitle, setNewTitle] = createSignal("New agent");
const [isChild, setIsChild] = createSignal(false);

// The project folder last used for a new top-level agent (per browser).
const LAST_PROJECT = "ac.lastProject";
const lastProject = () => {
  try {
    return localStorage.getItem(LAST_PROJECT) || "";
  } catch {
    return "";
  }
};
/** Project folders agents already work on, most recent first (suggestions for the picker). */
const recentProjects = () => {
  const seen = new Set<string>();
  const out: string[] = [];
  const nodes = tree.order.map((id) => tree.nodes[id]).filter((n) => n && !n.readonly);
  nodes.sort((a, b) => (b.updated ?? b.created) - (a.updated ?? a.created));
  for (const n of nodes) {
    const p = n.project || n.cwd;
    if (p && !seen.has(p)) {
      seen.add(p);
      out.push(p);
    }
  }
  return out.slice(0, 12);
};
const [engineName, setEngineName] = createSignal("");
const [confirm, setConfirm] = createSignal({ title: "Are you sure?", text: "" });
let confirmOk: () => void = () => {};
const [newParent, setNewParent] = createSignal<string | null>(null);
/** The avatar picked in the New dialog (null: the agent's default one). */
const [newAvatar, setNewAvatar] = createSignal<Avatar | null>(null);
let newProfile!: HTMLDetailsElement;

const el = (name: string) => formNew.elements.namedItem(name) as HTMLInputElement;
const close = (e: MouseEvent) => (e.currentTarget as HTMLElement).closest("dialog")!.close();

/** Every model of the chosen engine, plus the parent's or the saved default if they are custom. */
const modelOptions = () => {
  const e = engines().find((x) => x.name === engineName());
  const parent = newParent() ? tree.nodes[newParent()!] : null;
  const t = theme();
  return [
    ...new Set([
      ...(e?.models ?? []),
      ...(parent && parent.engine === e?.name && parent.model ? [parent.model] : []),
      ...(e && e.name === t.default_engine && t.default_model ? [t.default_model] : []),
    ]),
  ];
};

function syncEngine(parentId: string | null) {
  const e = engines().find((x) => x.name === engineName());
  const parent = parentId ? tree.nodes[parentId] : null;
  const t = theme();
  el("model").value =
    parent && parent.engine === e?.name ? parent.model : e && e.name === t.default_engine && t.default_model ? t.default_model : e?.defaultModel || "";
}

export function openNewDialog(parentId: string | null) {
  const parent = parentId ? tree.nodes[parentId] : null;
  setNewParent(parentId);
  setNewTitle(parent ? `New child of "${parent.title}"` : "New agent");
  const t = theme();
  const preferred =
    parent?.engine ||
    engines().find((e) => e.available && e.name === t.default_engine)?.name ||
    engines().find((e) => e.available && e.name !== "mock")?.name ||
    "mock";
  setEngineName(preferred);
  el("engine").value = preferred;
  syncEngine(parentId);
  el("title").value = "";
  el("effort").value = t.default_effort || (parent ? "medium" : "low");
  el("mode").value = parent?.perm_mode || "auto";
  // A child works in a worktree of its parent's folder unless another is named.
  setIsChild(!!parent);
  // a top-level agent is the main bot by default only while there is none
  const main = formNew.elements.namedItem("main") as HTMLInputElement | null;
  if (main) main.checked = !tree.order.some((id) => tree.nodes[id]?.main);
  el("cwd").value = parent ? "" : lastProject();
  const gitInit = formNew.elements.namedItem("git_init") as HTMLInputElement | null;
  if (gitInit) gitInit.checked = true;
  el("prompt").value = "";
  for (const k of ["persona", "instructions", "rules"]) el(k).value = "";
  setNewAvatar(null);
  newProfile.open = false;
  dlgNew.showModal();
  el("title").focus();
}

export function confirmDialog(title: string, text: string, ok: () => void) {
  setConfirm({ title, text });
  confirmOk = ok;
  dlgConfirm.showModal();
}

export function openSettings() {
  setSwatches(swatches() ?? computeSwatches());
  const accent = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim();
  const input = dlgSettings.querySelector<HTMLInputElement>("#set-accent")!;
  if (/^#[0-9a-f]{6}$/i.test(accent)) input.value = accent;
  dlgSettings.showModal();
}

// Swatch colors are read from themes.css once; presets do not change at run time.
const [swatches, setSwatches] = createSignal<Record<string, string> | null>(null);
function computeSwatches() {
  const out: Record<string, string> = {};
  for (const g of THEMES) for (const [id] of g.items) out[id] = swatchColor(id);
  return out;
}

/** Settings > Engines: each engine CLI's login and connectors (checked on start and hourly). */
function EngineHealthList() {
  const list = () => engines().filter((e) => e.name !== "mock");
  const of = (name: string) => health().find((h) => h.engine === name);
  const login = (name: string) => {
    const h = of(name);
    if (!h) return "not checked yet";
    if (h.error) return h.error;
    if (h.logged_in === false) return "not signed in";
    if (h.logged_in == null) return "login state not reported by the CLI";
    const plan = [h.plan, h.method].filter(Boolean).join(", ");
    return `signed in${h.account ? ` as ${h.account}` : ""}${plan ? ` (${plan})` : ""}`;
  };
  const expiry = (h: { expires?: number | null } | undefined) => {
    if (!h?.expires) return "";
    const left = h.expires - Date.now();
    return left <= 0 ? "login expired" : `login expires ${new Date(h.expires).toLocaleString()}`;
  };
  const bad = (name: string) => {
    const h = of(name);
    return !!h && (h.logged_in === false || !!h.error || (!!h.expires && h.expires - Date.now() < 3 * 86_400_000));
  };
  return (
    <Show when={list().length}>
      <div id="engine-health">
        <div class="sec">Engines</div>
        <For each={list()}>
          {(e) => (
            <div class="eng-health" data-engine={e.name}>
              <div class="eng-line">
                <b>{e.label}</b>
                <span class={"hint" + (bad(e.name) ? " warn" : "")}>{e.available ? login(e.name) : "CLI not found"}</span>
              </div>
              <Show when={expiry(of(e.name))}>
                <div class={"hint" + (bad(e.name) ? " warn" : "")}>{expiry(of(e.name))}</div>
              </Show>
              <Show when={of(e.name)?.connectors?.length}>
                <div class="eng-conns">
                  <For each={of(e.name)!.connectors!}>
                    {(c) => (
                      <span class={"pill " + (c.state === "ok" ? "done" : c.state === "needs_auth" || c.state === "failed" ? "failed" : "")} title={c.status}>
                        {c.name}
                        {c.state === "ok" ? "" : ` · ${c.status}`}
                      </span>
                    )}
                  </For>
                </div>
              </Show>
              <Show when={of(e.name)?.note}>
                <div class="hint">{of(e.name)!.note}</div>
              </Show>
              <Show when={e.warning}>
                <div class="hint warn">{e.warning}</div>
              </Show>
              <Show when={of(e.name)}>
                <div class="hint">{`checked ${ago(of(e.name)!.checked)}`}</div>
              </Show>
            </div>
          )}
        </For>
        <div class="dlg-actions">
          <button type="button" class="btn small" id="btn-health-check" onClick={() => send({ op: "health_check" })}>
            Check now
          </button>
        </div>
      </div>
    </Show>
  );
}

/** Settings > Notifications: a desktop notification and/or a webhook POST for routine reports
 * and agents waiting on you. Off by default; the saved webhook URL is never shown again. */
function Notifications() {
  let url!: HTMLInputElement;
  const n = notifySettings;
  const save = (s: Record<string, unknown>) => send({ op: "notify_save", settings: s });
  return (
    <div id="notify-settings">
      <div class="sec">Notifications</div>
      <label class="check">
        <input type="checkbox" id="notify-desktop" checked={n().desktop} onChange={(e) => save({ desktop: e.currentTarget.checked })} /> Desktop notification
      </label>
      <div class="row2">
        <label>
          Webhook URL{" "}
          <input
            ref={url}
            id="notify-webhook"
            type="text"
            inputmode="url"
            autocomplete="off"
            spellcheck={false}
            placeholder={n().webhook ? `saved: ${n().webhook}` : "https://hooks.slack.com/services/..."}
          />
        </label>
      </div>
      <div class="dlg-actions notify-acts">
        <button
          type="button"
          class="btn small"
          id="btn-notify-save"
          onClick={() => {
            if (url.value.trim()) save({ webhook: url.value.trim() });
            url.value = "";
          }}
        >
          Save URL
        </button>
        <Show when={n().webhook}>
          <button type="button" class="btn small ghost" onClick={() => save({ webhook: "" })}>
            Remove URL
          </button>
        </Show>
        <span class="grow" />
        <button type="button" class="btn small" id="btn-notify-test" disabled={!n().desktop && !n().webhook} onClick={() => send({ op: "notify_test" })}>
          Send a test
        </button>
      </div>
      <div class="row2">
        <label class="check">
          <input type="checkbox" checked={n().reports} onChange={(e) => save({ reports: e.currentTarget.checked })} /> Routine reports
        </label>
        <label class="check">
          <input type="checkbox" checked={n().needs_you} onChange={(e) => save({ needs_you: e.currentTarget.checked })} /> An agent needs you
        </label>
      </div>
      <p class="hint">Off unless one is on. The webhook gets a JSON POST with a one-line summary and a link to the chat (Slack and Discord read it as is). The URL is kept on this machine and not shown again.</p>
    </div>
  );
}

export function Dialogs() {
  // the default engine's models, plus the saved default if it is a custom one
  const defaultModels = () => {
    const t = theme();
    const e = engines().find((x) => x.name === t.default_engine);
    return [...new Set([...(e?.models ?? []), ...(t.default_model ? [t.default_model] : [])])];
  };
  const eng = () => engines().find((x) => x.name === engineName());
  const note = () => {
    const e = eng();
    return e?.available ? (e.name === "mock" ? "Mock streams a scripted answer; no keys, no cost." : `Runs ${e.note || e.label} as a child process with its own login.`) : e?.note || "";
  };
  return (
    <>
      <dialog id="dlg-new" ref={dlgNew}>
        <form
          method="dialog"
          id="form-new"
          ref={formNew}
          onSubmit={(e) => {
            e.preventDefault();
            // Optional: blank fields and no avatar picked leave the defaults (an avatar from the id).
            const profile = {
              persona: el("persona").value.trim(),
              instructions: el("instructions").value.trim(),
              rules: rulesOf(el("rules").value),
              ...(newAvatar() ? { avatar: newAvatar()! } : {}),
            };
            const custom = !!(newAvatar() || profile.persona || profile.instructions || profile.rules.length);
            send({
              op: "spawn",
              ...(custom ? { profile } : {}),
              parent: newParent(),
              engine: el("engine").value,
              model: el("model").value.trim(),
              effort: el("effort").value,
              title: el("title").value.trim(),
              cwd: el("cwd").value.trim(),
              mode: el("mode").value,
              prompt: el("prompt").value.trim(),
              main: !newParent() && !!el("main")?.checked,
              git_init: !!el("git_init")?.checked,
            });
            if (!newParent() && el("cwd").value.trim()) {
              try {
                localStorage.setItem(LAST_PROJECT, el("cwd").value.trim());
              } catch {}
            }
            dlgNew.close();
            // Open the new node when it arrives.
            expectNewAgent();
          }}
        >
          <h2 id="dlg-new-title">{newTitle()}</h2>
          <label>
            Title <input name="title" placeholder="e.g. Fix the rename bug" autocomplete="off" />
          </label>
          <div class="row2">
            <label>
              Engine{" "}
              <span class="select">
                <select
                  name="engine"
                  id="new-engine"
                  onChange={(e) => {
                    setEngineName(e.currentTarget.value);
                    syncEngine(newParent());
                  }}
                >
                  <For each={engines()}>
                    {(e) => (
                      <option value={e.name}>
                        {e.label}
                        {e.available ? "" : " (not found)"}
                      </option>
                    )}
                  </For>
                </select>
              </span>
            </label>
            <label>
              Model{" "}
              <span class="select">
                <select name="model">
                  <For each={modelOptions()}>{(m) => <option value={m}>{m}</option>}</For>
                </select>
              </span>
            </label>
          </div>
          <div class="row2">
            <label>
              Effort{" "}
              <span class="select">
                <select name="effort">
                  <option value="low">low</option>
                  <option value="medium">medium</option>
                  <option value="high">high</option>
                </select>
              </span>
            </label>
            <label>
              Approvals{" "}
              <span class="select">
                <select name="mode">
                  <option value="auto">auto (console answers)</option>
                  <option value="ask">ask me</option>
                </select>
              </span>
            </label>
          </div>
          <div class="row2">
            <label>
              Project folder{" "}
              <input
                name="cwd"
                list="project-list"
                autocomplete="off"
                spellcheck={false}
                placeholder={isChild() ? "the parent's folder" : "empty: a new project folder"}
              />
              <datalist id="project-list">
                <For each={recentProjects()}>{(p) => <option value={p} />}</For>
              </datalist>
            </label>
          </div>
          <label class="check" title="A folder that already has files always gets a git worktree of its own. A new or empty folder is used as it is; with this on it is git-initialised first, so children can work in worktrees of it.">
            <input type="checkbox" name="git_init" id="new-git-init" checked /> git init a new or empty folder
          </label>
          <span class="hint">A folder with files gets its own git worktree and branch. A new or empty folder is used directly, as a plain folder when the box is off.</span>
          <Show when={!isChild()}>
            <label class="check" title="The chat that opens first. It hands long work to Claude Code children in their own worktrees.">
              <input type="checkbox" name="main" id="new-main" checked={!tree.order.some((id) => tree.nodes[id]?.main)} /> Main bot (delegates work to children)
            </label>
          </Show>
          <details id="new-profile" ref={newProfile}>
            <summary>Profile and avatar (optional)</summary>
            <div class="lbl">
              Avatar <AvatarPicker value={newAvatar()} onChange={setNewAvatar} name="new-shape" />
            </div>
            <span class="hint">{newAvatar() ? "" : "None picked: the agent gets its own default avatar."}</span>
            <label>
              Persona <textarea name="persona" rows={2} placeholder="Who the agent is and how it talks" />
            </label>
            <label>
              Instructions <textarea name="instructions" rows={2} placeholder="What it works on" />
            </label>
            <label>
              Rules (one per line) <textarea name="rules" rows={2} placeholder={"Never push\nAsk before deleting files"} />
            </label>
            <span class="hint">All of it can be changed later in the agent's Profile tab.</span>
          </details>
          <label>
            First message (optional) <textarea name="prompt" rows={3} />
          </label>
          <div id="new-engine-note" class="hint">
            {note()}
          </div>
          <Show when={eng()?.warning}>
            <div id="new-engine-warning" class="hint warn">
              {eng()?.warning}
            </div>
          </Show>
          <div class="dlg-actions">
            <button type="button" class="btn" data-close onClick={close}>
              Cancel
            </button>
            <button type="submit" class="btn primary">
              Start
            </button>
          </div>
        </form>
      </dialog>

      <dialog id="dlg-settings" ref={dlgSettings}>
        <form method="dialog" id="form-settings">
          <h2>Settings</h2>
          <div class="sec">Theme</div>
          <div id="theme-grid" class="theme-grid">
            <For each={THEMES}>
              {(g) => (
                <>
                  <div class="grp">{g.grp}</div>
                  <For each={g.items}>
                    {([id, label]) => (
                      <div class={"swatch" + (id === themeId(theme().theme) ? " sel" : "")} data-theme-id={id} onClick={() => setTheme({ theme: id })}>
                        <i style={{ background: swatches()?.[id] ?? "#888" }} />
                        {label}
                      </div>
                    )}
                  </For>
                </>
              )}
            </For>
          </div>
          <div class="sec">Accent</div>
          <div class="row2">
            <label>
              Custom accent{" "}
              <span class="inline">
                <input type="color" name="accent" id="set-accent" onInput={(e) => setTheme({ accent: e.currentTarget.value })} />{" "}
                <button type="button" class="btn small" id="set-accent-reset" onClick={() => setTheme({ accent: null })}>
                  Reset
                </button>
              </span>
            </label>
            <label class="check">
              <input type="checkbox" name="stripe" id="set-stripe" checked={theme().stripe} onChange={(e) => setTheme({ stripe: e.currentTarget.checked })} /> Agent colours in
              the list
            </label>
          </div>
          <div class="sec">New agents</div>
          <div class="row2" id="new-agent-defaults">
            <label>
              Engine{" "}
              <span class="select">
                <select
                  id="set-default-engine"
                  value={theme().default_engine}
                  onChange={(e) => {
                    const eng = engines().find((x) => x.name === e.currentTarget.value);
                    setTheme({ default_engine: e.currentTarget.value, default_model: eng?.defaultModel });
                  }}
                >
                  <For each={engines()}>{(e) => <option value={e.name} selected={e.name === theme().default_engine}>{e.label}</option>}</For>
                </select>
              </span>
            </label>
            <label>
              Model{" "}
              <span class="select">
                <select id="set-default-model" onChange={(e) => setTheme({ default_model: e.currentTarget.value })}>
                  <For each={defaultModels()}>{(m) => <option value={m} selected={m === theme().default_model}>{m}</option>}</For>
                </select>
              </span>
            </label>
            <label>
              Effort{" "}
              <span class="select">
                <select id="set-default-effort" onChange={(e) => setTheme({ default_effort: e.currentTarget.value })}>
                  <For each={["low", "medium", "high"]}>{(x) => <option value={x} selected={x === theme().default_effort}>{x}</option>}</For>
                </select>
              </span>
            </label>
          </div>
          <div id="accent-warn" class={"hint" + (accentWarn().warn ? " warn" : "")}>
            {accentWarn().text}
          </div>
          <EngineHealthList />
          <Notifications />
          <div class="dlg-actions">
            <button type="submit" class="btn primary">
              Done
            </button>
          </div>
        </form>
      </dialog>

      <dialog id="dlg-confirm" ref={dlgConfirm}>
        <form
          method="dialog"
          onSubmit={(e) => {
            e.preventDefault();
            dlgConfirm.close();
            confirmOk();
          }}
        >
          <h2 id="confirm-title">{confirm().title}</h2>
          <p id="confirm-text">{confirm().text}</p>
          <div class="dlg-actions">
            <button type="button" class="btn" data-close onClick={close}>
              Cancel
            </button>
            <button type="submit" class="btn danger" id="confirm-ok">
              Confirm
            </button>
          </div>
        </form>
      </dialog>
    </>
  );
}
