import { resolve } from "node:path";

const env = process.env;

// The Rust server owns 4810; this reference implementation defaults to 4820.
export const PORT = Number(env.PORT ?? 4820);
export const HOST = env.HOST ?? "127.0.0.1";
export const STATE_DIR = resolve(env.STATE_DIR ?? "state");
export const STATIC_DIR = resolve(import.meta.dir, "..", "static");
export const IDLE_MINUTES = Number(env.IDLE_MINUTES ?? 15);
export const HISTORY_PAGE = Number(env.HISTORY_PAGE ?? 400);
export const DEFAULT_CWD = resolve(env.AGENT_CWD ?? process.cwd());
export const CLAUDE_BIN = env.CLAUDE_BIN ?? "";
export const GROK_BIN = env.GROK_BIN ?? "";
// Comma separated list of engines to expose. "mock" is always available.
export const ENGINES = (env.ENGINES ?? "claude,grok,mock")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);
export const APP_NAME = "Agent Console";
