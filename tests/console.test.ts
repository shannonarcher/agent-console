// End-to-end over the websocket with the mock engine: spawn, stream, approve,
// subagent, queue, end/resume, and persistence across a server restart.
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "..");
let stateDir: string;
let proc: ReturnType<typeof Bun.spawn> | null = null;
let base = "";
let referenceServer = false;

async function startServer(): Promise<void> {
  // The suite runs against the Rust release binary when it has been built, else the
  // Bun reference server. CONSOLE_SERVER_CMD overrides (e.g. the debug binary).
  const exe = join(ROOT, "target", "release", process.platform === "win32" ? "agent-console.exe" : "agent-console");
  const cmd = process.env.CONSOLE_SERVER_CMD
    ? process.env.CONSOLE_SERVER_CMD.split(" ")
    : existsSync(exe)
      ? [exe]
      : ["bun", "run", join(ROOT, "server", "index.ts")];
  referenceServer = cmd.some((part) => /server[\\/]index\.ts$/.test(part));
  console.log("server under test:", cmd.join(" "));
  proc = Bun.spawn(cmd, {
    windowsHide: true,
    cwd: ROOT,
    env: { ...process.env, PORT: "0", STATE_DIR: stateDir, PROJECTS_DIR: join(stateDir, "projects"), ENGINES: "mock", MOCK_STEP_MS: "2", IDLE_MINUTES: "0", HOST_IDLE_EXIT_SECS: "20" },
    stdout: "pipe",
    stderr: "pipe",
  });
  const reader = (proc.stdout as ReadableStream<Uint8Array>).getReader();
  const dec = new TextDecoder();
  let buf = "";
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += dec.decode(value);
    const m = buf.match(/listening on (http:\/\/[^\s]+)/);
    if (m) {
      base = m[1];
      // keep draining so the child never blocks on a full pipe
      void (async () => {
        try {
          while (!(await reader.read()).done) {}
        } catch {}
      })();
      return;
    }
  }
  throw new Error("server did not start: " + buf);
}

// Stops the web server and, for the Rust implementation, the engine host behind it
// (scope all), so a "restart" exercises persistence rather than the host surviving.
async function stopServer() {
  if (!proc) return;
  try {
    await fetch(base + "/admin/shutdown", { method: "POST", headers: { "x-console-admin": "1", "x-console-scope": "all" } });
    await Promise.race([proc.exited, new Promise((r) => setTimeout(r, 3000))]);
  } catch {}
  proc.kill();
  await proc.exited;
  await new Promise((r) => setTimeout(r, 500));
  proc = null;
}

class Client {
  ws!: WebSocket;
  msgs: any[] = [];
  waiters: { pred: (m: any) => boolean; resolve: (m: any) => void }[] = [];
  async open() {
    this.ws = new WebSocket(base.replace("http", "ws") + "/ws");
    this.ws.onmessage = (e) => {
      const m = JSON.parse(String(e.data));
      this.msgs.push(m);
      for (const w of [...this.waiters]) {
        if (w.pred(m)) {
          this.waiters.splice(this.waiters.indexOf(w), 1);
          w.resolve(m);
        }
      }
    };
    await new Promise<void>((res, rej) => {
      this.ws.onopen = () => res();
      this.ws.onerror = (e) => rej(e);
    });
    return this.wait((m) => m.type === "hello");
  }
  send(op: any) {
    this.ws.send(JSON.stringify(op));
  }
  // Sequential waits only look at messages after the previous match, so a test
  // reads the stream in order and never matches a stale earlier message.
  pos = 0;
  wait(pred: (m: any) => boolean, ms = 10000): Promise<any> {
    for (let i = this.pos; i < this.msgs.length; i++) {
      if (pred(this.msgs[i])) {
        this.pos = i + 1;
        return Promise.resolve(this.msgs[i]);
      }
    }
    this.pos = this.msgs.length;
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("timeout waiting for: " + pred.toString().slice(0, 160))), ms);
      this.waiters.push({
        pred,
        resolve: (m) => {
          clearTimeout(t);
          this.pos = this.msgs.indexOf(m) + 1;
          resolve(m);
        },
      });
    });
  }
  close() {
    this.ws.close();
  }
}

beforeAll(async () => {
  stateDir = mkdtempSync(join(tmpdir(), "agent-console-test-"));
  await startServer();
});
afterAll(async () => {
  await stopServer();
  rmSync(stateDir, { recursive: true, force: true });
});

describe("console over websocket", () => {
  test("healthz", async () => {
    const r = await fetch(base + "/healthz");
    expect(r.status).toBe(200);
    const j = await r.json();
    expect(j.ok).toBe(true);
    expect(j.engines).toEqual(["mock"]);
  });

  test("spawn, stream a turn, approve a card, subagent appears, stop", async () => {
    const c = new Client();
    const hello = await c.open();
    expect(hello.engines.map((e: any) => e.name)).toEqual(["mock"]);

    c.send({ op: "spawn", engine: "mock", title: "T1", mode: "ask", prompt: "please approve and spawn a child with tools" });
    const tree = await c.wait((m) => m.type === "tree" && m.tree.length >= 1);
    const node = tree.tree[0];
    expect(node.id).toBe("a1");
    expect(node.title).toBe("T1");
    // the console's "new agents" effort setting (high on the Rust server; the Bun reference has none: low)
    expect(node.effort).toBe(hello.theme?.default_effort ?? "low");

    // deltas stream, then a finalized thinking event
    await c.wait((m) => m.type === "delta" && m.node === "a1" && m.block === "thinking");
    await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "thinking");

    // a run of tool calls
    const tool = await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "tool_call" && m.event.name === "Grep");
    expect(tool.event.toolKind).toBe("search");
    await c.wait((m) => m.type === "update" && m.node === "a1" && m.event.seq === tool.event.seq && m.event.status === "done");

    // approval card in ask mode: bun test is not on the allow list
    const card = await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "approval");
    expect(card.event.status).toBe("pending");
    expect(card.event.reason).toBeNull();
    expect(card.event.toolKind).toBe("execute");
    await c.wait((m) => m.type === "node" && m.node.id === "a1" && m.node.status === "waiting");
    c.send({ op: "approve", node: "a1", id: card.event.id, decision: "always" });
    const decided = await c.wait((m) => m.type === "update" && m.node === "a1" && m.event.seq === card.event.seq);
    expect(decided.event.status).toBe("allowed");
    expect(decided.event.by).toBe("always");

    // the allowed Bash tool runs (the Rust console announces the call before its card, so
    // only its finishing update is sure to come after the decision)
    await c.wait((m) => m.type === "update" && m.node === "a1" && m.event.kind === "tool_call" && m.event.name === "Bash" && m.event.status === "done");

    // subagent: a read-only child node with its own events
    const subTree = await c.wait((m) => m.type === "tree" && m.tree.some((n: any) => n.readonly));
    const sub = subTree.tree.find((n: any) => n.readonly);
    expect(sub.parent).toBe("a1");
    expect(sub.id).toBe("s1");
    expect(sub.title).toBe("Explore the repo");
    await c.wait((m) => m.type === "event" && m.node === "s1" && m.event.kind === "text");
    await c.wait((m) => m.type === "event" && m.node === "s1" && m.event.kind === "stop");
    await c.wait((m) => m.type === "node" && m.node.id === "s1" && m.node.status === "ended");

    // final answer and stop
    const text = await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "text" && m.event.text.includes("Here is what I found"));
    expect(text.event.text).toContain("mock");
    const stop = await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "stop");
    expect(stop.event.reason).toBe("end_turn");
    await c.wait((m) => m.type === "turn" && m.node === "a1" && m.state === "end");
    const idle = await c.wait((m) => m.type === "node" && m.node.id === "a1" && m.node.status === "idle");
    expect(idle.node.usage.context).toBeGreaterThan(1000);

    // history comes back ordered
    c.send({ op: "open", node: "a1" });
    const hist = await c.wait((m) => m.type === "history" && m.node === "a1");
    expect(hist.events[0].kind).toBe("user");
    expect(hist.events.map((e: any) => e.kind)).toContain("approval");
    expect(hist.events[hist.events.length - 1].kind).toBe("stop");
    c.close();
  });

  test("hard-deny command always shows a card in auto mode, deny works", async () => {
    const c = new Client();
    await c.open();
    c.send({ op: "spawn", engine: "mock", title: "T2", mode: "auto", prompt: "danger" });
    const card = await c.wait((m) => m.type === "event" && m.event.kind === "approval" && m.node !== "a1");
    expect(card.event.status).toBe("pending");
    expect(card.event.reason).toBe("recursive delete");
    c.send({ op: "approve", node: card.node, id: card.event.id, decision: "deny" });
    const decided = await c.wait((m) => m.type === "update" && m.node === card.node && m.event.seq === card.event.seq);
    expect(decided.event.status).toBe("denied");
    const txt = await c.wait((m) => m.type === "event" && m.node === card.node && m.event.kind === "text" && /will not run/.test(m.event.text));
    expect(txt).toBeTruthy();
    await c.wait((m) => m.type === "event" && m.node === card.node && m.event.kind === "stop");
    c.close();
  });

  test("queued messages stay ordered and are delivered once across interrupts", async () => {
    const c = new Client();
    await c.open();
    c.send({ op: "spawn", engine: "mock", title: "T3", prompt: "slow start" });
    const tree = await c.wait((m) => m.type === "tree" && m.tree.some((n: any) => n.title === "T3"));
    const id = tree.tree.find((n: any) => n.title === "T3").id;
    await c.wait((m) => m.type === "turn" && m.node === id && m.state === "start");
    c.send({ op: "send", node: id, text: "second" });
    c.send({ op: "send", node: id, text: "third" });
    const queued = await c.wait((m) => m.type === "node" && m.node.id === id && m.node.queue.length === 2);
    expect(queued.node.queue).toEqual(["second", "third"]);
    c.send({ op: "interrupt", node: id });
    const stop = await c.wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop");
    expect(stop.event.reason).toBe("stopped");
    // The Bun reference drains on Stop. Rust holds the queue until fresh instructions.
    const users = referenceServer
      ? ["slow start", "second\n\nthird"]
      : ["slow start", "second\n\nthird\n\nslow continue", "fourth\n\nfifth"];
    if (!referenceServer) {
      const idle = await c.wait((m) => m.type === "node" && m.node.id === id && m.node.status === "idle");
      expect(idle.node.queue).toEqual(["second", "third"]);
      c.send({ op: "open", node: id });
      const held = await c.wait((m) => m.type === "history" && m.node === id);
      expect(held.events.at(-1).seq).toBe(stop.event.seq);

      c.send({ op: "send", node: id, text: "slow continue" });
      await c.wait((m) => m.type === "turn" && m.node === id && m.state === "start");
      c.send({ op: "send", node: id, text: "fourth" });
      c.send({ op: "send", node: id, text: "fifth" });
      const next = await c.wait((m) => m.type === "node" && m.node.id === id && m.node.queue.length === 2);
      expect(next.node.queue).toEqual(["fourth", "fifth"]);
      c.send({ op: "queue_action", node: id, revision: next.node.queue_revision, index: 0, action: "start_queue" });
      const interrupted = await c.wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop");
      expect(interrupted.event.reason).toBe("stopped");
    }
    const batch = await c.wait((m) => m.type === "event" && m.node === id && m.event.kind === "user");
    expect(batch.event.text).toBe(users.at(-1));
    const done = await c.wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop");
    expect(done.event.seq).toBeGreaterThan(stop.event.seq);
    expect(done.event.reason).toBe("end_turn");
    const idle = await c.wait((m) => m.type === "node" && m.node.id === id && m.node.status === "idle");
    expect(idle.node.queue).toEqual([]);
    c.send({ op: "open", node: id });
    const history = await c.wait((m) => m.type === "history" && m.node === id);
    expect(history.events.filter((e: any) => e.kind === "user").map((e: any) => e.text)).toEqual(users);
    c.close();
  });

  test("end, resume, rename, mode, archive and delete", async () => {
    const c = new Client();
    await c.open();
    c.send({ op: "spawn", engine: "mock", title: "T4" });
    const tree = await c.wait((m) => m.type === "tree" && m.tree.some((n: any) => n.title === "T4"));
    const id = tree.tree.find((n: any) => n.title === "T4").id;
    c.send({ op: "end", node: id });
    await c.wait((m) => m.type === "node" && m.node.id === id && m.node.status === "ended");
    // sending to an ended agent resumes it
    c.send({ op: "send", node: id, text: "hello again" });
    await c.wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop" && m.event.reason === "end_turn");
    c.send({ op: "rename", node: id, title: "Renamed" });
    await c.wait((m) => m.type === "node" && m.node.id === id && m.node.title === "Renamed");
    c.send({ op: "mode", node: id, mode: "ask" });
    await c.wait((m) => m.type === "tree" && m.tree.find((n: any) => n.id === id)?.perm_mode === "ask");
    c.send({ op: "archive", node: id });
    await c.wait((m) => m.type === "tree" && m.tree.find((n: any) => n.id === id)?.archived === true);
    c.send({ op: "delete", node: id });
    await c.wait((m) => m.type === "removed" && m.node === id);
    c.close();
  });

  test("tree and transcripts survive a server restart", async () => {
    await stopServer();
    await startServer();
    const c = new Client();
    const hello = await c.open();
    const a1 = hello.tree.find((n: any) => n.id === "a1");
    expect(a1).toBeTruthy();
    // Rust restores idle chats and re-arms their idle timers. The Bun reference ends every chat.
    expect(a1.status).toBe(referenceServer ? "ended" : "idle");
    expect(a1.allow_always).toEqual(["execute"]);
    expect(a1.session_id).toMatch(/^mock-/);
    c.send({ op: "open", node: "a1" });
    const hist = await c.wait((m) => m.type === "history" && m.node === "a1");
    expect(hist.events.length).toBeGreaterThan(5);
    const approval = hist.events.find((e: any) => e.kind === "approval");
    expect(approval.status).toBe("allowed"); // patch lines were folded in on load
    // resumes with the saved session id on the next message
    c.send({ op: "send", node: "a1", text: "after restart" });
    await c.wait((m) => m.type === "event" && m.node === "a1" && m.event.kind === "stop" && m.event.reason === "end_turn");
    const n = await c.wait((m) => m.type === "node" && m.node.id === "a1" && m.node.status === "idle");
    expect(n.node.session_id).toBe(a1.session_id);
    c.close();
  });
});
