import type { AgentChoice, EngineInfo, ThemeSettings } from "./types";

/** Preview the user launch order from agents/choice.rs. A switch can only reuse
 * a model saved for that engine. Preserve provider-specific custom names. */
export function agentChoice(engines: EngineInfo[], t: ThemeSettings, parent?: AgentChoice | null, engine?: string) {
  const fixed = t.fixed_default && t.default_engine ? { engine: t.default_engine, model: t.default_model } : null;
  const prefs = [parent, fixed, t.last_agent];
  const available = engines.filter((e) => e.available);
  const first = prefs.find((p) => p?.engine === "antigravity" || available.some((e) => e.name === p?.engine));
  if (!engine && first?.engine === "antigravity") {
    const google = engines.find((e) => e.name === first.engine);
    return { engine: first.engine, model: first.model || google?.defaultModel || "", models: google?.models ?? [] };
  }
  const selected = engine
    ? available.find((e) => e.name === engine)
    : available.find((e) => e.name === first?.engine)
      ?? available.find((e) => e.name !== "mock" && e.name !== "antigravity")
      ?? available.find((e) => e.name === "mock")
      ?? available[0];
  if (!selected) return;
  if (selected.name === "antigravity") {
    // Keep a stale selection visible until the user explicitly replaces it.
    const saved = prefs.find((p) => p?.engine === selected.name)?.model;
    return { engine: selected.name, model: saved || selected.defaultModel, models: selected.models };
  }
  const models = prefs.flatMap((p) => {
    const m = p?.model?.trim();
    if (!m || p?.engine !== selected.name) return [];
    return selected.models.includes(m) || !engines.some((e) => e.models.includes(m)) ? [m] : [];
  });
  return {
    engine: selected.name,
    model: models[0] || selected.defaultModel,
    models: [...new Set([...selected.models, selected.defaultModel, ...models])],
  };
}
