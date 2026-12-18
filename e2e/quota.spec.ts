import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";

// In the isolated e2e image use QUOTA_FIXTURE=1, ENGINES=mock,codex,
// CODEX_BIN=/app/e2e/fake-codex.sh and HEALTH_CHECK_MINUTES=0.
test.skip(!process.env.QUOTA_FIXTURE, "requires the read-only Codex fixture");

test("subscription usage follows the account across chats, themes and screen sizes", async ({ page, context }) => {
  const frames: string[] = [];
  page.on("websocket", (ws) => ws.on("framereceived", (f) => frames.push(String(f.payload))));
  await page.goto("/");
  const meter = page.getByRole("button", { name: /Codex account usage/ });
  await expect(meter).toContainText("42% used", { timeout: 20000 });
  await expect(meter).toContainText("5-hour");
  const text = await meter.innerText();
  await expect.poll(() => meter.innerText()).not.toBe(text);
  for (const title of ["First chat", "Second chat"]) {
    await page.locator("#btn-new").click();
    await page.locator('#dlg-new [name="engine"]').selectOption("mock");
    await page.locator('#dlg-new [name="title"]').fill(title);
    await page.locator("#dlg-new").getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-title")).toHaveValue(title);
    await expect(meter).toContainText("42% used");
  }
  await page.locator("#tree .node", { hasText: "First chat" }).click();
  await expect(page.locator("#head-title")).toHaveValue("First chat");
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-desktop.png" });
  await meter.focus();
  await page.keyboard.press("Enter");
  const details = page.getByRole("dialog", { name: "Codex account usage" });
  await expect(details).toContainText("58% remaining");
  await expect(details).toContainText("Weekly");
  await expect(details).toContainText("30% remaining");
  await expect(details).toContainText("Separate pool");
  await expect(details).toContainText("Reset time unavailable");
  await expect(details).toContainText(/Resets in .* at .*\d+:\d+/);
  await page.keyboard.press("Escape");
  await expect(meter).toBeFocused();
  const other = await context.newPage();
  await other.goto("/");
  await expect(other.locator(".quota-button")).toContainText("42% used");
  await other.close();
  let route!: { send: (m: string) => void };
  await page.routeWebSocket(/\/ws$/, (ws) => {
    ws.connectToServer();
    route = ws;
  });
  await page.reload();
  await expect(meter).toContainText("42% used");
  await page.locator("#tasks-collapse").click();
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-wide.png" });
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.locator("#btn-side-close").click();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-light"));
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-phone.png" });
  await meter.click();
  await expect(details).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-details.png" });
  await details.getByRole("button", { name: "Close usage details" }).click();
  expect(frames.join("")).not.toContain("fixture-private");
  expect(readFileSync("/tmp/quota-reads", "utf8").trim()).toBe("read");
  const inject = (m: object) => route.send(JSON.stringify(m));
  // A weekly subscription can have just a primary window. The host folds
  // the identical legacy and keyed Codex views into this one pool.
  const weekly = { used: 37, minutes: 10080, reset: Date.now() + 172800000 };
  inject({ type: "codex_usage", usage: { checkedAt: Date.now(), pools: [{ label: "Codex", primary: weekly, secondary: null }] } });
  await expect(meter).toContainText("Weekly");
  await expect(meter).toHaveAccessibleName(/Weekly, 37% used/);
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-weekly.png" });
  await meter.click();
  await expect(details.locator(".quota-window")).toHaveCount(1);
  await expect(details).toContainText("Weekly");
  await expect(details).toContainText("63% remaining");
  await page.keyboard.press("Escape");
  const expired = { checkedAt: Date.now(), pools: [{ label: "Codex", primary: { used: 99, reset: Date.now() - 1000 } }] };
  inject({ type: "codex_usage", usage: expired });
  await expect(meter).toContainText("Awaiting update");
  inject({ type: "codex_usage", usage: { ...expired, checkedAt: Date.now() - 500_000 } });
  await expect(meter).toContainText("Stale");
  inject({ type: "codex_usage", usage: { checkedAt: Date.now(), pools: [] } });
  await expect(meter).toContainText("Unavailable");
  inject({ type: "host_down" });
  await expect(meter).toContainText("Offline");
});
