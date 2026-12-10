// Routines in the browser: the main bot's routines in the rail's Routines view (trigger in
// plain words, next run, last outcome, switch, Run now, history) and a routine report card
// in Main's chat. The routines are made over MCP with Main's node id, as Claude Code would.
import { test, expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";

const SHOT = "/tmp/results";
const STATE = process.env.STATE_DIR ?? "/tmp/state";

async function mcp(caller: string, tool: string, args: Record<string, unknown>) {
  const token = readFileSync(`${STATE}/mcp-token`, "utf8").trim();
  const r = await fetch(`http://127.0.0.1:${process.env.PORT ?? 4810}/mcp`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}`, "x-console-node": caller },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = j.result.content[0].text;
  if (j.result.isError) throw new Error(text);
  return JSON.parse(text);
}

/** The main bot's chat (made here if no earlier spec made one), in the default dark look. */
async function openMain(page: Page): Promise<string> {
  await page.goto("/");
  if (!(await page.locator(".main-chip").isVisible().catch(() => false))) {
    await page.locator("#btn-new").click();
    const dlg = page.locator("#dlg-new");
    await dlg.locator('[name="title"]').fill("Main bot");
    await dlg.locator('[name="engine"]').selectOption("mock");
    await dlg.locator("#new-main").check();
    await dlg.getByRole("button", { name: "Start" }).click();
  }
  await expect(page.locator(".main-chip")).toBeVisible();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));
  return new URL(page.url()).searchParams.get("chat")!;
}

test("routines: the Routines view and a routine report in Main", async ({ page }) => {
  const mainId = await openMain(page);
  const ci = await mcp(mainId, "routine_create", { name: "pin-drop CI check", prompt: "fast check pin-drop CI and tell me if anything is red", schedule: "0 8 * * 1-5", quiet: true });
  await mcp(mainId, "routine_create", { name: "Git status watch", prompt: "fast silent check git status in pin-drop", schedule: "*/10 * * * *", quiet: true, flexible_minutes: 2 });
  await mcp(mainId, "routine_create", { name: "Deploy hook", prompt: "fast a deploy finished: summarize it", webhook: true });
  const once = await mcp(mainId, "routine_create", { name: "Branch summary", prompt: "fast summarize the pin-drop agent branches", in_minutes: 0.05 });
  // an agent that owns enabled routines says so in the sidebar, so it never looks dead
  await expect(page.locator(`#tree .node[data-id="${mainId}"] .owns-routines`)).toContainText("routines");

  // the one-off fires by itself: its report lands in Main
  const card = page.locator(`.routine-card[data-routine="${once.routine.id}"]`);
  await expect(card).toBeVisible({ timeout: 30_000 });
  await expect(card.locator(".rt-title")).toHaveText("Branch summary");
  await expect(card.locator(".facts")).toContainText("one-off");
  await expect(card.getByRole("link", { name: "Open" })).toBeVisible();
  // a run now, and a quiet one that posts nothing
  await mcp(mainId, "routine_run", { id: ci.routine.id });
  await expect(page.locator(`.routine-card[data-routine="${ci.routine.id}"]`)).toBeVisible({ timeout: 30_000 });
  await page.locator(`.routine-card[data-routine="${once.routine.id}"]`).scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${SHOT}/35-routine-report.png`, animations: "disabled" });

  // the Routines view in the rail
  if (!(await page.locator("#rail").isVisible())) await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-routines").click();
  const view = page.locator("#routines-view");
  const item = (name: string) => view.locator(".routine").filter({ has: page.locator(".rt-name", { hasText: new RegExp(`^${name}$`) }) });
  await expect(view.locator(".routine")).toHaveCount(4);
  await expect(item("pin-drop CI check").locator(".rt-when")).toHaveText("every weekday at 8:00 AM (America/Chicago)");
  await expect(item("Git status watch").locator(".rt-when")).toHaveText("every 10 minutes (America/Chicago, within 2 min)");
  await expect(item("Deploy hook").locator(".rt-next")).toHaveText("Runs on each webhook POST");
  await expect(item("Branch summary").locator(".rt-next")).toHaveText("Paused");
  await expect(item("pin-drop CI check").locator(".rt-tags .pill")).toContainText("reported");
  await expect(item("pin-drop CI check").locator(".rt-tags .tag")).toContainText("quiet");
  // a quiet run: nothing in the chat, "quiet" in the history
  await item("Git status watch").getByRole("button", { name: "Run now" }).click();
  await expect(item("Git status watch").locator(".rt-tags .pill")).toContainText("quiet", { timeout: 30_000 });
  await item("pin-drop CI check").getByRole("button", { name: /History/ }).click();
  await expect(item("pin-drop CI check").locator(".runs .run")).toHaveCount(1);
  await page.screenshot({ path: `${SHOT}/34-routines-view.png`, animations: "disabled" });

  // the switch pauses and resumes; delete asks first
  await item("Git status watch").getByRole("switch").uncheck();
  await expect(item("Git status watch").locator(".rt-next")).toHaveText("Paused");
  await item("Git status watch").getByRole("switch").check();
  await expect(item("Git status watch").locator(".rt-next")).toContainText("Next ");
  for (const name of ["pin-drop CI check", "Git status watch", "Deploy hook", "Branch summary"]) {
    await item(name).getByRole("button", { name: `Delete ${name}` }).click();
    await page.locator("#confirm-ok").click();
    await expect(item(name)).toHaveCount(0);
  }
  await page.locator("#btn-rail").click();
});

test("routines: a command watch and a message routine from the New routine form", async ({ page }) => {
  await openMain(page);
  if (!(await page.locator("#rail").isVisible())) await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-routines").click();
  const view = page.locator("#routines-view");
  const item = (name: string) => view.locator(".routine").filter({ has: page.locator(".rt-name", { hasText: new RegExp(`^${name}$`) }) });

  await page.locator("#btn-new-routine").click();
  const form = page.locator("#routine-form");
  await form.locator('[name="name"]').fill("Main moved");
  await form.locator('[name="prompt"]').fill("fast echo main moved");
  await form.getByRole("radio", { name: "Watch" }).click();
  await form.locator('[name="command"]').fill("echo 42");
  await form.locator('[name="every"]').fill("1");
  await page.screenshot({ path: `${SHOT}/36-routine-watch-form.png`, animations: "disabled" });
  await form.getByRole("button", { name: "Create routine" }).click();
  await expect(item("Main moved").locator(".rt-when")).toHaveText("every 1 min, when `echo 42` changes");
  // the first watch records the baseline and fires nothing
  await expect(item("Main moved").locator(".rt-next")).toHaveText("Last value: 42", { timeout: 15_000 });

  await page.locator("#btn-new-routine").click();
  await form.locator('[name="name"]').fill("Deploy talk");
  await form.locator('[name="prompt"]').fill("fast echo someone said deploy");
  await form.getByRole("radio", { name: "Message" }).click();
  await form.locator('[name="pattern"]').fill("deploy|release");
  await form.getByRole("button", { name: "Create routine" }).click();
  await expect(item("Deploy talk").locator(".rt-when")).toHaveText("on a message from the user matching /deploy|release/i");

  for (const name of ["Main moved", "Deploy talk"]) {
    await item(name).getByRole("button", { name: `Delete ${name}` }).click();
    await page.locator("#confirm-ok").click();
    await expect(item(name)).toHaveCount(0);
  }
  await page.locator("#btn-rail").click();
});
