import { expect, test } from "@playwright/test";

test("large project lists keep collapsed rows out of the DOM and preserve focus on status changes", async ({ page }) => {
  let route: { send: (message: string) => void } | undefined;
  await page.routeWebSocket(/\/ws$/, ws => {
    ws.connectToServer();
    route = ws;
  });
  await page.goto("/");
  await expect.poll(() => !!route).toBe(true);
  await expect(page.locator("#btn-new")).toBeEnabled();
  const tree = Array.from({ length: 10000 }, (_, i) => ({
    id: "sample" + i, title: "Session " + i, engine: "mock", status: "idle",
    archived: false, parent: null, cwd: "/tmp", readonly: false,
  }));
  const sections = Array.from({ length: 100 }, (_, i) => ({
    id: "proj" + i, name: "Project " + i, collapsed: i !== 0,
    agents: tree.slice(i * 100, (i + 1) * 100).map(n => n.id),
  }));
  // Simulate a large imported tree in this browser only.
  route!.send(JSON.stringify({ type: "layout", layout: { sections, order: [] } }));
  route!.send(JSON.stringify({ type: "tree", tree }));
  await expect(page.locator("#tree .sec-head")).toHaveCount(100);
  const rows = page.locator("#tree .node");
  await expect(rows).toHaveCount(100);
  await rows.first().focus();
  for (let i = 1; i < 100; i++) {
    route!.send(JSON.stringify({ type: "node", node: { ...tree[i], status: "working" } }));
  }
  await expect(page.locator("#tree .node.working")).toHaveCount(99);
  await expect(rows.first()).toBeFocused();
  await expect(rows).toHaveCount(100);
});
