import { expect, test, type WebSocketRoute } from "@playwright/test";

const updates = [
  ["Console layout fixes", "Reproduced the clipping in Settings and the pinned action editor at phone widths. The drawer now keeps the remove button and folder field in view."],
  ["Console message queue and keyboard shortcuts", "Typecheck and three queue tests passed. Added coverage for stale tabs, failed uploads and reconnecting with unsent messages. Browser checks are next."],
  ["Parallel threads", "Finished the thread switcher and saved the active selection. Checking keyboard focus, long titles and narrow windows with both side panels open."],
];

test("child progress stacks under each title and leaves the composer reachable", async ({ page }) => {
  let route!: WebSocketRoute;
  await page.routeWebSocket(/\/ws$/, ws => {
    ws.connectToServer();
    route = ws;
  });
  await page.goto("/");
  const create = async (title: string) => {
    await page.locator("#btn-new").click();
    const dialog = page.locator("#dlg-new");
    await dialog.locator('[name="engine"]').selectOption("mock");
    await dialog.locator('[name="title"]').fill(title);
    await dialog.getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-title")).toHaveValue(title);
    return new URL(page.url()).searchParams.get("chat")!;
  };
  const children: string[] = [];
  for (const [title] of updates) children.push(await create(title));
  const node = await create("Project coordinator");
  if (await page.locator("#tasks-collapse").isVisible()) await page.locator("#tasks-collapse").click();
  await page.locator("#btn-side-close").click();
  await expect(page.locator(".toast")).toHaveCount(0);

  // Inject consecutive updates without relying on the timing of three parallel turns.
  const send = (state: string, i: number, text: string) => route.send(JSON.stringify({
    type: "event", node, event: {
      seq: 900000 + i, kind: "progress", state, text, task: "progress-" + i,
      title: updates[i % updates.length][0], child: children[i % children.length],
    },
  }));
  updates.forEach(([, text], i) => send("update", i, text));
  const rows = page.locator(".row.progress.update");
  await expect(rows).toHaveCount(3);
  await page.locator("#input").fill("Please run the remaining checks.");
  for (const width of [996, 1600, 390, 320]) {
    await page.setViewportSize({ width, height: width <= 390 ? 844 : 560 });
    await expect(page.locator("#input")).toBeInViewport({ ratio: 1 });
    await page.screenshot({ path: `/tmp/results/progress-${width}.png`, animations: "disabled" });
    const bounds = await rows.evaluateAll(items => items.map(row => {
      const title = row.querySelector("a")!.getBoundingClientRect();
      const detail = row.querySelector(".what")!.getBoundingClientRect();
      const icon = row.querySelector("svg")!.getBoundingClientRect();
      return { title, detail, icon, overflow: row.scrollWidth - row.clientWidth };
    }));
    for (const { title, detail, icon, overflow } of bounds) {
      expect.soft(detail.left).toBe(bounds[0].title.left);
      expect.soft(detail.top).toBeGreaterThanOrEqual(title.bottom);
      expect.soft(Math.abs(icon.top + icon.height / 2 - title.top - 10)).toBeLessThan(3);
      expect(overflow).toBeLessThanOrEqual(1);
    }
  }
  await expect(rows.locator(".verb")).toHaveCount(0);
  await expect(rows.first().getByRole("img", { name: "Progress update" })).toBeVisible();
  send("needs_you", 3, "Please review the release notes.");
  await expect(page.locator(".progress.needs_you .verb")).toHaveText("needs you");
  await rows.last().getByRole("link", { name: updates[2][0] }).press("Enter");
  await expect(page.locator("#head-title")).toHaveValue(updates[2][0]);
});
