import { expect, test } from "bun:test";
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
