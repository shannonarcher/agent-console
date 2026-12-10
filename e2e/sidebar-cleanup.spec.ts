// Cleaning up finished children in the browser: "Clean up finished" at the top of the agent
// list previews what goes (and what stays, and why), archives the picked ones; "Done,
// archive" on a report card refuses a child with uncommitted changes and archives it once
// it is clean; the auto-archive setting is in Settings.
import { test, expect, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const SHOT = "/tmp/results";
const STATE = process.env.STATE_DIR ?? "/tmp/state";
const PROJECTS = process.env.PROJECTS_DIR ?? "/tmp/projects";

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

function makeRepo(name: string) {
  const dir = `${PROJECTS}/${name}`;
  const origin = `/tmp/origins/${name}.git`;
  mkdirSync(dir, { recursive: true });
  mkdirSync("/tmp/origins", { recursive: true });
  const git = (cwd: string, ...a: string[]) => execFileSync("git", a, { cwd, stdio: "pipe" }).toString();
  git("/tmp/origins", "init", "-q", "--bare", origin);
  git(dir, "init", "-q", "-b", "main");
  git(dir, "config", "user.email", "e2e@example.com");
  git(dir, "config", "user.name", "e2e");
  writeFileSync(`${dir}/README.md`, "# tidy\n");
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "init");
  git(dir, "remote", "add", "origin", origin);
  git(dir, "push", "-q", "-u", "origin", "main");
}

test("clean up finished: preview, archive, Done archive on a card, the setting", async ({ page }) => {
  const mainId = await openMain(page);
  makeRepo("tidy");
  const done = await mcp(mainId, "delegate", { project: "tidy", brief: "fast echo read the readme", title: "Tidy done" });
  const dirty = await mcp(mainId, "delegate", { project: "tidy", brief: "fast echo draft some notes", title: "Tidy dirty" });
  await expect(page.locator(`.report-card[data-child="${done.id}"]`)).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(`.report-card[data-child="${dirty.id}"]`)).toBeVisible({ timeout: 30_000 });
  // a long report is clamped behind "Show all"; a one-line report shows in full
  await expect(page.locator(`.report-card[data-child="${done.id}"] .body-wrap.clamped`)).toHaveCount(1);
  await expect(page.locator(`.report-card[data-child="${done.id}"] .more`)).toHaveText("Show all");
  const one = await mcp(mainId, "delegate", { project: "tidy", brief: "fast oneliner count the files", title: "Tidy one line" });
  await expect(page.locator(`.report-card[data-child="${one.id}"]`)).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(`.report-card[data-child="${one.id}"] .more`)).toHaveCount(0);
  await expect(page.locator(`.report-card[data-child="${one.id}"] .body-wrap.clamped`)).toHaveCount(0);
  writeFileSync(`${dirty.cwd}/notes.txt`, "half done\n");

  // ---- the preview ----
  await page.locator("#btn-cleanup").click();
  const dlg = page.locator("#dlg-cleanup");
  await expect(dlg).toBeVisible();
  const ok = dlg.locator(`#cleanup-ok .cu-item[data-id="${done.id}"]`);
  await expect(ok).toBeVisible();
  await expect(ok.locator(".cu-meta")).toContainText("report delivered");
  await expect(ok.locator(".cu-meta")).toContainText("worktree removed");
  const kept = dlg.locator(`#cleanup-kept .cu-item[data-id="${dirty.id}"]`);
  await dlg.locator("#cleanup-kept summary").click();
  await expect(kept.locator(".cu-reason")).toHaveText("uncommitted changes (notes.txt)");
  // only this test's child goes
  for (const box of await dlg.locator("#cleanup-ok input[type=checkbox]").all()) {
    if ((await box.getAttribute("aria-label")) !== "Archive Tidy done") await box.uncheck();
  }
  await expect(dlg.locator("#cleanup-go")).toHaveText("Archive 1");
  await dlg.screenshot({ path: `${SHOT}/41-cleanup-preview.png`, animations: "disabled" });
  await dlg.locator("#cleanup-go").click();
  await expect(dlg).toBeHidden();
  if (!(await page.locator("#archived-list").isVisible())) await page.locator(".tree-group-title", { hasText: "Archived" }).click();
  await expect(page.locator(`#archived-list .node[data-id="${done.id}"]`)).toBeVisible();
  await expect(page.locator(`.report-card[data-child="${done.id}"] .done-archive`)).toHaveCount(0);

  // ---- "Done, archive" on the card: archived even while dirty; the worktree stays ----
  const card = page.locator(`.report-card[data-child="${dirty.id}"]`);
  await card.locator(".done-archive").click();
  await expect(page.locator(`#archived-list .node[data-id="${dirty.id}"]`)).toBeVisible();
  expect(existsSync(`${dirty.cwd}/notes.txt`)).toBe(true);
  await card.scrollIntoViewIfNeeded();

  // restore brings it back, worktree and all
  await page.locator(`#archived-list .node[data-id="${dirty.id}"]`).hover();
  await page.getByRole("button", { name: "Restore Tidy dirty" }).click();
  await expect(page.locator(`#tree .node[data-id="${dirty.id}"]:not(.archived)`)).toHaveCount(1);
  await expect.poll(() => execFileSync("git", ["rev-parse", "--abbrev-ref", "HEAD"], { cwd: dirty.cwd }).toString().trim()).toBe(dirty.branch);

  // ---- the setting ----
  await page.locator("#btn-settings").click();
  await expect(page.locator("#set-auto-archive")).toBeChecked();
  await expect(page.locator("#set-archive-after")).toHaveValue("10");
  await page.keyboard.press("Escape");
});
