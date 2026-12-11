import { describe, expect, test } from "bun:test";
import { commandAllowed, decide, hardDenyReason, toolKind } from "../server/approvals";

const auto = { perm_mode: "auto" as const, allow_always: [] as string[] };
const ask = { perm_mode: "ask" as const, allow_always: [] as string[] };

describe("toolKind", () => {
  test("maps Claude tool names", () => {
    expect(toolKind("Read")).toBe("read");
    expect(toolKind("Grep")).toBe("search");
    expect(toolKind("Edit")).toBe("edit");
    expect(toolKind("Bash")).toBe("execute");
    expect(toolKind("Task")).toBe("delegate");
    expect(toolKind("mcp__foo__bar")).toBe("mcp");
  });
  test("prefers an ACP kind hint", () => {
    expect(toolKind("Run tests", "execute")).toBe("execute");
  });
});

describe("commandAllowed", () => {
  test("read-only commands pass", () => {
    expect(commandAllowed("git status")).toBe(true);
    expect(commandAllowed("git log --oneline -5")).toBe(true);
    expect(commandAllowed("rg approvals server/")).toBe(true);
    expect(commandAllowed("ls -la && git diff")).toBe(true);
    expect(commandAllowed("cat SPEC.md | head -20")).toBe(true);
  });
  test("every simple command in a compound line must match", () => {
    expect(commandAllowed("git status && bun test")).toBe(false);
    expect(commandAllowed("ls; rm x")).toBe(false);
  });
  test("substitution and redirects never match", () => {
    expect(commandAllowed("cat $(ls)")).toBe(false);
    expect(commandAllowed("ls > out.txt")).toBe(false);
    expect(commandAllowed("echo `whoami`")).toBe(false);
  });
});

describe("hard deny", () => {
  test("env files and shell config", () => {
    expect(hardDenyReason({ name: "Read", kind: "read", input: { file_path: "C:/proj/.env" } })).toBe("touches an env file");
    expect(hardDenyReason({ name: "Read", kind: "read", input: { file_path: "/home/x/.env.local" } })).toBe("touches an env file");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "cat ~/.zshrc" } })).toBe("touches a shell config file");
    expect(hardDenyReason({ name: "Read", kind: "read", input: { file_path: "src/environment.ts" } })).toBeNull();
  });
  test("dangerous commands", () => {
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "rm -rf node_modules" } })).toBe("recursive delete");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "git push origin main" } })).toBe("git push");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "gh pr merge 12" } })).toBe("merges a pull request");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "pkill -f bun" } })).toBe("kills processes");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "printenv" } })).toBe("prints the environment");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "env" } })).toBe("prints the environment");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "bun run env-check" } })).toBeNull();
  });
  test("writes under ~/.grok, ~/.claude or ~/.omp", () => {
    expect(hardDenyReason({ name: "Write", kind: "edit", input: { file_path: "C:/Users/x/.claude/settings.json" } })).toBe("writes under ~/.grok, ~/.claude or ~/.omp");
    expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command: "cat ~/.claude/settings.json" } })).toBeNull();
  });
  test("reads under ~/.claude, including a parse of saved tool results, do not ask (#14)", () => {
    const tr = "~/.claude/projects/C--Users-x-proj/tool-results/mcp-linear-1765.txt";
    for (const command of [
      `jq '.items[] | .id' ${tr}`,
      `head -c 2000 ${tr}`,
      `python3 -c "import json; d=json.load(open('${tr}')); print(len(d['issues']))"`,
      `python3 - <<'EOF'\nimport json\nwith open("${tr}") as f:\n    d = json.load(f)\nprint(d['total'] > 3)\nEOF`,
      "jq . ~/.claude/projects/*/tool-results/*.json 2>/dev/null | head -50",
      "jq '.a | .b' ~/.claude/settings.json",
      "ls -la ~/.grok && grep -r model ~/.grok/config.toml > /tmp/out.txt 2>&1",
      "find ~/.claude/projects -name '*.jsonl' -mtime -1",
    ])
      expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command } })).toBeNull();
  });
  test("real writes under ~/.claude still ask", () => {
    for (const command of [
      "echo x > ~/.claude/settings.json",
      'echo x >> "$HOME/.grok/config.toml"',
      "cat a.json | tee ~/.claude/settings.json",
      "rm ~/.claude/projects/p/tool-results/a.txt",
      "cp ~/.claude/settings.json /tmp/s.json",
      "sed -i 's/a/b/' ~/.claude/settings.json",
      "find ~/.claude -name '*.tmp' -delete",
      "ls ~/.claude/projects | xargs rm",
      "cd ~/.claude && echo x > settings.json",
      `python3 -c "open('/home/x/.claude/settings.json','w').write('{}')"`,
      `python3 -c "print(open('/home/x/.claude/projects/p/tool-results/../../../settings.json').read())"`,
    ])
      expect(hardDenyReason({ name: "Bash", kind: "execute", input: { command } })).toBe("writes under ~/.grok, ~/.claude or ~/.omp");
  });
});

describe("decide", () => {
  test("hard deny always asks, with the reason, in both modes", () => {
    const r = { name: "Bash", kind: "execute", input: { command: "git push" } };
    expect(decide(auto, r)).toEqual({ action: "ask", reason: "git push" });
    expect(decide(ask, r)).toEqual({ action: "ask", reason: "git push" });
  });
  test("read-only kinds and safe commands never prompt", () => {
    expect(decide(ask, { name: "Read", kind: "read", input: { file_path: "a.ts" } })).toEqual({ action: "allow", by: "rule" });
    expect(decide(ask, { name: "Bash", kind: "execute", input: { command: "git status" } })).toEqual({ action: "allow", by: "rule" });
  });
  test("auto mode allows the rest; ask mode asks", () => {
    const r = { name: "Bash", kind: "execute", input: { command: "bun test" } };
    expect(decide(auto, r)).toEqual({ action: "allow", by: "auto" });
    expect(decide(ask, r)).toEqual({ action: "ask", reason: null });
  });
  test("allow_always wins over ask mode", () => {
    const r = { name: "Edit", kind: "edit", input: { file_path: "a.ts" } };
    expect(decide({ perm_mode: "ask", allow_always: ["edit"] }, r)).toEqual({ action: "allow", by: "always" });
  });
});
