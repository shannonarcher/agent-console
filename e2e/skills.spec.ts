// Skills and draft PRs in the browser: a child saves a skill (a skill card in Main's chat),
// the rail's Skills view (search, read, edit in place, used by), and a coding child's draft
// PR card with its actions; the task waits in review with the PR link. `gh` is a stand-in
// (e2e/fake-gh.sh) and "origin" a local bare repo: nothing leaves the container.
import { test, expect, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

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

/** A small repo on branch feat/pin-drop with a bare "origin". */
function makeRepo(name: string): string {
  const dir = `${PROJECTS}/${name}`;
  const origin = `/tmp/origins/${name}.git`;
  mkdirSync(`${dir}/self/pin-drop/src`, { recursive: true });
  mkdirSync("/tmp/origins", { recursive: true });
  const git = (cwd: string, ...a: string[]) => execFileSync("git", a, { cwd, stdio: "pipe" }).toString();
  git("/tmp/origins", "init", "-q", "--bare", origin);
  git(dir, "init", "-q", "-b", "feat/pin-drop");
  git(dir, "config", "user.email", "e2e@example.com");
  git(dir, "config", "user.name", "e2e");
  writeFileSync(`${dir}/self/pin-drop/src/results.ts`, "export const label = (c: string) => c;\n");
  writeFileSync(`${dir}/README.md`, "# game jams\n");
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "init");
  git(dir, "remote", "add", "origin", origin);
  git(dir, "push", "-q", "-u", "origin", "feat/pin-drop");
  return dir;
}

test("skills: a skill card, the Skills view, and a draft PR card", async ({ page }) => {
  const mainId = await openMain(page);
  makeRepo("jams");
  const child = await mcp(mainId, "delegate", { project: "jams", brief: "fast echo show the country next to each capital", title: "Capital country label" });
  await expect(page.locator(`.report-card[data-child="${child.id}"]`)).toBeVisible({ timeout: 30_000 });

  // ---- a child saves a skill; Main gets a card; Main loads it ----
  await mcp(child.id, "save_skill", {
    name: "pin-drop-results-copy",
    title: "pin-drop results copy",
    description: "Change wording on pin-drop's results screen without breaking the snapshot tests.",
    when_to_use: "a brief asks to reword or relabel anything on the results screen",
    body: "## Steps\n\n1. Find the label in `self/pin-drop/src/results.ts`.\n2. Update `bun test` snapshots with `bun test -u` **only** for the strings you changed.\n3. Run `bun run check` in `self/pin-drop`.\n\n## Report\n\nOld and new wording, and the snapshot files touched.",
    why: "the results screen has snapshot tests that broke twice",
  });
  await mcp(mainId, "load_skill", { name: "pin-drop-results-copy" });
  const skillCard = page.locator('.skill-card[data-skill="pin-drop-results-copy"]');
  await expect(skillCard).toBeVisible();
  await expect(skillCard.locator(".label")).toHaveText("New skill");
  await expect(skillCard.locator(".facts")).toContainText("by Capital country label · new skill, 6 lines");
  await expect(skillCard.locator(".why")).toContainText("snapshot tests that broke twice");

  // ---- the child's work closed out as a draft PR ----
  writeFileSync(`${child.cwd}/self/pin-drop/src/results.ts`, "export const label = (c: string, country: string) => `${c}, ${country}`;\n");
  const pr = await mcp(child.id, "open_draft_pr", {
    title: "Show the country next to each capital on the results screen",
    summary: "Players could not tell which country a capital belonged to after a round. The results label now reads \"Capital, Country\".",
    changes: ["results.ts: label takes the country and shows it after the capital"],
    follow_ups: ["Check the label still fits on narrow phones"],
    dir: "self/pin-drop",
    checks: ["true"],
  });
  expect(pr.state).toBe("draft");
  const card = page.locator(`.pr-card[data-child="${child.id}"]`);
  await expect(card).toBeVisible();
  await expect(card.locator(".label")).toHaveText("Draft PR");
  await expect(card.locator(".pr-title")).toContainText("Show the country next to each capital on the results screen #14");
  await expect(card.locator(".pr-where")).toContainText("feat/pin-drop");
  await expect(card.locator(".pr-stats")).toContainText("1 file");
  await expect(card.locator(".pr-stats .checks")).toHaveText("check passed");
  await expect(card.getByRole("link", { name: /Open PR/ })).toHaveAttribute("href", "https://github.com/octocat/demo/pull/14");
  await expect(card.getByRole("button", { name: "Ask to revise" })).toBeVisible();
  await expect(card.getByRole("button", { name: "Close child" })).toBeVisible();
  // the task waits in review with the PR on it
  if (!(await page.locator("#tasks").isVisible())) await page.locator("#task-status").click();
  const task = page.locator(`#tasks .task[data-owner="${child.id}"]`);
  await expect(task.locator(".task-st")).toHaveText("in review");
  await expect(task.locator(".task-pr")).toContainText("PR #14");
  await card.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${SHOT}/37-pr-card.png`, animations: "disabled" });
  await skillCard.scrollIntoViewIfNeeded();
  await page.screenshot({ path: `${SHOT}/36-skill-card.png`, animations: "disabled" });

  // ---- the Skills view: search, read, used by, edit in place ----
  await skillCard.getByRole("button", { name: /Open/ }).click();
  await expect(page.locator("#rail")).toBeVisible();
  const view = page.locator("#skills-view");
  await expect(view.locator(".skill")).toHaveCount(4);
  await view.locator("#skill-search").fill("snapshot");
  await expect(view.locator(".skill")).toHaveCount(1);
  await view.locator("#skill-search").fill("");
  const item = view.locator('.skill[data-skill="pin-drop-results-copy"]');
  await expect(item).toHaveClass(/open/);
  await expect(item.locator(".sk-body")).toContainText("Find the label in");
  await expect(item.locator(".sk-used")).toContainText("Used by ");
  await page.screenshot({ path: `${SHOT}/38-skills-view.png`, animations: "disabled" });
  await item.getByRole("button", { name: "Edit" }).click();
  const ed = item.locator("#skill-editor");
  const text = await ed.locator("textarea").inputValue();
  await ed.locator("textarea").fill(text.replace("3. Run `bun run check`", "3. Check it on a 360px-wide screen.\n4. Run `bun run check`"));
  await ed.locator('[name="why"]').fill("narrow phones cut the label");
  await ed.getByRole("button", { name: "Save skill" }).click();
  await expect(page.locator(".skill-card").filter({ hasText: "narrow phones cut the label" })).toBeVisible();
  await expect(item.locator(".sk-body")).toContainText("360px-wide");

  // ---- ask the child to revise (a redirect) ----
  await page.locator("#btn-rail").click();
  await card.getByRole("button", { name: "Ask to revise" }).click();
  await card.locator(".pr-revise textarea").fill("Put the country in parentheses instead.");
  await card.getByRole("button", { name: "Send to child" }).click();
  await expect(card.locator(".pr-sent")).toBeVisible();

  // clean up: the skill goes
  await mcp(mainId, "delete_skill", { name: "pin-drop-results-copy", why: "e2e cleanup" });
  await expect(page.locator(".skill-card.deleted")).toBeVisible();
});

test("updates: Settings > Updates shows the build, the channel and the daily update", async ({ page }) => {
  await openMain(page);
  await page.locator("#btn-settings").click();
  await page.locator("#set-updates button").click();
  const up = page.locator("#updates");
  await expect(up).toBeVisible();
  await expect(up.locator("#up-current")).toContainText("Local build");
  await expect(up.locator("#up-channel-stable")).toHaveAttribute("aria-checked", "true");
  await expect(up.locator("#up-auto")).toBeChecked();
  await expect(up.locator("#up-time")).toHaveValue("04:00");
  await up.locator("#up-channel-nightly").click();
  await expect(up.locator("#up-channel-nightly")).toHaveAttribute("aria-checked", "true");
  await up.scrollIntoViewIfNeeded();
  await page.locator("#dlg-upgrade").screenshot({ path: `${SHOT}/39-settings-updates.png`, animations: "disabled" });
  await up.locator("#up-channel-stable").click();
  await expect(up.locator("#up-channel-stable")).toHaveAttribute("aria-checked", "true");
});
