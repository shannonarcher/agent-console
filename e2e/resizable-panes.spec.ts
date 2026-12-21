import { test, expect, type Page, type Locator } from "@playwright/test";

async function drag(page: Page, handle: Locator, delta: number, cancel = false) {
  const bounds = (await handle.boundingBox())!;
  const x = bounds.x + bounds.width / 2;
  await page.mouse.move(x, 200);
  await page.mouse.down();
  await page.mouse.move(x + delta, 200, { steps: 5 });
  if (cancel) await page.keyboard.press("Escape");
  await page.mouse.up();
}

test("resize the agent list, tasks and details independently", async ({ page }) => {
  await page.setViewportSize({ width: 1500, height: 850 });
  await page.goto("/");
  if (!(await page.locator(".main-chip").isVisible())) {
    await page.locator("#btn-new").click();
    const dlg = page.locator("#dlg-new");
    await dlg.locator('[name="title"]').fill("Pane test");
    await dlg.locator('[name="engine"]').selectOption("mock");
    await dlg.locator("#new-main").check();
    await dlg.getByRole("button", { name: "Start" }).click();
  }
  const left = page.getByRole("separator", { name: "Resize Agent list" });
  const tasks = page.getByRole("separator", { name: "Resize Tasks" });
  const rail = page.getByRole("separator", { name: "Resize Agent details" });
  const width = (id: string, pixels: number) => expect(page.locator("#" + id)).toHaveCSS("width", pixels + "px");
  await expect(tasks).toBeVisible();
  await drag(page, left, 90);
  await width("sidebar", 390);
  await drag(page, tasks, -80);
  await width("tasks", 440);
  await page.locator("#btn-rail").click();
  await width("rail", 360);
  await rail.press("Home");
  await width("rail", 300);
  await expect(page.locator("#rail-tab-skills")).toBeInViewport({ ratio: 1 });
  await expect(page.locator("#rail-close")).toBeInViewport({ ratio: 1 });
  await rail.press("Enter");
  await drag(page, rail, -50);
  await width("rail", 410);
  await rail.press("ArrowRight");
  await width("rail", 400);
  await drag(page, rail, 70, true);
  await width("rail", 400);
  await page.reload();
  await expect(rail).toBeVisible();
  await width("rail", 400);
  await width("sidebar", 390);
  await page.locator("#rail-close").click();
  await width("tasks", 440);
  await page.setViewportSize({ width: 1150, height: 850 });
  await width("main", 440);
  await page.setViewportSize({ width: 1500, height: 850 });
  await width("tasks", 440);
  await left.press("End");
  await width("main", 460);
  await tasks.press("End");
  await width("main", 440);
  const mainRight = await page.locator("#main").evaluate(el => el.getBoundingClientRect().right);
  for (const id of ["btn-rail", "btn-send"]) {
    expect(await page.locator("#" + id).evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(mainRight);
  }
  await left.press("Home");
  await width("sidebar", 220);
  await left.dblclick();
  await width("sidebar", 300);
  await tasks.press("Enter");
  await width("tasks", 360);
  await page.setViewportSize({ width: 950, height: 800 });
  await drag(page, tasks, -80);
  await width("tasks", 440);
  await width("main", 650);
  await page.setViewportSize({ width: 390, height: 800 });
  await expect(tasks).toBeHidden();
  await expect(left).toBeHidden();
  await width("sidebar", 220);
  await width("tasks", 360);
  await page.setViewportSize({ width: 1500, height: 850 });
  await width("tasks", 440);
});
