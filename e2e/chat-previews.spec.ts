import { expect, test } from "@playwright/test";
import { createHash } from "node:crypto";

// With PREVIEW_TEST_ROOT and CONSOLE_PREVIEW_BUNDLE, exercise the actual Rust
// endpoint with two registered screenshots. Otherwise use tiny local fixtures.
test("registered previews load in live and reloaded chat, with no remote images", async ({ page }) => {
  const root = process.env.PREVIEW_TEST_ROOT ?? "file:///C:/example/e2e/out";
  const desktop = `${root}/weapons-desktop.png`;
  const phone = `${root}/weapons-phone.png`;
  const allowed = [desktop, phone].map((url) => "/chat-preview/" + createHash("sha256").update(url).digest("hex"));
  if (!process.env.PREVIEW_TEST_ROOT) {
    const body = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64");
    await page.route("**/chat-preview/*", (r) => allowed.includes(new URL(r.request().url()).pathname)
      ? r.fulfill({ contentType: "image/png", body }) : r.fulfill({ status: 404 }));
  }
  const remote: string[] = [];
  page.on("request", (request) => {
    if (request.url().includes("example.invalid") || request.url().startsWith("file:")) remote.push(request.url());
  });
  await page.goto("/");
  await page.locator("#btn-new").click();
  const form = page.locator("#dlg-new");
  await form.locator('[name="title"]').fill("Screenshot previews");
  await form.locator('[name="engine"]').selectOption("mock");
  await form.getByRole("button", { name: "Start" }).click();
  // The previous chat can still have a usable composer while the worktree starts.
  await expect(page.locator("#head-title")).toHaveValue("Screenshot previews");
  const input = page.locator("#input");
  await input.fill("fast ping");
  await input.press("Enter");
  await expect(page.locator(".row.stop")).toHaveCount(1);
  // Continue streaming after the previews have settled so the live assertion
  // sees an actual decoded image even on a busy test machine.
  await input.fill(`slow echo\n[Desktop preview](${desktop})\n[Phone preview](${phone})\n\n![Detail](${desktop})\n![Missing](${root}/missing.png)\n![External](https://example.invalid/image.png)\n\n${"stream ".repeat(50)}`);
  await input.press("Enter");
  await expect(page.locator("#live .row.text chat-preview img").first()).toBeVisible({ timeout: 20000 });
  await expect(page.locator(".row.stop")).toHaveCount(2, { timeout: 20000 });
  const answer = page.locator(".row.text").last();
  const images = answer.locator("chat-preview img");
  await expect(images).toHaveCount(3);
  await page.reload();
  await expect(images).toHaveCount(3);
  await expect(page.locator(".row.user").last().locator("chat-preview img")).toHaveCount(3);
  await expect(answer).toContainText("Missing (preview unavailable)");
  await expect(answer.getByRole("link", { name: "External" })).toBeVisible();
  expect(remote).toEqual([]);
  const sizes = await images.evaluateAll((els: HTMLImageElement[]) => els.map((im) => [im.alt, im.naturalWidth, im.naturalHeight]));
  console.log("Loaded chat previews", sizes);
  for (const [, w, h] of sizes) {
    expect(w).toBeGreaterThan(0);
    expect(h).toBeGreaterThan(0);
  }
  for (const phoneSize of [false, true]) {
    if (phoneSize) {
      if (await page.locator("#tasks-collapse").isVisible()) await page.locator("#tasks-collapse").click();
      await page.locator("#btn-side-close").click();
      await page.setViewportSize({ width: 390, height: 844 });
    }
    const preview = answer.getByRole("button", { name: "Expand Desktop preview" });
    await preview.evaluate((el) => el.scrollIntoView({ block: "start" }));
    await expect(preview).toBeInViewport({ ratio: 0.99 });
    await page.screenshot({ path: `/tmp/results/inline-${phoneSize ? "phone" : "desktop"}.png`, animations: "disabled" });
    await preview.click();
    const detail = page.getByRole("dialog", { name: "Desktop preview" });
    await expect(detail.locator("img")).toBeVisible();
    expect(await detail.evaluate((d) => d.getBoundingClientRect().right <= innerWidth)).toBe(true);
    await page.keyboard.press("Escape");
    await expect(detail).toHaveCount(0);
  }
});
