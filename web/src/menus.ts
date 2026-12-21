import type { DropItem } from "./components/Dropdown";
import type { EngineInfo } from "./types";

export const cap = (s: string) => (s ? s[0].toUpperCase() + s.slice(1) : s);

export const effortItems = (cur: string): DropItem[] =>
  [
    ["low", "Faster, lighter"],
    ["medium", "Balanced"],
    ["high", "Deeper reasoning"],
  ].map(([id, desc]) => ({ id, label: cap(id), desc, current: id === cur }));

const ENGINE_DESC: Record<string, string> = { claude: "Anthropic", antigravity: "Google, native agy CLI", codex: "OpenAI, ChatGPT plan", grok: "xAI", omp: "Any provider", mock: "Scripted, no cost" };

export const engineItems = (list: EngineInfo[], cur: string): DropItem[] =>
  list
    .filter((e) => e.available || e.name === cur)
    .map((e) => ({ id: e.name, label: e.label, desc: e.available ? ENGINE_DESC[e.name] : "not found", current: e.name === cur, disabled: !e.available && e.name !== cur }));

const TIER_DESC: Record<string, string> = { astra: "Hardest work", sol: "Everyday, cheaper", terra: "Fast and visual", luna: "Small tasks" };
const TIER_ORDER = ["astra", "sol", "terra", "luna"];
const CLAUDE_DESC: Record<string, string> = { opus: "Most capable", sonnet: "Balanced", haiku: "Fast and light" };

const gpt = (m: string) => {
  const x = /^gpt-(\d+(?:\.\d+)*)-([a-z]+)$/.exec(m);
  return x ? { v: x[1].split(".").map(Number), tier: x[2] } : null;
};
const cmpV = (a: number[], b: number[]) => {
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const d = (a[i] ?? 0) - (b[i] ?? 0);
    if (d) return d;
  }
  return 0;
};

/** The models of an engine as dropdown rows. Codex: the newest of each tier, then "Older". Claude: the aliases, then pinned versions. */
export function modelItems(engine: string, models: string[], cur: string): DropItem[] {
  const all = [...new Set([...models, cur].filter(Boolean))];
  const row = (m: string, group?: string, desc?: string): DropItem => ({ id: m, label: m, desc, group, current: m === cur });
  if (engine === "antigravity") {
    const hints: Record<string, string> = {
      "gemini-helium-high": "Architecture, diagnosis and review",
      "gemini-4-neon-high": "Scoped features and visual iteration",
      "gemini-4-carbon-medium": "Bounded regressions, logs and evidence",
    };
    return all.map((m) => models.includes(m)
      ? row(m, undefined, hints[m])
      : { ...row(m, undefined, "Unavailable in agy models"), disabled: true });
  }
  if (engine === "codex") {
    const best = new Map<string, string>();
    for (const m of all) {
      const p = gpt(m);
      if (!p) continue;
      const b = best.get(p.tier);
      if (!b || cmpV(p.v, gpt(b)!.v) > 0) best.set(p.tier, m);
    }
    const latest = TIER_ORDER.filter((t) => best.has(t)).map((t) => row(best.get(t)!, "Latest", TIER_DESC[t]));
    const older = all
      .filter((m) => !latest.some((l) => l.id === m))
      .sort((a, b) => {
        const pa = gpt(a);
        const pb = gpt(b);
        if (pa && pb) return cmpV(pb.v, pa.v) || TIER_ORDER.indexOf(pa.tier) - TIER_ORDER.indexOf(pb.tier);
        return pa ? -1 : pb ? 1 : a.localeCompare(b);
      })
      .map((m) => row(m, "Older", TIER_DESC[gpt(m)?.tier ?? ""]));
    return [...latest, ...older];
  }
  if (engine === "claude") {
    const alias = all.filter((m) => m in CLAUDE_DESC).map((m) => row(m, "Latest", CLAUDE_DESC[m]));
    const pinned = all.filter((m) => !(m in CLAUDE_DESC)).map((m) => row(m, "Pinned versions", CLAUDE_DESC[Object.keys(CLAUDE_DESC).find((k) => m.includes(k)) ?? ""]));
    return [...alias, ...pinned];
  }
  return all.map((m) => row(m));
}
