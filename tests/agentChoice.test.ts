import { expect, test } from "bun:test";
import { modelItems } from "../web/src/menus";
import { agentChoice } from "../web/src/agentChoice";
import type { EngineInfo, ThemeSettings } from "../web/src/types";

const engine = (name: string, defaultModel: string, ...models: string[]): EngineInfo => ({
  name, label: name, defaultModel, models: [defaultModel, ...models], available: true,
});
const engines = [engine("mock", "mock-1"), engine("claude", "sonnet", "opus"), engine("codex", "gpt-6.3-astra", "gpt-5.5")];
const theme: ThemeSettings = {
  theme: "system", stripe: false, accent: null,
  default_engine: "claude", default_model: "opus", fixed_default: false,
  last_agent: { engine: "codex", model: "gpt-5.5" },
};

test("automatic, fixed, parent and explicit engine selections stay paired", () => {
  expect(agentChoice(engines, theme)).toMatchObject(theme.last_agent!);
  const fixed = { ...theme, fixed_default: true };
  expect(agentChoice(engines, fixed)).toMatchObject({ engine: "claude", model: "opus" });
  const parent = { engine: "codex", model: "custom" };
  expect(agentChoice(engines, fixed, parent)).toMatchObject(parent);
  expect(agentChoice(engines, fixed, parent, "claude")?.models).toEqual(["sonnet", "opus"]);
  expect(agentChoice(engines, theme, null, "claude")?.model).toBe("sonnet");
});

test("skip unavailable and incompatible defaults, prefer real engines to mock", () => {
  const offline = engines.map((e) => ({ ...e, available: e.name !== "claude" }));
  expect(agentChoice(offline, { ...theme, fixed_default: true })).toMatchObject(theme.last_agent!);
  expect(agentChoice(offline, { ...theme, last_agent: null })?.engine).toBe("codex");
  expect(agentChoice(engines, { ...theme, last_agent: { engine: "codex", model: "opus" } })?.model).toBe("gpt-6.3-astra");
  expect(agentChoice([], theme)).toBeUndefined();
});

test("Google launches follow the live catalog and never silently replace a missing saved model", () => {
  const google = engine("antigravity", "gemini-4-neon-high", "gemini-helium-high", "gemini-4-carbon-medium");
  const list = [...engines, google];
  const saved = { engine: google.name, model: "gemini-helium-high" };
  expect(agentChoice(list, theme)).toMatchObject(theme.last_agent!);
  expect(agentChoice([google, engines[0]], { ...theme, last_agent: null })?.engine).toBe("mock");
  expect(agentChoice(list, theme, null, google.name)?.model).toBe("gemini-4-neon-high");
  expect(agentChoice(list, theme, saved, "codex")).toMatchObject(theme.last_agent!);
  const updated = { ...google, models: google.models.filter((id) => id !== saved.model) };
  const pending = agentChoice([...engines, updated], theme, saved)!;
  expect(pending).toMatchObject(saved);
  expect(pending.models).toEqual(updated.models);
  expect(modelItems(google.name, pending.models, saved.model).find((m) => m.current)?.disabled).toBe(true);
  expect(agentChoice(engines, theme, saved)?.models).toEqual([]);
  expect(agentChoice([...engines, { ...google, available: false }], theme, null, google.name)).toBeUndefined();
});
