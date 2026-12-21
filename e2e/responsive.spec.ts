import { expect, test, type Locator } from "@playwright/test";

test.use({ hasTouch: true });

async function fitsWidth(region: Locator) {
  await expect(region).toBeVisible();
  expect(await region.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
}

test("settings fields, section links and Done fit phone and short windows", async ({ page }) => {
  await page.goto("/");
  await page.locator("#btn-settings").tap();
  const dialog = page.locator("#dlg-settings");
  const done = dialog.getByRole("button", { name: "Done", exact: true });
  for (const width of [768, 701, 700, 600, 390, 320]) {
    await page.setViewportSize({ width, height: width >= 700 ? 320 : 640 });
    await fitsWidth(dialog);
    await fitsWidth(dialog.locator(".set-body"));
    await expect(done).toBeInViewport({ ratio: 1 });
    const nameField = dialog.locator("#set-user-name");
    await nameField.scrollIntoViewIfNeeded();
    await expect(nameField).toBeInViewport({ ratio: 1 });
    expect(await dialog.locator(".swatch").evaluateAll(items => items.filter(el => el.scrollWidth > el.clientWidth + 1).length)).toBe(0);
  }
  await dialog.locator('[data-sec="set-notify"]').tap();
  await expect(dialog.locator("#notify-webhook")).toBeInViewport({ ratio: 1 });
  await done.press("Enter");
  await expect(dialog).toBeHidden();
});

test("phone chat keeps pinned action fields and active turn controls reachable", async ({ page }) => {
  // Include the two account buttons without querying either provider.
  await page.routeWebSocket(/\/ws$/, socket => {
    const server = socket.connectToServer();
    server.onMessage(payload => {
      const event = JSON.parse(payload.toString());
      if (event.type === "hello") {
        for (const name of ["codex", "antigravity"]) {
          if (!event.engines.some((e: { name: string }) => e.name === name)) event.engines.push({ name, available: true, models: [] });
        }
      }
      // Only change the presentation of the mock chat. Exercise the permissions
      // selector and a model name wider than the available status bar.
      for (const node of event.tree ?? [event.node]) {
        if (node?.engine !== "mock") continue;
        node.engine = "codex";
        node.model = "test-model-with-a-very-long-name-and-context-window";
      }
      socket.send(JSON.stringify(event));
    });
    socket.onMessage(payload => {
      if (!JSON.parse(payload.toString()).op?.endsWith("_usage_watch")) server.send(payload);
    });
  });
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dialog = page.locator("#dlg-new");
  await dialog.locator('[name="engine"]').selectOption("mock");
  await dialog.locator('[name="title"]').fill("Review the latest project changes and run the browser regression suite");
  await dialog.locator("#new-main").check();
  await dialog.getByRole("button", { name: "Start" }).click();
  await page.locator("#tasks-collapse").click();
  await page.locator("#btn-side-close").click();
  await page.setViewportSize({ width: 320, height: 640 });
  await page.locator("#btn-doc").tap();
  await page.locator("#pin-add-link").tap();
  await page.locator("#pin-add-action").tap();
  await fitsWidth(page.locator(".pin-drawer"));
  await page.getByLabel("Action folder").fill("/tmp/projects");
  await page.getByRole("button", { name: "Remove action" }).tap();
  await page.keyboard.press("Escape");
  await page.locator("#input").fill("slow long answer please");
  await page.locator("#input").press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();
  await expect(page.locator(".quota-button")).toHaveCount(2);
  await fitsWidth(page.locator(".head-row"));
  await expect(page.locator("#btn-rail")).toBeInViewport({ ratio: 1 });
  await expect(page.locator("#head-status")).toBeInViewport({ ratio: 1 });
  const permissions = page.locator("#head-codex-perms");
  await expect(permissions).toBeInViewport({ ratio: 1 });
  const box = (await permissions.boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual((await page.locator("#head-status").boundingBox())!.x);
  await fitsWidth(page.locator("#statusbar"));
  await fitsWidth(page.locator("#sb-model"));
  await page.locator("#btn-interrupt").tap();
  await page.setViewportSize({ width: 320, height: 320 });
  await page.locator("#btn-agent-menu").tap();
  await expect(page.locator("#agent-pop")).toBeInViewport({ ratio: 1 });
  await page.locator("#btn-delete").focus();
  await expect(page.locator("#btn-delete")).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Escape");
  await expect(page.locator("#btn-agent-menu")).toBeFocused();
  for (const width of [390, 440, 441, 540, 600, 601, 768, 1024, 1280, 1600]) {
    await page.setViewportSize({ width, height: 700 });
    await fitsWidth(page.locator(".head-row"));
    await fitsWidth(page.locator("#statusbar"));
    await expect(page.locator("#btn-rail")).toBeInViewport({ ratio: 1 });
  }
});
