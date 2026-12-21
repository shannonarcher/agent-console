import { expect, test } from "@playwright/test";

// The browser sees an agy catalog. Only the scripted mock engine ever receives a turn.
test("Antigravity catalog, explicit override, approvals, usage and cancellation", async ({ page }) => {
  const models = ["gemini-4-neon-high", "gemini-helium-high", "gemini-4-carbon-medium"];
  const engine = { name: "antigravity", label: "Google Antigravity", available: true, models, defaultModel: models[0] };
  let launch: Record<string, unknown> | undefined;
  let refresh = false;
  let expire: () => void = () => { throw new Error("catalog not loaded"); };
  await page.routeWebSocket("**/ws*", (client) => {
    const server = client.connectToServer();
    server.onMessage((data) => {
      const event = JSON.parse(data.toString());
      if (event.type === "hello") {
        event.engines = [...event.engines.filter((e: { name: string }) => e.name !== engine.name), engine];
        expire = () => {
          engine.models = models.slice(0, 2);
          client.send(JSON.stringify(event));
        };
      }
      for (const node of [...(event.tree ?? []), event.node]) {
        if (node?.title === "Catalog fixture") Object.assign(node, { engine: engine.name, model: models[1], effort: "" });
      }
      client.send(JSON.stringify(event));
    });
    client.onMessage((data) => {
      const op = JSON.parse(data.toString());
      if (op.op === "engine_settings") {
        refresh = op.engine === engine.name && op.settings.refresh_models === true;
        return;
      }
      if (op.op === "spawn") {
        launch = op;
        server.send(JSON.stringify({ ...op, engine: "mock", model: "mock-1" }));
      } else server.send(data);
    });
  });

  await page.goto("/");
  await page.locator("#btn-settings").click();
  await page.locator('[data-sec="set-engines"]').click();
  await page.locator("#refresh-agy-models").click();
  await expect.poll(() => refresh).toBe(true);
  await page.keyboard.press("Escape");
  await page.locator("#btn-new").click();
  const dialog = page.locator("#dlg-new");
  await dialog.locator('[name="title"]').fill("Catalog fixture");
  await dialog.locator('[name="engine"]').selectOption(engine.name);
  const model = dialog.locator('[name="model"]');
  await expect(model).toHaveValue(models[0]);
  await expect(dialog.locator('[name="effort"]')).toBeHidden();
  await model.selectOption(models[2]);
  expire();
  await expect(dialog.getByRole("button", { name: "Start" })).toBeDisabled();
  await expect(dialog.locator("#new-engine-note")).toContainText("unavailable");
  await model.selectOption(models[1]);
  await dialog.locator('[name="mode"]').selectOption("ask");
  await dialog.locator('[name="prompt"]').fill("approve");
  await dialog.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#sb-model")).toContainText(models[1]);
  expect(launch).toMatchObject({ engine: engine.name, model: models[1], mode: "ask" });
  expect(launch).not.toHaveProperty("effort");
  await expect(page.locator("#sb-effort")).toHaveCount(0);
  await page.locator(".card.approval").getByRole("button", { name: "Allow", exact: true }).click();
  await expect(page.locator("#head-status")).toHaveText("idle");
  await expect(page.locator("#ctx-meter .ctx-label")).not.toHaveText(/^0 \//);
  await page.locator("#input").fill("slow long answer please");
  await page.locator("#input").press("Enter");
  await page.locator("#btn-interrupt").click();
  await expect(page.locator(".row.stop", { hasText: "stopped" })).toBeVisible();
});
