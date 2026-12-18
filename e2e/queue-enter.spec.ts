import { test, expect } from "@playwright/test";

// Enter on the empty composer sends the queued messages now (the second Enter after queueing).
test("queue: Enter on the empty composer sends now", async ({ page }) => {
  await page.goto("/");
  await page.keyboard.press("Control+n");
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="title"]').fill("Enter sends now");
  await dlg.getByRole("button", { name: "Start" }).click();
  const input = page.locator("#input");
  await input.fill("slow long answer please");
  await input.press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();

  // nothing queued: Enter on the empty box does nothing and the turn keeps running
  await input.press("Enter");
  await page.waitForTimeout(500);
  await expect(page.locator("#btn-interrupt")).toBeVisible();

  await input.fill("queued by enter");
  await input.press("Enter");
  await expect(page.locator("#queue .chip")).toHaveCount(1);
  await expect(page.locator("#queue-enter-hint")).toBeVisible();

  // Shift+Enter on the empty box is a new line, not send now
  await input.press("Shift+Enter");
  await expect(page.locator("#queue .chip")).toHaveCount(1);
  await input.fill("");

  // second Enter: the queued message goes out as its own turn
  await input.press("Enter");
  await expect(page.locator(".row.user", { hasText: "queued by enter" })).toBeVisible({ timeout: 20_000 });
  await expect(page.locator("#queue")).toBeHidden();
  await page.locator("#btn-interrupt").click({ timeout: 2000 }).catch(() => {});
});

test("queue: Backspace on the empty composer edits the last queued message", async ({ page }) => {
  await page.goto("/");
  await page.keyboard.press("Control+n");
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="title"]').fill("Backspace edits queue");
  await dlg.getByRole("button", { name: "Start" }).click();
  const input = page.locator("#input");
  await input.fill("slow long answer please");
  await input.press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();

  // nothing queued: Backspace on the empty box does nothing
  await input.press("Backspace");
  await expect(input).toHaveValue("");

  for (const t of ["first queued", "second queued"]) {
    await input.fill(t);
    await input.press("Enter");
  }
  await expect(page.locator("#queue .chip")).toHaveCount(2);

  // with text in the box, Backspace deletes a character as usual
  await input.fill("abc");
  await input.press("Backspace");
  await expect(input).toHaveValue("ab");
  await expect(page.locator("#queue .chip")).toHaveCount(2);
  await input.fill("");

  // empty box: the last queued message comes back for editing and leaves the queue
  await input.press("Backspace");
  await expect(input).toHaveValue("second queued");
  await expect(page.locator("#queue .chip")).toHaveCount(1);
  await expect(page.locator("#queue .chip", { hasText: "first queued" })).toBeVisible();
  await input.press("End");
  await input.pressSequentially(" edited");
  await input.press("Enter");
  await expect(page.locator("#queue .chip")).toHaveCount(2);
  await expect(page.locator("#queue .chip", { hasText: "second queued edited" })).toBeVisible();

  await input.press("Backspace");
  await expect(input).toHaveValue("second queued edited");
  await input.press("Backspace");
  await expect(input).toHaveValue("second queued edite");
  await page.locator("#btn-interrupt").click({ timeout: 2000 }).catch(() => {});
});
