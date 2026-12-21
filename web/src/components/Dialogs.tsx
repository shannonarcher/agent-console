// Native <dialog> elements, as in the vanilla app (showModal gives focus trapping,
// Escape to close and inert background for free).
import { createSignal, For, Show } from "solid-js";
import { accentWarn, appliedTheme, engines, workspace, health, notifySettings, send, setTheme, setUserName, theme, tree, userName } from "../store";
import { agentChoice } from "../agentChoice";
import { ago } from "../routines";
import { swatchColor, THEMES } from "../themes";
import type { Avatar, EngineInfo } from "../types";
import { AvatarPicker, rulesOf } from "./Profile";
import { UpgradeDialog, openUpgrade } from "./Updates";
import { Dropdown } from "./Dropdown";
import { modelItems } from "../menus";
import { Icon } from "./icons";
import { CodexLoginPanel } from "./CodexLogin";
import { CodexPermsSetting } from "./CodexPerms";
import { ProjectsFolder } from "./ProjectsFolder";
import { McpTokens } from "./McpTokens";

const SECTIONS: [string, string][] = [
  ["set-general", "General"],
  ["set-appearance", "Appearance"],
  ["set-agents", "New agents"],
  ["set-finished", "Finished children"],
  ["set-engines", "Engines"],
  ["set-mcp", "MCP tokens"],
  ["set-notify", "Notifications"],
  ["set-updates", "Updates"],
];

/** The settings search: rows whose text does not match are hidden (sections with none left too). */
function filterSettings(q: string) {
  const needle = q.trim().toLowerCase();
  for (const sec of dlgSettings.querySelectorAll<HTMLElement>(".set-sec")) {
    let any = false;
    const title = sec.querySelector("h3")?.textContent?.toLowerCase() ?? "";
    for (const row of sec.querySelectorAll<HTMLElement>(".set-row")) {
      const hit = !needle || title.includes(needle) || (row.textContent ?? "").toLowerCase().includes(needle);
      row.hidden = !hit;
      any ||= hit;
    }
    sec.hidden = !any && !!needle && !title.includes(needle) && !(sec.textContent ?? "").toLowerCase().includes(needle);
  }
}

let dlgNew!: HTMLDialogElement;
let formNew!: HTMLFormElement;
let dlgSettings!: HTMLDialogElement;
let dlgConfirm!: HTMLDialogElement;

const [newTitle, setNewTitle] = createSignal("New agent");
const [isChild, setIsChild] = createSignal(false);

// The project folder last used for a new top-level agent (per browser).
const lastProjectKey = () => workspace() === "development" ? "ac.lastProject" : "ac.lastProject.life_admin";
const lastProject = () => {
  try {
    return localStorage.getItem(lastProjectKey()) || "";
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
/** A new top-level agent started from a section header goes into that section. */
const [newSection, setNewSection] = createSignal<string | null>(null);
/** The avatar picked in the New dialog (null: the agent's default one). */
const [newAvatar, setNewAvatar] = createSignal<Avatar | null>(null);
let newProfile!: HTMLDetailsElement;

const el = (name: string) => formNew.elements.namedItem(name) as HTMLInputElement;
const close = (e: MouseEvent) => (e.currentTarget as HTMLElement).closest("dialog")!.close();

// Snapshot the selection while the dialog is open. Background tree and settings
// refreshes must not overwrite a pending choice.
const [modelOptions, setModelOptions] = createSignal<string[]>([]);
const [modelName, setModelName] = createSignal("");
function syncEngine(engine?: string) {
  const parent = newParent() ? tree.nodes[newParent()!] : null;
  const choice = agentChoice(engines(), theme(), parent, engine);
  setEngineName(choice?.engine ?? "");
  setModelOptions(choice?.models ?? []);
  setModelName(choice?.model ?? "");
}

export function openNewDialog(parentId: string | null, section?: { id: string; name: string; folders?: string[] }) {
  const parent = parentId ? tree.nodes[parentId] : null;
  setNewParent(parentId);
  setNewSection(parent ? null : section?.id ?? null);
  setNewTitle(parent ? `New child of "${parent.title}"` : section ? `New agent in "${section.name}"` : "New agent");
  const t = theme();
  syncEngine();
  el("title").value = "";
  el("effort").value = t.default_effort || (parent ? "medium" : "low");
  el("mode").value = parent?.perm_mode || "auto";
  // A child works in a worktree of its parent's folder unless another is named.
  setIsChild(!!parent);
  // a top-level agent is the main bot by default only while there is none
  const main = formNew.elements.namedItem("main") as HTMLInputElement | null;
  if (main) main.checked = !section && !tree.order.some((id) => tree.nodes[id]?.main);
  // A project-specific launch should never inherit a different project's last checkout.
  const folders = section?.folders ?? [];
  el("cwd").value = parent ? "" : section ? (folders.length === 1 ? folders[0] : "") : lastProject();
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

const [settingsOpen, setSettingsOpen] = createSignal(false);
export function openSettings() {
  setSwatches(swatches() ?? computeSwatches());
  const accent = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim();
  const input = dlgSettings.querySelector<HTMLInputElement>("#set-accent")!;
  if (/^#[0-9a-f]{6}$/i.test(accent)) input.value = accent;
  send({ op: "update_get" });
  dlgSettings.showModal();
  setSettingsOpen(true);
}

// Swatch colors are read from themes.css once; presets do not change at run time.
const [swatches, setSwatches] = createSignal<Record<string, string> | null>(null);
function computeSwatches() {
  const out: Record<string, string> = {};
  for (const g of THEMES) for (const [id] of g.items) out[id] = swatchColor(id);
  return out;
}

/** Settings > Engines > omp: provider keys (kept on the host, never shown again), the default
 * model and extra models. Custom providers live in state/omp/settings.json (README). */
function OmpSettingsPanel(props: { e: EngineInfo }) {
  const s = () => props.e.settings!;
  const save = (settings: Record<string, unknown>) => send({ op: "engine_settings", engine: "omp", settings });
  const keyed = () => s().providers.filter((p) => p.key_env);
  return (
    <div class="omp-settings">
      <Show when={s().gateway_catalog}>
        <div class="set-row">
          <span class="set-text">
            <span class="set-label">Vercel AI Gateway</span>
            <span class="set-desc">{s().providers.find((p) => p.id === "vercel")?.models.length} language models. Tool support varies by model.</span>
          </span>
          <button type="button" onClick={() => save({ refresh_gateway: true })}>Refresh models</button>
        </div>
      </Show>
      <For each={keyed()}>
        {(p) => {
          let inp!: HTMLInputElement;
          const setKey = () => {
            const v = inp.value.trim();
            if (!v) return;
            save({ provider: p.id, key: v });
            inp.value = "";
          };
          return (
            <label class="set-row" data-provider={p.id}>
              <span class="set-text">
                <span class="set-label">{p.label} key</span>
                <span class="hint">
                  {p.key_source === "settings" ? "saved in Settings" : p.key_source === "env" ? `from ${p.key_env}` : `not set: paste one here, or set ${p.key_env} where the console starts`}
                </span>
              </span>
              <input
                type="password"
                ref={inp}
                class="omp-key"
                autocomplete="off"
                placeholder={p.key_set ? "Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢" : "paste a key"}
                onKeyDown={(ev) => ev.key === "Enter" && (ev.preventDefault(), setKey())}
              />
              <button type="button" class="btn small" onClick={setKey}>
                Save
              </button>
              <Show when={p.key_source === "settings"}>
                <button type="button" class="btn small" onClick={() => save({ provider: p.id, key: "" })}>
                  Remove
                </button>
              </Show>
            </label>
          );
        }}
      </For>
      <label class="set-row">
        <span class="set-text">
          <span class="set-label">Default omp model</span>
          <span class="hint">provider/model, e.g. vercel/anthropic/claude-sonnet-5.5</span>
        </span>
        <input type="text" class="omp-default" value={s().default_model} list="omp-models" onChange={(ev) => save({ default_model: ev.currentTarget.value })} />
        <datalist id="omp-models">
          <For each={props.e.models}>{(m) => <option value={m} />}</For>
        </datalist>
      </label>
      <label class="set-row">
        <span class="set-text">
          <span class="set-label">Extra omp models</span>
          <span class="hint">one per line, e.g. vercel/xai/grok-4.7: any model the provider serves</span>
        </span>
        <textarea class="omp-models" rows="3" value={s().models.join("\n")} onChange={(ev) => save({ models: ev.currentTarget.value })} />
      </label>
    </div>
  );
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
    <div id="engine-health">
      <For each={list()} fallback={<p class="hint">No engine CLIs configured.</p>}>
        {(e) => (
          <div class="eng-health" data-engine={e.name}>
            <div class="eng-line">
              <b>{e.label}</b>
              <span class={"hint" + (bad(e.name) ? " warn" : "")}>{e.available ? login(e.name) : e.name === "antigravity" ? "Unavailable" : "CLI not found"}</span>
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
                      {c.state === "ok" ? "" : ` Ã‚Â· ${c.status}`}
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
            <Show when={e.name === "codex" && e.available}>
              <CodexLoginPanel signedIn={of("codex")?.logged_in === true} />
            </Show>
            <Show when={e.name === "antigravity"}>
              <div class="set-acts">
                <span class="hint">{e.available ? `${e.models.length} models from agy models. Effort is included in the model ID.` : e.note || "Check AGY_BIN."}</span>
                <button type="button" class="btn small" id="refresh-agy-models"
                  onClick={() => send({ op: "engine_settings", engine: "antigravity", settings: { refresh_models: true } })}>
                  Refresh models
                </button>
              </div>
            </Show>
            <Show when={e.name === "omp" && e.settings}>
              <OmpSettingsPanel e={e} />
            </Show>
          </div>
        )}
      </For>
      <div class="set-acts">
        <span class="hint">Login and connectors are checked on start and every hour.</span>
        <span class="grow" />
        <button type="button" class="btn small" id="btn-health-check" onClick={() => send({ op: "health_check" })}>
          Check now
        </button>
      </div>
    </div>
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
      <label class="set-row">
        <span class="set-text">
          <span class="set-label">Desktop notification</span>
          <span class="set-desc">An OS notification on the machine running the console.</span>
        </span>
        <input type="checkbox" class="switch-input" id="notify-desktop" checked={n().desktop} onChange={(e) => save({ desktop: e.currentTarget.checked })} />
      </label>
      <div class="set-row col">
        <label class="set-text" for="notify-webhook">
          <span class="set-label">Webhook URL</span>
          <span class="set-desc">
            Gets a JSON POST with a one-line summary and a link to the chat (Slack and Discord read it as is). Kept on this machine and not shown again.
          </span>
        </label>
        <input
          ref={url}
          id="notify-webhook"
          type="text"
          inputmode="url"
          autocomplete="off"
          spellcheck={false}
          placeholder={n().webhook ? `saved: ${n().webhook}` : "https://hooks.slack.com/services/..."}
        />
        <div class="set-acts notify-acts">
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
      </div>
      <label class="set-row">
        <span class="set-text">
          <span class="set-label">Routine reports</span>
          <span class="set-desc">When a routine run reports back.</span>
        </span>
        <input type="checkbox" class="switch-input" id="notify-reports" checked={n().reports} onChange={(e) => save({ reports: e.currentTarget.checked })} />
      </label>
      <label class="set-row">
        <span class="set-text">
          <span class="set-label">An agent needs you</span>
          <span class="set-desc">When an agent is waiting on an approval or a question. Nothing is sent unless desktop or a webhook is on.</span>
        </span>
        <input type="checkbox" class="switch-input" id="notify-needs-you" checked={n().needs_you} onChange={(e) => save({ needs_you: e.currentTarget.checked })} />
      </label>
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
  const google = () => engineName() === "antigravity";
  const catalog = () => google() ? eng()?.models ?? [] : modelOptions();
  const stale = () => google() && (!eng()?.available || !catalog().includes(modelName()));
  const note = () => {
    if (stale()) return "Google Antigravity selection unavailable. Refresh models in Settings > Engines or choose another model.";
    if (google()) return "Runs agy acp. Effort is included in the model ID.";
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
            if (stale()) return;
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
              engine: engineName(),
              model: modelName(),
              ...(!google() ? { effort: el("effort").value } : {}),
              title: el("title").value.trim(),
              cwd: el("cwd").value.trim(),
              mode: el("mode").value,
              prompt: el("prompt").value.trim(),
              main: !newParent() && !!el("main")?.checked,
              git_init: !!el("git_init")?.checked,
              ...(newSection() ? { section: newSection() } : {}),
            });
            if (!newParent() && el("cwd").value.trim()) {
              try {
                localStorage.setItem(lastProjectKey(), el("cwd").value.trim());
              } catch {}
            }
            dlgNew.close();
          }}
        >
          <h2 id="dlg-new-title">{newTitle()}</h2>
          <label>
            Title <input name="title" placeholder="e.g. Fix the rename bug" autocomplete="off" />
          </label>
          <div class="row2">
            <label>
              Engine (the harness this chat runs on){" "}
              <span class="select">
                <select
                  name="engine"
                  id="new-engine"
                  required
                  onChange={(e) => syncEngine(e.currentTarget.value)}
                >
                  <Show when={google() && !eng()}><option value="antigravity" selected disabled>Google Antigravity (disabled)</option></Show>
                  <For each={engines()}>
                    {(e) => (
                      <option value={e.name} disabled={!e.available} selected={e.name === engineName()}>
                        {e.label}
                        {e.available ? "" : " (unavailable)"}
                      </option>
                    )}
                  </For>
                </select>
              </span>
            </label>
            <Show when={engineName() === "omp"} fallback={
              <label>
                Model{" "}
                <span class="select">
                  <select name="model" required onChange={(e) => setModelName(e.currentTarget.value)}>
                    <Show when={stale()}><option value="" selected disabled>{modelName() || "Model"} (unavailable)</option></Show>
                    <For each={catalog()}>{(m) => <option value={m} selected={m === modelName()}>{m}</option>}</For>
                  </select>
                </span>
              </label>
            }>
              <div class="omp-picker">
                <label for="new-omp-model">Model</label>
                <input type="hidden" name="model" value={modelName()} />
                <Dropdown id="new-omp-model" search="Search models" title={modelName()} label={<span>{modelName()}</span>}
                  items={modelItems("omp", modelOptions(), modelName())} onPick={setModelName} />
              </div>
            </Show>
          </div>
          <div class="row2">
            <label hidden={google()}>
              Effort{" "}
              <span class="select">
                <select name="effort" disabled={google()}>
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
            <button type="submit" class="btn primary" disabled={stale() || !eng()?.available}>
              Start
            </button>
          </div>
        </form>
      </dialog>

      <UpgradeDialog />
      <dialog id="dlg-settings" class="settings" ref={dlgSettings} onClose={() => setSettingsOpen(false)}>
        <form method="dialog" id="form-settings">
          <nav class="set-nav" aria-label="Settings sections">
            <input
              type="search"
              class="set-search"
              placeholder="Search settings"
              aria-label="Search settings"
              autocomplete="off"
              onInput={(e) => filterSettings(e.currentTarget.value)}
            />
            <For each={SECTIONS}>
              {([id, label]) => (
                <button type="button" class="set-nav-item" data-sec={id} onClick={() => dlgSettings.querySelector(`#${id}`)?.scrollIntoView({ block: "start" })}>
                  <Icon name="chevron" />
                  {label}
                </button>
              )}
            </For>
          </nav>
          <div class="set-main">
            <div class="set-top">
              <h2>Settings</h2>
              <span class="grow" />
              <button type="submit" class="btn primary small">
                Done
              </button>
            </div>
            <div class="set-body">
              <section class="set-sec" id="set-general">
                <h3>General</h3>
                <Show when={settingsOpen()}><ProjectsFolder /></Show>
                <label class="set-row">
                  <span class="set-text">
                    <span class="set-label">Your name</span>
                    <span class="set-desc">Next to your avatar in the agent list and on your messages. Kept in this browser.</span>
                  </span>
                  <input id="set-user-name" value={userName()} autocomplete="off" spellcheck={false} onChange={(e) => setUserName(e.currentTarget.value)} />
                </label>
              </section>
              <section class="set-sec" id="set-appearance">
                <h3>Appearance</h3>
                <div class="set-row col">
                  <span class="set-text">
                    <span class="set-label">Theme</span>
                    <span class="set-desc">System follows the OS between Delta Dark and Delta Light.</span>
                  </span>
                  <div id="theme-grid" class="theme-grid">
                    <For each={THEMES}>
                      {(g) => (
                        <>
                          <div class="grp">{g.grp}</div>
                          <For each={g.items}>
                            {([id, label]) => (
                              <div
                                class={"swatch" + (id === appliedTheme() ? " sel" : "")}
                                data-theme-id={id}
                                role="radio"
                                aria-checked={id === appliedTheme()}
                                tabindex={0}
                                onClick={() => setTheme({ theme: id })}
                                onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), setTheme({ theme: id }))}
                              >
                                <i style={{ background: swatches()?.[id] ?? "#888" }} />
                                {label}
                              </div>
                            )}
                          </For>
                        </>
                      )}
                    </For>
                  </div>
                </div>
                <label class="set-row">
                  <span class="set-text">
                    <span class="set-label">Accent</span>
                    <span class="set-desc">Focus rings, running terminals and the brand colour.</span>
                  </span>
                  <span class="inline">
                    <input type="color" name="accent" id="set-accent" onInput={(e) => setTheme({ accent: e.currentTarget.value })} />
                    <button type="button" class="btn small" id="set-accent-reset" onClick={() => setTheme({ accent: null })}>
                      Reset
                    </button>
                  </span>
                </label>
                <div id="accent-warn" class={"hint set-warn" + (accentWarn().warn ? " warn" : "")}>
                  {accentWarn().text}
                </div>
                <label class="set-row">
                  <span class="set-text">
                    <span class="set-label">Agent colours in the list</span>
                    <span class="set-desc">Tint each agent's avatar in the sidebar with its own colour.</span>
                  </span>
                  <input type="checkbox" class="switch-input" name="stripe" id="set-stripe" checked={theme().stripe} onChange={(e) => setTheme({ stripe: e.currentTarget.checked })} />
                </label>
              </section>
              <section class="set-sec" id="set-agents">
                <h3>New agents</h3>
                <div id="new-agent-defaults">
                  <label class="set-row">
                    <span class="set-text">
                      <span class="set-label">Engine and model</span>
                      <span class="set-desc">Automatic remembers the last agent you started. Fixed keeps your saved choice even after a one-time change.</span>
                    </span>
                    <span class="select">
                      <select id="set-default-mode" onChange={(e) => setTheme({ fixed_default: e.currentTarget.value === "fixed" })}>
                        <option value="auto" selected={!theme().fixed_default}>Automatic (last used)</option>
                        <option value="fixed" selected={theme().fixed_default}>Fixed</option>
                      </select>
                    </span>
                  </label>
                  <Show when={theme().fixed_default}>
                    <label class="set-row">
                      <span class="set-text">
                        <span class="set-label">Engine</span>
                        <span class="set-desc">What a new agent runs on unless the New dialog says otherwise.</span>
                      </span>
                      <span class="select">
                        <select
                          id="set-default-engine"
                          value={theme().default_engine}
                          onChange={(e) => {
                            const eng = engines().find((x) => x.name === e.currentTarget.value);
                            setTheme({ default_engine: e.currentTarget.value, default_model: eng?.defaultModel });
                          }}
                        >
                          <Show when={!engines().some((e) => e.name === theme().default_engine)}>
                            <option value={theme().default_engine} selected>{theme().default_engine} (disabled)</option>
                          </Show>
                          <For each={engines()}>{(e) => <option value={e.name} disabled={e.name === "antigravity" && !e.available} selected={e.name === theme().default_engine}>{e.label}{e.available ? "" : " (unavailable)"}</option>}</For>
                        </select>
                      </span>
                    </label>
                    <div class="set-row">
                      <label class="set-text" for="set-default-model"><span class="set-label">Model</span></label>
                      <Show when={theme().default_engine === "omp"} fallback={
                        <span class="select">
                          <select id="set-default-model" onChange={(e) => setTheme({ default_model: e.currentTarget.value })}>
                            <For each={defaultModels()}>{(m) => {
                              const missing = () => theme().default_engine === "antigravity" && !engines().some((e) => e.name === "antigravity" && e.available && e.models.includes(m));
                              return <option value={m} disabled={missing()} selected={m === theme().default_model}>{m}{missing() ? " (unavailable)" : ""}</option>;
                            }}</For>
                          </select>
                        </span>
                      }>
                        <Dropdown id="set-default-model" search="Search models" label={<span>{theme().default_model}</span>}
                          items={modelItems("omp", defaultModels(), theme().default_model ?? "")} onPick={(v) => setTheme({ default_model: v })} />
                      </Show>
                    </div>
                  </Show>
                  <label class="set-row">
                    <span class="set-text">
                      <span class="set-label">Effort</span>
                      <Show when={engines().some((e) => e.name === "antigravity")}><span class="set-desc">Antigravity uses the effort in its model ID instead.</span></Show>
                    </span>
                    <span class="select">
                      <select id="set-default-effort" onChange={(e) => setTheme({ default_effort: e.currentTarget.value })}>
                        <For each={["low", "medium", "high"]}>{(x) => <option value={x} selected={x === theme().default_effort}>{x}</option>}</For>
                      </select>
                    </span>
                  </label>
                </div>
              </section>
              <section class="set-sec" id="set-finished">
                <h3>Finished children</h3>
                <div id="archive-settings">
                  <label class="set-row">
                    <span class="set-text">
                      <span class="set-label">Archive children automatically</span>
                      <span class="set-desc">
                        Once their job is done: the report was delivered or the draft PR was pushed. Never one that is working, waiting on you, or has unpushed changes. Archived children
                        keep their branch, transcript and memory and can be restored.
                      </span>
                    </span>
                    <input type="checkbox" class="switch-input" id="set-auto-archive" checked={theme().auto_archive ?? true} onChange={(e) => setTheme({ auto_archive: e.currentTarget.checked })} />
                  </label>
                  <label class="set-row">
                    <span class="set-text">
                      <span class="set-label">After (minutes)</span>
                    </span>
                    <input
                      type="number"
                      id="set-archive-after"
                      min="0"
                      max="1440"
                      value={theme().archive_after_min ?? 10}
                      disabled={!(theme().auto_archive ?? true)}
                      onChange={(e) => setTheme({ archive_after_min: Math.max(0, Math.round(Number(e.currentTarget.value) || 0)) })}
                    />
                  </label>
                </div>
              </section>
              <section class="set-sec" id="set-engines">
                <h3>Engines</h3>
                <EngineHealthList />
                <CodexPermsSetting />
              </section>
              <section class="set-sec" id="set-mcp">
                <h3>MCP tokens</h3>
                <Show when={settingsOpen()}><McpTokens /></Show>
              </section>
              <section class="set-sec" id="set-notify">
                <h3>Notifications</h3>
                <Notifications />
              </section>
              <section class="set-sec" id="set-updates">
                <h3>Updates</h3>
                <button type="button" class="btn" onClick={openUpgrade}><Icon name="restart" /> Check for updates and restart</button>
              </section>
            </div>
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
