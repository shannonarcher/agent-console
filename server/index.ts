// Agent Console server: static files, /healthz, and the /ws bridge between
// agent processes and the browser.
import { join, normalize } from "node:path";
import { existsSync } from "node:fs";
import { APP_NAME, DEFAULT_CWD, ENGINES, HISTORY_PAGE, HOST, PORT, STATE_DIR, STATIC_DIR } from "./config";
import { Store } from "./store";
import { AgentManager } from "./agents";
import { claudeEngine } from "./engines/claude";
import { grokEngine } from "./engines/grok";
import { mockEngine } from "./engines/mock";
import type { Engine } from "./engines/types";
import type { ClientOp, EngineInfo, EngineName, ServerMsg, ThemeSettings } from "./types";

const store = new Store(STATE_DIR);
let theme: ThemeSettings = store.loadTheme();

const engines = new Map<EngineName, Engine>();
for (const e of [claudeEngine, grokEngine, mockEngine]) if (ENGINES.includes(e.name) || e.name === "mock") engines.set(e.name, e);

const engineInfo = (): EngineInfo[] =>
  [...engines.values()].map((e) => {
    const a = e.available();
    return { name: e.name, label: e.label, models: e.models, defaultModel: e.defaultModel, available: a.ok, note: a.note };
  });

type WS = import("bun").ServerWebSocket<{ id: number }>;
const clients = new Set<WS>();
const send = (ws: WS, m: ServerMsg) => {
  try {
    ws.send(JSON.stringify(m));
  } catch {}
};
const broadcast = (m: ServerMsg) => {
  const s = JSON.stringify(m);
  for (const ws of clients) {
    try {
      ws.send(s);
    } catch {}
  }
};

const agents = new AgentManager(store, engines, broadcast);

function handleOp(ws: WS, op: ClientOp) {
  switch (op.op) {
    case "spawn": {
      const n = agents.spawn(op);
      send(ws, { type: "toast", level: "info", text: `started ${n.title}` });
      break;
    }
    case "send":
      agents.send(op.node, op.text);
      break;
    case "send_now":
      agents.sendNow(op.node);
      break;
    case "unqueue":
      agents.unqueue(op.node, op.index);
      break;
    case "open": {
      const page = store.page(op.node, HISTORY_PAGE, op.before);
      send(ws, { type: "history", node: op.node, events: page.events, hasMore: page.hasMore, before: op.before });
      break;
    }
    case "approve":
      agents.approve(op.node, op.id, op.decision, op.message);
      break;
    case "interrupt":
      agents.interrupt(op.node);
      break;
    case "end":
      agents.end(op.node);
      break;
    case "resume":
      agents.resume(op.node);
      break;
    case "archive":
      agents.archive(op.node, true);
      break;
    case "restore":
      agents.archive(op.node, false);
      break;
    case "delete":
      agents.delete(op.node);
      break;
    case "rename":
      agents.rename(op.node, op.title);
      break;
    case "mode":
      agents.setMode(op.node, op.mode);
      break;
    case "model":
      agents.setModel(op.node, op.model, op.effort);
      break;
    case "theme":
      theme = { ...theme, ...op.settings };
      store.saveTheme(theme);
      broadcast({ type: "hello", tree: store.nodes(), theme, engines: engineInfo(), cwd: DEFAULT_CWD });
      break;
    case "end_idle": {
      const c = agents.endIdle();
      send(ws, { type: "toast", level: "info", text: `ended ${c} idle agent${c === 1 ? "" : "s"}` });
      break;
    }
  }
}

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".json": "application/json",
};

function sameOrigin(origin: string, url: URL): boolean {
  try {
    const o = new URL(origin);
    const local = (h: string) => h === "127.0.0.1" || h === "localhost" || h === "[::1]" || h === HOST;
    return o.port === url.port && local(o.hostname) && local(url.hostname);
  } catch {
    return false;
  }
}

let clientSeq = 0;
const server = Bun.serve<{ id: number }>({
  hostname: HOST,
  port: PORT,
  fetch(req, srv) {
    const url = new URL(req.url);
    if (url.pathname === "/ws") {
      // A browser page from another origin must not be able to drive agents
      // (cross-site websocket hijacking). Non-browser clients send no Origin.
      const origin = req.headers.get("origin");
      if (origin && !sameOrigin(origin, url)) return new Response("forbidden origin", { status: 403 });
      if (srv.upgrade(req, { data: { id: ++clientSeq } })) return undefined;
      return new Response("websocket expected", { status: 400 });
    }
    if (url.pathname === "/healthz") {
      return Response.json({ ok: true, app: APP_NAME, agents: store.nodes().length, engines: engineInfo().map((e) => e.name) });
    }
    // Graceful stop for scripts: ends every agent process first. The custom
    // header forces a CORS preflight, which keeps web pages from calling it.
    if (url.pathname === "/admin/shutdown" && req.method === "POST" && req.headers.get("x-console-admin") === "1") {
      setTimeout(stop, 50);
      return Response.json({ ok: true });
    }
    let p = url.pathname === "/" ? "/index.html" : url.pathname;
    p = normalize(p).replace(/^(\.\.[\\/])+/, "");
    const file = join(STATIC_DIR, p);
    if (!file.startsWith(STATIC_DIR) || !existsSync(file)) return new Response("not found", { status: 404 });
    const ext = file.slice(file.lastIndexOf("."));
    return new Response(Bun.file(file), { headers: { "content-type": MIME[ext] ?? "application/octet-stream", "cache-control": "no-cache" } });
  },
  websocket: {
    open(ws) {
      clients.add(ws);
      send(ws, { type: "hello", tree: store.nodes(), theme, engines: engineInfo(), cwd: DEFAULT_CWD });
    },
    message(ws, raw) {
      let op: ClientOp;
      try {
        op = JSON.parse(String(raw));
      } catch {
        return;
      }
      if ((op as any).op === "ping") {
        send(ws, { type: "pong", t0: (op as any).t0, t: performance.timeOrigin + performance.now() } as any);
        return;
      }
      try {
        handleOp(ws, op);
      } catch (e: any) {
        send(ws, { type: "toast", level: "error", text: e?.message ?? String(e) });
      }
    },
    close(ws) {
      clients.delete(ws);
    },
  },
});

console.log(`${APP_NAME} listening on http://${HOST}:${server.port}  (state: ${STATE_DIR}, engines: ${[...engines.keys()].join(", ")})`);

const stop = () => {
  agents.shutdown();
  process.exit(0);
};
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
