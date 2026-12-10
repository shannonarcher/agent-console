// AgentManager: owns the live engine sessions, routes engine events into the
// transcript store and out to the browser, answers approvals, keeps the queue,
// and creates read-only subagent nodes for Task/Agent tool calls.
import type { Engine, EngineEvent, EngineSession } from "./engines/types";
import { Store } from "./store";
import { decide, describeTool, toolKind } from "./approvals";
import type { Effort, EngineName, PermMode, ServerMsg, StoredEvent, TreeNode } from "./types";
import { DEFAULT_CWD, IDLE_MINUTES } from "./config";

interface Runtime {
  session: EngineSession | null;
  turn: boolean;
  // engine tool_use id -> subagent node id
  subagents: Map<string, string>;
  // transcript seq of running tool_call rows, by engine tool id
  tools: Map<string, { node: string; seq: number }>;
  // pending approval cards by engine request id
  approvals: Map<string, { seq: number; toolKind: string; input: unknown }>;
  idleTimer: ReturnType<typeof setTimeout> | null;
  liveIndex: number;
  // the current turn was stopped (Stop, or a message sent now): its footer says "stopped"
  stopped?: boolean;
  // bumped on every start; events from an older process are ignored
  gen: number;
  lastStop: { seq: number; reason: string; count: number } | null;
}

export class AgentManager {
  private rt = new Map<string, Runtime>();

  constructor(
    public store: Store,
    private engines: Map<EngineName, Engine>,
    private broadcast: (m: ServerMsg) => void,
  ) {}

  // ---- tree helpers ----
  private node(id: string): TreeNode {
    const n = this.store.get(id);
    if (!n) throw new Error(`no such agent: ${id}`);
    return n;
  }

  private runtime(id: string): Runtime {
    let r = this.rt.get(id);
    if (!r) {
      r = { session: null, turn: false, subagents: new Map(), tools: new Map(), approvals: new Map(), idleTimer: null, liveIndex: 0, lastStop: null, gen: 0 };
      this.rt.set(id, r);
    }
    return r;
  }

  private setStatus(n: TreeNode, status: TreeNode["status"]) {
    if (n.status === status) return;
    n.status = status;
    n.updated = Date.now();
    this.store.saveTree();
    this.broadcast({ type: "node", node: n });
  }

  private touch(n: TreeNode) {
    n.updated = Date.now();
    this.store.saveTree();
    this.broadcast({ type: "node", node: n });
  }

  private record(nodeId: string, ev: Parameters<Store["append"]>[1]): StoredEvent {
    const stored = this.store.append(nodeId, ev);
    this.broadcast({ type: "event", node: nodeId, event: stored });
    return stored;
  }

  private update(nodeId: string, seq: number, changes: Record<string, unknown>) {
    const ev = this.store.patch(nodeId, seq, changes);
    if (ev) this.broadcast({ type: "update", node: nodeId, event: ev });
  }

  // ---- public ops ----
  spawn(o: { parent?: string | null; engine: EngineName; model?: string; effort?: Effort; title?: string; cwd?: string; mode?: PermMode; prompt?: string }): TreeNode {
    const eng = this.engines.get(o.engine);
    if (!eng) throw new Error(`unknown engine ${o.engine}`);
    const parent = o.parent ? this.store.get(o.parent) ?? null : null;
    const id = this.store.newId(false);
    const n: TreeNode = {
      id,
      parent: parent?.id ?? null,
      title: (o.title ?? "").trim() || `${eng.label} agent`,
      engine: o.engine,
      model: o.model || eng.defaultModel,
      // Spec: top-level chats start low, task children medium by default.
      effort: o.effort ?? (parent ? "medium" : "low"),
      perm_mode: o.mode ?? parent?.perm_mode ?? "auto",
      allow_always: parent ? [...parent.allow_always] : [],
      session_id: null,
      status: "idle",
      archived: false,
      readonly: false,
      cwd: o.cwd?.trim() || parent?.cwd || DEFAULT_CWD,
      created: Date.now(),
      updated: Date.now(),
      usage: { context: 0, window: 200000, input: 0, output: 0, cost: 0, turns: 0 },
      queue: [],
    };
    this.store.add(n);
    this.broadcast({ type: "tree", tree: this.store.nodes() });
    this.start(n, false);
    if (o.prompt?.trim()) this.send(n.id, o.prompt.trim());
    return n;
  }

  private start(n: TreeNode, resume: boolean) {
    const eng = this.engines.get(n.engine)!;
    const r = this.runtime(n.id);
    if (r.session?.alive) return;
    this.setStatus(n, "starting");
    const gen = ++r.gen;
    r.session = eng.start({
      model: n.model,
      effort: n.effort,
      cwd: n.cwd,
      resumeSessionId: resume ? n.session_id : null,
      onEvent: (e) => this.onEngineEvent(n.id, e, gen),
    });
    if (r.session.alive || n.engine === "mock") this.setStatus(n, "idle");
    this.armIdle(n.id);
  }

  send(id: string, text: string) {
    const n = this.node(id);
    if (n.readonly) throw new Error("subagent nodes are read-only");
    const r = this.runtime(id);
    if (r.turn) {
      // Queue, never cancel: goes out as one prompt when the turn ends.
      n.queue.push(text);
      this.touch(n);
      return;
    }
    if (!r.session?.alive) this.start(n, !!n.session_id);
    this.beginTurn(n, text);
  }

  private beginTurn(n: TreeNode, text: string) {
    const r = this.runtime(n.id);
    r.turn = true;
    r.liveIndex++;
    this.record(n.id, { kind: "user", text });
    this.setStatus(n, "working");
    this.broadcast({ type: "turn", node: n.id, state: "start" });
    n.usage.turns++;
    r.session!.send(text);
    this.armIdle(n.id);
  }

  sendNow(id: string) {
    const n = this.node(id);
    const r = this.runtime(id);
    if (!n.queue.length) return;
    if (r.turn) {
      r.stopped = true;
      r.session?.interrupt();
      // The queued text goes out when the interrupted turn stops.
      return;
    }
    this.flushQueue(n);
  }

  unqueue(id: string, index: number) {
    const n = this.node(id);
    if (index >= 0 && index < n.queue.length) {
      n.queue.splice(index, 1);
      this.touch(n);
    }
  }

  private flushQueue(n: TreeNode) {
    if (!n.queue.length) return;
    const text = n.queue.join("\n\n");
    n.queue = [];
    const r = this.runtime(n.id);
    if (!r.session?.alive) this.start(n, !!n.session_id);
    this.beginTurn(n, text);
  }

  interrupt(id: string) {
    const r = this.runtime(id);
    if (r.turn) r.stopped = true;
    r.session?.interrupt();
  }

  end(id: string, reason = "ended") {
    const n = this.node(id);
    const r = this.runtime(id);
    if (r.idleTimer) clearTimeout(r.idleTimer);
    r.idleTimer = null;
    if (r.session) {
      r.session.end();
      r.session = null;
    }
    if (r.turn) {
      r.turn = false;
      this.broadcast({ type: "turn", node: n.id, state: "end" });
    }
    for (const [tid] of r.approvals) this.cancelApproval(n.id, tid);
    if (n.status !== "ended") this.record(n.id, { kind: "stop", reason });
    this.setStatus(n, "ended");
  }

  resume(id: string) {
    const n = this.node(id);
    if (n.readonly) return;
    this.start(n, !!n.session_id);
    this.record(n.id, { kind: "status", text: n.session_id ? "resumed" : "started" });
    this.flushQueue(n);
  }

  endIdle() {
    let count = 0;
    for (const n of this.store.nodes()) {
      const r = this.rt.get(n.id);
      if (r?.session?.alive && !r.turn) {
        this.end(n.id, "ended (idle sweep)");
        count++;
      }
    }
    return count;
  }

  archive(id: string, archived: boolean) {
    const n = this.node(id);
    for (const m of [n, ...this.store.descendants(id)]) {
      if (archived && !m.readonly) {
        const r = this.rt.get(m.id);
        if (r?.session?.alive) this.end(m.id, "archived");
      }
      m.archived = archived;
      m.updated = Date.now();
    }
    this.store.saveTree();
    this.broadcast({ type: "tree", tree: this.store.nodes() });
  }

  // Removes the console's record only; engine session files are never touched.
  delete(id: string) {
    const n = this.node(id);
    for (const m of [...this.store.descendants(id), n]) {
      const r = this.rt.get(m.id);
      if (r?.session?.alive) {
        r.session.end();
      }
      this.rt.delete(m.id);
      this.store.remove(m.id);
      this.broadcast({ type: "removed", node: m.id });
    }
    this.broadcast({ type: "tree", tree: this.store.nodes() });
  }

  rename(id: string, title: string) {
    const n = this.node(id);
    n.title = title.trim() || n.title;
    this.touch(n);
  }

  setMode(id: string, mode: PermMode) {
    const n = this.node(id);
    for (const m of [n, ...this.store.descendants(id)]) {
      m.perm_mode = mode;
      m.updated = Date.now();
      // Switching to auto answers open cards that the rules would allow.
      if (mode === "auto") this.reconsiderApprovals(m.id);
    }
    this.store.saveTree();
    this.broadcast({ type: "tree", tree: this.store.nodes() });
  }

  setModel(id: string, model?: string, effort?: Effort) {
    const n = this.node(id);
    if (model) n.model = model;
    if (effort) n.effort = effort;
    this.touch(n);
    // Takes effect on the next start: end the live process so the next message restarts with the new settings.
    const r = this.rt.get(id);
    if (r?.session?.alive && !r.turn) {
      r.session.end();
      r.session = null;
      this.record(n.id, { kind: "status", text: `model set to ${n.model}@${n.effort}; restarts on the next message` });
      this.setStatus(n, "ended");
    }
  }

  approve(id: string, reqId: string, decision: "allow" | "deny" | "always", message?: string) {
    const n = this.node(id);
    const r = this.runtime(id);
    const p = r.approvals.get(reqId);
    if (!p || !r.session) return;
    r.approvals.delete(reqId);
    if (decision === "always" && !n.allow_always.includes(p.toolKind)) {
      n.allow_always.push(p.toolKind);
      for (const d of this.store.descendants(n.id)) if (!d.allow_always.includes(p.toolKind)) d.allow_always.push(p.toolKind);
      this.store.saveTree();
      this.broadcast({ type: "tree", tree: this.store.nodes() });
    }
    const allow = decision !== "deny";
    r.session.respondPermission(reqId, allow ? "allow" : "deny", { message, always: decision === "always" });
    this.update(n.id, p.seq, { status: allow ? "allowed" : "denied", by: decision === "always" ? "always" : "user" });
    if (decision === "always") this.reconsiderApprovals(n.id);
    if (r.approvals.size === 0 && r.turn) this.setStatus(n, "working");
  }

  // Answer any open cards that the current rules now allow (after "always" or a mode switch).
  private reconsiderApprovals(id: string) {
    const n = this.node(id);
    const r = this.rt.get(id);
    if (!r?.session) return;
    for (const [reqId, p] of [...r.approvals]) {
      const d = decide(n, { name: "", kind: p.toolKind, input: p.input });
      if (d.action === "allow") {
        r.approvals.delete(reqId);
        r.session.respondPermission(reqId, "allow");
        this.update(n.id, p.seq, { status: "allowed", by: d.by });
      }
    }
    if (r.approvals.size === 0 && r.turn) this.setStatus(n, "working");
  }

  private cancelApproval(nodeId: string, reqId: string) {
    const r = this.rt.get(nodeId);
    const p = r?.approvals.get(reqId);
    if (!r || !p) return;
    r.approvals.delete(reqId);
    this.update(nodeId, p.seq, { status: "denied", by: "auto", reason: "cancelled" });
  }

  // ---- engine events ----
  private onEngineEvent(id: string, e: EngineEvent, gen: number) {
    const n = this.store.get(id);
    if (!n) return;
    const r = this.runtime(id);
    if (gen !== r.gen) return; // a process that was already ended or replaced
    // Events that belong to a subagent go to its own node.
    const target = "parent" in e && e.parent ? r.subagents.get(e.parent) ?? id : id;
    switch (e.kind) {
      case "init":
        if (e.sessionId && n.session_id !== e.sessionId) {
          n.session_id = e.sessionId;
          this.touch(n);
        }
        break;
      case "delta":
        this.broadcast({ type: "delta", node: target, block: e.block, text: e.text, index: r.liveIndex, t: performance.timeOrigin + performance.now() });
        break;
      case "text":
        this.record(target, { kind: "text", text: e.text });
        r.liveIndex++;
        break;
      case "thinking":
        this.record(target, { kind: "thinking", text: e.text });
        r.liveIndex++;
        break;
      case "tool_call": {
        const kind = toolKind(e.name, e.toolKind);
        const title = e.title ?? describeTool(e.name, e.input);
        const ev = this.record(target, { kind: "tool_call", id: e.id, name: e.name, toolKind: kind, input: e.input, title, status: "running" });
        r.tools.set(e.id, { node: target, seq: ev.seq });
        if (kind === "delegate" && target === id) this.createSubagent(n, e.id, e.input);
        break;
      }
      case "tool_update": {
        const t = r.tools.get(e.id);
        if (t) {
          const changes: Record<string, unknown> = {};
          if (e.status) changes.status = e.status;
          if (e.output !== undefined) changes.output = clip(e.output);
          if (e.title) changes.title = e.title;
          this.update(t.node, t.seq, changes);
          if (e.status === "done" || e.status === "failed") r.tools.delete(e.id);
        }
        break;
      }
      case "tool_result": {
        const t = r.tools.get(e.id);
        if (t) {
          this.update(t.node, t.seq, { status: e.isError ? "failed" : "done", output: clip(e.output) });
          r.tools.delete(e.id);
        }
        const sub = r.subagents.get(e.id);
        if (sub) {
          const s = this.store.get(sub);
          if (s) {
            this.record(sub, { kind: "stop", reason: e.isError ? "failed" : "done" });
            this.setStatus(s, "ended");
          }
        }
        break;
      }
      case "permission":
        this.onPermission(n, r, e);
        break;
      case "permission_cancel":
        this.cancelApproval(id, e.id);
        if (r.approvals.size === 0 && r.turn) this.setStatus(n, "working");
        break;
      case "usage":
        if (e.context !== undefined) n.usage.context = e.context;
        if (e.window !== undefined) n.usage.window = e.window;
        if (e.input !== undefined) n.usage.input = e.input;
        if (e.output !== undefined) n.usage.output = e.output;
        if (e.cost !== undefined) n.usage.cost = e.cost;
        this.touch(n);
        break;
      case "stop": {
        r.turn = false;
        r.liveIndex++;
        // Any tool still marked running is finished as far as the turn goes.
        const stopped = !!r.stopped;
        r.stopped = false;
        for (const [tid, t] of r.tools) {
          this.update(t.node, t.seq, { status: stopped ? "stopped" : "failed" });
          r.tools.delete(tid);
        }
        this.record(id, { kind: "stop", reason: stopped ? "stopped" : e.reason, cost: e.cost, duration_ms: e.duration_ms });
        this.broadcast({ type: "turn", node: id, state: "end" });
        this.setStatus(n, r.session?.alive ? "idle" : "ended");
        this.armIdle(id);
        if (n.queue.length && r.session?.alive) this.flushQueue(n);
        break;
      }
      case "status":
        this.record(id, { kind: "status", text: e.text });
        break;
      case "error":
        this.record(id, { kind: "error", text: e.message });
        break;
      case "exit": {
        const wasTurn = r.turn;
        r.turn = false;
        r.session = null;
        if (wasTurn) {
          this.record(id, { kind: "stop", reason: `process exited${e.code != null ? ` (code ${e.code})` : ""}` });
          this.broadcast({ type: "turn", node: id, state: "end" });
        }
        for (const [tid] of r.approvals) this.cancelApproval(id, tid);
        if (n.status !== "ended") this.setStatus(n, "ended");
        break;
      }
    }
  }

  private onPermission(n: TreeNode, r: Runtime, e: Extract<EngineEvent, { kind: "permission" }>) {
    const kind = toolKind(e.name, e.toolKind);
    const title = e.title ?? describeTool(e.name, e.input);
    const d = decide(n, { name: e.name, kind, input: e.input });
    const ev = this.record(n.id, {
      kind: "approval",
      id: e.id,
      name: e.name,
      toolKind: kind,
      input: e.input,
      title,
      reason: d.action === "ask" ? d.reason : null,
      status: d.action === "allow" ? "allowed" : "pending",
      by: d.action === "allow" ? d.by : undefined,
    });
    if (d.action === "allow") {
      r.session?.respondPermission(e.id, "allow");
      return;
    }
    r.approvals.set(e.id, { seq: ev.seq, toolKind: kind, input: e.input });
    this.setStatus(n, "waiting");
  }

  private createSubagent(parent: TreeNode, toolId: string, input: any) {
    const id = this.store.newId(true);
    const title = typeof input?.description === "string" ? input.description : typeof input?.prompt === "string" ? input.prompt.slice(0, 60) : "subagent";
    const s: TreeNode = {
      ...parent,
      id,
      parent: parent.id,
      title,
      session_id: null,
      status: "working",
      archived: false,
      readonly: true,
      allow_always: [],
      created: Date.now(),
      updated: Date.now(),
      usage: { context: 0, window: parent.usage.window, input: 0, output: 0, cost: 0, turns: 0 },
      queue: [],
    };
    this.store.add(s);
    this.runtime(parent.id).subagents.set(toolId, id);
    this.record(id, { kind: "subagent", id: toolId, title, status: "running" });
    if (typeof input?.prompt === "string") this.record(id, { kind: "user", text: input.prompt });
    this.broadcast({ type: "tree", tree: this.store.nodes() });
  }

  private armIdle(id: string) {
    const r = this.runtime(id);
    if (r.idleTimer) clearTimeout(r.idleTimer);
    r.idleTimer = null;
    if (!IDLE_MINUTES) return;
    r.idleTimer = setTimeout(() => {
      const rr = this.rt.get(id);
      if (rr?.session?.alive && !rr.turn && rr.approvals.size === 0) this.end(id, `ended after ${IDLE_MINUTES} idle minutes`);
    }, IDLE_MINUTES * 60_000);
  }

  shutdown() {
    for (const [id, r] of this.rt) {
      if (r.session?.alive) {
        r.session.end();
        const n = this.store.get(id);
        if (n) n.status = "ended";
      }
    }
    this.store.flushTree();
  }
}

function clip(s: string, max = 4000): string {
  return s.length > max ? s.slice(0, max) + `\n... (${s.length - max} more chars)` : s;
}
