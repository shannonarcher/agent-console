import { expect, test } from "@playwright/test";

const weapons = `| Weapon | Intended behavior |
|---|---|
| Pistol | Accurate nearby, noticeably more variance at distance |
| Rifle | Tight grouping and flatter trajectory |
| Automatic | Moderate spread with less precise sustained fire |
| Shotgun | Expanding pellet pattern with individual trajectories |`;

test("pasted, streamed and reloaded tables fit the chat", async ({ page }) => {
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dialog = page.locator("#dlg-new");
  await dialog.locator('[name="title"]').fill("Weapon behavior");
  await dialog.locator('[name="engine"]').selectOption("mock");
  await dialog.getByRole("button", { name: "Start" }).click();
  const input = page.locator("#input");
  await input.fill("fast ping");
  await input.press("Enter");
  await expect(page.locator(".row.stop")).toHaveCount(1);

  // The mock echoes this paste as deltas, then commits it to chat history.
  await input.fill(`slow echo **literal** <text>\n${weapons}\n\nEnd of example.`);
  await input.press("Enter");
  const pasted = page.locator(".row.user").last();
  await expect(pasted).toContainText("**literal** <text>");
  await expect(pasted.locator("b")).toHaveCount(0);
  await expect(pasted.getByRole("columnheader")).toHaveText(["Weapon", "Intended behavior"]);
  await expect(page.locator("#live .row.text table")).toBeVisible({ timeout: 20000 });
  await expect(page.locator(".row.stop")).toHaveCount(2, { timeout: 20000 });
  const answer = page.locator(".row.text table").last();
  await expect(answer.getByRole("row")).toHaveCount(5);
  await page.reload();
  await expect(pasted.getByRole("row")).toHaveCount(5);
  await expect(answer.getByRole("cell").last()).toHaveText("Expanding pellet pattern with individual trajectories");
  await expect(pasted).toHaveCSS("user-select", /auto|text/);

  for (const [name, width, height] of [["desktop", 1280, 800], ["phone", 390, 844]] as const) {
    if (name === "phone") {
      if (await page.locator("#tasks-collapse").isVisible()) await page.locator("#tasks-collapse").click();
      await page.locator("#btn-side-close").click();
      await page.emulateMedia({ colorScheme: "light" });
    }
    await page.setViewportSize({ width, height });
    await page.evaluate(() => document.fonts.ready);
    await answer.scrollIntoViewIfNeeded();
    await expect(answer).toBeInViewport({ ratio: 0.99 });
    await answer.getByRole("cell").last().click({ trial: true });
    await expect.poll(() => answer.evaluate((t) => t.getBoundingClientRect().right)).toBeLessThanOrEqual(width);
    expect(await page.locator("#log-wrap").evaluate((w) => w.scrollWidth <= w.clientWidth)).toBe(true);
    await page.screenshot({ path: `/tmp/results/chat-${name}.png`, animations: "disabled" });
    await answer.locator("..").screenshot({ path: `/tmp/results/weapons-${name}.png`, animations: "disabled" });
  }

  await input.fill("A|B|C|D|E|F\n---|---|---|---|---|---\n1|2|3|4|5|6");
  await input.press("Enter");
  const scroller = pasted.locator(".md-table");
  await expect(scroller).toHaveCSS("overflow-x", "auto");
  expect(await scroller.evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true);
  expect(await page.locator("#log-wrap").evaluate((w) => w.scrollWidth <= w.clientWidth)).toBe(true);
});
