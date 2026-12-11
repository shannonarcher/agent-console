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
    reason: "writes under ~/.grok, ~/.claude or ~/.omp",
    test: (r, t) =>
      r.kind === "edit"
        ? DOT_DIRS.test(t.all)
        : r.kind === "execute" && (t.paths.some((p) => DOT_DIRS.test(p)) || commandWritesDotDirs(t.command)),
  },
];

const DOT_DIRS = /(^|[\\/~])\.(grok|claude|omp)([\\/\s"');|&]|$)|[\\/]omp[\\/]agents([\\/]|$)/i;
const TOOL_RESULTS = /(^|[\\/~])\.claude[\\/]projects[\\/][^\\/\s"']+[\\/]tool-results([\\/\s"')]|$)/gi;
const PARENT_DIR = /(^|[\\/\s"'])\.\.([\\/\s"']|$)/;
const REDIRECT = /(?:^|[^<>&\d])\d*&?>>?\|?\s*([^\s;&|<>()]+)/g;
const SED_IN_PLACE = /(^|\s)(-[a-zA-Z]*i|--in-place)/;
const FIND_WRITES = /\s-(delete|exec|execdir|ok|okdir|fprint|fprint0|fprintf|fls)\b/i;

// Commands that only read the files they are given.
const READ_ONLY_COMMANDS = new Set(
  ("cat head tail less more ls dir tree rg grep egrep fgrep jq yq wc stat file du diff cmp sort uniq cut tr awk gawk column nl od " +
    "xxd strings md5sum sha256sum realpath readlink basename dirname echo printf test cd pushd popd set-location sl get-content gc " +
    "type get-childitem gci select-string sls test-path get-item resolve-path convertfrom-json select-object sed find").split(" "),
);

// Commands that create, change, move or delete the files they are given.
const WRITE_COMMANDS = new Set(
  ("rm rmdir del erase rd mv move cp copy xcopy robocopy tee touch mkdir md ln mklink install rsync dd truncate chmod chown chgrp " +
    "shred unlink patch ren rename set-content sc add-content ac clear-content out-file new-item ni remove-item ri move-item mi " +
    "copy-item cpi rename-item rni tee-object set-itemproperty").split(" "),
);

// Simple commands of a shell line: split on &&, ||, ;, | and newlines outside quotes.
function segments(command: string): string[] {
  const out: string[] = [];
  let start = 0;
  let quote: string | null = null;
  for (let i = 0; i < command.length; i++) {
    const c = command[i];
    if (c === "\n") {
      quote = null;
      out.push(command.slice(start, i));
      start = i + 1;
    } else if (quote) {
      if (c === quote) quote = null;
    } else if (c === "'" || c === '"') {
      quote = c;
    } else if (c === ";" || c === "|" || (c === "&" && command[i + 1] === "&")) {
      out.push(command.slice(start, i));
      if (command[i + 1] === c) i++;
      start = i + 1;
    }
  }
  out.push(command.slice(start));
  return out.map((s) => s.trim()).filter(Boolean);
}

// The program a simple command runs, lowercased, past sudo, xargs, env, VAR=x, a directory and .exe.
function program(segment: string): string {
  for (let w of segment.split(/\s+/)) {
    w = w.replace(/^[({&]+/, "");
    if (!w || w.startsWith("-") || w.includes("=")) continue;
    w = (w.split(/[\\/]/).pop() ?? w).toLowerCase().replace(/\.exe$/, "");
    if (!["sudo", "xargs", "env", "nohup", "time", "command", "exec", "nice"].includes(w)) return w;
  }
  return "";
}

// Whether every mention of ~/.claude or ~/.grok is a saved tool result
// (~/.claude/projects/<project>/tool-results/), which agents read back to do their work.
function onlyToolResults(s: string): boolean {
  return !PARENT_DIR.test(s) && !DOT_DIRS.test(s.replace(TOOL_RESULTS, " "));
}

// Whether a shell command writes under ~/.claude or ~/.grok: a redirect there, a writing command
// (rm, mv, cp, tee, sed -i ...) in a line that names them, or another program (an interpreter,
// a script) given a path there other than saved tool results. Reading them does not ask.
export function commandWritesDotDirs(command: string): boolean {
  if (!DOT_DIRS.test(command)) return false;
  const targets = [...command.matchAll(REDIRECT)]
    .map((m) => m[1].replace(/^["']+|["']+$/g, ""))
    .filter((t) => !["/dev/null", "nul", "$null", "/dev/stdout", "/dev/stderr"].includes(t.toLowerCase()));
  if (targets.some((t) => DOT_DIRS.test(t))) return true;
  let cdInto = false;
  for (const seg of segments(command)) {
    const p = program(seg);
    if (
      WRITE_COMMANDS.has(p) ||
      ((p === "sed" || p === "perl") && SED_IN_PLACE.test(seg)) ||
      (p === "find" && FIND_WRITES.test(seg))
    )
      return true;
    if (!DOT_DIRS.test(seg)) continue;
    if (["cd", "pushd", "set-location", "sl"].includes(p)) cdInto = true;
    if (!READ_ONLY_COMMANDS.has(p) && !onlyToolResults(seg)) return true;
  }
  // a relative redirect after `cd ~/.claude`
  return cdInto && targets.length > 0;
}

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
