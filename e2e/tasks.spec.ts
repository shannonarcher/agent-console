// Tasks in the browser: the panel next to the main chat lists the tree's open tasks with
// their status and one-line update, a task that needs the user is highlighted (and the
// main chat gets a note), clicking a task opens its agent, a redirect shows in the child's
// chat, and finished tasks collapse into "Recently closed".
// The bot's tool calls are made here over MCP with the bot's node id, as Claude Code would.
import { test, expect, type Page } from "@playwright/test";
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

// Give this test a fresh Main. Earlier specs may leave long, virtualized
// transcripts that push the child card out of the DOM during a redirect.
async function openMain(page: Page): Promise<string> {
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("Task panel Main");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator("#new-main").check();
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Task panel Main");
  await expect(page.locator(".main-chip")).toBeVisible();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));
  return new URL(page.url()).searchParams.get("chat")!;
}

test("tasks: panel, needs you, open the agent, redirect, recently closed", async ({ page }) => {
  mkdirSync(`${PROJECTS}/demo`, { recursive: true });
  writeFileSync(`${PROJECTS}/demo/README.md`, "# demo\n");
  gitProject(`${PROJECTS}/demo`);
  const mainId = await openMain(page);
  const panel = page.locator("#tasks");
  await expect(panel).toBeVisible();

  // a delegation is a task in the panel, working, with the child's update line
  const long = await mcp(mainId, "delegate", { project: "demo", brief: "slow long work on the README", title: "Panel job" });
  const row = panel.locator(`#tasks-open .task[data-task="${long.task}"]`);
  await expect(row).toHaveClass(/working/);
  await expect(row.locator(".task-st")).toHaveText("working");
  await mcp(long.id, "task_update", { update: "reading the README" });
  await expect(row.locator(".task-line")).toHaveText("reading the README");
  await expect(page.locator(`.row.progress[data-task="${long.task}"]`)).toContainText("reading the README");
  await expect(page.locator(".child-card", { hasText: "Panel job" }).locator(".task-line")).toContainText("reading the README");

  // a child waiting on an approval: needs you, highlighted, with a note in the main chat
  const ask = await mcp(mainId, "delegate", { project: "demo", brief: "fast approve the tests", title: "Needs approval", mode: "ask" });
  const askRow = panel.locator(`#tasks-open .task[data-task="${ask.task}"]`);
  await expect(askRow).toHaveClass(/needs_you/);
  await expect(askRow.locator(".task-line")).toContainText("bun test");
  await expect(page.locator("#tasks-open .task").first()).toHaveAttribute("data-task", ask.task);
  await expect(page.locator("#task-status")).toContainText("needs you");
  await expect(page.locator(".row.progress.needs_you", { hasText: "Needs approval" })).toBeVisible();
  await page.screenshot({ path: `${SHOT}/30-task-panel.png`, animations: "disabled" });
  // the tree rail: indentation guides and the hover menu on a row
  await page.locator("#tree .node", { hasText: "Panel job" }).hover();
  await page.screenshot({ path: `${SHOT}/32-tree-rail.png`, animations: "disabled" });
  // the same view in light mode (set on the page only: the theme setting is server-wide)
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "console-light"));
  await page.mouse.move(640, 400);
  await page.screenshot({ path: `${SHOT}/33-light-main.png`, animations: "disabled" });
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));

  // click the task: the agent's own chat, where the approval waits
  await askRow.locator(".task-title").click();
  await expect(page).toHaveURL(new RegExp(`chat=${ask.id}`));
  await page.locator(".card").getByRole("button", { name: "Allow", exact: true }).click();
  await page.locator("#head-parent").click();
  await expect(page).toHaveURL(new RegExp(`chat=${mainId}`));
  await expect(panel.locator(`#tasks-open .task[data-task="${ask.task}"]`)).toHaveCount(0, { timeout: 30_000 });
  await panel.locator("#tasks-closed").evaluate((d) => ((d as HTMLDetailsElement).open = true));
  await expect(panel.locator(`#tasks-closed .task[data-task="${ask.task}"]`)).toHaveClass(/done/);

  // redirect: the child's chat shows the old and the new brief; the task keeps going
  await mcp(mainId, "redirect_child", { node: long.id, brief: "fast narrower: only the title line" });
  await page.locator(".child-card", { hasText: "Panel job" }).getByRole("link", { name: "Open" }).click();
  await expect(page).toHaveURL(new RegExp(`chat=${long.id}`));
  const red = page.locator(".redirect-card");
  await expect(red).toContainText("Redirected by");
  await expect(red.locator(".new")).toContainText("only the title line");
  await red.getByRole("button", { name: "Show the old brief" }).click();
  await expect(red.locator(".old")).toContainText("slow long work on the README");
  await page.screenshot({ path: `${SHOT}/31-redirect.png`, animations: "disabled" });
  await page.locator("#head-parent").click();
  await panel.locator("#tasks-closed").evaluate((d) => ((d as HTMLDetailsElement).open = true));
  await expect(panel.locator(`#tasks-closed .task[data-task="${long.task}"]`)).toHaveClass(/done/, { timeout: 30_000 });

  // the status line hides and shows the panel
  await page.locator("#task-status").click();
  await expect(panel).toBeHidden();
  await page.locator("#task-status").click();
  await expect(panel).toBeVisible();
});
