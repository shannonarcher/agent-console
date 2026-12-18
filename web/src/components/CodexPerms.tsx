import { send, setTheme, theme, tree } from "../store";
import type { TreeNode } from "../types";
import { Dropdown } from "./Dropdown";

/** The Codex permission choice in force for a chat: its own, else the nearest ancestor's, else the console default. */
export function codexPermsOf(id: string): { mode: "bypass" | "console"; from: string | null } {
  let cur: string | null = id;
  const seen = new Set<string>();
  while (cur && !seen.has(cur)) {
    seen.add(cur);
    const n: TreeNode | undefined = tree.nodes[cur];
    if (!n) break;
    if (n.codex_perms === "bypass" || n.codex_perms === "console") return { mode: n.codex_perms, from: cur === id ? null : cur };
    cur = n.parent;
  }
  return { mode: theme().codex_bypass === false ? "console" : "bypass", from: null };
}

/** Chat header: shows whether this Codex chat runs with full bypass, and switches it. */
export function CodexPermsChip(props: { id: string }) {
  const eff = () => codexPermsOf(props.id);
  const own = () => tree.nodes[props.id]?.codex_perms ?? null;
  const bypass = () => eff().mode === "bypass";
  const inherited = () => {
    const f = eff().from;
    return f ? ` (from "${tree.nodes[f]?.title ?? f}")` : own() ? "" : " (console default)";
  };
  return (
    <Dropdown
      id="head-codex-perms"
      class={"codex-perms-chip" + (bypass() ? " bypass" : "")}
      title={
        bypass()
          ? "Codex permissions: full bypass" + inherited() + ". Codex runs commands and edits without asking, like codex --dangerously-bypass-approvals-and-sandbox."
          : "Codex permissions: console" + inherited() + ". Codex asks, and the console's rules and approval cards decide."
      }
      label={
        <>
          <span class="codex-perms-dot" />
          {bypass() ? "full bypass" : "console approvals"}
        </>
      }
      items={[
        { id: "default", label: "Follow the console default", current: !own() },
        { id: "bypass", label: "Full bypass (never asks)", current: own() === "bypass" },
        { id: "console", label: "Console approvals (Codex asks)", current: own() === "console" },
      ]}
      onPick={(v) => send({ op: "codex_perms", node: props.id, mode: v })}
    />
  );
}

/** Settings > Engines: the default for every Codex chat. */
export function CodexPermsSetting() {
  const on = () => theme().codex_bypass !== false;
  return (
    <label class="set-row" id="set-codex-perms">
      <span class="set-text">
        <span class="set-label">Codex: full permission bypass</span>
        <span class="set-desc">
          Codex chats run commands and edit files without asking and without a sandbox, like{" "}
          <code>codex --dangerously-bypass-approvals-and-sandbox</code>. Off: Codex asks, and the console's rules and approval cards decide.
          A chat can choose for itself from the chip in its header. A change applies from each chat's next turn.
        </span>
      </span>
      <input type="checkbox" class="switch-input" id="codex-bypass" checked={on()} onChange={(e) => setTheme({ codex_bypass: e.currentTarget.checked })} />
    </label>
  );
}
