import { test, expect, type Page } from "@playwright/test";

// The virtualized chat log: only rows near the viewport are mounted; scrolling, stick-to-bottom,
// loading earlier pages, jumps and row state keep working.
async function seedLong(page: Page, title: string, turns: number) {
  return page.evaluate(
    async ([title, turns]) => {
      const ws = new WebSocket("ws://" + location.host + "/ws");
      await new Promise((r) => (ws.onopen = r));
      const wait = (pred: (d: any) => boolean) =>
        new Promise<any>((res) => {
          const h = (m: MessageEvent) => {
            const d = JSON.parse(m.data);
            if (pred(d)) {
              ws.removeEventListener("message", h);
              res(d);
            }
          };
          ws.addEventListener("message", h);
        });
      const got = wait((d) => (d.type === "tree" || d.type === "hello") && d.tree.some((n: any) => n.title === title));
      ws.send(JSON.stringify({ op: "spawn", parent: null, engine: "mock", model: "", effort: "low", title, cwd: "", mode: "auto", prompt: "" }));
      const node = (await got).tree.find((n: any) => n.title === title).id;
      for (let i = 0; i < (turns as number); i++) {
        const end = wait((d) => d.type === "turn" && d.node === node && d.state === "end");
        ws.send(JSON.stringify({ op: "send", node, text: "fast tools turn " + i + (i === 0 ? " needle-start" : "") }));
        await end;
      }
      ws.close();
      return node as string;
    },
    [title, turns] as const,
  );
}

const wrapInfo = (page: Page) =>
  page.locator("#log-wrap").evaluate((w) => ({ top: w.scrollTop, gap: w.scrollHeight - w.scrollTop - w.clientHeight, h: w.scrollHeight }));

test("virtualized log: few rows mounted, bottom pinned, earlier pages keep the view, jumps land", async ({ page }) => {
  test.setTimeout(180_000);
  await page.goto("/");
  const id = await seedLong(page, "Virtual long", 200);
  await page.goto("/?chat=" + id);
  await expect(page.locator("#head-title")).toHaveValue("Virtual long");
  await expect(page.locator("#log .row").first()).toBeVisible();

  // opens at the bottom, and only a window of rows is in the DOM
  await expect.poll(async () => (await wrapInfo(page)).gap).toBeLessThan(4);
  const total = Number(await page.locator(".vlist").getAttribute("data-rows"));
  expect(total).toBeGreaterThan(200);
  expect(await page.locator("#log .vitem").count()).toBeLessThan(total / 3);

  // scrolling up shows earlier rows; the mounted count stays bounded
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = w.scrollHeight / 2));
  await page.waitForTimeout(200);
  expect(await page.locator("#log .vitem").count()).toBeLessThan(total / 3);
  const mid = await wrapInfo(page);
  await page.waitForTimeout(300);
  expect(Math.abs((await wrapInfo(page)).top - mid.top)).toBeLessThan(3);

  // load earlier at the top: the rows that were in view stay in view (no jump to the new top)
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = 0));
  await expect(page.locator(".load-earlier")).toBeVisible();
  const firstSeq = await page.locator("#log .vitem [data-seq]").first().getAttribute("data-seq");
  const anchor = page.locator('#log [data-seq="' + firstSeq + '"]');
  const y0 = (await anchor.boundingBox())!.y;
  const rowsBefore = total;
  await page.locator(".load-earlier").click();
  await expect.poll(async () => Number(await page.locator(".vlist").getAttribute("data-rows"))).toBeGreaterThan(rowsBefore);
  await page.waitForTimeout(300);
  const y1 = (await anchor.boundingBox())!.y;
  expect(Math.abs(y1 - y0)).toBeLessThanOrEqual(4);

  // jump to bottom by sending from the bottom
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = w.scrollHeight));
  await page.locator("#input").fill("fast tail message");
  await page.locator("#input").press("Enter");
  await expect(page.locator(".row.user", { hasText: "tail message" })).toBeVisible();
  await expect.poll(async () => (await wrapInfo(page)).gap).toBeLessThan(4);

  // a jump to an old hit (history search) lands on it and flashes it
  await page.locator("#btn-search").click();
  await page.locator("#history-q").fill("needle-start");
  const hit = page.locator("#search-results .hit", { hasText: "you ·" });
  await expect(hit).toBeVisible();
  await hit.click();
  const target = page.locator(".row.user", { hasText: "needle-start" });
  await expect(target).toBeVisible();
  await expect(target).toHaveClass(/\bflash\b/);
  await expect(target).toBeInViewport();
});

test("virtualized log: an opened Thinking block stays open after scrolling away and back", async ({ page }) => {
  test.setTimeout(180_000);
  await page.goto("/");
  const id = await seedLong(page, "Virtual state", 120);
  await page.goto("/?chat=" + id);
  await expect(page.locator("#log .row.thinking").first()).toBeVisible();
  const seq = await page.locator("#log .row.thinking").last().getAttribute("data-seq");
  const block = page.locator('.row.thinking[data-seq="' + seq + '"] details');
  await block.locator("summary").click();
  await expect(block).toHaveAttribute("open", "");
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = 0));
  await expect(block).toHaveCount(0);
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = w.scrollHeight));
  await expect(block).toHaveCount(1);
  await expect(block).toHaveAttribute("open", "");
});
