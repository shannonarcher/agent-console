// Reordering the project folders in the sidebar's Projects group: drag and drop with a
// drop line, the folder menu's Move up / Move down, Alt+Arrow, and the order surviving a
// reload and a full restart. Agents stay in their folders. Removes what it made at the end.
import { test, expect, type Locator, type Page } from "@playwright/test";
import { spawn } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";

const SHOT = "/tmp/results";
const STATE = process.env.STATE_DIR ?? "/tmp/state";
const BASE = "http://127.0.0.1:" + (process.env.PORT ?? 4810);

test.describe.configure({ mode: "serial" });
test.use({ viewport: { width: 1280, height: 860 } });

async function mcp(tool: string, args: Record<string, unknown>) {
  const token = readFileSync(STATE + "/mcp-token", "utf8").trim();
  const r = await fetch(BASE + "/mcp", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Bearer " + token },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = j.result.content[0].text;
  if (j.result.isError) throw new Error(text);
  return JSON.parse(text);
}

const ids: Record<string, string> = {};
const folders = { alpha: "/tmp/proj-alpha", beta: "/tmp/proj-beta", gamma: "/tmp/proj-gamma" };
const grp = (page: Page, path: string) => page.locator("#tree-sections .section[data-project=" + JSON.stringify(path) + "]");
const frow = (page: Page, path: string) => grp(page, path).locator("> .sec-head");
const order = (page: Page) =>
  page.locator("#tree-sections .section[data-project]").evaluateAll((els) =>
    els.map((e) => (e as HTMLElement).dataset.project!).filter((p) => p.startsWith("/tmp/proj-")),
  );

async function drag(page: Page, from: Locator, to: Locator, where: "before" | "after", keep = false) {
  await from.scrollIntoViewIfNeeded();
  const a = (await from.boundingBox())!;
  await page.mouse.move(a.x + 60, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(a.x + 60, a.y + a.height / 2 + 10, { steps: 3 });
  const b = (await to.boundingBox())!;
  const y = where === "before" ? b.y + 3 : b.y + b.height - 3;
  await page.mouse.move(b.x + 80, y, { steps: 8 });
  await expect(page.locator(".drop-line")).toBeVisible();
  if (!keep) await page.mouse.up();
}

const dark = (page: Page) => page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));

test("projects: drag, menu, keyboard, and the order survives reload and restart", async ({ page }) => {
  await page.goto("/");
  for (const [k, dir] of Object.entries(folders)) {
    mkdirSync(dir, { recursive: true });
    ids[k] = (await mcp("spawn_agent", { title: "Project " + k, engine: "mock", cwd: dir })).id;
  }
  ids.beta2 = (await mcp("spawn_agent", { title: "Project beta two", engine: "mock", cwd: folders.beta })).id;
  for (const p of Object.values(folders)) await expect(grp(page, p)).toBeVisible();
  // The project-specific launcher suggests its own checkout.
  await frow(page, folders.alpha).hover();
  await frow(page, folders.alpha).locator('[data-act="new"]').click();
  await expect(page.locator('#dlg-new [name="cwd"]')).toHaveValue(folders.alpha);
  await page.keyboard.press("Escape");
  // fold every project so all folder rows fit on screen
  for (const f of await page.locator("#tree-sections .section > .sec-head").all()) {
    if ((await f.getAttribute("aria-expanded")) === "true") await f.click();
  }
  const start = await order(page);
  expect(start).toEqual([folders.alpha, folders.beta, folders.gamma]);

  // drag gamma above alpha: drop line and dimmed source mid-drag
  await drag(page, frow(page, folders.gamma), grp(page, folders.alpha), "before", true);
  await expect(grp(page, folders.gamma)).toHaveClass(/dragging/);
  await dark(page);
  await page.locator("#sidebar").screenshot({ path: SHOT + "/projects-drag.png", animations: "disabled" });
  await page.mouse.up();
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta]);

  // drag alpha below beta (the end)
  await drag(page, frow(page, folders.alpha), grp(page, folders.beta), "after");
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.beta, folders.alpha]);

  // the folder menu: Move up / Move down
  await frow(page, folders.alpha).click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Move up" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move down" })).toHaveCount(0);
  await dark(page);
  await page.screenshot({ path: SHOT + "/projects-menu.png", animations: "disabled", clip: { x: 0, y: 0, width: 560, height: 860 } });
  await page.getByRole("menuitem", { name: "Move up" }).click();
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta]);
  await expect(frow(page, folders.alpha)).toBeFocused();

  // Alt+Arrow from the keyboard, and Shift+F10 opens the menu
  await frow(page, folders.alpha).focus();
  await page.keyboard.press("Alt+ArrowUp");
  await expect.poll(() => order(page)).toEqual([folders.alpha, folders.gamma, folders.beta]);
  await page.keyboard.press("Shift+F10");
  await page.getByRole("menuitem", { name: "Move down" }).click();
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta]);

  // agents stay inside their folder (unfold it to check)
  await frow(page, folders.beta).click();
  await expect(grp(page, folders.beta).locator(".node[data-id=" + JSON.stringify(ids.beta) + "]")).toBeVisible();
  await expect(grp(page, folders.beta).locator(".node[data-id=" + JSON.stringify(ids.beta2) + "]")).toBeVisible();
  await frow(page, folders.beta).click();

  // reload, then a full restart of the console
  await page.reload();
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta]);
  await fetch(BASE + "/admin/shutdown", { method: "POST", headers: { "x-console-admin": "1", "x-console-scope": "all" } }).catch(() => {});
  await expect.poll(async () => (await fetch(BASE + "/healthz").then((r) => r.ok).catch(() => false)), { timeout: 15_000 }).toBe(false);
  const child = spawn("agent-console", [], { detached: true, stdio: "ignore", env: process.env });
  child.unref();
  await expect.poll(async () => (await fetch(BASE + "/healthz").then((r) => r.ok).catch(() => false)), { timeout: 20_000 }).toBe(true);
  await page.reload();
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta]);

  // a new project goes at the end
  mkdirSync("/tmp/proj-delta", { recursive: true });
  ids.delta = (await mcp("spawn_agent", { title: "Project delta", engine: "mock", cwd: "/tmp/proj-delta" })).id;
  await expect.poll(() => order(page)).toEqual([folders.gamma, folders.alpha, folders.beta, "/tmp/proj-delta"]);

  for (const k of Object.keys(ids)) await mcp("delete_agent", { node: ids[k] });
  for (const group of (await mcp("list_sections", {})).sections) {
    if (group.name.startsWith("proj-")) await mcp("section_delete", { section: group.id });
  }
});

test("Settings shows folder errors and saves and resets without closing", async ({ page, baseURL }) => {
  test.skip(process.env.SERVER !== "rust" || process.env.STATE_DIR !== "/tmp/state" ||
    process.env.ENGINES !== "mock" || baseURL !== "http://127.0.0.1:4810", "isolated Rust fixture only");
  await page.goto("/");
  await page.locator("#btn-settings").click();
  const row = page.locator(".projects-folder");
  const field = row.getByLabel("Projects folder");
  await expect(field).toHaveValue("/tmp/projects");
  await field.fill("relative");
  await field.press("Enter");
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(row.getByRole("alert")).toContainText("absolute");
  await expect(row).toContainText("Current folder is /tmp/projects");
  try {
    await field.fill("/tmp/settings-projects");
    await row.getByRole("button", { name: "Save" }).click();
    await expect(row.getByRole("status")).toContainText("saved");
    await expect(field).toHaveValue("/tmp/settings-projects");
    await expect(row.getByRole("alert")).toBeEmpty();
    expect((await mcp("get_projects_dir", {})).projects_dir).toBe("/tmp/settings-projects");
    await mcp("set_projects_dir", { path: "/tmp/chat-projects" });
    await expect(field).toHaveValue("/tmp/chat-projects");
  } finally {
    await row.getByRole("button", { name: "Reset" }).click();
    await expect(field).toHaveValue("/tmp/projects");
  }
});
