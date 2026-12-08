// Grok backend: `grok agent --no-leader -m <model> --effort <e> stdio`, speaking
// ACP (JSON-RPC 2.0 over stdio). One process per console agent for now; the
// shared pre-warmed process per model@effort pair from the spec can come later.
import { existsSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";
import type { Engine, EngineSession, EngineStartOpts, EngineEvent } from "./types";
import { readLines } from "./types";
import { GROK_BIN } from "../config";

export function findGrok(): string | null {
  if (GROK_BIN) return GROK_BIN;
  const w = Bun.which("grok");
  if (w && !/\.(cmd|ps1)$/i.test(w)) return w;
  for (const c of [join(homedir(), ".grok", "bin", "grok.exe"), join(homedir(), ".grok", "bin", "grok")]) {
    if (existsSync(c)) return c;
  }
  return w ?? null;
}

export const grokEngine: Engine = {
  name: "grok",
  label: "Grok",
  models: ["grok-4.7", "grok-4.7-fast", "grok-4"],
  defaultModel: "grok-4.7",
  available() {
    const bin = findGrok();
    return bin ? { ok: true, note: bin } : { ok: false, note: "grok CLI not found (set GROK_BIN)" };
  },
  start(opts) {
    return new GrokSession(opts);
  },
};

type Pending = { resolve: (v: any) => void; reject: (e: any) => void; method: string };

class GrokSession implements EngineSession {
  private proc: ReturnType<typeof Bun.spawn> | null = null;
  alive = false;
  private nextId = 1;
  private pending = new Map<number, Pending>();
  private sessionId: string | null = null;
  private ready: Promise<void>;
  private permOptions = new Map<string, { rpcId: number | string; options: { optionId: string; kind: string }[] }>();
  private textBuf = "";
  private thinkBuf = "";
  private loading = false;
  private inTurn = false;
  private stderrTail: string[] = [];

  constructor(private opts: EngineStartOpts) {
    const bin = findGrok();
    if (!bin) {
      opts.onEvent({ kind: "error", message: "grok CLI not found" });
      opts.onEvent({ kind: "exit", code: null });
      this.ready = Promise.resolve();
      return;
    }
    const args = [bin, "agent", "--no-leader", "-m", opts.model];
    if (opts.effort) args.push("--effort", opts.effort);
    args.push("stdio");
    try {
      this.proc = Bun.spawn(args, { windowsHide: true, cwd: opts.cwd, env: process.env, stdin: "pipe", stdout: "pipe", stderr: "pipe" });
    } catch (e: any) {
      opts.onEvent({ kind: "error", message: `could not start grok: ${e?.message ?? e}` });
      opts.onEvent({ kind: "exit", code: null });
      this.ready = Promise.resolve();
      return;
    }
    this.alive = true;
    void readLines(this.proc.stdout as ReadableStream<Uint8Array>, (l) => this.onLine(l));
    void readLines(this.proc.stderr as ReadableStream<Uint8Array>, (l) => {
      this.stderrTail.push(l);
      if (this.stderrTail.length > 30) this.stderrTail.shift();
    });
    void this.proc.exited.then((code) => {
      const wasAlive = this.alive;
      this.alive = false;
      for (const p of this.pending.values()) p.reject(new Error("grok exited"));
      this.pending.clear();
      if (wasAlive && code !== 0 && this.stderrTail.length) opts.onEvent({ kind: "error", message: this.stderrTail.slice(-5).join("\n") });
      opts.onEvent({ kind: "exit", code });
    });
    this.ready = this.handshake().catch((e) => {
      this.emit({ kind: "error", message: `grok handshake failed: ${e?.message ?? e}` });
    });
  }

  get pid() {
    return this.proc?.pid;
  }

  private emit(e: EngineEvent) {
    this.opts.onEvent(e);
  }

  private writeRaw(obj: unknown) {
    if (!this.proc || !this.alive) return;
    try {
      const sink = this.proc.stdin as any;
      sink.write(JSON.stringify(obj) + "\n");
      sink.flush?.();
    } catch (e: any) {
      this.emit({ kind: "error", message: `write failed: ${e?.message ?? e}` });
    }
  }

  private request(method: string, params: unknown): Promise<any> {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      this.writeRaw({ jsonrpc: "2.0", id, method, params });
    });
  }

  private notify(method: string, params: unknown) {
    this.writeRaw({ jsonrpc: "2.0", method, params });
  }

  private async handshake() {
    await this.request("initialize", {
      protocolVersion: 1,
      clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
      clientInfo: { name: "agent-console", version: "0.1.10" },
    });
    const base = { cwd: this.opts.cwd, mcpServers: [] };
    if (this.opts.resumeSessionId) {
      const sid = this.opts.resumeSessionId;
      try {
        await this.request("session/resume", { sessionId: sid, ...base });
        this.sessionId = sid;
      } catch {
        this.loading = true; // suppress replayed history
        try {
          await this.request("session/load", { sessionId: sid, ...base });
          this.sessionId = sid;
        } catch (e) {
          this.loading = false;
          this.emit({ kind: "status", text: "could not resume the Grok session, starting a new one" });
        }
        this.loading = false;
      }
    }
    if (!this.sessionId) {
      const r = await this.request("session/new", base);
      this.sessionId = r?.sessionId ?? null;
    }
    if (this.sessionId) this.emit({ kind: "init", sessionId: this.sessionId, model: this.opts.model });
  }

  private flushText() {
    if (this.thinkBuf) {
      this.emit({ kind: "thinking", text: this.thinkBuf });
      this.thinkBuf = "";
    }
    if (this.textBuf) {
      this.emit({ kind: "text", text: this.textBuf });
      this.textBuf = "";
    }
  }

  private onLine(line: string) {
    let msg: any;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.id !== undefined && (msg.result !== undefined || msg.error !== undefined) && !msg.method) {
      const p = this.pending.get(msg.id);
      if (p) {
        this.pending.delete(msg.id);
        if (msg.error) p.reject(new Error(msg.error.message ?? JSON.stringify(msg.error)));
        else p.resolve(msg.result);
      }
      return;
    }
    if (msg.method === "session/update") return this.onUpdate(msg.params?.update ?? {}, msg.params);
    if (msg.method === "session/request_permission") return this.onPermission(msg);
    if (msg.id !== undefined && msg.method) {
      // A request we do not support (fs/terminal); we declared no such capabilities.
      this.writeRaw({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: `unsupported: ${msg.method}` } });
    }
  }

  private onUpdate(u: any, params: any) {
    if (this.loading) return;
    const kind = u.sessionUpdate;
    const text = u.content?.type === "text" ? u.content.text : "";
    switch (kind) {
      case "agent_message_chunk":
        if (this.thinkBuf) this.flushText();
        this.textBuf += text;
        if (text) this.emit({ kind: "delta", block: "text", text });
        break;
      case "agent_thought_chunk":
        if (this.textBuf) this.flushText();
        this.thinkBuf += text;
        if (text) this.emit({ kind: "delta", block: "thinking", text });
        break;
      case "tool_call":
        this.flushText();
        this.emit({ kind: "tool_call", id: u.toolCallId, name: u.title ?? u.kind ?? "tool", input: u.rawInput ?? {}, title: u.title, toolKind: u.kind });
        if (u.status === "completed" || u.status === "failed") {
          this.emit({ kind: "tool_update", id: u.toolCallId, status: u.status === "failed" ? "failed" : "done", output: acpContent(u) });
        }
        break;
      case "tool_call_update": {
        const st = u.status === "completed" ? "done" : u.status === "failed" ? "failed" : u.status ? "running" : undefined;
        const out = acpContent(u);
        if (st || out) this.emit({ kind: "tool_update", id: u.toolCallId, status: st as any, output: out || undefined, title: u.title });
        break;
      }
      case "usage_update":
      case "response_completed": {
        const usage = u.usage ?? u;
        const ctx = usage.contextTokens ?? usage.context_tokens ?? usage.totalTokens ?? usage.total_tokens;
        const win = usage.contextWindow ?? usage.context_window ?? 256000;
        if (ctx) this.emit({ kind: "usage", context: Number(ctx), window: Number(win) });
        break;
      }
      default:
        break;
    }
    void params;
  }

  private onPermission(msg: any) {
    const p = msg.params ?? {};
    const tc = p.toolCall ?? {};
    const id = String(msg.id);
    const options = (p.options ?? []) as { optionId: string; name: string; kind: string }[];
    this.permOptions.set(id, { rpcId: msg.id, options });
    this.emit({
      kind: "permission",
      id,
      name: tc.title ?? tc.kind ?? "tool",
      input: tc.rawInput ?? {},
      title: tc.title,
      toolKind: tc.kind,
      options,
    });
  }

  send(text: string) {
    void this.ready.then(async () => {
      if (!this.sessionId || !this.alive) {
        this.emit({ kind: "error", message: "grok session is not ready" });
        this.emit({ kind: "stop", reason: "error" });
        return;
      }
      this.inTurn = true;
      const started = Date.now();
      try {
        const r = await this.request("session/prompt", { sessionId: this.sessionId, prompt: [{ type: "text", text }] });
        this.flushText();
        this.emit({ kind: "stop", reason: r?.stopReason ?? "end_turn", duration_ms: Date.now() - started });
      } catch (e: any) {
        this.flushText();
        this.emit({ kind: "error", message: e?.message ?? String(e) });
        this.emit({ kind: "stop", reason: "error", duration_ms: Date.now() - started });
      } finally {
        this.inTurn = false;
      }
    });
  }

  interrupt() {
    if (this.sessionId && this.inTurn) this.notify("session/cancel", { sessionId: this.sessionId });
    for (const [id, p] of this.permOptions) {
      this.writeRaw({ jsonrpc: "2.0", id: p.rpcId, result: { outcome: { outcome: "cancelled" } } });
      this.permOptions.delete(id);
      this.emit({ kind: "permission_cancel", id });
    }
  }

  respondPermission(id: string, decision: "allow" | "deny", opts?: { always?: boolean }) {
    const p = this.permOptions.get(id);
    if (!p) return;
    this.permOptions.delete(id);
    const pick = (kinds: string[]) => p.options.find((o) => kinds.includes(o.kind));
    const opt =
      decision === "allow"
        ? pick(opts?.always ? ["allow_always", "allow_once"] : ["allow_once", "allow_always"])
        : pick(["reject_once", "reject_always"]);
    if (opt) this.writeRaw({ jsonrpc: "2.0", id: p.rpcId, result: { outcome: { outcome: "selected", optionId: opt.optionId } } });
    else this.writeRaw({ jsonrpc: "2.0", id: p.rpcId, result: { outcome: { outcome: "cancelled" } } });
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
    }, 1000);
  }
}

function acpContent(u: any): string {
  const parts: string[] = [];
  if (Array.isArray(u.content)) {
    for (const c of u.content) {
      if (c?.type === "content" && c.content?.type === "text") parts.push(c.content.text);
      else if (c?.type === "diff") parts.push(`diff ${c.path ?? ""}`);
      else if (c?.type === "terminal") parts.push("[terminal]");
    }
  }
  if (!parts.length && u.rawOutput !== undefined) parts.push(typeof u.rawOutput === "string" ? u.rawOutput : JSON.stringify(u.rawOutput));
  return parts.join("\n");
}
