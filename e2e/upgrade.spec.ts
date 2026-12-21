import { expect, type Page, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, readlinkSync, statSync, writeFileSync } from "node:fs";

function publishFixture(version: string, commit: string, date: number) {
  const dir = "/tmp/releases/nightly/";
  const name = "fixture.tar.gz";
  execFileSync("tar", ["-czf", dir + name, "-C", "/tmp/installed", "."]);
  const sha256 = createHash("sha256").update(readFileSync(dir + name)).digest("hex");
  writeFileSync(dir + "manifest.json", JSON.stringify({
    version, commit, channel: "nightly", date,
    assets: { "linux-x86_64": { name, sha256 } }, changes: ["Improve chat recovery"],
  }));
}

// Inspect the two real processes in this disposable Linux fixture only.
function services() {
  const web = readdirSync("/proc").filter(pid => {
    try { return readlinkSync(`/proc/${pid}/exe`) === "/tmp/installed/agent-console"; }
    catch { return false; }
  });
  expect(web).toHaveLength(1);
  const host = readFileSync("/tmp/state/host.addr", "utf8").split("\n")[1];
  expect(readlinkSync(`/proc/${host}/exe`)).toBe("/tmp/installed/agent-console-host");
  return { web: web[0], host };
}

function installation() {
  return ["installed/agent-console", "installed/agent-console-host", "installed/version.json",
    "state/updates/backup/agent-console", "state/updates/backup/version.json", "state/updates/state-backup/tree.json"]
    .map(file => {
      const { ino, mtimeNs } = statSync("/tmp/" + file, { bigint: true });
      return { ino, mtimeNs };
    });
}

for (const action of ["upgrade", "restart"]) {
  test(`${action} both services during a turn and reconnect to the same chat`, async ({ page }) => {
    await restartDuringTurn(page, action);
  });
}

async function restartDuringTurn(page: Page, action: string) {
  test.skip(process.env.UPGRADE_FIXTURE !== "1" || process.env.STATE_DIR !== "/tmp/state", "Run via upgrade-inside.sh");
  const restart = action === "restart";
  const files = restart ? installation() : null;
  publishFixture("0.1.21", "aba0123", 1797638400);
  const before = services();
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  const title = restart ? "Editorial review" : "Release notes";
  await dlg.locator('[name="title"]').fill(title);
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue(title);
  const url = page.url();
  const input = page.locator("#input");
  if (restart) {
    await expect(page.locator("#btn-upgrade")).toHaveText("Restart");
    await page.screenshot({ path: "/tmp/results/restart-sidebar.png", animations: "disabled" });
  }
  // A question must not be bypassed by an immediate restart.
  await input.fill("fast ask me something");
  await input.press("Enter");
  const question = page.locator(".card.question:not(.decided)");
  await expect(question).toBeVisible();
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-install")).toBeDisabled();
  await expect(page.locator("#dlg-upgrade")).toContainText("Pending decisions (1)");
  await page.getByRole("button", { name: "Close restart" }).click();
  await question.getByLabel("Blue").check();
  await question.getByRole("button", { name: "Submit" }).click();
  await expect(page.locator(".row.stop")).toHaveCount(1);
  await input.fill("slow long review the release notes");
  await input.press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();
  for (const text of ["fast check spelling", "fast summarize edits"]) {
    await input.fill(text);
    await input.press("Enter");
  }
  await expect(page.locator("#queue .chip")).toHaveCount(2);
  await input.fill("draft for later");
  await page.locator("#btn-upgrade").click();
  if (restart) await expect(page.locator("#up-status")).toContainText("up to date");
  else await expect(page.locator("#up-available")).toContainText("0.1.21");
  await expect(page.locator("#up-current")).toContainText(restart ? "0.1.21" : "0.1.20");
  await expect(page.locator("#up-install")).toHaveText(restart ? "Restart now" : "Update and restart");
  await expect(page.locator("#dlg-upgrade")).toContainText("1 agent is working");
  await page.mouse.move(2, 2);
  await page.screenshot({ path: `/tmp/results/${action}.png`, animations: "disabled" });
  await page.setViewportSize({width:390,height:844});
  await expect(page.locator("#up-install")).toBeInViewport({ratio:1});
  await page.screenshot({ path: `/tmp/results/${action}-phone.png`, animations: "disabled" });
  await page.locator("#up-wait").click();
  await expect(page.locator("#up-cancel")).toBeVisible();
  await page.locator("#up-install").click();
  await expect(page.locator("#dlg-upgrade")).toBeHidden({timeout:30000});
  await expect(page.locator("#head-title")).toHaveValue(title);
  await expect(page).toHaveURL(url);
  await expect(input).toHaveValue("draft for later");
  await expect(page.locator(".row.user", {hasText:"review the release notes"})).toHaveCount(1);
  await expect(page.locator(".row.user", {hasText:"fast check spelling"})).toHaveCount(1, {timeout:15000});
  await expect(page.locator(".row.user", {hasText:"fast summarize edits"})).toHaveCount(1);
  await expect(page.locator("#queue .chip")).toHaveCount(0);
  await expect(page.locator(".row.stop")).toHaveCount(3);
  await expect(page.locator(".card.question.decided")).toContainText("Blue");
  const after = services();
  expect(after.web).not.toEqual(before.web);
  expect(after.host).not.toEqual(before.host);
  expect(await page.evaluate(() => performance.getEntriesByType("navigation")[0]?.toJSON().type)).toBe("reload");
  if (restart) expect(installation()).toEqual(files);
  const snapshot = restart ? "restart-state-backup" : "state-backup";
  const saved = JSON.parse(readFileSync(`/tmp/state/updates/${snapshot}/tree.json`, "utf8"));
  const active = Object.keys(saved.upgrade.active);
  expect(active).toHaveLength(1);
  const transcript = readFileSync(`/tmp/state/${active[0]}.jsonl`, "utf8");
  expect(transcript.split("Resumed after console " + action)).toHaveLength(2);
  writeFileSync(`/tmp/results/${action}-processes.json`, JSON.stringify({before, after, url, active}));
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-current")).toContainText("0.1.21");
}

test("waiting preserves a pending decision and upgrades only after the answer", async ({ page }) => {
  test.skip(process.env.UPGRADE_FIXTURE !== "1" || process.env.STATE_DIR !== "/tmp/state", "Run via upgrade-inside.sh");
  publishFixture("0.1.22", "cab0124", 1797724800);
  const before = services();
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="title"]').fill("Review");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Review");
  const input = page.locator("#input");
  await input.fill("fast ask me something");
  await input.press("Enter");
  const question = page.locator(".card.question:not(.decided)");
  await expect(question).toBeVisible();
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-available")).toContainText("0.1.22");
  await page.locator("#up-wait").click();
  await expect(page.locator("#up-status")).toContainText("Waiting for decisions");
  await page.getByRole("button", { name: "Close restart" }).click();
  expect(services()).toEqual(before);
  await question.getByLabel("Blue").check();
  await question.getByRole("button", { name: "Submit" }).click();
  await expect(page.locator(".row.stop")).toHaveCount(1);
  await expect.poll(() => {
    try { return services().host !== before.host; } catch { return false; }
  }, {timeout: 30000}).toBe(true);
  await expect.poll(() => page.evaluate(() => performance.getEntriesByType("navigation")[0]?.toJSON().type).catch(() => ""), {timeout: 15000}).toBe("reload");
  await expect(page.locator("#head-title")).toHaveValue("Review");
  await expect(page.locator("#btn-upgrade")).toBeEnabled();
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-current")).toContainText("0.1.22", {timeout: 15000});
  expect(JSON.parse(readFileSync("/tmp/state/updates/state-backup/tree.json","utf8")).upgrade.active).toEqual({});
  await expect(page.locator(".row.user")).toHaveCount(1);
  await expect(page.locator(".row.stop")).toHaveCount(1);
});

test("restart holds an approval, can be cancelled, then waits for a decision", async ({page}) => {
  test.skip(process.env.UPGRADE_FIXTURE !== "1" || process.env.STATE_DIR !== "/tmp/state", "Run via upgrade-inside.sh");
  const before = services();
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="mode"]').selectOption("ask");
  await dlg.locator('[name="title"]').fill("Test permissions");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Test permissions");
  await page.locator("#input").fill("fast approve");
  await page.locator("#input").press("Enter");
  const approval = page.locator(".card.approval:not(.decided)");
  await expect(approval).toBeVisible();
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-install")).toHaveText("Restart now");
  await expect(page.locator("#up-install")).toBeDisabled();
  await page.locator("#up-wait").click();
  await expect(page.locator("#up-status")).toContainText("Waiting for decisions");
  await page.locator("#up-cancel").click();
  await expect(page.locator("#up-status")).toContainText("Restart cancelled");
  await page.locator("#up-check").click();
  await page.locator("#up-wait").click();
  await expect(page.locator("#up-status")).toContainText("Waiting for decisions");
  await page.getByRole("button", { name: "Close restart" }).click();
  expect(services()).toEqual(before);
  await approval.getByRole("button", { name: "Deny" }).click();
  await expect.poll(() => page.evaluate(() => performance.getEntriesByType("navigation")[0]?.toJSON().type).catch(() => ""), { timeout: 30000 }).toBe("reload");
  await expect(page.locator(".card.approval.decided")).toContainText("Denied by you");
  await expect(page.locator(".row.stop")).toHaveCount(1);
  expect(services().host).not.toBe(before.host);
  expect(services().web).not.toBe(before.web);
});

test("fresh check clears stale update and identifies unverified installed version", async ({page}) => {
  test.skip(process.env.UPGRADE_FIXTURE !== "1" || process.env.STATE_DIR !== "/tmp/state", "Run via upgrade-inside.sh");
  const before = services();
  publishFixture("0.1.23", "dad0125", 1797811200);
  await page.goto("/");
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-available")).toContainText("0.1.23");
  await page.getByRole("button", { name: "Close restart" }).click();
  writeFileSync("/tmp/releases/nightly/manifest.json", "{}");
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-status")).toContainText("check failed");
  await expect(page.locator("#up-available")).toHaveCount(0);
  await expect(page.locator("#dlg-upgrade")).toContainText("latest version is unverified");
  await expect(page.locator("#up-install")).toHaveText("Restart now");
  expect(services()).toEqual(before);
});

test("older host offers manual instructions instead of an unsupported restart", async ({page}) => {
  test.skip(process.env.UPGRADE_FIXTURE !== "1" || process.env.STATE_DIR !== "/tmp/state", "Run via upgrade-inside.sh");
  publishFixture("0.1.22", "cab0124", 1797724800);
  await page.routeWebSocket("**/ws", ws => {
    const server = ws.connectToServer();
    server.onMessage(msg => ws.send(String(msg).replaceAll('"supports_restart":true', '"supports_restart":null')));
  });
  await page.goto("/");
  await page.locator("#btn-upgrade").click();
  await expect(page.locator("#up-status")).toContainText("up to date");
  await expect(page.locator("#dlg-upgrade")).toContainText("stop both services");
  await expect(page.locator("#up-install")).toHaveCount(0);
});
