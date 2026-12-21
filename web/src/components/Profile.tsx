// Every agent has a profile: an animated avatar, persona, instructions and rules, plus a
// notes file (memory). The rail also has the agent's routines and the shared skills
// library. All of it is edited in the right rail; the New dialog can set the profile at spawn.
import { createEffect, createSignal, For, on, Show } from "solid-js";
import { KnowledgeTab } from "./Knowledge";
import { current, facts, factsVersion, knowledgePending, memory, node, send, tree, userName } from "../store";
import type { Avatar, Profile, TreeNode } from "../types";
import { ResizablePane } from "./ResizablePane";
import { Icon, stripeColor } from "./icons";
import { RoutinesTab } from "./Routines";
import { setOpenSkill, SkillsTab } from "./Skills";

export const SHAPES = ["round", "square", "antenna", "visor"] as const;
export const COLORS = ["#7c5cff", "#ff8800", "#22aa66", "#e0457b", "#2f80ed", "#c9a227"];

/** The agent's avatar (the server always sends one; the fallback covers a node from an older server). */
export const avatarOf = (n: TreeNode): Avatar => (n.profile?.avatar?.shape ? n.profile.avatar : { shape: "round", color: stripeColor(n.id) });

/** CSS-animated face: shape, color, blinking eyes (still under reduced motion). */
export function AgentAvatar(p: { avatar: Avatar; id?: string; class?: string; title?: string }) {
  return (
    <span id={p.id} class={`avatar face ${p.avatar.shape} ${p.class ?? ""}`} style={{ "--face": p.avatar.color }} aria-hidden="true" title={p.title}>
      <i class="eye l" />
      <i class="eye r" />
    </span>
  );
}

/** The user's round avatar: the first letter of their name (Settings > General). */
export function UserAvatar(p: { class?: string }) {
  return (
    <span class={"avatar user-av " + (p.class ?? "")} aria-hidden="true">
      {(userName().trim()[0] ?? "Y").toUpperCase()}
    </span>
  );
}

/** Shape and color. `value` null: none chosen yet (the agent gets its default avatar). */
export function AvatarPicker(p: { value: Avatar | null; onChange: (a: Avatar) => void; name: string }) {
  const color = () => p.value?.color ?? COLORS[0];
  const shape = () => p.value?.shape ?? "";
  return (
    <div class="avatar-picker" role="radiogroup" aria-label="Avatar">
      <For each={SHAPES}>
        {(s) => (
          <label class={"pick" + (shape() === s ? " sel" : "")} title={s}>
            <input type="radio" name={p.name} value={s} checked={shape() === s} onChange={() => p.onChange({ shape: s, color: color() })} />
            <AgentAvatar avatar={{ shape: s, color: color() }} />
          </label>
        )}
      </For>
      <span class="colors">
        <For each={COLORS}>
          {(c) => (
            <button
              type="button"
              class={"swatch-dot" + (p.value?.color === c ? " sel" : "")}
              style={{ background: c }}
              title={c}
              aria-label={`Color ${c}`}
              onClick={() => p.onChange({ shape: shape() || "round", color: c })}
            />
          )}
        </For>
        <input type="color" aria-label="Custom color" value={color()} onInput={(e) => p.onChange({ shape: shape() || "round", color: e.currentTarget.value })} />
      </span>
    </div>
  );
}

export const rulesOf = (text: string) =>
  text
    .split("\n")
    .map((r) => r.trim())
    .filter((r) => r);

// ---------- right rail ----------
const RAIL_KEY = "ac.rail";
const [railOpen, setRailOpenState] = createSignal(
  (() => {
    try {
      return localStorage.getItem(RAIL_KEY) === "1";
    } catch {
      return false;
    }
  })(),
);
export { railOpen };
export function setRailOpen(v: boolean) {
  setRailOpenState(v);
  try {
    localStorage.setItem(RAIL_KEY, v ? "1" : "0");
  } catch {}
}
type Tab = "profile" | "memory" | "routines" | "skills" | "knowledge";
const [tab, setTab] = createSignal<Tab>("profile");
/** Opens the rail on the Skills tab with one skill open (a skill card's Open). */
export function showSkill(slug: string) {
  setOpenSkill(slug);
  setTab("skills");
  setRailOpen(true);
}

function ProfileTab(p: { n: TreeNode }) {
  const [avatar, setAvatar] = createSignal<Avatar>(avatarOf(p.n));
  let form!: HTMLFormElement;
  const f = (name: string) => form.elements.namedItem(name) as HTMLInputElement;
  // only when the saved avatar changes, not on every status or usage update of the node
  createEffect(on(() => [p.n.id, p.n.profile?.avatar?.shape, p.n.profile?.avatar?.color], () => setAvatar(avatarOf(p.n))));
  const pr = () => p.n.profile;
  const pct = () => {
    const u = p.n.usage;
    return u?.window ? Math.round((u.context / u.window) * 100) : 0;
  };
  return (
    <form
      ref={form}
      class="rail-form"
      onSubmit={(e) => {
        e.preventDefault();
        const profile: Profile = { persona: f("persona").value.trim(), instructions: f("instructions").value.trim(), rules: rulesOf(f("rules").value), avatar: avatar() };
        send({ op: "profile_save", node: p.n.id, profile });
      }}
    >
      <div class="lbl">
        Avatar <AvatarPicker value={avatar()} onChange={setAvatar} name={`rail-shape-${p.n.id}`} />
      </div>
      <label>
        Persona <textarea name="persona" rows={3} value={pr()?.persona ?? ""} placeholder="Who the agent is and how it talks" />
      </label>
      <label>
        Instructions <textarea name="instructions" rows={3} value={pr()?.instructions ?? ""} placeholder="What it works on" />
      </label>
      <label>
        Rules (one per line) <textarea name="rules" rows={3} value={(pr()?.rules ?? []).join("\n")} placeholder={"Never push\nAsk before deleting files"} />
      </label>
      <div class="dlg-actions">
        <button type="submit" class="btn primary">
          Save profile
        </button>
      </div>
      <p class="hint">The agent gets it with its next message.</p>
      <AskRules n={p.n} />
      <div class="rail-sec">
        <div class="rail-sec-title">Context</div>
        <p class="hint">
          {`${pct()}% of the window in use. The console compacts on its own at 75%: older turns become a summary, the recent ones stay verbatim, and the full history stays searchable.`}
        </p>
        <button type="button" id="btn-compact" class="btn small" onClick={() => send({ op: "compact", node: p.n.id })}>
          Compact context
        </button>
      </div>
    </form>
  );
}

/** The ask rules of an agent's ancestors, which apply to it too. */
const inheritedRules = (n: TreeNode) => {
  const out: string[] = [];
  for (let p = n.parent ? tree.nodes[n.parent] : undefined; p; p = p.parent ? tree.nodes[p.parent] : undefined) out.push(...(p.ask_rules ?? []));
  return [...new Set(out)];
};

/** "Ask before": requests matching these always get a card, in auto mode too. */
function AskRules(p: { n: TreeNode }) {
  let ta!: HTMLTextAreaElement;
  createEffect(on(() => [p.n.id, (p.n.ask_rules ?? []).join("\n")] as const, ([, text]) => {
    if (ta && document.activeElement !== ta) ta.value = text;
  }));
  return (
    <div class="rail-sec" id="ask-rules">
      <div class="rail-sec-title">Ask before</div>
      <textarea
        ref={ta}
        name="ask_rules"
        rows={3}
        spellcheck={false}
        aria-label="Ask before rules"
        placeholder={"\\bgh\\s+pr\\s+(create|merge|comment|review)\nmcp__*__create_*\ntool:WebFetch"}
      />
      <div class="dlg-actions">
        <button type="button" class="btn small" id="btn-ask-rules" onClick={() => send({ op: "ask_rules", node: p.n.id, rules: rulesOf(ta.value) })}>
          Save rules
        </button>
      </div>
      <p class="hint">
        One rule per line. Matching requests always show a card, even in auto mode; everything else follows the mode. A shell command rule is a regular expression; <code>mcp__…</code> and <code>tool:Name</code> match tool names (<code>*</code> wildcards). Children and routine runs follow these rules too.
      </p>
      <Show when={inheritedRules(p.n).length}>
        <p class="hint">
          Also applies, from above: <For each={inheritedRules(p.n)}>{(r) => <code class="rule">{r}</code>}</For>
        </p>
      </Show>
    </div>
  );
}

function MemoryTab(p: { n: TreeNode }) {
  let ta!: HTMLTextAreaElement;
  createEffect(on(() => p.n.id, (id) => send({ op: "memory_get", node: id })));
  createEffect(() => {
    const m = memory[p.n.id];
    if (m && ta && document.activeElement !== ta) ta.value = m.text;
  });
  return (
    <div class="rail-form">
      <textarea id="memory-text" ref={ta} rows={14} spellcheck={false} aria-label="Memory" />
      <div class="dlg-actions">
        <button type="button" class="btn" onClick={() => send({ op: "memory_get", node: p.n.id })}>
          Reload
        </button>
        <button type="button" class="btn primary" onClick={() => send({ op: "memory_save", node: p.n.id, text: ta.value })}>
          Save memory
        </button>
      </div>
      <p class="hint" title={memory[p.n.id]?.path}>
        In the agent's system prompt, and sent again with its next message whenever it changes (by you or by the agent). A top-level agent's memory is shared with every agent below it.
      </p>
      <FactsSection n={p.n} />
    </div>
  );
}

const KIND_LABEL: Record<string, string> = { user_profile: "About you", behavior: "Behavior", person: "Person", workstream: "Workstream", note: "Note" };

/** Typed memory facts: the user's (every agent and harness sees them) and this agent's own. */
function FactsSection(p: { n: TreeNode }) {
  const [query, setQuery] = createSignal("");
  const [kind, setKind] = createSignal("behavior");
  const [scope, setScope] = createSignal("user");
  const [editing, setEditing] = createSignal<string | null>(null);
  let text!: HTMLInputElement;
  let timer = 0;
  const load = () => send({ op: "facts_list", node: p.n.id, query: query() });
  // on open, on another agent, and whenever any agent or harness changes a fact
  createEffect(on([() => p.n.id, factsVersion], load));
  const list = () => {
    const f = facts();
    return f && f.node === p.n.id ? f.list : [];
  };
  const save = () => {
    const t = text.value.trim();
    if (!t) return;
    send({ op: "fact_save", node: p.n.id, id: editing() ?? undefined, kind: kind(), scope: scope(), text: t });
    text.value = "";
    setEditing(null);
  };
  return (
    <section class="facts" id="facts" aria-label="Memory facts">
      <div class="facts-head">
        <span class="lbl">Facts</span>
        <span class="hint">{`${facts()?.total ?? 0} saved, shared by every agent and harness`}</span>
      </div>
      <input
        type="search"
        id="facts-search"
        placeholder="Search facts"
        aria-label="Search facts"
        onInput={(e) => {
          setQuery(e.currentTarget.value);
          clearTimeout(timer);
          timer = window.setTimeout(load, 150);
        }}
      />
      <ul class="fact-list" id="fact-list">
        <For each={list()} fallback={<li class="none">{query() ? "No facts match." : "No facts yet. Agents save them with memory_remember, or add one below."}</li>}>
          {(f) => (
            <li class="fact" data-fact={f.id}>
              <span class={"fact-kind " + f.kind}>{KIND_LABEL[f.kind] ?? f.kind}</span>
              <span class="fact-text" title={`${f.id} · ${f.scope === "user" ? "everyone" : "this agent only"} · from ${f.source.engine || "?"}${f.source.agent ? " " + f.source.agent : ""}`}>
                {f.text}
              </span>
              <Show when={f.scope !== "user"}>
                <span class="fact-scope">own</span>
              </Show>
              <button
                type="button"
                class="icon-btn"
                title="Edit"
                aria-label={`Edit fact ${f.id}`}
                onClick={() => {
                  setEditing(f.id);
                  setKind(f.kind);
                  setScope(f.scope === "user" ? "user" : "agent");
                  text.value = f.text;
                  text.focus();
                }}
              >
                <Icon name="pencil" />
              </button>
              <button type="button" class="icon-btn" title="Forget" aria-label={`Forget fact ${f.id}`} onClick={() => send({ op: "fact_forget", node: p.n.id, id: f.id })}>
                <Icon name="x" />
              </button>
            </li>
          )}
        </For>
      </ul>
      <div class="fact-add">
        <select id="fact-kind" aria-label="Fact type" value={kind()} onChange={(e) => setKind(e.currentTarget.value)}>
          <For each={Object.keys(KIND_LABEL)}>{(k) => <option value={k}>{KIND_LABEL[k]}</option>}</For>
        </select>
        <select id="fact-scope" aria-label="Who sees it" value={scope()} onChange={(e) => setScope(e.currentTarget.value)}>
          <option value="user">Everyone</option>
          <option value="agent">This agent</option>
        </select>
        <input id="fact-text" ref={text} placeholder={editing() ? "Edit the fact" : "Add a fact"} aria-label="Fact text" maxLength={1000} onKeyDown={(e) => e.key === "Enter" && save()} />
        <button type="button" class="btn primary" id="fact-save" onClick={save}>
          {editing() ? "Save" : "Add"}
        </button>
      </div>
    </section>
  );
}

export function Rail() {
  const n = () => node(current());
  const tabs = (): [Tab, string][] => [
    ["profile", "Profile"],
    ["memory", "Memory"],
    ["routines", "Routines"],
    ["skills", "Skills"],
    ["knowledge", knowledgePending() ? `Knowledge (${knowledgePending()})` : "Knowledge"],
  ];
  const shown = () => (tabs().some(([id]) => id === tab()) ? tab() : "profile");
  return (
    <ResizablePane id="rail" label="Agent details" hidden={!railOpen() || !n() || !!n()?.readonly}>
      <Show when={n()}>
        <div class="rail-bar">
          <div class="rail-tabs" role="tablist">
            <For each={tabs()}>
              {([id, label]) => (
                <button type="button" role="tab" id={`rail-tab-${id}`} aria-selected={shown() === id} class={"tab" + (shown() === id ? " sel" : "")} onClick={() => setTab(id)}>
                  {label}
                </button>
              )}
            </For>
          </div>
          <span class="grow" />
          <button type="button" class="icon-btn" id="rail-close" title="Close the right pane" aria-label="Close the right pane" onClick={() => setRailOpen(false)}>
            <Icon name="panel" />
          </button>
        </div>
        <div class="rail-body" role="tabpanel" aria-labelledby={`rail-tab-${shown()}`}>
          <Show when={shown() === "profile"}>
            <ProfileTab n={n()!} />
          </Show>
          <Show when={shown() === "memory"}>
            <MemoryTab n={n()!} />
          </Show>
          <Show when={shown() === "routines"}>
            <RoutinesTab n={n()!} />
          </Show>
          <Show when={shown() === "skills"}>
            <SkillsTab />
          </Show>
          <Show when={shown() === "knowledge"}>
            <KnowledgeTab n={n()!} />
          </Show>
        </div>
      </Show>
    </ResizablePane>
  );
}
