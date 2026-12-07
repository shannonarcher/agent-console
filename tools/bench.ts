// Latency bench for the console. Drives the mock engine over the websocket and
// measures, from the browser's point of view:
//   spawn      spawn op -> tree frame with the new agent
//   ttft       send op -> first delta frame of the turn (engine emits immediately: "fast")
//   wire       server serialization timestamp (frame.t) -> client receive, per delta frame
//   open       open op -> history frame (tab switch cost on the server + wire)
//   turn       send op -> stop event for a "fast" turn
//   frames/s   delta frames per second during a "long fast" turn
// Usage: bun run tools/bench.ts [http://127.0.0.1:4811] [turns]
import { tmpdir } from "node:os";
import { join } from "node:path";

const base = process.argv[2] ?? process.env.BASE ?? "http://127.0.0.1:4811";
const TURNS = Number(process.argv[3] ?? process.env.TURNS ?? 20);

const nowMs = () => performance.timeOrigin + performance.now();
const pct = (xs: number[], p: number) => {
  if (!xs.length) return 0;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.round((s.length - 1) * p))];
};
const fmt = (xs: number[]) => `${pct(xs, 0.5).toFixed(2)} / ${pct(xs, 0.95).toFixed(2)} / ${Math.max(...xs).toFixed(2)}`;

const ws = new WebSocket(base.replace("http", "ws") + "/ws");
const msgs: any[] = [];
let pos = 0;
const waiters: { pred: (m: any) => boolean; resolve: (m: any) => void }[] = [];
const wire: number[] = [];
let deltaCount = 0;
let offset = 0;
ws.onmessage = (e) => {
  const t = nowMs();
  const m = JSON.parse(String(e.data));
  m._rx = t;
  if (m.type === "delta") {
    deltaCount++;
    if (typeof m.t === "number") wire.push(t - (m.t - offset));
  }
  msgs.push(m);
  for (const w of [...waiters]) {
    if (w.pred(m)) {
      waiters.splice(waiters.indexOf(w), 1);
      w.resolve(m);
    }
  }
};
function wait(pred: (m: any) => boolean, ms = 30000): Promise<any> {
  for (let i = pos; i < msgs.length; i++) {
    if (pred(msgs[i])) {
      pos = i + 1;
      return Promise.resolve(msgs[i]);
    }
  }
  pos = msgs.length;
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error("timeout: " + pred.toString().slice(0, 100) + " last=" + JSON.stringify(msgs.slice(-2)).slice(0, 300))), ms);
    waiters.push({
      pred,
      resolve: (m) => {
        clearTimeout(t);
        pos = msgs.indexOf(m) + 1;
        resolve(m);
      },
    });
  });
}
const send = (op: any) => ws.send(JSON.stringify(op));

await new Promise<void>((res, rej) => {
  ws.onopen = () => res();
  ws.onerror = (e) => rej(e);
});
const hello = await wait((m) => m.type === "hello");
// Clock calibration: offset = server clock - client clock, from the median of 40 pings
// (assumes a symmetric round trip). Also gives the raw websocket round-trip time.
const offsets: number[] = [];
const rtts: number[] = [];
for (let i = 0; i < 40; i++) {
  const t0 = nowMs();
  send({ op: "ping", t0 });
  const pong = await wait((m) => m.type === "pong"); // pongs arrive in order; float echo may differ by an ulp
  const t1 = pong._rx;
  rtts.push(t1 - t0);
  offsets.push(pong.t - (t0 + t1) / 2);
}
offset = pct(offsets, 0.5);
const health = await (await fetch(base + "/healthz")).json();
console.log(`# ${base}  impl=${health.impl ?? "bun"}  turns=${TURNS}`);

// spawn
const spawnT: number[] = [];
const before = new Set(hello.tree.map((n: any) => n.id));
let id = "";
for (let i = 0; i < 5; i++) {
  const t0 = performance.now();
  // its own new folder under the temp dir (never a new project in the real projects folder)
  const cwd = join(tmpdir(), "agent-console-bench", `${Date.now()}-${i}`);
  send({ op: "spawn", engine: "mock", title: `bench ${i}`, cwd, worktree: false });
  const tree = await wait((m) => m.type === "tree" && m.tree.some((n: any) => n.title === `bench ${i}` && !before.has(n.id)));
  spawnT.push(performance.now() - t0);
  id = tree.tree.find((n: any) => n.title === `bench ${i}`).id;
  before.add(id);
}

// ttft + turn, "fast": the mock emits its first delta with no pacing
const ttft: number[] = [];
const turn: number[] = [];
for (let i = 0; i < TURNS; i++) {
  const t0 = performance.now();
  send({ op: "send", node: id, text: `fast turn ${i}` });
  await wait((m) => m.type === "delta" && m.node === id);
  ttft.push(performance.now() - t0);
  await wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop");
  turn.push(performance.now() - t0);
}

// frames per second on a long answer
deltaCount = 0;
const t1 = performance.now();
send({ op: "send", node: id, text: "long fast" });
await wait((m) => m.type === "event" && m.node === id && m.event.kind === "stop");
const longMs = performance.now() - t1;
const fps = (deltaCount / longMs) * 1000;

// open (tab switch): history page for the node that now has a few hundred events
const open: number[] = [];
for (let i = 0; i < 30; i++) {
  const t0 = performance.now();
  send({ op: "open", node: id });
  await wait((m) => m.type === "history" && m.node === id);
  open.push(performance.now() - t0);
}
const hist = msgs.filter((m) => m.type === "history" && m.node === id).pop();

console.log("");
console.log("| metric | p50 / p95 / max (ms) | n |");
console.log("|---|---|---|");
console.log(`| ws round trip (ping → pong) | ${fmt(rtts)} | ${rtts.length} |`);
console.log(`| spawn → tree frame | ${fmt(spawnT)} | ${spawnT.length} |`);
console.log(`| send → first delta (ttft, mock fast) | ${fmt(ttft)} | ${ttft.length} |`);
console.log(`| send → stop (whole fast turn) | ${fmt(turn)} | ${turn.length} |`);
if (wire.length) console.log(`| wire delay per delta frame (server stamp → client, clock-calibrated) | ${fmt(wire)} | ${wire.length} |`);
else console.log(`| wire delay per delta frame | (no server timestamps) | 0 |`);
console.log(`| open → history (${hist?.events?.length ?? 0} events) | ${fmt(open)} | ${open.length} |`);
console.log(`| delta frames/s during "long fast" | ${fps.toFixed(0)} (${deltaCount} frames in ${longMs.toFixed(0)} ms) | 1 |`);

try {
  const r = await fetch(base + "/metrics");
  if (r.ok) {
    const m = await r.json();
    console.log("");
    console.log("server /metrics (ms): " + ["ttft", "first_frame", "open", "event"].map((k) => `${k} p50=${m[k].p50} p95=${m[k].p95}`).join("  "));
  }
} catch {}

// clean up the bench agents
for (const n of [...before].filter((x) => !hello.tree.some((h: any) => h.id === x))) {
  send({ op: "delete", node: n });
  await wait((m) => m.type === "removed" && m.node === n);
}
ws.close();
process.exit(0);

