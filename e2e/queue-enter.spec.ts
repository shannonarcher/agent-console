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

for (const action of ["Send next", "Send this now", "Remove"]) {
  test("queue: " + action + " targets only B", async ({ page }) => {
    await page.goto("/");
    await page.keyboard.press("Control+n");
    const dlg = page.locator("#dlg-new");
    await dlg.locator('[name="engine"]').selectOption("mock");
    await dlg.locator('[name="title"]').fill(action);
    await dlg.getByRole("button", { name: "Start" }).click();
    if (action !== "Send next") {
      await page.setViewportSize({ width: 320, height: 740 });
      await page.locator("#tree [data-id]", { hasText: action }).click();
      await expect(page.locator("#sidebar")).toBeHidden();
    }
    const input = page.locator("#input");
    const a = "fast echo A\n  keep this line";
    const c = "fast C " + "x".repeat(90);
    for (const t of ["long original", a, "slow echo B", c]) {
      await input.fill(t);
      await input.press("Enter");
    }
    const chips = page.locator("#queue .queue-edit");
    await expect(chips).toHaveText([a, "slow echo B", c]);
    const cards = page.locator("#queue .chip");
    await expect(cards).toHaveCount(3);
    const boxes = await cards.evaluateAll(items => items.map(item => {
      const rect = item.getBoundingClientRect();
      const buttons = Array.from(item.querySelectorAll(".queue-actions button"), b => b.getBoundingClientRect());
      return { top: rect.top, bottom: rect.bottom, sameRow: buttons.every(b =>
        b.left >= rect.left && b.right <= rect.right && b.top < buttons[0].bottom && b.bottom > buttons[0].top),
      };
    }));
    expect(boxes.every((box, i) => box.sameRow && (!i || box.top > boxes[i-1].bottom))).toBe(true);
    expect(await chips.first().innerText()).toBe(a);
    expect(await chips.first().evaluate(el => getComputedStyle(el).whiteSpace)).toBe("pre-wrap");
    expect(await page.locator("#queue").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    await page.getByRole("group", { name: "Queued message 2" }).getByRole("button", { name: action }).click();
    if (action === "Remove") {
      await expect(chips).toHaveText([a, c]);
      await expect(page.locator(".row.user", { hasText: "slow echo B" })).toHaveCount(0);
      await page.locator("#btn-interrupt").click();
      return;
    }
    if (action === "Send next") {
      await expect(chips.first()).toContainText("Next");
      await page.reload();
      await expect(chips).toHaveText(["Next \u00b7 slow echo B", a, c]);
    }
    await expect(page.locator(".row.user", { hasText: "slow echo B" })).toBeVisible({ timeout: 20000 });
    await expect(chips).toHaveText([a, c]);
    await expect(page.getByText("ECHO<<slow echo B>>", { exact: true })).toBeVisible({ timeout: 15000 });
    await expect(page.locator(".row.user", { hasText: "fast echo A" })).toContainText("fast C");
    await expect(page.locator("#queue")).toBeHidden();
  });
}
