import { test, expect, type Page } from "@playwright/test";
import { writeFileSync } from "node:fs";

// Large-chat benchmark: a transcript of several thousand rows. Measures the first open (click to the
// frame after the rows are in the DOM), a scroll through the whole chat (frame intervals, long tasks),
// streaming while pinned to the bottom, and a tab switch. LABEL names the run (before / after).
const OUT = "/tmp/results";
const LABEL = process.env.LABEL || "run";
const TURNS = Number(process.env.TURNS || 600);

const pct = (xs: number[], p: number) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? +s[Math.min(s.length - 1, Math.floor(p * s.length))].toFixed(2) : 0;
};
const summary = (xs: number[]) => ({ n: xs.length, p50: pct(xs, 0.5), p95: pct(xs, 0.95), max: pct(xs, 1) });

async function seed(page: Page) {
  return page.evaluate(async (turns) => {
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
    const mk = async (title: string) => {
      const got = wait((d) => (d.type === "tree" || d.type === "hello") && d.tree.some((n: any) => n.title === title));
      ws.send(JSON.stringify({ op: "spawn", parent: null, engine: "mock", model: "", effort: "low", title, cwd: "", mode: "auto", prompt: "" }));
      return (await got).tree.find((n: any) => n.title === title).id as string;
    };
    const big = await mk("Bench big");
    const small = await mk("Bench small");
    const t0 = performance.now();
    for (let i = 0; i < turns; i++) {
      const end = wait((d) => d.type === "turn" && d.node === big && d.state === "end");
      ws.send(JSON.stringify({ op: "send", node: big, text: "fast tools turn " + i }));
      await end;
    }
    const end = wait((d) => d.type === "turn" && d.node === small && d.state === "end");
    ws.send(JSON.stringify({ op: "send", node: small, text: "fast hello" }));
    await end;
    ws.close();
    return { big, small, seedMs: Math.round(performance.now() - t0) };
  }, TURNS);
}

test("large chat benchmark", async ({ page }) => {
  test.setTimeout(600_000);
  await page.goto("/");
  const { big, small, seedMs } = await seed(page);
  await page.goto("/");
  await expect(page.locator("#btn-settings")).toBeVisible();

  const openMs = await page.evaluate(async (id) => {
    const t0 = performance.now();
    (document.querySelector('#tree .node[data-id="' + id + '"] .title, #tree .node[data-id="' + id + '"]') as HTMLElement).click();
    for (let i = 0; i < 600; i++) {
      await new Promise((r) => requestAnimationFrame(r));
      if (document.querySelectorAll("#log .row").length > 0 && (document.querySelector("#head-title") as HTMLInputElement)?.value === "Bench big") break;
    }
    await new Promise((r) => requestAnimationFrame(r));
    return performance.now() - t0;
  }, big);

  let pages = 0;
  for (let i = 0; i < 200; i++) {
    const btn = page.locator(".load-earlier");
    if (!(await btn.isVisible())) break;
    await page.evaluate(() => ((document.querySelector("#log-wrap") as HTMLElement).scrollTop = 0));
    await btn.click();
    pages++;
    await page.waitForTimeout(150);
  }
  await page.waitForTimeout(500);
  const size = await page.evaluate(() => {
    const w = document.querySelector("#log-wrap") as HTMLElement;
    return { domRows: document.querySelectorAll("#log .row").length, domNodes: document.querySelectorAll("#log *").length, scrollHeight: w.scrollHeight, clientHeight: w.clientHeight, rowsAttr: (document.querySelector("#log") as HTMLElement).dataset.rows ?? null };
  });

  const scrollRun = async () =>
    page.evaluate(async () => {
      const w = document.querySelector("#log-wrap") as HTMLElement;
      const frames: number[] = [];
      const long: number[] = [];
      const po = new PerformanceObserver((l) => l.getEntries().forEach((e) => long.push(e.duration)));
      po.observe({ type: "longtask" });
      const step = w.clientHeight * 0.8;
      w.scrollTop = w.scrollHeight;
      await new Promise((r) => requestAnimationFrame(r));
      let last = performance.now();
      const tick = async () => {
        await new Promise((r) => requestAnimationFrame(r));
        const now = performance.now();
        frames.push(now - last);
        last = now;
      };
      for (let dir = -1; dir <= 1; dir += 2) {
        for (let k = 0; k < 4000; k++) {
          const before = w.scrollTop;
          w.scrollTop = before + dir * step;
          await tick();
          if (dir < 0 && w.scrollTop <= 0) break;
          if (dir > 0 && w.scrollTop + w.clientHeight >= w.scrollHeight - 2) break;
          if (Math.abs(w.scrollTop - before) < 1 && k > 2) break;
        }
      }
      await new Promise((r) => setTimeout(r, 100));
      po.disconnect();
      return { frames, longTasks: long.length, longTaskMs: Math.round(long.reduce((a, b) => a + b, 0)) };
    });
  const s1 = await scrollRun();

  const stream = await page.evaluate(async (id) => {
    const w = document.querySelector("#log-wrap") as HTMLElement;
    w.scrollTop = w.scrollHeight;
    const frames: number[] = [];
    let run = true;
    let last = performance.now();
    const loop = () => {
      const now = performance.now();
      frames.push(now - last);
      last = now;
      if (run) requestAnimationFrame(loop);
    };
    requestAnimationFrame(loop);
    const ws = new WebSocket("ws://" + location.host + "/ws");
    await new Promise((r) => (ws.onopen = r));
    await new Promise<void>((res) => {
      ws.onmessage = (m) => {
        const d = JSON.parse(String(m.data));
        if (d.type === "turn" && d.node === id && d.state === "end") res();
      };
      ws.send(JSON.stringify({ op: "send", node: id, text: "tools please" }));
    });
    ws.close();
    run = false;
    await new Promise((r) => setTimeout(r, 300));
    const gap = w.scrollHeight - w.scrollTop - w.clientHeight;
    return { frames, bottomGap: Math.round(gap) };
  }, big);

  const switchMs = await page.evaluate(async ([a, b]) => {
    const click = (id: string) => (document.querySelector('#tree .node[data-id="' + id + '"] .title, #tree .node[data-id="' + id + '"]') as HTMLElement).click();
    const frame = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    click(b);
    await frame();
    await new Promise((r) => setTimeout(r, 300));
    const t0 = performance.now();
    click(a);
    await frame();
    return performance.now() - t0;
  }, [big, small]);

  const heap = await page.evaluate(() => (performance as any).memory?.usedJSHeapSize ?? null);
  const result = {
    label: LABEL,
    turns: TURNS,
    seedMs,
    earlierPagesLoaded: pages,
    ...size,
    firstOpenMs: +openMs.toFixed(1),
    scrollFrames: summary(s1.frames),
    scrollLongTasks: s1.longTasks,
    scrollLongTaskMs: s1.longTaskMs,
    streamFrames: summary(stream.frames),
    streamBottomGap: stream.bottomGap,
    cachedSwitchBackMs: +switchMs.toFixed(1),
    heapMB: heap ? +(heap / 1048576).toFixed(1) : null,
  };
  writeFileSync(OUT + "/bench-" + LABEL + ".json", JSON.stringify(result, null, 2));
  console.log("BENCH " + JSON.stringify(result));
});
