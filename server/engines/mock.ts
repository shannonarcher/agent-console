// Mock engine: a scripted agent that streams thinking and text, calls tools,
// asks for approvals and spawns a subagent, so the UI can be user-tested and
// e2e-tested without API keys. Behaviour is keyed off words in the prompt:
//   "tools"    -> a run of four tool calls (exercises collapsing)
//   "approve"  -> asks permission to run `bun test` (card in ask mode)
//   "danger"   -> asks permission to run `rm -rf node_modules` (hard-deny card in both modes)
//   "child"    -> spawns a Task subagent with its own events
//   "error"    -> the turn fails
//   "long"     -> a long answer
//   "slow"     -> streams slowly (good for testing Interrupt and the queue)
import type { Engine, EngineSession, EngineStartOpts, EngineEvent } from "./types";

const STEP = Number(process.env.MOCK_STEP_MS ?? 25);

export const mockEngine: Engine = {
  name: "mock",
  label: "Mock (no keys)",
  models: ["mock-1", "mock-fast"],
  defaultModel: "mock-1",
  available: () => ({ ok: true }),
  start(opts) {
    return new MockSession(opts);
  },
};

class MockSession implements EngineSession {
  pid = undefined;
  alive = true;
  private timers = new Map<ReturnType<typeof setTimeout>, () => void>();
  private pending = new Map<string, { resolve: (d: "allow" | "deny") => void }>();
  private sessionId: string;
  private context = 1200;
  private turns = 0;
  private cancelled = false;
  private busy = false;
  private tool = 0;

  constructor(private opts: EngineStartOpts) {
    this.sessionId = opts.resumeSessionId ?? "mock-" + Math.random().toString(36).slice(2, 10);
  }

  private emit(e: EngineEvent) {
    if (this.alive) this.opts.onEvent(e);
  }

  // Interrupt resolves every pending sleep at once so a cancelled turn finishes promptly.
  private sleep(ms: number) {
    return new Promise<void>((resolve) => {
      const t = setTimeout(() => {
        this.timers.delete(t);
        resolve();
      }, ms);
      this.timers.set(t, resolve);
    });
  }

  private async stream(block: "text" | "thinking", text: string, parent: string | null = null, step = STEP) {
    const words = text.split(/(?<=\s)/);
    let acc = "";
    for (const w of words) {
      if (this.cancelled || !this.alive) break;
      acc += w;
      this.emit({ kind: "delta", block, text: w, parent });
      await this.sleep(step);
    }
    if (acc) this.emit({ kind: block, text: acc, parent });
    this.context += Math.ceil(text.length / 4);
  }

  private async toolCall(name: string, input: any, output: string, parent: string | null = null, failed = false) {
    const id = `mock-tool-${++this.tool}`;
    this.emit({ kind: "tool_call", id, name, input, parent });
    await this.sleep(STEP * 8);
    if (this.cancelled) return;
    this.emit({ kind: "tool_result", id, output, isError: failed, parent });
    this.context += 300;
  }

  private askPermission(name: string, input: any): Promise<"allow" | "deny"> {
    const id = `mock-perm-${++this.tool}`;
    return new Promise((resolve) => {
      this.pending.set(id, { resolve });
      this.emit({ kind: "permission", id, name, input });
    });
  }

  send(text: string) {
    if (!this.alive || this.busy) return;
    this.busy = true;
    this.cancelled = false;
    // busy clears before the stop event goes out, so a queued message can start the next turn at once.
    void this.run(text).then(
      (r) => {
        this.busy = false;
        this.finish(r.reason, r.started);
      },
      (e) => {
        this.busy = false;
        this.emit({ kind: "error", message: String(e) });
        this.finish("error", Date.now());
      },
    );
  }

  private async run(text: string): Promise<{ reason: string; started: number }> {
    const t = text.toLowerCase();
    const slow = t.includes("slow") ? 6 : 1;
    if (this.turns === 0) this.emit({ kind: "init", sessionId: this.sessionId, model: this.opts.model });
    this.turns++;
    this.context += Math.ceil(text.length / 4) + 50;
    const started = Date.now();
    this.emit({ kind: "usage", context: this.context, window: 200000 });

    await this.stream("thinking", "The user wants a demo turn. I will show thinking, a tool call, and an answer.", null, STEP * slow);
    if (this.cancelled) return { reason: "interrupted", started };

    if (t.includes("error")) {
      await this.sleep(STEP * 6);
      this.emit({ kind: "error", message: "Simulated failure: the model returned an error (mock)." });
      return { reason: "error", started };
    }

    if (t.includes("tools")) {
      await this.toolCall("Read", { file_path: this.opts.cwd + "/SPEC.md" }, "# Agent Console spec\n(18 KB)");
      await this.toolCall("Grep", { pattern: "approval", path: this.opts.cwd }, "server/approvals.ts:12\nstatic/app.js:40");
      await this.toolCall("Glob", { pattern: "static/*.js" }, "static/app.js");
      await this.toolCall("Read", { file_path: this.opts.cwd + "/static/app.js" }, "(1200 lines)");
    } else {
      await this.toolCall("Read", { file_path: this.opts.cwd + "/SPEC.md" }, "# Agent Console spec\n(18 KB)");
    }
    if (this.cancelled) return { reason: "interrupted", started };

    if (t.includes("approve") || t.includes("danger")) {
      const input = t.includes("danger") ? { command: "rm -rf node_modules" } : { command: "bun test" };
      const d = await this.askPermission("Bash", input);
      if (this.cancelled) return { reason: "interrupted", started };
      if (d === "allow") {
        await this.toolCall("Bash", input, t.includes("danger") ? "removed 412 files" : "12 pass, 0 fail");
      } else {
        await this.stream("text", "Understood, I will not run that command. ", null, STEP * slow);
      }
    }

    if (t.includes("child")) {
      const id = `mock-task-${++this.tool}`;
      this.emit({ kind: "tool_call", id, name: "Task", input: { description: "Explore the repo", prompt: "List the main modules" } });
      await this.sleep(STEP * 4);
      await this.stream("thinking", "Scanning the module layout.", id, STEP * slow);
      await this.toolCall("Glob", { pattern: "server/**/*.ts" }, "server/index.ts\nserver/agents.ts\nserver/store.ts", id);
      await this.stream("text", "The server has four modules: index, agents, store and approvals.", id, STEP * slow);
      if (this.cancelled) return { reason: "interrupted", started };
      this.emit({ kind: "tool_result", id, output: "Found 4 modules.", isError: false });
    }

    let answer =
      `Here is what I found for **"${text.trim().slice(0, 60)}"**.\n\n` +
      "- The spec describes a tree of agent tabs with approvals and themes.\n" +
      "- This answer streamed from the *mock* engine, so no tokens were spent.\n\n" +
      "```ts\nconst ready = true; // try: tools, approve, danger, child, error, long, slow\n```\n";
    if (t.includes("long")) {
      answer += "\n" + Array.from({ length: 12 }, (_, i) => `Paragraph ${i + 1}: ${LOREM}`).join("\n\n");
    }
    await this.stream("text", answer, null, STEP * slow);
    return { reason: this.cancelled ? "interrupted" : "end_turn", started };
  }

  private finish(reason: string, started: number) {
    this.emit({ kind: "usage", context: this.context, window: 200000, cost: 0.0004 * this.turns });
    this.emit({ kind: "stop", reason, cost: 0.0004 * this.turns, duration_ms: Date.now() - started });
  }

  interrupt() {
    if (!this.busy && this.pending.size === 0) return;
    this.cancelled = true;
    for (const [t, resolve] of this.timers) {
      clearTimeout(t);
      resolve();
    }
    this.timers.clear();
    for (const [id, p] of this.pending) {
      this.pending.delete(id);
      this.emit({ kind: "permission_cancel", id });
      p.resolve("deny");
    }
  }

  respondPermission(id: string, decision: "allow" | "deny") {
    const p = this.pending.get(id);
    if (!p) return;
    this.pending.delete(id);
    p.resolve(decision);
  }

  end() {
    if (!this.alive) return;
    this.interrupt();
    this.alive = false;
    this.opts.onEvent({ kind: "exit", code: 0 });
  }
}

const LOREM =
  "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.";
