import { createStore } from "solid-js/store";

// UI state of transcript rows that must survive the row being unmounted and mounted again
// (the virtualized log unmounts rows that scroll out of view): expanded cards, opened
// "Thinking" blocks, a half-filled question form. Keyed by agent and event.
const [flags, setFlags] = createStore<Record<string, boolean>>({});
const drafts = new Map<string, unknown>();

export const keptFlag = (key: string) => !!flags[key];
export const setKeptFlag = (key: string, v: boolean) => setFlags(key, v);
export const toggleKeptFlag = (key: string) => setFlags(key, (v) => !v);

/** A per-row draft object, created once and kept across remounts. */
export function keptDraft<T>(key: string, make: () => T): T {
  let d = drafts.get(key) as T | undefined;
  if (d === undefined) drafts.set(key, (d = make()));
  return d;
}
