// Standing docs (src/standing.rs) for the pinned strip: pure helpers, so bun tests them.
import type { StandingDoc } from "./types";

/** Output kept per action run in the browser (the server keeps the same tail). */
export const RUN_KEEP = 16 * 1024;

/** Nothing worth pinning: no notes, links or actions. */
export const docEmpty = (d: StandingDoc | undefined | null) => !d || (!d.notes.trim() && !d.links.length && !d.actions.length);

/** "localhost:5173" or "my-app.vercel.app/docs": the part of a link worth seeing. */
export function hostOf(url: string): string {
  try {
    const u = new URL(url);
    return u.host + (u.pathname !== "/" ? u.pathname : "");
  } catch {
    return url;
  }
}

// oxlint-disable-next-line no-control-regex -- terminal escape codes
const ANSI = /\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07/g;
/** Terminal colour codes out of an action's output. */
export const stripAnsi = (s: string) => s.replace(ANSI, "");

/** An output tail with a new chunk appended, at most `keep` characters. */
export const appendTail = (out: string, chunk: string, keep = RUN_KEEP) => (out + chunk).slice(-keep);
