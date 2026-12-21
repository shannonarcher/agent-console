import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";

// In the isolated e2e image use QUOTA_FIXTURE=1, ENGINES=mock,codex,
// CODEX_BIN=/app/e2e/fake-codex.sh and HEALTH_CHECK_MINUTES=0.
test.skip(!process.env.QUOTA_FIXTURE, "requires the read-only Codex fixture");

test.use({ hasTouch: true });

test("subscription usage follows the account across chats, themes and screen sizes", async ({ page, context }) => {
  const frames: string[] = [];
  page.on("websocket", (ws) => ws.on("framereceived", (f) => frames.push(String(f.payload))));
  await page.goto("/");
  const meter = page.getByRole("button", { name: /Codex account usage/ });
  await expect(meter).toHaveAccessibleName(/30% left, .*Weekly/, { timeout: 20000 });
  await expect(page.locator(".quota-button")).toHaveCount(1);
  for (const title of ["First chat", "Second chat"]) {
    await page.locator("#btn-new").click();
    await page.locator('#dlg-new [name="engine"]').selectOption("mock");
    await page.locator('#dlg-new [name="title"]').fill(title);
    await page.locator("#dlg-new").getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-title")).toHaveValue(title);
    await expect(meter).toHaveAccessibleName(/30% left, .*Weekly/);
  }
  await page.locator("#tree .node", { hasText: "First chat" }).click();
  await expect(page.locator("#head-title")).toHaveValue("First chat");
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-desktop.png" });
  await meter.focus();
  const details = page.getByRole("dialog", { name: "Codex account usage" });
  await expect(details).toContainText("58% left");
  await expect(details).toContainText("Weekly");
  await expect(details).toContainText("30% left");
  await expect(details).toContainText("Separate pool");
  await expect(details).toContainText("Reset time unavailable");
  await expect(details).toContainText(/Resets in .* at .*\d+:\d+/);
  await page.keyboard.press("Escape");
  await expect(details).toBeHidden();
  await expect(meter).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(details).toBeVisible();
  await page.keyboard.press("Escape");
  const other = await context.newPage();
  await other.goto("/");
  await expect(other.locator(".quota-button")).toHaveAccessibleName(/30% left, .*Weekly/);
  await other.close();
  let route!: { send: (m: string) => void };
  await page.routeWebSocket(/\/ws$/, (ws) => {
    const server = ws.connectToServer();
    server.onMessage((payload) => {
      const event = JSON.parse(payload.toString());
      if (event.type === "hello") {
        event.engines.push({ name: "antigravity", available: true, models: [] });
      }
      ws.send(JSON.stringify(event));
    });
    ws.onMessage((payload) => {
      if (JSON.parse(payload.toString()).op !== "antigravity_usage_watch") return server.send(payload);
      const quotaWindow = (used: number, minutes: number) => ({ used, minutes, reset: Date.now() + minutes * 50_000 });
      ws.send(JSON.stringify({ type: "antigravity_usage", usage: { checkedAt: Date.now(), pools: [
        { label: "Gemini Models", primary: quotaWindow(25, 300), secondary: quotaWindow(10, 10080) },
        { label: "Claude and GPT models", primary: quotaWindow(100, 300), secondary: quotaWindow(0, 10080) },
      ] } }));
    });
    route = ws;
  });
  await page.reload();
  await expect(meter).toHaveAccessibleName(/30% left, .*Weekly/);
  await page.locator("#tasks-collapse").click();
  await expect(meter).toBeInViewport({ ratio: 1 });
  const agy = page.getByRole("button", { name: /Google Antigravity account usage/ });
  await expect(agy).toHaveAccessibleName(/75% left, Gemini Models, 5-hour/);
  await agy.hover();
  const google = page.getByRole("dialog", { name: "Google Antigravity account usage" });
  await expect(google).toBeInViewport({ ratio: 1 });
  await expect(google.locator(".quota-window").filter({ hasText: "Ring" })).toHaveText(/5-hour.*75% left.*25% used/);
  await expect(google.locator(".quota-window").first().locator(".quota-track > span")).toHaveAttribute("style", /width: ?75%/);
  await expect(google).toContainText("Claude and GPT models");
  await expect(google).toContainText("Last checked");
  await google.hover();
  await page.screenshot({ path: "/tmp/results/quota-wide.png" });
  await page.mouse.move(50, 550);
  await expect(google).toBeHidden();
  await meter.hover();
  await expect(details).toBeVisible();
  const text = await details.innerText();
  await expect.poll(() => details.innerText()).not.toBe(text);
  await page.screenshot({ path: "/tmp/results/quota-codex.png" });
  await page.keyboard.press("Escape");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.locator("#btn-side-close").click();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-light"));
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-phone.png" });
  await agy.tap();
  await expect(google).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-narrow.png" });
  await page.touchscreen.tap(15, 600);
  await expect(google).toBeHidden();
  await meter.tap();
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

  await expect(meter).toHaveAccessibleName(/63% left, .*Weekly/);
  await expect(meter).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: "/tmp/results/quota-weekly.png" });
  await meter.click();
  await expect(details.locator(".quota-window")).toHaveCount(1);
  await expect(details).toContainText("Weekly");
  await expect(details).toContainText("63% left");
  await page.keyboard.press("Escape");
  await page.setViewportSize({ width: 320, height: 355 });
  await agy.tap();
  await expect(google).toBeInViewport({ ratio: 1 });
  expect(await google.evaluate((el) => el.scrollWidth <= el.clientWidth && el.scrollHeight > el.clientHeight)).toBe(true);
  await page.keyboard.press("Escape");
  // Sample the stroked arc clockwise from noon, including both warning boundaries.
  for (const [button, type] of [[meter, "codex_usage"], [agy, "antigravity_usage"]] as const) {
    const arc = button.locator(".quota-ring circle[pathLength]");
    const base = button.locator(".quota-base");
    for (const [used, left, level] of [[0, 100, null], [20, 80, null], [69, 31, null],
      [70, 30, "low"], [89, 11, "low"], [90, 10, "critical"], [100, 0, "critical"]] as const) {
      inject({ type, usage: { checkedAt: Date.now(), pools: [{ label: "Fixture", primary: { ...weekly, used } }] } });
      await expect(button).toHaveAccessibleName(new RegExp("account usage, " + left + "% left, Fixture, Weekly"));
      expect(await base.getAttribute("stroke-dasharray")).toBeNull();
      expect(await button.locator(".quota-ring").getAttribute("data-level")).toBe(level);
      const samples = await arc.evaluate((el: SVGCircleElement) => {
        const inverse = el.getCTM()!.inverse();
        const svg = el.ownerSVGElement!;
        const point = svg.createSVGPoint();
        return Array.from({ length: 100 }, (_, i) => {
          const a = (i + 0.5) * Math.PI / 50;
          point.x = 14 + 12 * Math.sin(a);
          point.y = 14 - 12 * Math.cos(a);
          return el.isPointInStroke(point.matrixTransform(svg.getCTM()!).matrixTransform(inverse));
        });
      });
      expect(samples).toEqual(Array.from({ length: 100 }, (_, i) => i < left));
    }
    inject({ type, usage: { checkedAt: Date.now(), pools: [] } });
    await expect(button).toHaveAccessibleName(/Unavailable/);
    await expect(base).toHaveAttribute("stroke-dasharray", "2 3");
    await expect(arc).toHaveCount(0);
  }
  const expired = { checkedAt: Date.now(), pools: [{ label: "Codex", primary: { used: 99, reset: Date.now() - 1000 } }] };
  inject({ type: "codex_usage", usage: expired });
  await expect(meter).toHaveAccessibleName(/Awaiting update/);
  await expect(meter.locator("circle[pathLength]")).toHaveCount(0);
  inject({ type: "codex_usage", usage: { ...expired, checkedAt: Date.now() - 500_000 } });
  await expect(meter).toHaveAccessibleName(/Stale/);
  await expect(meter.locator("circle[pathLength]")).toHaveCount(0);
  inject({ type: "host_down" });
  await expect(meter).toHaveAccessibleName(/Offline/);
  await expect(meter.locator("circle[pathLength]")).toHaveCount(0);
});
