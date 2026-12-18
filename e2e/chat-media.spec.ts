import { expect, test } from "@playwright/test";

// Supply the URL list separately so private filenames and media stay out of Git.
// The Playwright Chromium build lacks H.264. Firefox uses the system decoder.
test.use({ browserName: "firefox" });
test("registered snapshots and MP4 playback survive reload at phone width", async ({ page }) => {
  test.skip(!process.env.MEDIA_FIXTURES, "Needs a private media pack and original paths");
  test.setTimeout(120000);
  const files = process.env.MEDIA_FIXTURES!.split("|");
  const png = files.filter((p) => p.endsWith(".png"));
  const mp4 = files.filter((p) => p.endsWith(".mp4"));
  const partial = new Set<string>();
  page.on("response", (r) => {
    if (r.status() === 206 && r.headers()["content-range"]?.startsWith("bytes ")) partial.add(r.url());
  });
  await page.goto("/");
  await page.locator("#btn-new").click();
  const form = page.locator("#dlg-new");
  await form.locator('[name="title"]').fill("Registered media");
  await form.locator('[name="engine"]').selectOption("mock");
  await form.getByRole("button", { name: "Start" }).click();
  const input = page.locator("#input");
  await input.fill("fast ping");
  await input.press("Enter");
  await expect(page.locator(".row.stop")).toHaveCount(1);
  const links = files.map((p, i) => `[Preview ${i}](${p.endsWith(".png") ? "file:///" : ""}${p})`);
  await input.fill(["fast echo", ...links, "End"].join("\n"));
  await input.press("Enter");
  await expect(page.locator(".row.stop")).toHaveCount(2);
  const answer = page.locator(".row.text").last();
  for (const mobile of [false, true]) {
    if (mobile) {
      if (await page.locator("#tasks-collapse").isVisible()) await page.locator("#tasks-collapse").click();
      await page.locator("#btn-side-close").click();
      await page.setViewportSize({ width: 390, height: 844 });
      await page.reload();
    }
    await expect(answer.locator("img")).toHaveCount(png.length, { timeout: 15000 });
    const sizes = await answer.locator("img").evaluateAll((items: HTMLImageElement[]) => items.map((im) => im.naturalWidth * im.naturalHeight));
    expect(sizes.every((s) => s > 0)).toBe(true);
    const videos = answer.locator("video");
    await expect(videos).toHaveCount(mp4.length);
    for (let i = 0; i < mp4.length; i++) {
      const v = videos.nth(i);
      await expect(v).toHaveAttribute("preload", "metadata");
      await expect.poll(() => v.evaluate((el: HTMLVideoElement) => el.duration > 0 && el.videoWidth > 0 && el.controls), { timeout: 15000 }).toBe(true);
      await v.scrollIntoViewIfNeeded();
      await v.evaluate(async (el: HTMLVideoElement) => {
        el.muted = true;
        el.currentTime = el.duration * 0.6;
        await el.play();
      });
      await expect.poll(() => v.evaluate((el: HTMLVideoElement) => !el.seeking && el.currentTime > el.duration * 0.6 + 0.05)).toBe(true);
      console.log(mobile, i, await v.evaluate((el: HTMLVideoElement) => {
        el.pause();
        return [el.videoWidth, el.videoHeight, el.duration, el.currentTime];
      }));
      expect(await v.evaluate((el) => el.getBoundingClientRect().right <= innerWidth)).toBe(true);
    }
    await page.screenshot({ path: `/tmp/results/media-${mobile ? "mobile" : "desktop"}.png` });
  }
  expect(partial.size).toBe(mp4.length);
});
