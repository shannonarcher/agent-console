import { test, expect, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";

// Regression: a parent's chat that holds a child's report card (like "Friday burn root")
// opened a blank browser tab, because ReportCard built its class with a bare open(),
// which is window.open(). It only happened when a report card was actually mounted, i.e.
// near the scroll position of a virtualized log, hence "occasionally".

function gitProject(dir: string) {
  if (existsSync(dir + "/.git")) return;
  for (const args of [["init", "-q", "-b", "main"], ["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]]) execFileSync("git", args, { cwd: dir });
}
const STATE = process.env.STATE_DIR ?? "/tmp/state";
const PROJECTS = process.env.PROJECTS_DIR ?? "/tmp/projects";

async function mcp(caller: string, tool: string, args: Record<string, unknown>) {
  const token = readFileSync(STATE + "/mcp-token", "utf8").trim();
  const r = await fetch("http://127.0.0.1:" + (process.env.PORT ?? 4810) + "/mcp", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Bearer " + token, "x-console-node": caller },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = j.result.content[0].text;
  if (j.result.isError) throw new Error(text);
  return JSON.parse(text);
}

function watchPopups(page: Page) {
  const popups: string[] = [];
  page.on("popup", (p) => popups.push(p.url()));
  return popups;
}

test("opening a parent chat with a child report card opens no blank tab", async ({ page, context }) => {
  test.setTimeout(120_000);
  mkdirSync(PROJECTS + "/demo", { recursive: true });
  writeFileSync(PROJECTS + "/demo/README.md", "# demo\n");
  gitProject(PROJECTS + "/demo");

  const popups = watchPopups(page);
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("Report root");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator("#new-main").check();
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Report root");
  const rootId = new URL(page.url()).searchParams.get("chat")!;

  await mcp(rootId, "delegate", { project: "demo", brief: "fast work on the demo README", title: "Report child" });
  await expect(page.locator(".report-card", { hasText: "Report child" }).last()).toBeVisible({ timeout: 60_000 });

  // a fresh load straight onto the parent
  await page.goto("/?chat=" + rootId);
  await expect(page.locator("#head-title")).toHaveValue("Report root");
  await expect(page.locator(".report-card", { hasText: "Report child" }).last()).toBeVisible();

  // clicking through the list: away to the child and back to the parent, several times
  for (let i = 0; i < 3; i++) {
    const child = page.locator('.report-card [data-child], .report-card a[href^="?chat="]').first();
    const href = await child.getAttribute("href");
    const childId = href?.split("chat=")[1];
    if (childId) await page.locator('[data-id="' + childId + '"]').first().click();
    await expect(page.locator("#head-title")).toHaveValue("Report child");
    await page.locator('[data-id="' + rootId + '"]').first().click();
    await expect(page.locator("#head-title")).toHaveValue("Report root");
    await expect(page.locator(".report-card", { hasText: "Report child" }).last()).toBeVisible();
  }
  await page.waitForTimeout(500);
  expect(popups).toEqual([]);
  expect(context.pages().length).toBe(1);
});

test("a child can attach local PNGs in Markdown and via MCP", async ({ page }) => {
  test.skip(process.env.SERVER === "bun", "Rust host attachments");
  const folder = PROJECTS + "/shot-demo";
  mkdirSync(folder, { recursive: true });
  writeFileSync(folder + "/example.png", Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64"));
  gitProject(folder);
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("Screenshots");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Screenshots");
  const parent = new URL(page.url()).searchParams.get("chat")!;
  const child = await mcp(parent, "delegate", { engine: "mock", project: "shot-demo", brief: "fast echo ![after](example.png) [Report](file:///tmp/document%20examples/ADDENDUM.md)", title: "QA" });
  const report = page.locator(".report-card chat-preview img[alt=after]").last();
  await expect(report).toBeAttached({ timeout: 30000 });
  await mcp(child.id, "show_image", { path: child.cwd + "/example.png", alt: "Detail" });
  unlinkSync(child.cwd + "/example.png");
  await page.reload();
  await expect(report).toBeAttached();
  const card = page.locator(".report-card").filter({ has: page.locator("chat-document") }).last();
  const expand = card.getByText("Show all", { exact: true });
  if (await expand.isVisible()) await expand.click();
  await card.locator("chat-document").scrollIntoViewIfNeeded();
  await expect(card.locator("chat-document h2")).toHaveText("Verification complete");
  await page.screenshot({ path: "/tmp/results/documents-report.png" });
  await page.goto("/?chat=" + child.id);
  const detail = page.getByRole("button", { name: "Expand Detail" });
  await expect(detail).toBeVisible();
  await detail.click();
  await expect(page.locator("dialog.preview-detail img")).toBeVisible();
});
