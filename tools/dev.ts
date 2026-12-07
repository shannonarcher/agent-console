// Dev loop with hot reload. The engine host (agents, sessions, logs) starts once and
// keeps running; this script rebuilds the web server whenever a source file changes,
// copies the fresh binary aside (Windows keeps running exes locked), stops the old
// web process gracefully and starts the new one. Browsers reconnect and replay.
//
//   bun run dev             debug build (fastest rebuilds)
//   bun run dev --release   release build (the numbers in PROGRESS.md)
//   bun run stop            stop the web server AND the engine host (ends agents)
import { watch } from "node:fs";
import { copyFileSync, existsSync, mkdirSync, readdirSync, statSync, unlinkSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "..");
const release = process.argv.includes("--release");
const profile = release ? "release" : "debug";
const PORT = process.env.PORT ?? "4810";
const exe = (n: string) => (process.platform === "win32" ? `${n}.exe` : n);
const RUN = join(ROOT, "target", "run");
mkdirSync(RUN, { recursive: true });

let gen = Date.now() % 100000;
let web: ReturnType<typeof Bun.spawn> | null = null;
let building = false;
let dirty = false;
let builtFingerprint = "";
let runningBinary = "";

// Which sources a build covers: every .rs/.toml mtime under src/ plus Cargo.toml. The
// watcher fires more than once per save, so a build is only repeated when this changes.
function fingerprint(): string {
  const parts: string[] = [];
  const walk = (dir: string) => {
    for (const f of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, f.name);
      if (f.isDirectory()) walk(p);
      else if (/\.(rs|toml)$/.test(f.name)) parts.push(`${p}:${statSync(p).mtimeMs}`);
    }
  };
  walk(join(ROOT, "src"));
  parts.push(`Cargo.toml:${statSync(join(ROOT, "Cargo.toml")).mtimeMs}`);
  return parts.join("|");
}

// Identity of the built web binary, so an unchanged build does not restart anything.
function binaryStamp(): string {
  const st = statSync(join(ROOT, "target", profile, exe("agent-console")));
  return `${st.size}:${st.mtimeMs}`;
}

const log = (s: string) => console.log(`[dev ${new Date().toLocaleTimeString()}] ${s}`);

async function build(): Promise<boolean> {
  const args = ["cargo", "build", "--bin", "agent-console", "--bin", "agent-console-host"];
  if (release) args.push("--release");
  const p = Bun.spawn(args, { cwd: ROOT, stdout: "inherit", stderr: "inherit", windowsHide: true });
  return (await p.exited) === 0;
}

function stage(name: string): string {
  gen++;
  const src = join(ROOT, "target", profile, exe(name));
  const dst = join(RUN, exe(`${name}-${gen}`));
  copyFileSync(src, dst);
  // tidy older copies (name-<number>.exe only; the host copy has no number);
  // a copy still in use is locked and simply stays
  const old = new RegExp(`^${name}-\\d+(\\.exe)?$`);
  for (const f of readdirSync(RUN)) {
    if (old.test(f) && f !== exe(`${name}-${gen}`)) {
      try {
        unlinkSync(join(RUN, f));
      } catch {}
    }
  }
  return dst;
}

async function healthy(): Promise<boolean> {
  try {
    const r = await fetch(`http://127.0.0.1:${PORT}/healthz`);
    return r.ok;
  } catch {
    return false;
  }
}

async function stopWeb() {
  if (!web) return;
  const old = web;
  web = null;
  try {
    await fetch(`http://127.0.0.1:${PORT}/admin/shutdown`, { method: "POST", headers: { "x-console-admin": "1" } });
  } catch {}
  const t = setTimeout(() => old.kill(), 3000);
  await old.exited;
  clearTimeout(t);
}

async function startWeb() {
  const hostBin = existsSync(join(RUN, exe("agent-console-host"))) ? join(RUN, exe("agent-console-host")) : stageHost();
  const webBin = stage("agent-console");
  web = Bun.spawn([webBin], {
    windowsHide: true,
    cwd: ROOT,
    env: { ...process.env, PORT, HOST_BIN: hostBin },
    stdout: "inherit",
    stderr: "inherit",
  });
  const started = web;
  void started.exited.then((code) => {
    if (web === started) {
      web = null;
      log(`web server exited with code ${code}; waiting for the next change`);
    }
  });
  for (let i = 0; i < 100 && web === started; i++) {
    if (await healthy()) {
      log(`web server up on http://127.0.0.1:${PORT}`);
      return;
    }
    await new Promise((r) => setTimeout(r, 100));
  }
}

// The host runs from its own staged copy so cargo can always overwrite target/.
function stageHost(): string {
  const dst = join(RUN, exe("agent-console-host"));
  try {
    copyFileSync(join(ROOT, "target", profile, exe("agent-console-host")), dst);
  } catch {}
  return dst;
}

async function cycle(reason: string) {
  if (building) {
    dirty = true;
    return;
  }
  building = true;
  try {
    const fp = fingerprint();
    if (fp === builtFingerprint && web) {
      return; // a late duplicate watcher event: nothing changed since the last build
    }
    log(`${reason}: building (${profile})`);
    const t0 = Date.now();
    const ok = await build();
    if (!ok) {
      log("build failed; the running web server stays up");
      return;
    }
    builtFingerprint = fp;
    const stamp = binaryStamp();
    if (stamp === runningBinary && web) {
      log(`built in ${((Date.now() - t0) / 1000).toFixed(1)}s; binary unchanged, web server stays up`);
      return;
    }
    log(`built in ${((Date.now() - t0) / 1000).toFixed(1)}s; swapping the web server`);
    await stopWeb();
    await startWeb();
    runningBinary = stamp;
  } finally {
    building = false;
    if (dirty) {
      dirty = false;
      void cycle("more changes");
    }
  }
}

let timer: ReturnType<typeof setTimeout> | null = null;
function onChange(file: string) {
  if (!/\.(rs|toml)$/.test(file)) return;
  if (timer) clearTimeout(timer);
  timer = setTimeout(() => void cycle(`changed ${file}`), 300);
}
watch(join(ROOT, "src"), { recursive: true }, (_e, f) => f && onChange(String(f)));
watch(join(ROOT, "Cargo.toml"), () => onChange("Cargo.toml"));

process.on("SIGINT", async () => {
  log("stopping the web server (the engine host keeps running; `bun run stop` ends everything)");
  await stopWeb();
  process.exit(0);
});

await cycle("start");
log("watching src/ and Cargo.toml; static/ changes reload the browser without a restart");
