// Memory facts and the user's own task list in the browser: a fact an agent saves over MCP
// shows in the Memory tab's Facts section (live), the user adds, edits and forgets one there;
// the task panel's Mine view adds a to-do with a due date and checks it off.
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
  return new URL(page.url()).searchParams.get("chat")!;
}

test("memory facts: live list, add, edit, forget", async ({ page }) => {
  const main = await openMain(page);
  if (!(await page.locator("#rail").isVisible())) await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-memory").click();
  const list = page.locator("#fact-list");
  await expect(page.locator("#facts")).toBeVisible();
  // an agent saves a fact: the open tab shows it without a reload
  const r = await mcp(main, "memory_remember", { text: "Use bun instead of npx", type: "behavior" });
  await expect(list.locator(`[data-fact="${r.fact.id}"]`)).toContainText("Use bun instead of npx");
  // the user adds one for this agent only
  await page.locator("#fact-kind").selectOption("workstream");
  await page.locator("#fact-scope").selectOption("agent");
  await page.locator("#fact-text").fill("Demo Game needs a fun pass");
  await page.locator("#fact-save").click();
  const own = list.locator(".fact", { hasText: "Demo Game needs a fun pass" });
  await expect(own).toBeVisible();
  await expect(own.locator(".fact-scope")).toHaveText("own");
  // edit it
  await own.hover();
  await own.getByRole("button", { name: /Edit fact/ }).click();
  await page.locator("#fact-text").fill("Demo Game needs a fun pass first");
  await page.locator("#fact-save").click();
  await expect(list.locator(".fact", { hasText: "fun pass first" })).toBeVisible();
  // search narrows the list
  await page.locator("#facts-search").fill("bun");
  await expect(list.locator(".fact")).toHaveCount(1);
  await page.locator("#facts-search").fill("");
  await expect(list.locator(".fact")).toHaveCount(2);
  await page.screenshot({ path: `${SHOT}/facts.png` });
  // forget
  const row = list.locator(`[data-fact="${r.fact.id}"]`);
  await row.hover();
  await row.getByRole("button", { name: /Forget fact/ }).click();
  await expect(row).toHaveCount(0);
  const left = await mcp(main, "memory_list", {});
  expect(left.facts.map((f: { text: string }) => f.text)).toEqual(["Demo Game needs a fun pass first"]);
});

test("tasks: the Mine view adds a to-do with a due date and checks it off", async ({ page }) => {
  const main = await openMain(page);
  if (await page.locator("#rail").isVisible()) await page.locator("#btn-rail").click();
  if (!(await page.locator("#tasks").isVisible())) await page.locator("#task-status").click();
  await page.locator("#tasks-view-mine").click();
  await page.locator("#task-add-title").fill("Book the hospital tour");
  await page.locator("#task-add-due").fill("2026-12-16");
  await page.locator("#task-add-title").press("Enter");
  const row = page.locator("#tasks-open .task", { hasText: "Book the hospital tour" });
  await expect(row).toBeVisible();
  await expect(row.locator(".task-due")).toBeVisible();
  // an agent adds to the same list
  await mcp(main, "task_create", { title: "Return the keyboard half", scope: "user" });
  await expect(page.locator("#tasks-open .task", { hasText: "Return the keyboard half" })).toBeVisible();
  // the tree view does not show them
  await page.locator("#tasks-view-tree").click();
  await expect(page.locator("#tasks-open .task", { hasText: "Book the hospital tour" })).toHaveCount(0);
  await page.locator("#tasks-view-mine").click();
  await page.screenshot({ path: `${SHOT}/tasks-mine.png` });
  await row.getByRole("button", { name: /Close task/ }).click();
  await expect(page.locator("#tasks-open .task", { hasText: "Book the hospital tour" })).toHaveCount(0);
  await page.locator("#tasks-view-tree").click();
});
