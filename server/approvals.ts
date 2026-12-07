// Approval rules: tool kinds, the allow list, and the hard-deny list.
// decide() returns allow (console answers yes), ask (card for the user, with the
// reason when it is a hard-deny), or deny (never used today; kept for rules).
import type { TreeNode } from "./types";

export type Decision =
  | { action: "allow"; by: "auto" | "rule" | "always" }
  | { action: "ask"; reason: string | null };

export interface ToolRequest {
  name: string; // engine tool name (Bash, Edit, Read ...)
  kind: string; // normalized kind: read, search, edit, execute, fetch, delegate, think, other
  input: any;
}

// Map engine tool names onto the console's tool kinds.
export function toolKind(name: string, hint?: string): string {
  if (hint && hint !== "other") return hint;
  const n = name.toLowerCase();
  if (["read", "notebookread", "ls"].includes(n)) return "read";
  if (["glob", "grep", "search", "websearch"].includes(n)) return "search";
  if (["edit", "write", "multiedit", "notebookedit", "create_file", "str_replace"].includes(n)) return "edit";
  if (["bash", "powershell", "shell", "execute", "run_command"].includes(n)) return "execute";
  if (["webfetch", "fetch"].includes(n)) return "fetch";
  if (["task", "agent"].includes(n)) return "delegate";
  if (["todowrite", "todoread", "think", "exitplanmode", "enterplanmode"].includes(n)) return "think";
  if (n.startsWith("mcp__")) return "mcp";
  return "other";
}

// Pull the text fields a rule might care about out of a tool input.
export function requestText(input: any): { command: string; paths: string[]; all: string } {
  const command = typeof input?.command === "string" ? input.command : "";
  const paths: string[] = [];
  for (const k of ["file_path", "path", "notebook_path", "target", "destination", "source"]) {
    if (typeof input?.[k] === "string") paths.push(input[k]);
  }
  if (Array.isArray(input?.paths)) for (const p of input.paths) if (typeof p === "string") paths.push(p);
  const all = [command, ...paths].join("\n");
  return { command, paths, all };
}

// ---- Hard deny: always asks, in both modes, and the card says why. ----
const HARD_DENY: { test: (r: ToolRequest, t: ReturnType<typeof requestText>) => boolean; reason: string }[] = [
  {
    reason: "touches an env file",
    test: (_r, t) => /(^|[\\/\s"'=])\.env(\.[\w-]+)?(\s|$|["'])/i.test(t.all) || t.paths.some((p) => /(^|[\\/])\.env(\.[\w-]+)?$/i.test(p)),
  },
  {
    reason: "touches a shell config file",
    test: (_r, t) =>
      /(\.bashrc|\.zshrc|\.zshenv|\.zprofile|\.bash_profile|\.profile|\.bash_login|Microsoft\.PowerShell_profile\.ps1)\b/i.test(t.all),
  },
  { reason: "recursive delete", test: (_r, t) => /\brm\s+(-[a-z]*r[a-z]*f|-[a-z]*f[a-z]*r)\b|\brm\s+-r\b|\brimraf\b|Remove-Item\b.*-Recurse/i.test(t.command) },
  { reason: "git push", test: (_r, t) => /\bgit\s+push\b/.test(t.command) },
  { reason: "merges a pull request", test: (_r, t) => /\bgh\s+pr\s+merge\b/.test(t.command) },
  { reason: "kills processes", test: (_r, t) => /\b(kill|pkill|killall|taskkill|Stop-Process)\b/i.test(t.command) },
  { reason: "prints the environment", test: (_r, t) => /\b(printenv|Get-ChildItem\s+env:|dir\s+env:)\b|(^|[;&|]\s*)env\s*($|[;&|])/i.test(t.command) },
  {
    reason: "writes under ~/.grok or ~/.claude",
    test: (r, t) =>
      (r.kind === "edit" || r.kind === "execute") &&
      /(^|[\\/~])\.(grok|claude)([\\/]|$)/i.test(t.all) &&
      !(r.kind === "execute" && /^\s*(cat|head|tail|ls|rg|grep)\b/.test(t.command)),
  },
];

export function hardDenyReason(r: ToolRequest): string | null {
  const t = requestText(r.input);
  for (const rule of HARD_DENY) if (rule.test(r, t)) return rule.reason;
  return null;
}

// ---- Allow list: read-only kinds and a short list of safe commands. ----
export const ALLOW_KINDS = new Set(["read", "search", "think"]);

const SAFE_COMMANDS: RegExp[] = [
  /^git\s+(status|diff|log|show|branch|rev-parse|remote)(\s|$)/,
  /^rg(\s|$)/,
  /^ls(\s|$)/,
  /^dir(\s|$)/,
  /^cat(\s|$)/,
  /^head(\s|$)/,
  /^tail(\s|$)/,
  /^wc(\s|$)/,
  /^pwd(\s|$)/,
  /^echo(\s|$)/,
  /^agent-browser\b.*\b(snapshot|eval|screenshot)(\s|$)/,
];

// Every simple command in a compound line must match. Substitution and redirects never match.
export function commandAllowed(command: string): boolean {
  const c = command.trim();
  if (!c) return false;
  if (/\$\(|`|>/.test(c)) return false;
  const parts = c
    .split(/\s*(?:&&|\|\||;|\|)\s*/)
    .map((s) => s.trim())
    .filter(Boolean);
  if (!parts.length) return false;
  return parts.every((p) => SAFE_COMMANDS.some((re) => re.test(p)));
}

export function decide(node: Pick<TreeNode, "perm_mode" | "allow_always">, r: ToolRequest): Decision {
  const reason = hardDenyReason(r);
  if (reason) return { action: "ask", reason };
  if (node.allow_always.includes(r.kind)) return { action: "allow", by: "always" };
  if (ALLOW_KINDS.has(r.kind)) return { action: "allow", by: "rule" };
  if (r.kind === "execute" && commandAllowed(requestText(r.input).command)) return { action: "allow", by: "rule" };
  if (node.perm_mode === "auto") return { action: "allow", by: "auto" };
  return { action: "ask", reason: null };
}

// Short human title for a tool request, used on tool rows and cards.
export function describeTool(name: string, input: any): string {
  const t = requestText(input);
  if (t.command) return t.command.length > 120 ? t.command.slice(0, 117) + "..." : t.command;
  if (t.paths.length) return t.paths.map(shortPath).join(", ");
  if (typeof input?.pattern === "string") return input.pattern;
  if (typeof input?.query === "string") return input.query;
  if (typeof input?.url === "string") return input.url;
  if (typeof input?.description === "string") return input.description;
  if (typeof input?.prompt === "string") return input.prompt.slice(0, 80);
  return name;
}

export function shortPath(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : p;
}
