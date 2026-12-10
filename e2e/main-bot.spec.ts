// The main bot in the browser: it opens first, its delegated children show as cards with a
// live status and an Open link, a child's chat links back to its parent, and the user can
// step in on a child (the parent gets a note, and the report still arrives).
// The bot's `delegate` call is made here over MCP with the bot's node id, as Claude Code would.
import { test, expect } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

/** A git project: children get worktrees and branches of it (a plain folder is used as it is, B31). */
function gitProject(dir: string) {
  if (existsSync(`${dir}/.git`)) return;
  for (const args of [["init", "-q", "-b", "main"], ["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]]) execFileSync("git", args, { cwd: dir });
}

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

test("main bot: default chat, child cards, open a child, step in, report", async ({ page }) => {
  mkdirSync(`${PROJECTS}/demo`, { recursive: true });
  writeFileSync(`${PROJECTS}/demo/README.md`, "# demo\n");
  gitProject(`${PROJECTS}/demo`);

  await page.goto("/");
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("Main bot");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator("#new-main").check();
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Main bot");
  await expect(page.locator(".main-chip")).toBeVisible();
  // the main bot is pinned at the top of the list
  await expect(page.locator("#tree-pinned .node", { hasText: "Main bot" })).toBeVisible();
  const mainId = new URL(page.url()).searchParams.get("chat")!;

  // the bot delegates: a card with the child's live status
  const child = await mcp(mainId, "delegate", { project: "demo", brief: "slow long work on the demo README", title: "Demo fix" });
  const card = page.locator(".child-card", { hasText: "Demo fix" });
  await expect(card).toBeVisible();
  await expect(card.locator(".status-chip")).toHaveText("working");
  await expect(card.locator(".meta")).toContainText("agent/");
  await page.screenshot({ path: `${SHOT}/20-child-card.png`, animations: "disabled" });

  // Open: the child's own chat, from its parent, linked back up
  await card.getByRole("link", { name: "Open" }).click();
  await expect(page).toHaveURL(new RegExp(`chat=${child.id}`));
  await expect(page.locator("#head-parent")).toContainText("reports to Main bot");
  await expect(page.locator(".row.user.from-parent .from")).toHaveText("from Main bot");
  await expect(page.locator("#input")).toHaveAttribute("placeholder", /Step in/);
  // step in mid-task: queued behind the running turn, logged in the child's history
  await page.locator("#input").fill("fast also check the title");
  await page.locator("#input").press("Enter");
  await expect(page.locator(".row.user", { hasText: "also check the title" })).toBeVisible({ timeout: 30_000 });
  await page.screenshot({ path: `${SHOT}/21-child-chat.png`, animations: "disabled" });

  // back up: the parent has the note and, when the child is done, its report
  await page.locator("#head-parent").click();
  await expect(page).toHaveURL(new RegExp(`chat=${mainId}`));
  await expect(page.locator(".row.child-note")).toContainText("also check the title");
  const report = page.locator(".report-card", { hasText: "Demo fix" }).last();
  await expect(report).toBeVisible({ timeout: 45_000 });
  await expect(card.locator(".status-chip")).not.toHaveText("working", { timeout: 45_000 });
  await page.screenshot({ path: `${SHOT}/22-report.png`, animations: "disabled" });

  // a fresh page with no chat named opens the main bot
  await page.goto("/");
  await expect(page.locator("#head-title")).toHaveValue("Main bot");
});
