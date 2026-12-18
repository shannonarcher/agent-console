// Regression: the Archived section of the agent list. Archived rows (an archived agent and
// finished routine runs, which are archived children of Main) must look like normal rows:
// avatar, name, muted; the status dot and the Restore action inside the row. Routine runs
// used to pick up the Routines view's ".routine" card styles and fall apart.
import { test, expect, type Locator, type Page } from "@playwright/test";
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

/** `inner` lies within `outer` (1px of slack). */
async function inside(inner: Locator, outer: Locator) {
  const a = (await inner.boundingBox())!;
  const b = (await outer.boundingBox())!;
  expect(a, "visible").toBeTruthy();
  expect(a.x >= b.x - 1 && a.y >= b.y - 1 && a.x + a.width <= b.x + b.width + 1 && a.y + a.height <= b.y + b.height + 1, `${JSON.stringify(a)} inside ${JSON.stringify(b)}`).toBe(true);
}

test("archived rows look like agent rows, with Restore in the row", async ({ page }) => {
  const mainId = await openMain(page);
  // two finished routine runs (archived children of Main) and one archived agent
  const r1 = await mcp(mainId, "routine_create", { name: "Archive check one", prompt: "fast summarize nothing", in_minutes: 0.02 });
  const r2 = await mcp(mainId, "routine_create", { name: "Archive check two", prompt: "fast summarize nothing again", in_minutes: 0.02 });
  await expect(page.locator(`.routine-card[data-routine="${r1.routine.id}"]`)).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(`.routine-card[data-routine="${r2.routine.id}"]`)).toBeVisible({ timeout: 30_000 });
  const old = await mcp(mainId, "spawn_agent", { title: "Old helper", engine: "mock", parent: mainId });
  await mcp(mainId, "archive_agent", { node: old.id });

  const title = page.locator(".tree-group-title", { hasText: "Archived" });
  await expect(title).toBeVisible();
  if (!(await page.locator("#archived-list").isVisible())) await title.click();
  const rows = page.locator("#archived-list .node");
  await expect(rows.first()).toBeVisible();
  const n = await rows.count();
  expect(n).toBeGreaterThanOrEqual(3);
  for (let i = 0; i < n; i++) {
    const row = rows.nth(i);
    await expect(row).toHaveClass(/archived/);
    await expect(row.locator(".title")).not.toHaveText("");
    const box = (await row.boundingBox())!;
    expect(box.height, "a one-line row").toBeLessThanOrEqual(34);
    await inside(row.locator(".avatar"), row);
    await inside(row.locator(".dot"), row);
    // the avatar sits at the start (after the chevron slot), not centred
    const av = (await row.locator(".avatar").boundingBox())!;
    expect(av.x - box.x).toBeLessThan(32);
  }
  const helper = rows.filter({ hasText: "Old helper" });
  await expect(helper).toHaveCount(1);
  await expect(page.locator("#tree .node", { hasText: "Old helper" }), "listed once, in Archived").toHaveCount(1);
  await expect(rows.filter({ hasText: "Archive check one" }).first().locator(".routine-mark")).toBeVisible();
  // Restore on hover, inside the row
  await helper.hover();
  const restore = helper.getByRole("button", { name: "Restore Old helper" });
  await expect(restore).toBeVisible();
  await inside(restore, helper);
  await page.locator("#sidebar").screenshot({ path: `${SHOT}/40-archived-rows.png`, animations: "disabled" });
  await restore.click();
  await expect(page.locator("#archived-list .node", { hasText: "Old helper" })).toHaveCount(0);
  await expect(page.locator("#tree .node:not(.archived)", { hasText: "Old helper" })).toHaveCount(1);
  // the row menu offers Restore too
  await mcp(mainId, "archive_agent", { node: old.id });
  await page.locator("#archived-list .node", { hasText: "Old helper" }).click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Restore" })).toBeVisible();
  await page.keyboard.press("Escape");
  for (const r of [r1, r2]) await mcp(mainId, "routine_delete", { id: r.routine.id });
});
