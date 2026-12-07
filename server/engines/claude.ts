// Claude Code backend: `claude -p` speaking stream-json on stdin/stdout.
// Permission prompts arrive as control_request/can_use_tool and are answered
// with control_response. Interrupts are control_request/interrupt.
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { homedir } from "node:os";
import type { Engine, EngineSession, EngineStartOpts, EngineEvent } from "./types";
import { readLines } from "./types";
import { CLAUDE_BIN } from "../config";

export function findClaude(): string | null {
  if (CLAUDE_BIN) return CLAUDE_BIN;
  const candidates: string[] = [];
  const w = Bun.which("claude");
  if (w) {
    candidates.push(w);
    // npm's POSIX shim on Windows is a shell script; prefer the native exe next to it.
    candidates.push(join(dirname(w), "node_modules", "@anthropic-ai", "claude-code", "bin", "claude.exe"));
    candidates.push(join(dirname(w), "node_modules", "@anthropic-ai", "claude-code", "bin", "claude"));
  }
  candidates.push(join(homedir(), ".local", "bin", "claude.exe"), join(homedir(), ".local", "bin", "claude"));
  if (process.platform === "win32") {
    // The sh shim cannot be spawned directly on Windows; skip extensionless files that are scripts.
    const exe = candidates.find((c) => /\.exe$/i.test(c) && existsSync(c));
    if (exe) return exe;
    const cmd = w ? join(dirname(w), "claude.cmd") : null;
    if (cmd && existsSync(cmd)) return cmd;
    return null;
  }
  return candidates.find((c) => existsSync(c)) ?? null;
}

export const claudeEngine: Engine = {
  name: "claude",
  label: "Claude Code",
  models: ["opus", "sonnet", "haiku", "claude-fable-5-1", "claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
  defaultModel: "sonnet",
  available() {
    const bin = findClaude();
    return bin ? { ok: true, note: bin } : { ok: false, note: "claude CLI not found (set CLAUDE_BIN)" };
  },
  start(opts) {
    return new ClaudeSession(opts);
  },
};

class ClaudeSession implements EngineSession {
  private proc: ReturnType<typeof Bun.spawn> | null = null;
  alive = false;
  private seen = new Set<string>();
  private pendingInputs = new Map<string, unknown>();
  private reqId = 0;
  private stderrTail: string[] = [];
  private cumulativeCost = 0;
  private window = 200000;

  constructor(private opts: EngineStartOpts) {
    const bin = findClaude();
    if (!bin) {
      opts.onEvent({ kind: "error", message: "claude CLI not found" });
      opts.onEvent({ kind: "exit", code: null });
      return;
    }
    const args = [
      bin,
      "-p",
      "--input-format",
      "stream-json",
      "--output-format",
      "stream-json",
      "--verbose",
      "--include-partial-messages",
      "--permission-prompt-tool",
      "stdio",
      "--model",
      opts.model,
    ];
    if (opts.effort) args.push("--effort", opts.effort);
    if (opts.resumeSessionId) args.push("--resume", opts.resumeSessionId);
    if (opts.systemPromptAppend) args.push("--append-system-prompt", opts.systemPromptAppend);

    // Do not let a console that itself runs inside Claude Code confuse the child.
    const env = { ...process.env };
    delete env.CLAUDECODE;
    delete env.CLAUDE_CODE_ENTRYPOINT;

    try {
      this.proc = Bun.spawn(args, {
        windowsHide: true,
        cwd: opts.cwd,
        env,
        stdin: "pipe",
        stdout: "pipe",
        stderr: "pipe",
      });
    } catch (e: any) {
      opts.onEvent({ kind: "error", message: `could not start claude: ${e?.message ?? e}` });
      opts.onEvent({ kind: "exit", code: null });
      return;
    }
    this.alive = true;
    void readLines(this.proc.stdout as ReadableStream<Uint8Array>, (line) => this.onLine(line));
    void readLines(this.proc.stderr as ReadableStream<Uint8Array>, (line) => {
      this.stderrTail.push(line);
      if (this.stderrTail.length > 30) this.stderrTail.shift();
    });
    void this.proc.exited.then((code) => {
      const wasAlive = this.alive;
      this.alive = false;
      if (wasAlive && code !== 0 && this.stderrTail.length) {
        opts.onEvent({ kind: "error", message: this.stderrTail.slice(-5).join("\n") });
      }
      opts.onEvent({ kind: "exit", code });
    });
  }

  get pid() {
    return this.proc?.pid;
  }

  private write(obj: unknown) {
    if (!this.proc || !this.alive) return;
    try {
      const sink = this.proc.stdin as any;
      sink.write(JSON.stringify(obj) + "\n");
      sink.flush?.();
    } catch (e: any) {
      this.opts.onEvent({ kind: "error", message: `write failed: ${e?.message ?? e}` });
    }
  }

  private emit(e: EngineEvent) {
    this.opts.onEvent(e);
  }

  private onLine(line: string) {
    let msg: any;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    const parent: string | null = msg.parent_tool_use_id ?? null;
    switch (msg.type) {
      case "system":
        if (msg.subtype === "init") {
          this.emit({ kind: "init", sessionId: msg.session_id, model: msg.model });
        } else if (msg.subtype === "compact_boundary") {
          this.emit({ kind: "status", text: "context compacted" });
        }
        break;
      case "stream_event": {
        const ev = msg.event ?? {};
        if (ev.type === "content_block_delta") {
          const d = ev.delta ?? {};
          if (d.type === "text_delta" && d.text) this.emit({ kind: "delta", block: "text", text: d.text, parent });
          else if (d.type === "thinking_delta" && d.thinking) this.emit({ kind: "delta", block: "thinking", text: d.thinking, parent });
        } else if (ev.type === "message_start") {
          const u = ev.message?.usage;
          if (u && !parent) this.emitContext(u);
        }
        break;
      }
      case "assistant": {
        const m = msg.message ?? {};
        const blocks: any[] = Array.isArray(m.content) ? m.content : [];
        blocks.forEach((b, i) => {
          const key = `${m.id ?? "?"}:${b.type}:${i}:${(b.text ?? b.thinking ?? b.id ?? "").toString().length}`;
          if (this.seen.has(key)) return;
          this.seen.add(key);
          if (b.type === "text" && b.text) this.emit({ kind: "text", text: b.text, parent });
          else if (b.type === "thinking" && b.thinking) this.emit({ kind: "thinking", text: b.thinking, parent });
          else if (b.type === "tool_use") this.emit({ kind: "tool_call", id: b.id, name: b.name, input: b.input, parent });
        });
        if (m.usage && !parent) this.emitContext(m.usage);
        break;
      }
      case "user": {
        const m = msg.message ?? {};
        const blocks: any[] = Array.isArray(m.content) ? m.content : [];
        for (const b of blocks) {
          if (b.type === "tool_result") {
            this.emit({ kind: "tool_result", id: b.tool_use_id, output: contentText(b.content), isError: !!b.is_error, parent });
          }
        }
        break;
      }
      case "result": {
        const mu = msg.modelUsage ?? {};
        for (const k of Object.keys(mu)) if (mu[k]?.contextWindow) this.window = mu[k].contextWindow;
        const cost = typeof msg.total_cost_usd === "number" ? msg.total_cost_usd : undefined;
        if (cost !== undefined) this.cumulativeCost = cost;
        const u = msg.usage ?? {};
        this.emit({
          kind: "usage",
          window: this.window,
          input: u.input_tokens,
          output: u.output_tokens,
          cost: this.cumulativeCost,
        });
        if (msg.is_error && typeof msg.result === "string" && msg.result) {
          this.emit({ kind: "error", message: msg.result });
        }
        this.emit({ kind: "stop", reason: msg.subtype ?? "end_turn", cost, duration_ms: msg.duration_ms });
        break;
      }
      case "control_request": {
        const r = msg.request ?? {};
        if (r.subtype === "can_use_tool") {
          this.pendingInputs.set(msg.request_id, r.input);
          this.emit({ kind: "permission", id: msg.request_id, name: r.tool_name, input: r.input, parent });
        } else if (r.subtype === "hook_callback" || r.subtype === "mcp_message") {
          // Not supported by the console; answer with an error so the CLI moves on.
          this.write({ type: "control_response", response: { subtype: "error", request_id: msg.request_id, error: "unsupported" } });
        }
        break;
      }
      case "control_cancel_request":
        if (msg.request_id) {
          this.pendingInputs.delete(msg.request_id);
          this.emit({ kind: "permission_cancel", id: msg.request_id });
        }
        break;
      default:
        break;
    }
  }

  private emitContext(u: any) {
    const context = (u.input_tokens ?? 0) + (u.cache_creation_input_tokens ?? 0) + (u.cache_read_input_tokens ?? 0);
    if (context > 0) this.emit({ kind: "usage", context, window: this.window });
  }

  send(text: string) {
    this.write({ type: "user", message: { role: "user", content: [{ type: "text", text }] } });
  }

  interrupt() {
    this.write({ type: "control_request", request_id: `int-${++this.reqId}`, request: { subtype: "interrupt" } });
  }

  respondPermission(id: string, decision: "allow" | "deny", opts?: { message?: string }) {
    const input = this.pendingInputs.get(id);
    this.pendingInputs.delete(id);
    const response =
      decision === "allow"
        ? { behavior: "allow", updatedInput: input ?? {} }
        : { behavior: "deny", message: opts?.message ?? "Denied in Agent Console" };
    this.write({ type: "control_response", response: { subtype: "success", request_id: id, response } });
  }

  end() {
    if (!this.proc) return;
    const p = this.proc;
    this.alive = false;
    try {
      (p.stdin as any).end?.();
    } catch {}
    setTimeout(() => {
      try {
        if (p.exitCode === null) p.kill();
      } catch {}
    }, 1500);
  }
}

function contentText(c: unknown): string {
  if (typeof c === "string") return c;
  if (Array.isArray(c))
    return c
      .map((b: any) => (typeof b === "string" ? b : b?.type === "text" ? b.text : b?.type === "image" ? "[image]" : JSON.stringify(b)))
      .join("\n");
  if (c == null) return "";
  return JSON.stringify(c);
}
