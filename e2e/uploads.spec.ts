import { test, expect, type Page } from "@playwright/test";

async function openAgent(page: Page, title: string) {
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill(title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue(title);
}

test("picker, paste and drop share a removable chat-local draft", async ({ page }) => {
  test.skip(process.env.SERVER === "bun", "Rust uploads");
  await page.goto("/");
  await openAgent(page, "Upload QA");
  const id = new URL(page.url()).searchParams.get("chat")!;
  const input = page.locator("#input");
  await input.fill("fast echo files");
  const forbidden = await page.request.post("/chat-upload", { data: "x" });
  expect(forbidden.status()).toBe(403);
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Attach files or images" }).click();
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64");
  await (await chooser).setFiles([
    { name: "photo.png", mimeType: "image/png", buffer: png },
    { name: "remove.txt", mimeType: "text/plain", buffer: Buffer.from("gone") },
  ]);
  await expect(page.locator(".file-chip img")).toBeVisible();
  await page.getByRole("button", { name: "Remove remove.txt" }).click();
  await input.evaluate(el => {
    const paste = new DataTransfer();
    paste.items.add(new File(["one"], "output.log"));
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: paste, bubbles: true }));
    const drop = new DataTransfer();
    drop.items.add(new File(["two"], "output.log"));
    el.dispatchEvent(new DragEvent("drop", { dataTransfer: drop, bubbles: true }));
  });
  const chips = page.locator(".file-chip");
  await expect(chips).toHaveCount(3);
  await input.evaluate(el => {
    const drop = new DataTransfer();
    drop.items.add(new File([new Uint8Array(8 * 1024 * 1024 + 1)], "big.log"));
    el.dispatchEvent(new DragEvent("drop", { dataTransfer: drop, bubbles: true }));
  });
  await expect(page.getByText(/Each file must be/)).toBeVisible();
  await expect(chips).toHaveCount(3);
  await openAgent(page, "Other draft");
  await expect(chips).toHaveCount(0);
  await expect(input).toHaveValue("");
  await page.locator('.node[data-id="' + id + '"]').click();
  await expect(chips).toHaveCount(3);
  await expect(input).toHaveValue("fast echo files");
  await page.route("**/chat-upload", route => route.fulfill({ status: 409, body: "Try again" }), { times: 1 });
  await input.press("Enter");
  await expect(page.getByText(/Could not confirm file delivery/)).toBeVisible();
  await expect(chips).toHaveCount(3);
  await expect(input).toHaveValue("fast echo files");
  await page.locator("#btn-send").click();
  await expect(chips).toHaveCount(0);
  await expect(input).toHaveValue("");
  const reply = page.locator(".row.text").last();
  await expect(reply).toContainText("3-output.log", { timeout: 15000 });
  await expect(reply).toContainText("1-photo.png");
  await expect(reply).toContainText("2-output.log");
  await expect(reply).not.toContainText("remove.txt");
  await page.locator('#composer input[type=file]').setInputFiles({ name: "only.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF") });
  await expect(page.locator("#btn-send")).toBeEnabled();
  await input.press("Enter");
  await expect(page.locator(".row.user").last()).toContainText("only.pdf");
});

test("two screenshots with identical names reach one chat in a single send", async ({ page }) => {
  test.skip(process.env.SERVER === "bun", "Rust uploads");
  await page.goto("/");
  await openAgent(page, "Two screenshots");
  const first = await page.screenshot();
  await page.locator("#input").fill("fast echo inspect both");
  const second = await page.screenshot();
  await page.locator('#composer input[type=file]').setInputFiles([
    { name: "Screenshot.png", mimeType: "image/png", buffer: first },
    { name: "Screenshot.png", mimeType: "image/png", buffer: second },
  ]);
  await expect(page.locator(".file-chip img")).toHaveCount(2);
  const uploaded = page.waitForResponse("**/chat-upload");
  await page.locator("#btn-send").click();
  const response = await uploaded;
  expect(response.status()).toBe(200);
  const result = await response.json();
  expect(result.sent).toBe(true);
  expect(!!result.path_only).toBe(process.env.LEGACY_UPLOAD_HOST === "1");
  if (result.path_only) await expect(page.getByText(/Files sent by path/)).toBeVisible();
  else await expect(page.getByText(/Files sent by path/)).toHaveCount(0);
  await expect(page.locator(".file-chip")).toHaveCount(0);
  const reply = page.locator(".row.text").last();
  await expect(reply).toContainText("1-Screenshot.png");
  await expect(reply).toContainText("2-Screenshot.png");
  await expect(page.locator(".row.user")).toHaveCount(1);
});

test("archived agents reject same-origin uploads", async ({ page }) => {
  test.skip(process.env.SERVER === "bun", "Rust uploads");
  await page.goto("/");
  await openAgent(page, "Archived upload");
  const node = new URL(page.url()).searchParams.get("chat")!;
  await page.locator("#input").fill("/archive");
  await page.locator("#input").press("Enter");
  await expect(page.locator(`.node[data-id="${node}"]:not(.archived)`)).toHaveCount(0);
  const result = await page.evaluate(async node => {
    const meta = { node, text: "blocked", files: [{ name: "blocked.txt", size: 1 }] };
    const response = await fetch("/chat-upload", {
      method: "POST", headers: { "x-console-upload": "1" },
      body: JSON.stringify(meta) + "\nx",
    });
    return [response.status, await response.text()];
  }, node);
  expect(result).toEqual([409, "Open a writable agent to send files"]);
});
