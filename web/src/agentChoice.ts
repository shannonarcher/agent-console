import type { AgentChoice, EngineInfo, ThemeSettings } from "./types";

/** Preview the user launch order from agents/choice.rs. A switch can only reuse
 * a model saved for that engine. Preserve provider-specific custom names. */
export function agentChoice(engines: EngineInfo[], t: ThemeSettings, parent?: AgentChoice | null, engine?: string) {
  const fixed = t.fixed_default && t.default_engine ? { engine: t.default_engine, model: t.default_model } : null;
  const prefs = [parent, fixed, t.last_agent];
  const available = engines.filter((e) => e.available);
  const selected = engine
    ? available.find((e) => e.name === engine)
    : prefs.map((p) => available.find((e) => e.name === p?.engine)).find(Boolean) ?? available.find((e) => e.name !== "mock") ?? available[0];
  if (!selected) return;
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
