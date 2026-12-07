// Browser-side benchmark, run with `BENCH=1 bun run e2e` (optionally STATIC_DIR=static-next).
// Same measurements for either frontend build:
//   - first open of a 400-event transcript (click -> frame after it is in the DOM)
//   - cached tab switch (click -> next frame), alternating a large and a small agent
//   - streaming a long answer into the large agent: frame intervals, long tasks, and
//     Chromium's own script/layout/style time over the whole turn (CDP Performance)
// The app's own perf samples (/metrics client.*) are saved alongside.
import { test, expect, type Page } from "@playwright/test";
import { writeFileSync } from "node:fs";

const OUT = "/tmp/results";
const LABEL = (process.env.STATIC_DIR || "static").split("/").pop();

const pct = (xs: number[], p: number) => {
  const s = [...xs].sort((a, b) => a - b);
  return s.length ? +s[Math.min(s.length - 1, Math.floor(p * s.length))].toFixed(2) : 0;
};
const summary = (xs: number[]) => ({ n: xs.length, p50: pct(xs, 0.5), p95: pct(xs, 0.95), max: pct(xs, 1) });

/** Seed agents over a raw websocket from the page (same origin), independent of the UI. */
async function seed(page: Page) {
  return page.evaluate(async () => {
    const ws = new WebSocket(`ws://${location.host}/ws`);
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
    const spawn = async (title: string) => {
      const got = wait((d) => (d.type === "tree" || d.type === "hello") && d.tree.some((n: any) => n.title === title));
      ws.send(JSON.stringify({ op: "spawn", parent: null, engine: "mock", model: "", effort: "low", title, cwd: "", mode: "auto", prompt: "" }));
      return (await got).tree.find((n: any) => n.title === title).id as string;
    };
    const turn = async (node: string, text: string) => {
      const end = wait((d) => d.type === "turn" && d.node === node && d.state === "end");
      ws.send(JSON.stringify({ op: "send", node, text }));
      await end;
    };
    const small = await spawn("Small");
    const big = await spawn("Big");
    await turn(small, "fast tools");
    for (let i = 0; i < 60; i++) await turn(big, "fast tools");
    const hist = wait((d) => d.type === "history" && d.node === big);
    ws.send(JSON.stringify({ op: "open", node: big }));
    const h = await hist;
    ws.close();
    return { small, big, events: h.events.length, hasMore: h.hasMore, users: h.events.filter((e: any) => e.kind === "user").length };
  });
}

/** Click, then resolve on the first animation frame after `ready()` holds. */
async function timedClick(page: Page, selector: string, ready: string) {
  return page.evaluate(
    ([sel, readySrc]) =>
      new Promise<number>((res) => {
        const ok = new Function("return (" + readySrc + ")") as () => boolean;
        const t0 = performance.now();
        const done = () => requestAnimationFrame(() => res(performance.now() - t0));
        (document.querySelector(sel) as HTMLElement).click();
        if (ok()) return done();
        const mo = new MutationObserver(() => {
          if (ok()) {
            mo.disconnect();
            done();
          }
        });
        mo.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
      }),
    [selector, ready] as const,
  );
}

test("browser benchmark", async ({ page }) => {
  test.setTimeout(300_000);
  await page.goto("/");
  const s = await seed(page);
  expect(s.events).toBeGreaterThanOrEqual(400);

  // the first non-archived agent (Small) opens on load; wait for it
  const loaded = async () => {
    await page.goto(`/?chat=${s.small}`);
    await expect(page.locator("#head-title")).toHaveValue("Small");
    await expect(page.locator("#log .row.stop").first()).toBeVisible();
  };

  const isOpen = (title: string, users: number) =>
    `document.querySelector("#head-title").value === ${JSON.stringify(title)} && document.querySelectorAll("#log .row.user").length >= ${users}`;
  const bigRow = `#tree .node[data-id="${s.big}"]`;
  const smallRow = `#tree .node[data-id="${s.small}"]`;

  // first open of the 400-event transcript, on a fresh page each time
  const firstOpen: number[] = [];
  for (let i = 0; i < 7; i++) {
    await loaded();
    firstOpen.push(await timedClick(page, bigRow, isOpen("Big", s.users)));
  }

  // cached switches, alternating
  const cachedToSmall: number[] = [];
  const cachedToBig: number[] = [];
  for (let i = 0; i < 20; i++) {
    cachedToSmall.push(await timedClick(page, smallRow, isOpen("Small", 1)));
    cachedToBig.push(await timedClick(page, bigRow, isOpen("Big", s.users)));
  }

  // streaming a long answer with tool calls into the open 400-event log
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Performance.enable");
  const metric = async () => {
    const { metrics } = await cdp.send("Performance.getMetrics");
    const m = Object.fromEntries(metrics.map((x: { name: string; value: number }) => [x.name, x.value]));
    return { script: m.ScriptDuration * 1000, layout: m.LayoutDuration * 1000, style: m.RecalcStyleDuration * 1000, task: m.TaskDuration * 1000 };
  };
  await page.evaluate(() => {
    const w = window as any;
    w.__frames = [];
    w.__long = [];
    let last = performance.now();
    const tick = (t: number) => {
      w.__frames.push(t - last);
      last = t;
      if (!w.__stop) requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    new PerformanceObserver((l) => l.getEntries().forEach((e) => w.__long.push(e.duration))).observe({ type: "longtask" });
  });
  const before = await metric();
  await page.locator("#input").fill("tools long answer please");
  await page.locator("#input").press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();
  await expect(page.locator("#btn-interrupt")).toBeHidden({ timeout: 60_000 });
  const after = await metric();
  const stream = await page.evaluate(() => {
    const w = window as any;
    w.__stop = true;
    return { frames: w.__frames.slice(1) as number[], long: w.__long as number[] };
  });

  const metrics = await (await page.request.get("/metrics")).json();
  const result = {
    build: LABEL,
    seeded: s,
    first_open_ms: summary(firstOpen),
    cached_switch_to_small_ms: summary(cachedToSmall),
    cached_switch_to_big_ms: summary(cachedToBig),
    stream_into_big: {
      frame_interval_ms: summary(stream.frames),
      frames_over_20ms: stream.frames.filter((f) => f > 20).length,
      long_tasks: summary(stream.long),
      script_ms: +(after.script - before.script).toFixed(1),
      layout_ms: +(after.layout - before.layout).toFixed(1),
      style_ms: +(after.style - before.style).toFixed(1),
      task_ms: +(after.task - before.task).toFixed(1),
    },
    app_metrics_client: metrics.client ?? null,
  };
  console.log(JSON.stringify(result, null, 2));
  writeFileSync(`${OUT}/bench-${LABEL}.json`, JSON.stringify(result, null, 2));
});
