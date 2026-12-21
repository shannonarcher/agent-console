import { expect, test } from "@playwright/test";

test("document snapshots and local-only fallback work in chat and history", async ({ page }) => {
  test.skip(process.env.SERVER === "bun", "Rust snapshot endpoint");
  const requests: string[] = [];
  page.on("request", (r) => {
    if (r.url().startsWith("file:") || r.url().includes("example.invalid") || r.method() === "POST") requests.push(r.url());
  });
  await page.goto("/");
  await page.locator("#btn-new").click();
  const form = page.locator("#dlg-new");
  await form.locator('[name="title"]').fill("Document previews");
  await form.locator('[name="engine"]').selectOption("mock");
  await form.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Document previews");
  const root = "file:///tmp/document%20examples";
  const input = page.locator("#input");
  await input.fill(`fast echo\n[Final verification addendum](${root}/ADDENDUM.md) · [Recovery index](${root}/recovered.json)\n[Notes](file:///D:/test%20files/notes.md)`);
  await input.press("Enter");
  await expect(page.locator(".row.stop")).toHaveCount(1);
  const cards = page.locator(".row.text chat-document");
  for (const group of [page.locator(".row.user chat-document"), cards]) {
    await expect(group).toHaveCount(3);
    await group.first().scrollIntoViewIfNeeded();
    await expect(group.first().locator("h2")).toHaveText("Verification complete");
    await expect(group.nth(1).locator("pre")).toContainText('"status": "verified"');
  }
  await page.reload();
  await page.locator(".row.user chat-document").first().evaluate((el) => el.scrollIntoView({ block: "start" }));
  await expect(page.locator(".row.user chat-document pre")).toBeVisible();
  await page.screenshot({ path: "/tmp/results/documents-user.png" });
  await cards.first().scrollIntoViewIfNeeded();
  await expect(cards.first().locator("h2")).toHaveText("Verification complete");
  await expect(cards.nth(1).locator("pre")).toBeVisible();
  await page.screenshot({ path: "/tmp/results/documents-desktop.png" });
  await cards.first().getByText("Expand").click();
  await expect(cards.first()).toContainText("<img src=x");
  await expect(cards.first().locator("a,img,chat-document,chat-preview")).toHaveCount(0);
  await cards.first().getByText("Collapse").click();
  const index = cards.nth(1);
  await expect(index).not.toContainText("script");
  await index.getByText("Expand").click();
  await expect(index).toContainText("<script>example</script>");
  await expect(index.locator("script")).toHaveCount(0);
  if (await page.locator("#tasks-collapse").isVisible()) await page.locator("#tasks-collapse").click();
  await page.locator("#btn-side-close").click();
  await page.setViewportSize({ width: 390, height: 844 });
  await index.evaluate((el) => el.scrollIntoView({ block: "start" }));
  expect(await index.evaluate((el) => el.getBoundingClientRect().right <= innerWidth)).toBe(true);
  await page.screenshot({ path: "/tmp/results/documents-phone.png" });
  await index.getByText("Collapse").click();
  const missing = cards.last();
  await expect(missing).toContainText("Preview unavailable");
  for (const buffer of [Buffer.alloc(262145), Buffer.from("# Selected locally")]) {
    const picker = page.waitForEvent("filechooser");
    await missing.getByText("Choose file for this preview").click();
    await (await picker).setFiles({ name: "notes.md", mimeType: "text/markdown", buffer });
    await expect(missing).toContainText(buffer.length > 262144 ? "256 KiB" : "Selected locally");
  }
  expect(requests).toEqual([]);
});
