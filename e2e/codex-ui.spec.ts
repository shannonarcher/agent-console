import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

// Screenshots and checks of the themed dropdowns and the Codex sign-in banner. Needs the console started with
// ENGINES=mock,codex and CODEX_BIN=e2e/fake-codex.sh (a Codex that is not signed in): see e2e/codex-shots.sh.
test.skip(!process.env.CODEX_SHOTS, "set CODEX_SHOTS=1 (e2e/codex-shots.sh)");

const OUT = "/tmp/results/shots";
mkdirSync(OUT, { recursive: true });

async function spawn(page: Page, engine: string, title: string) {
  await page.evaluate(
    ([e, t]) =>
      new Promise<void>((done) => {
        const ws = new WebSocket(location.origin.replace("http", "ws") + "/ws");
        ws.onopen = () => {
          ws.send(JSON.stringify({ op: "spawn", parent: null, engine: e, title: t, prompt: "hello" }));
          setTimeout(() => (ws.close(), done()), 500);
        };
      }),
    [engine, title],
  );
}

test("dropdowns and the Codex sign-in banner", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#btn-settings")).toBeVisible();
  await spawn(page, "codex", "Codex Main");
  await page.getByText("Codex Main").first().click();
  const banner = page.locator("#codex-banner");
  await expect(banner).toBeVisible({ timeout: 20_000 });
  await expect(banner.getByRole("button", { name: "Sign in to Codex" })).toBeVisible();
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/01-banner.png" });

  // status bar: engine, model, effort
  await page.locator("#head-engine").click();
  await expect(page.locator(".dd-pop")).toBeVisible();
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/02-engine.png" });
  await page.keyboard.press("Escape");
  await page.locator("#sb-model").click();
  const rows = page.locator(".dd-pop .dd-row");
  await expect(rows.first()).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/03-model.png" });
  await page.keyboard.press("Escape");
  await page.locator("#sb-effort").click();
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/04-effort.png" });
  await expect(page.locator(".dd-pop .dd-row.cur .dd-ck svg")).toBeVisible();
  await page.keyboard.press("Escape");

  // header menu
  await page.locator("#btn-agent-menu").click();
  await page.locator("#head-model").click();
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/05-header-model.png" });
  await page.keyboard.press("Escape");
  await expect(page.locator("#agent-pop")).toBeVisible();
  await page.locator("#head-engine-pick").click();
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/06-header-engine.png" });
  await page.keyboard.press("Escape");

  // the sign-in button asks the console to start the login (the fake Codex cannot finish it)
  await page.keyboard.press("Escape");
  await banner.getByRole("button", { name: "Sign in to Codex" }).click();
  await expect(banner.getByRole("button", { name: "Cancel sign-in" })).toBeVisible({ timeout: 15_000 });
  await page.waitForTimeout(350);
  await page.screenshot({ path: OUT + "/07-banner-waiting.png" });
});

test("a mock chat shows no banner and keeps a themed model list", async ({ page }) => {
  await page.goto("/");
  await spawn(page, "mock", "Plain mock");
  await page.getByText("Plain mock").first().click();
  await expect(page.locator("#sb-model")).toBeVisible();
  await expect(page.locator("#codex-banner")).toHaveCount(0);
  await page.locator("#sb-model").click();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator(".dd-pop")).toHaveCount(0);
});

test("New remembers the last created engine and switches models with the engine", async ({ page }) => {
  await page.goto("/");
  await spawn(page, "codex", "Codex defaults");
  await expect(page.getByText("Codex defaults").first()).toBeVisible();
  await page.locator("#btn-new").click();
  const engine = page.locator("#new-engine");
  const model = page.locator('#dlg-new [name="model"]');
  await expect(engine).toHaveValue("codex");
  await expect(model).toHaveValue("gpt-6.3-astra");
  await engine.selectOption("mock");
  await expect(model).toHaveValue("mock-1");
  await model.selectOption("mock-fast");
  await page.keyboard.press("Escape");
  await page.locator("#btn-new").click();
  await expect(engine).toHaveValue("codex");
  await expect(model).toHaveValue("gpt-6.3-astra");
  await expect(model.locator('option[value="mock-fast"]')).toHaveCount(0);
});
