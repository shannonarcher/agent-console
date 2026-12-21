import { test, expect, type Page } from "@playwright/test";

const SHOT = "/tmp/results";

/** The agent menu in the chat head (model, effort, approvals, End/Child/Archive/Delete). */
async function agentMenu(page: Page) {
  if (!(await page.locator("#agent-pop").isVisible())) await page.locator("#btn-agent-menu").click();
  await expect(page.locator("#agent-pop")).toBeVisible();
}

async function newAgent(page: Page, o: { title: string; prompt?: string; mode?: "auto" | "ask" }) {
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await expect(dlg).toBeVisible();
  await dlg.locator('[name="title"]').fill(o.title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  if (o.mode) await dlg.locator('[name="mode"]').selectOption(o.mode);
  if (o.prompt) await dlg.locator('[name="prompt"]').fill(o.prompt);
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(dlg).toBeHidden();
  await expect(page.locator("#head-title")).toHaveValue(o.title);
}

test("main flow: new agent, streaming, approval card, subagent, final answer", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByText("No agent open")).toBeVisible();
  await page.screenshot({ path: `${SHOT}/01-empty.png`, animations: "disabled" });

  await newAgent(page, { title: "Demo agent", mode: "ask", prompt: "run tools then approve and spawn a child" });
  await expect(page).toHaveURL(/chat=a1/);
  await expect(page.locator("#tree .node", { hasText: "Demo agent" })).toBeVisible();

  // streaming: a live block with a cursor appears while the mock talks
  await expect(page.locator("#live .row.live")).toBeVisible();
  await page.screenshot({ path: `${SHOT}/02-streaming.png`, animations: "disabled" });

  // a run of >= 3 tool calls collapses into one summary line, in Delta's words
  const group = page.locator(".row.toolgroup");
  await expect(group).toBeVisible();
  await expect(group.locator(".sum")).toContainText("Read 2 files, ran 2 searches");
  await group.locator(".sum").click();
  await expect(group).toHaveClass(/open/);
  await expect(group.locator(".row.tool")).toHaveCount(4);

  // approval card in ask mode
  const card = page.locator(".card:not(.decided)");
  await expect(card).toBeVisible();
  await expect(card).toContainText("bun test");
  await expect(page.locator("#head-status")).toHaveText("waiting for approval");
  await page.screenshot({ path: `${SHOT}/03-approval-card.png`, animations: "disabled" });
  await card.getByRole("button", { name: "Allow", exact: true }).click();
  await expect(page.locator(".card.decided")).toContainText("Allowed by you");

  // subagent shows as a read-only child in the tree
  const sub = page.locator("#tree .children .node", { hasText: "Explore the repo" });
  await expect(sub).toBeVisible();

  // final answer streams in, then the stop line
  await expect(page.locator(".row.text", { hasText: "Here is what I found" })).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(".row.stop").last()).toContainText("turn ended");
  await expect(page.locator("#head-status")).toHaveText("idle");
  await expect(page.locator("#ctx-meter .ctx-label")).not.toHaveText(/^0 \//);
  await page.screenshot({ path: `${SHOT}/04-finished.png`, animations: "disabled" });

  // the subagent node is read-only
  await sub.click();
  await expect(page.locator("#readonly-note")).toBeVisible();
  await expect(page.locator("#input")).toBeDisabled();
  await expect(page.locator(".row.text", { hasText: "four modules" })).toBeVisible();
  await page.screenshot({ path: `${SHOT}/05-subagent.png`, animations: "disabled" });
});

test("hard-deny command shows a card with the reason even in auto mode", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Danger", mode: "auto", prompt: "danger" });
  const card = page.locator(".card:not(.decided)");
  await expect(card).toBeVisible();
  await expect(card.locator(".hard-why")).toContainText("recursive delete");
  await expect(card).toContainText("rm -rf node_modules");
  // only Allow once / Deny: "don't ask again" would allow every execute tool
  await expect(card.getByRole("button", { name: "Allow once" })).toBeVisible();
  await expect(card.getByRole("button", { name: /don't ask again/ })).toHaveCount(0);
  await page.screenshot({ path: `${SHOT}/06-hard-deny.png`, animations: "disabled" });
  await card.getByRole("button", { name: "Deny" }).click();
  await expect(page.locator(".card.decided")).toContainText("Denied by you");
  await expect(page.locator(".row.text", { hasText: "will not run" })).toBeVisible();
});

test("a long command waits in its card only, and its row stays inside the thread column", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Wide", mode: "ask", prompt: "approve wide" });
  const card = page.locator(".card.approval:not(.decided)");
  await expect(card).toBeVisible();
  // the command waiting on the card shows once, in the card
  await expect(page.locator(".row.tool.term")).toHaveCount(0);
  await card.getByRole("button", { name: "Allow", exact: true }).click();
  const term = page.locator(".row.tool.term").last();
  await expect(term).toBeVisible();
  const measure = await page.evaluate(() => parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--measure")));
  for (const el of [term, page.locator(".row.text").last()]) {
    const box = (await el.boundingBox())!;
    expect(box.width).toBeLessThanOrEqual(measure + 1);
  }
  const cmd = term.locator(".cmd");
  expect(await cmd.evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true); // cut with an ellipsis
});

test("composer: slash menu, queue chips, interrupt", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Queue test" });
  const input = page.locator("#input");
  await input.fill("/");
  await expect(page.locator("#slash-menu")).toBeVisible();
  await expect(page.locator("#slash-menu")).toContainText("/model");
  await input.fill("slow long answer please");
  await input.press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();
  await input.fill("second message");
  await input.press("Enter");
  await expect(page.locator("#queue .chip")).toHaveCount(1);
  await page.screenshot({ path: `${SHOT}/07-queue.png`, animations: "disabled" });
  await page.locator("#btn-interrupt").click();
  await expect(page.locator(".row.stop", { hasText: "stopped" })).toBeVisible();
  await expect(page.locator("#btn-interrupt")).toBeHidden();
  await expect(page.locator("#queue .queue-edit")).toHaveText(["second message"]);
  const users = page.locator(".row.user");
  await expect(users).toHaveText(["slow long answer please"]);

  // Fresh instructions release the held message. Only an active turn offers Start queue.
  await input.fill("slow long continuation");
  await input.press("Enter");
  await expect(users).toHaveText(["slow long answer please", "second message\n\nslow long continuation"]);
  for (const text of ["fast fourth", "fifth"]) {
    await input.fill(text);
    await input.press("Enter");
  }
  await expect(page.locator("#queue .queue-edit")).toHaveText(["fast fourth", "fifth"]);
  await page.getByRole("button", { name: "Interrupt & start queue" }).click();
  await expect(page.locator(".row.stop", { hasText: "stopped" })).toHaveCount(2);
  await expect(page.locator(".row.stop").last()).toContainText("turn ended");
  await expect(page.locator("#queue")).toBeHidden();
  await expect(users).toHaveText(["slow long answer please", "second message\n\nslow long continuation", "fast fourth\n\nfifth"]);
});

test("settings: theme switch persists across reload", async ({ page }) => {
  await page.goto("/");
  await page.locator("#btn-settings").click();
  await expect(page.locator("#dlg-settings")).toBeVisible();
  await page.locator('.swatch[data-theme-id="tokyo-night"]').click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "tokyo-night");
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await page.screenshot({ path: `${SHOT}/08-tokyo-night.png`, animations: "disabled" });
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "tokyo-night");
  await page.locator("#btn-settings").click();
  await page.locator('.swatch[data-theme-id="github-light"]').click();
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await page.screenshot({ path: `${SHOT}/09-github-light.png`, animations: "disabled" });
});

test("tree actions: mode toggle, end and resume, archive", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Lifecycle" });
  await agentMenu(page);
  await page.locator("#btn-mode").click();
  await expect(page.locator("#btn-mode")).toContainText("ask");
  await page.locator("#btn-end").click();
  await expect(page.locator("#head-status")).toHaveText("ended");
  await expect(page.locator("#btn-resume")).toBeVisible();
  await page.locator("#btn-resume").click();
  await expect(page.locator("#head-status")).toHaveText("idle");
  await page.screenshot({ path: `${SHOT}/26-agent-menu.png`, animations: "disabled" });
  await page.locator("#btn-archive").click();
  await expect(page.locator("#tree")).toContainText("Archived (1)");
});
