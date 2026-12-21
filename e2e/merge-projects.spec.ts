import { test, expect, type Locator, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";

const SHOT = "/tmp/results";
const STATE = process.env.STATE_DIR ?? "/tmp/state";
const BASE = `http://127.0.0.1:${process.env.PORT ?? 4810}`;

test.describe.configure({ mode: "serial" });
test.use({ viewport: { width: 1280, height: 860 } });

async function mcp(tool: string, args: Record<string, unknown>, caller?: string) {
  const token = readFileSync(`${STATE}/mcp-token`, "utf8").trim();
  const r = await fetch(`${BASE}/mcp`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}`, ...(caller ? { "x-console-node": caller } : {}) },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = j.result.content[0].text;
  if (j.result.isError) throw new Error(text);
  return JSON.parse(text);
}

const row = (page: Page, id: string) => page.locator(`#tree .tl[data-tl="${id}"] > .node`);
const sec = (page: Page, name: string) => page.locator("#tree .section[data-sec]").filter({ has: page.locator(".sec-name", { hasText: new RegExp(`^${name}$`) }) });
const head = (page: Page, name: string) => sec(page, name).locator("> .sec-head");
/** Press on `from`, move past the threshold, then to `to` (its top, middle or bottom). */
async function drag(page: Page, from: Locator, to: Locator, where: "before" | "after" | "center", keep = false) {
  await from.scrollIntoViewIfNeeded();
  const a = (await from.boundingBox())!;
  await page.mouse.move(a.x + 60, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(a.x + 60, a.y + a.height / 2 + 10, { steps: 3 });
  const b = (await to.boundingBox())!;
  const y = where === "before" ? b.y + 4 : where === "after" ? b.y + b.height - 4 : b.y + b.height / 2;
  await page.mouse.move(b.x + 80, y, { steps: 8 });
  await expect(page.locator(".drop-line")).toBeVisible();
  if (!keep) await page.mouse.up();
}

test("merge projects with children, knowledge and libraries", async ({ page }) => {
  await page.goto("/");
  const make = async (title: string, parent?: string) => (await mcp("spawn_agent", { title, engine: "mock", parent })).id;
  const owner = await make("Release planning");
  const child = await make("Review checklist", owner);
  const notes = await make("Design review");
  const loose = await make("Inbox");
  const archived = await make("Previous release");
  await mcp("archive_agent", { node: archived });
  await mcp("section_create", { name: "Product", agents: [notes] });
  await mcp("section_create", { name: "Research", agents: [owner, archived] });
  await mcp("section_create", { name: "Operations" });
  await mcp("library_create", { name: "Style guide" });
  await mcp("learning_set", { project: "research", libraries: ["style-guide"], writeup: false });
  await mcp("learning_set", { project: "product", writeup: false });
  await row(page,owner).click();
  await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-knowledge").click();
  await page.locator("#knowledge-edit").click();
  await page.getByRole("textbox", { name: "Knowledge", exact: true }).fill("## Review process\nCheck the release notes before each rollout.");
  await page.locator("#knowledge-view .skill-edit .primary").click();
  await expect(page.locator("#knowledge-view")).toContainText("Check the release notes");
  await page.locator("#rail-close").click();
  await expect(page.locator("#head-title")).toHaveValue("Release planning");
  await expect(page.locator("#tree-threads")).toContainText("No project");
  await page.evaluate(() => document.documentElement.setAttribute("data-theme","delta-dark"));
  await drag(page, row(page,owner),head(page,"Product"),"center",true);
  await page.locator("#sidebar").screenshot({path: SHOT+"/project-drag.png", animations:"disabled"});
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await head(page,"Research").click({button:"right"});
  await page.getByRole("menuitem",{name:"Merge into"}).hover();
  const dest = page.locator(".menu.submenu").getByRole("menuitem",{name:"Product"});
  await expect(dest).toBeVisible();
  await page.screenshot({path:SHOT+"/project-menu.png",clip:{x:0,y:0,width:650,height:510},animations:"disabled"});
  await dest.click();
  await expect(page.locator("#dlg-confirm")).toContainText("Research");
  await page.screenshot({path:SHOT+"/project-merge.png",animations:"disabled"});
  await page.locator("#confirm-ok").click();
  await expect(sec(page,"Research")).toHaveCount(0);
  await page.reload();
  const product = sec(page,"Product");
  await expect(product.locator(".node")).toHaveCount(3);
  await expect(product.locator(".node[data-id="+JSON.stringify(child)+"]")).toBeVisible();
  await expect(row(page,loose)).toBeVisible();
  await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-knowledge").click();
  await expect(page.locator("#knowledge-view")).toContainText("Imported from research");
  await expect(page.locator("#knowledge-view")).toContainText("style-guide");
  await expect(page.locator("#knowledge-view")).toContainText("Check the release notes");
  await page.locator("#knowledge-edit").evaluate(el => el.scrollIntoView({block:"center"}));
  await page.screenshot({path:SHOT+"/project-merged.png",animations:"disabled"});
  const knowledge = await mcp("knowledge_read", {}, child);
  expect(knowledge.project).toBe("product");
  expect(knowledge.libraries).toEqual(["style-guide"]);
  await mcp("archive_agent", { node: archived, archived: false });
  await expect(product.locator(".node")).toHaveCount(4);
  await expect(product).toContainText("Previous release");
  for (const id of [owner,notes,loose,archived]) await mcp("delete_agent",{node:id});
  for (const section of ["Product","Operations"]) await mcp("section_delete",{section});
});
