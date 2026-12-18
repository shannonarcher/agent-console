// Sidebar sections: create, rename, collapse (persisted), drag into / between / within
// sections, reorder sections, the agent menu's Move to section, keyboard moves, children
// staying with their parent, Main placement, deleting a section, and everything surviving
// a full restart of the console.
// It removes what it made at the end, so the specs after it see the sidebar as before.
import { test, expect, type Locator, type Page } from "@playwright/test";
import { spawn } from "node:child_process";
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
const byId = (page: Page, id: string) => page.locator(`#tree .section[data-sec="${id}"]`);
const idsIn = (page: Page, name: string) => sec(page, name).locator("> .sec-body > .tl").evaluateAll((els) => els.map((e) => (e as HTMLElement).dataset.tl));
const secNames = (page: Page) => page.locator("#tree .section[data-sec] .sec-name").allTextContents();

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

async function newSection(page: Page, name: string) {
  await page.locator("#btn-new-section").click();
  const input = page.locator("#tree .new-section .sec-input");
  await expect(input).toBeFocused();
  await input.fill(name);
  await input.press("Enter");
  await expect(head(page, name)).toBeVisible();
}

const dark = (page: Page) => page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));

const ids: Record<string, string> = {};
let mainId = "";

test("sections: create, rename, collapse persisted, drag and drop, menus, keyboard", async ({ page }) => {
  await page.goto("/");
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));
  // the main bot (Pinned) and agents in two project folders, one with a child
  if (!(await page.locator("#tree-pinned > .node").count())) {
    await page.locator("#btn-new").click();
    const dlg = page.locator("#dlg-new");
    await dlg.locator('[name="title"]').fill("Main bot");
    await dlg.locator('[name="engine"]').selectOption("mock");
    await dlg.locator("#new-main").check();
    await dlg.getByRole("button", { name: "Start" }).click();
  }
  await expect(page.locator("#tree-pinned > .node")).toHaveCount(1);
  mainId = (await page.locator("#tree-pinned > .node").getAttribute("data-id"))!;
  const web = await mcp("spawn_agent", { title: "Sections web", engine: "mock" });
  ids.web = web.id;
  const folder = web.cwd as string;
  for (const [k, title] of [["api", "Sections api"], ["docs", "Sections docs"], ["perf", "Sections perf"]] as const) ids[k] = (await mcp("spawn_agent", { title, engine: "mock", cwd: folder })).id;
  ids.kid = (await mcp("spawn_agent", { title: "Sections api helper", engine: "mock", parent: ids.api })).id;
  for (const k of ["web", "api", "docs", "perf"]) await expect(row(page, ids[k])).toBeVisible();
  // the earlier specs leave many one-agent folders: fold them so these rows fit on screen
  const others = page.locator("#tree-projects .project").filter({ hasNot: page.locator(`.node[data-id="${ids.web}"]`) });
  for (const f of await others.all()) await f.locator("> .folder-row").click();

  // ---- create (blank is refused), long names ellipsize, rename inline ----
  await page.locator("#btn-new-section").click();
  await page.locator("#tree .new-section .sec-input").press("Enter");
  await expect(page.locator("#tree .new-section")).toHaveCount(0);
  await newSection(page, "Research");
  await newSection(page, "Shipping");
  await newSection(page, "A very long section name that keeps going well past the edge of the sidebar");
  const long = head(page, "A very long section name that keeps going well past the edge of the sidebar").locator(".sec-name");
  expect(await long.evaluate((e) => e.scrollWidth > e.clientWidth), "ellipsized").toBe(true);
  await expect(sec(page, "Shipping").locator(".sec-empty")).toHaveText("Drop agents here");
  const research = (await sec(page, "Research").getAttribute("data-sec"))!;
  await head(page, "Research").locator(".sec-name").dblclick();
  const input = byId(page, research).locator(".sec-input");
  await input.fill("Research notes");
  await input.press("Enter");
  await expect(head(page, "Research notes")).toBeVisible();
  await expect(head(page, "Research notes")).toBeFocused();
  // F2 renames, Escape cancels
  await expect(head(page, "Research notes"), "a double-click does not leave it folded").toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("F2");
  await byId(page, research).locator(".sec-input").fill("nope");
  await page.keyboard.press("Escape");
  await expect(head(page, "Research notes")).toBeVisible();

  // ---- drag into a section, reorder within it, between sections, reorder sections ----
  await drag(page, row(page, ids.web), head(page, "Research notes"), "center");
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.web]);
  await drag(page, row(page, ids.api), row(page, ids.web), "after");
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.web, ids.api]);
  // the child moved with its parent
  await expect(sec(page, "Research notes").locator(`.node[data-id="${ids.kid}"]`)).toBeVisible();
  await drag(page, row(page, ids.api), row(page, ids.web), "before");
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.api, ids.web]);
  await drag(page, row(page, ids.web), head(page, "Shipping"), "center");
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web]);
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.api]);
  // a drop line, the dimmed source, mid-drag (sections reorder by their headers)
  await drag(page, head(page, "Shipping"), head(page, "Research notes"), "before", true);
  await expect(sec(page, "Shipping")).toHaveClass(/dragging/);
  await dark(page);
  await page.locator("#sidebar").screenshot({ path: `${SHOT}/sections-drag.png`, animations: "disabled" });
  await page.mouse.up();
  await expect.poll(() => secNames(page)).toEqual(["Shipping", "Research notes", expect.stringContaining("A very long")]);
  // a click right after a drag does not toggle or open anything
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "true");
  // Escape cancels a drag
  await drag(page, row(page, ids.docs), head(page, "Shipping"), "center", true);
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web]);

  // ---- collapse is saved on the host; a collapsed section still takes a drop and opens ----
  await head(page, "Shipping").click();
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "false");
  await page.reload();
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "false");
  await drag(page, row(page, ids.docs), head(page, "Shipping"), "center", true);
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "true", { timeout: 3000 });
  await page.mouse.up();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs]);

  // ---- the agent menu: Move to section ▸, with the current one ticked ----
  await row(page, ids.perf).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move to section" }).hover();
  const flyout = page.locator(".menu.submenu");
  await expect(flyout).toBeVisible();
  await expect(flyout.getByRole("menuitem", { name: "New section…" })).toBeVisible();
  await dark(page);
  await page.screenshot({ path: `${SHOT}/sections-agent-menu.png`, animations: "disabled", clip: { x: 0, y: 0, width: 680, height: 860 } });
  await flyout.getByRole("menuitem", { name: "Research notes" }).click();
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.api, ids.perf]);
  // from the keyboard: Shift+F10, → into the flyout, the current section is ticked
  await row(page, ids.perf).focus();
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: "Move to section" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(page.locator(".menu.submenu .item.current")).toHaveText("Research notes");
  await page.locator(".menu.submenu").getByRole("menuitem", { name: "No section" }).click();
  await expect.poll(() => idsIn(page, "Research notes")).toEqual([ids.api]);
  await expect(page.locator(`#tree-projects .tl[data-tl="${ids.perf}"]`)).toBeVisible();
  // New section… from the menu: the agent moves into it
  await row(page, ids.perf).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move to section" }).click();
  await page.locator(".menu.submenu").getByRole("menuitem", { name: "New section…" }).click();
  const field = page.locator("#tree .new-section .sec-input");
  await expect(field).toBeFocused();
  await field.fill("Perf work");
  await field.press("Enter");
  await expect.poll(() => idsIn(page, "Perf work")).toEqual([ids.perf]);
  // Alt+Up / Alt+Down move a row and keep it focused; Move up in the menu too
  await row(page, ids.docs).focus();
  await page.keyboard.press("Alt+ArrowUp");
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.docs, ids.web]);
  await expect(row(page, ids.docs)).toBeFocused();
  await row(page, ids.docs).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move down" }).click();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs]);

  // ---- children stay under their parent, Main can move without losing its role ----
  await sec(page, "Research notes").locator(`.node[data-id="${ids.kid}"]`).click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Rename" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move to section" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.locator("#tree-pinned > .node").first().click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move to section" }).click();
  await flyout.getByRole("menuitem", { name: "Shipping" }).click();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs, mainId]);
  await expect(page.locator("#tree-pinned")).toHaveCount(0);
  await row(page, mainId).click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Unset main bot" })).toBeVisible();
  await page.keyboard.press("Escape");
  await mcp("move_to_section", { node: mainId, section: "none" });
  await expect(mcp("move_to_section", { node: ids.kid, section: "Shipping" })).rejects.toThrow(/children stay under their parent/);
  await expect(page.locator(`#tree-pinned > .node[data-id="${mainId}"]`)).toBeVisible();
  // dragging onto Pinned does nothing
  await drag(page, row(page, ids.web), page.locator("#tree-sections .section").first().locator("> .sec-head"), "center", true);
  const pin = (await page.locator("#tree-pinned > .node").first().boundingBox())!;
  await page.mouse.move(pin.x + 80, pin.y + pin.height / 2, { steps: 4 });
  await expect(page.locator(".drop-line")).toHaveCount(0);
  await page.mouse.up();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs]);

  // ---- the section header menu and the palette ----
  await head(page, "Research notes").click({ button: "right" });
  for (const name of ["Rename", "New agent here", "Move up", "Move down", "Delete section…"]) await expect(page.getByRole("menuitem", { name })).toBeVisible();
  await dark(page);
  await page.screenshot({ path: `${SHOT}/sections-header-menu.png`, animations: "disabled", clip: { x: 0, y: 0, width: 560, height: 480 } });
  await page.getByRole("menuitem", { name: "Move up" }).click();
  await expect.poll(() => secNames(page)).toEqual(["Research notes", "Shipping", expect.stringContaining("A very long"), "Perf work"]);
  await expect(head(page, "Research notes")).toBeFocused();
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(() => secNames(page)).toEqual(["Shipping", "Research notes", expect.stringContaining("A very long"), "Perf work"]);
  await row(page, ids.perf).click();
  await page.keyboard.press("Control+k");
  await page.locator("#palette-q").fill("section");
  await expect(page.getByRole("option", { name: "New section", exact: true })).toBeVisible();
  await expect(page.locator(".pal-item", { hasText: "Move to section: Shipping" })).toBeVisible();
  await dark(page);
  await page.screenshot({ path: `${SHOT}/sections-palette.png`, animations: "disabled" });
  await page.locator("#palette-q").fill("move to section shipping");
  await page.keyboard.press("Enter");
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs, ids.perf]);
  await expect(sec(page, "Perf work").locator(".sec-empty")).toBeVisible();

  // ---- the sidebar for the docs: several open, one collapsed, one empty, and Projects ----
  ids.bench = (await mcp("spawn_agent", { title: "Sections bench", engine: "mock" })).id;
  await expect(row(page, ids.bench)).toBeVisible();
  await head(page, "Research notes").click();
  await expect(head(page, "Research notes")).toHaveAttribute("aria-expanded", "false");
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.mouse.move(900, 400);
  await dark(page);
  await page.locator("#sidebar").screenshot({ path: `${SHOT}/sections-sidebar-dark.png`, animations: "disabled" });
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-light"));
  await page.locator("#sidebar").screenshot({ path: `${SHOT}/sections-sidebar-light.png`, animations: "disabled" });
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));

  // ---- delete a section: its agents go back to Projects, none archived or deleted ----
  await head(page, "Perf work").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Delete section…" }).click(); // empty: no question
  await expect(sec(page, "Perf work")).toHaveCount(0);
  await head(page, "Research notes").click({ button: "right" });
  await page.getByRole("menuitem", { name: "Delete section…" }).click();
  await expect(page.locator("#dlg-confirm")).toContainText("No agent is archived or deleted");
  await page.locator("#confirm-ok").click();
  await expect(sec(page, "Research notes")).toHaveCount(0);
  await expect(page.locator(`#tree-projects .tl[data-tl="${ids.api}"]`)).toBeVisible();
  await expect(page.locator(`#tree-projects .node[data-id="${ids.kid}"]`)).toBeVisible();
});

test("sections: an archived agent leaves the section and comes back on restore; all of it survives a restart", async ({ page }) => {
  await page.goto("/");
  await mcp("archive_agent", { node: ids.docs });
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.perf]);
  await mcp("archive_agent", { node: ids.docs, archived: false });
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs, ids.perf]);
  await head(page, "Shipping").click();
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "false");

  // stop the web server and the engine host, start the console again on the same state
  await fetch(`${BASE}/admin/shutdown`, { method: "POST", headers: { "x-console-admin": "1", "x-console-scope": "all" } }).catch(() => {});
  await expect.poll(async () => (await fetch(`${BASE}/healthz`).then((r) => r.ok).catch(() => false)), { timeout: 15_000 }).toBe(false);
  const child = spawn("agent-console", [], { detached: true, stdio: "ignore", env: process.env });
  child.unref();
  await expect.poll(async () => (await fetch(`${BASE}/healthz`).then((r) => r.ok).catch(() => false)), { timeout: 20_000 }).toBe(true);
  await page.reload();
  await expect(head(page, "Shipping")).toHaveAttribute("aria-expanded", "false");
  await expect.poll(() => secNames(page)).toEqual(["Shipping", expect.stringContaining("A very long")]);
  await head(page, "Shipping").click();
  await expect.poll(() => idsIn(page, "Shipping")).toEqual([ids.web, ids.docs, ids.perf]);

  // tidy up for the specs that follow: no sections, none of these agents
  for (const s of await mcp("list_sections", {}).then((l) => l.sections)) await mcp("section_delete", { section: s.id });
  for (const k of ["web", "api", "docs", "perf", "bench"]) await mcp("delete_agent", { node: ids[k] });
  await expect(page.locator("#tree .section")).toHaveCount(0);
});

test("section + keeps a new main bot in the section across reload and role changes", async ({ page }) => {
  await page.goto("/");
  await newSection(page, "Console");
  await head(page, "Console").click();
  await expect(head(page, "Console")).toHaveAttribute("aria-expanded", "false");
  await head(page, "Console").hover();
  await head(page, "Console").getByRole("button", { name: "New agent in Console" }).click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("Section main");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator("#new-main").check();
  await dlg.getByRole("button", { name: "Start" }).click();
  const member = sec(page, "Console").locator(".node", { hasText: "Section main" });
  await expect(member).toBeVisible();
  const id = (await member.getAttribute("data-id"))!;
  await page.reload();
  await expect(member).toBeVisible();
  await expect(page.locator(`#tree .node[data-id="${id}"]`)).toHaveCount(1);
  await member.click({ button: "right" });
  await page.getByRole("menuitem", { name: "Unset main bot" }).click();
  await member.click({ button: "right" });
  await page.getByRole("menuitem", { name: "Make main bot" }).click();
  await member.click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Unset main bot" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#tree-pinned")).toHaveCount(0);

  await page.locator(`#tree .node[data-id="${mainId}"]`).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Make main bot" }).click();
  await expect(page.locator(`#tree-pinned > .node[data-id="${mainId}"]`)).toBeVisible();
  await member.click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Delete/ }).click();
  await page.locator("#confirm-ok").click();
  await expect(member).toHaveCount(0);
  await mcp("section_delete", { section: "Console" });
});
