// Feature coverage beyond console.spec.ts, written against the UI contract so it passes
// on both the vanilla build (static/) and the Solid build (static-next/).
import { test, expect, type Page } from "@playwright/test";

const SHOT = "/tmp/results";

/** The agent menu in the chat head (model, effort, approvals, End/Child/Archive/Delete). */
async function agentMenu(page: Page) {
  if (!(await page.locator("#agent-pop").isVisible())) await page.locator("#btn-agent-menu").click();
  await expect(page.locator("#agent-pop")).toBeVisible();
}

async function newAgent(page: Page, o: { title: string; prompt?: string; mode?: "auto" | "ask"; child?: boolean }) {
  if (o.child) {
    await agentMenu(page);
    await page.locator("#btn-child").click();
  }
  else await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await expect(dlg).toBeVisible();
  await dlg.locator('[name="title"]').fill(o.title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  if (o.mode) await dlg.locator('[name="mode"]').selectOption(o.mode);
  if (o.prompt) await dlg.locator('[name="prompt"]').fill(o.prompt);
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(dlg).toBeHidden();
  await expect(page.locator("#head-title")).toHaveValue(o.title);
}
const treeNode = (page: Page, title: string) => page.locator("#tree .node", { hasText: title });
const currentId = (page: Page) => page.evaluate(() => new URLSearchParams(location.search).get("chat"));

test("header: rename, effort and model selects, child dialog", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Header test" });
  await page.locator("#head-title").fill("Renamed agent");
  await page.locator("#head-title").press("Enter");
  await expect(treeNode(page, "Renamed agent")).toBeVisible();
  await agentMenu(page);
  await page.locator("#head-effort").click();
  await page.locator(".dd-pop .dd-row", { hasText: "High" }).click();
  await expect(treeNode(page, "Renamed agent")).toHaveAttribute("title", /@high\b/);
  await page.locator("#head-model").click();
  expect(await page.locator(".dd-pop .dd-row").count()).toBeGreaterThan(0);
  await page.keyboard.press("Escape");
  await expect(page.locator("#head-engine")).toContainText("Mock (no keys)");
  await agentMenu(page);
  await page.locator("#btn-child").click();
  await expect(page.locator("#dlg-new-title")).toHaveText('New child of "Renamed agent"');
  // the "new agents" effort setting, high unless changed
  await expect(page.locator('#dlg-new [name="effort"]')).toHaveValue("high");
  await page.locator("#dlg-new [data-close]").click();
  await expect(page.locator("#dlg-new")).toBeHidden();
  // Ctrl+N opens a root dialog; Escape closes it
  await page.keyboard.press("Control+n");
  await expect(page.locator("#dlg-new-title")).toHaveText("New agent");
  await page.keyboard.press("Escape");
  await expect(page.locator("#dlg-new")).toBeHidden();
});

test("slash commands", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Slash test" });
  const input = page.locator("#input");
  await input.fill("/eff");
  await expect(page.locator("#slash-menu div")).toHaveCount(1);
  await input.press("Tab");
  await expect(input).toHaveValue("/effort ");
  await input.pressSequentially("medium");
  await input.press("Enter");
  await expect(treeNode(page, "Slash test")).toHaveAttribute("title", /@medium\b/);
  await input.fill("/mode ask");
  await input.press("Enter");
  await expect(page.locator("#btn-mode")).toContainText("ask");
  await input.fill("/help");
  await input.press("Enter");
  await expect(page.locator("#toasts .toast", { hasText: "/interrupt" })).toBeVisible();
  await input.fill("/bogus");
  await input.press("Enter");
  await expect(page.locator("#toasts .toast.error", { hasText: "unknown command /bogus" })).toBeVisible();
  await input.fill("/theme nord");
  await input.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "nord");
  await input.fill("/theme dark");
  await input.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "delta-dark");
  // arrow keys move the selection in the menu
  await input.fill("/");
  await input.press("ArrowDown");
  await expect(page.locator("#slash-menu div.sel")).toHaveAttribute("data-cmd", "/effort ");
  await input.press("Escape");
  await expect(page.locator("#slash-menu")).toBeHidden();
  await input.fill("");
});

test("transcript: tool rows, thinking, log click focuses composer", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Rows test", prompt: "approve", mode: "auto" });
  await expect(page.locator("#head-status")).toHaveText("idle", { timeout: 20_000 });
  const tool = page.locator(".row.tool").first();
  await tool.click();
  await expect(tool).toHaveClass(/open/);
  await expect(tool.locator(".out")).toContainText("input:");
  await tool.locator(".name").click();
  await expect(tool).not.toHaveClass(/open/);
  const thinking = page.locator(".row.thinking details").first();
  await thinking.locator("summary").click();
  await expect(thinking).toHaveAttribute("open", "");
  await page.locator(".row.stop").last().click();
  await expect(page.locator("#input")).toBeFocused();
});

test("queue: remove, edit, send now", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Queue chips" });
  const input = page.locator("#input");
  await input.fill("slow long answer please");
  await input.press("Enter");
  await expect(page.locator("#btn-interrupt")).toBeVisible();
  for (const t of ["first queued", "second queued", "third queued"]) {
    await input.fill(t);
    await input.press("Enter");
  }
  await expect(page.locator("#queue .chip")).toHaveCount(3);
  await expect(page.locator("#btn-send-now")).toBeVisible();
  await page.locator("#queue .chip", { hasText: "first queued" }).getByRole("button", { name: "Remove" }).click();
  await expect(page.locator("#queue .chip")).toHaveCount(2);
  await page.locator("#queue .chip", { hasText: "second queued" }).locator(".queue-edit").click();
  await expect(input).toHaveValue("second queued");
  await expect(page.locator("#queue .chip")).toHaveCount(1);
  await input.fill("");
  await page.locator("#btn-send-now").click();
  await expect(page.locator(".row.user", { hasText: "third queued" })).toBeVisible({ timeout: 20_000 });
  await expect(page.locator("#queue")).toBeHidden();
  await page.locator("#btn-interrupt").click({ timeout: 2000 }).catch(() => {});
});

test("delete asks first; archive and restore", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Doomed" });
  await agentMenu(page);
  await page.locator("#btn-delete").click();
  await expect(page.locator("#dlg-confirm")).toBeVisible();
  await expect(page.locator("#confirm-text")).toContainText('Remove "Doomed"');
  await page.locator("#dlg-confirm [data-close]").click();
  await expect(treeNode(page, "Doomed")).toBeVisible();
  await agentMenu(page);
  await page.locator("#btn-delete").click();
  await page.locator("#confirm-ok").click();
  await expect(treeNode(page, "Doomed")).toHaveCount(0);
  await expect(page.locator("#empty")).toBeVisible();

  await newAgent(page, { title: "Shelved" });
  await agentMenu(page);
  await page.locator("#btn-archive").click();
  const group = page.locator("#tree .tree-group-title");
  await expect(group).toContainText("Archived");
  await expect(treeNode(page, "Shelved")).toHaveCount(0);
  await group.click();
  await expect(group).toHaveClass(/open/);
  await treeNode(page, "Shelved").click();
  await expect(page.locator("#btn-archive")).toHaveAttribute("title", "Restore subtree");
  await agentMenu(page);
  await page.locator("#btn-archive").click();
  await expect(page.locator("#btn-archive")).toHaveAttribute("title", "Archive subtree");
});

test("deep link, load earlier, reconnect", async ({ page }) => {
  // Route the websocket so the test can drop the connection like a server restart would.
  const sockets: { close: () => Promise<void> }[] = [];
  await page.routeWebSocket(/\/ws$/, (ws) => {
    ws.connectToServer();
    sockets.push(ws);
  });
  await page.goto("/");
  // seed one agent with more than one history page (400 events)
  const id = await page.evaluate(async () => {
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
    const got = wait((d) => (d.type === "tree" || d.type === "hello") && d.tree.some((n: any) => n.title === "Paged"));
    ws.send(JSON.stringify({ op: "spawn", parent: null, engine: "mock", model: "", effort: "low", title: "Paged", cwd: "", mode: "auto", prompt: "" }));
    const node = (await got).tree.find((n: any) => n.title === "Paged").id;
    for (let i = 0; i < 60; i++) {
      const end = wait((d) => d.type === "turn" && d.node === node && d.state === "end");
      ws.send(JSON.stringify({ op: "send", node, text: "fast tools" }));
      await end;
    }
    ws.close();
    return node as string;
  });
  sockets.length = 0;
  await page.goto(`/?chat=${id}`);
  await expect(page.locator("#head-title")).toHaveValue("Paged");
  const users = page.locator("#log .row.user");
  await expect(page.locator(".load-earlier")).toBeVisible();
  const before = await users.count();
  await page.locator(".load-earlier").click();
  await expect.poll(() => users.count()).toBeGreaterThan(before);
  expect(await currentId(page)).toBe(id);

  // reconnect: the dot goes off, comes back, and the open agent is still shown
  await expect(page.locator("#conn")).toHaveClass(/\bon\b/);
  for (const s of sockets.splice(0)) await s.close().catch(() => {});
  await expect(page.locator("#conn")).not.toHaveClass(/\bon\b/);
  await expect(page.locator("#conn")).toHaveClass(/\bon\b/, { timeout: 10_000 });
  await expect(page.locator("#head-title")).toHaveValue("Paged");
  await page.locator("#input").fill("after reconnect");
  await page.locator("#input").press("Enter");
  await expect(page.locator(".row.user", { hasText: "after reconnect" })).toBeVisible();
});

test("settings: accent, contrast note, stripe", async ({ page }) => {
  await page.goto("/");
  await page.locator("#btn-settings").click();
  await expect(page.locator("#theme-grid .swatch")).toHaveCount(22);
  await page.locator('.swatch[data-theme-id="github-light"]').click();
  await page.locator("#set-accent").fill("#ffff00");
  await expect(page.locator("html")).toHaveAttribute("style", /--accent: #ffff00/);
  await expect(page.locator("#accent-warn")).toContainText("below AA");
  await expect(page.locator("#accent-warn")).toHaveClass(/warn/);
  await page.locator("#set-accent-reset").click();
  await expect(page.locator("#accent-warn")).toHaveText("");
  const stripe = page.locator("#set-stripe");
  const had = await stripe.isChecked();
  await stripe.click();
  expect(await page.evaluate(() => document.documentElement.classList.contains("stripe"))).toBe(!had);
  await stripe.click();
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await expect(page.locator("#dlg-settings")).toBeHidden();
});

// Accessibility tree snapshots, saved for a vanilla/Solid diff (no assertion here:
// console order and timing-dependent text differ, the structure must not).
test("aria snapshots", async ({ page }) => {
  await page.goto("/");
  await treeNode(page, "Rows test").click();
  await expect(page.locator("#head-title")).toHaveValue("Rows test");
  await expect(page.locator(".row.stop").last()).toBeVisible();
  const { writeFileSync } = await import("node:fs");
  writeFileSync("/tmp/results/aria-app.yml", await page.locator("#app").ariaSnapshot());
  await page.keyboard.press("Control+n");
  await expect(page.locator("#dlg-new")).toBeVisible();
  writeFileSync("/tmp/results/aria-dlg-new.yml", await page.locator("#dlg-new").ariaSnapshot());
  const focused = await page.evaluate(() => document.activeElement?.getAttribute("name"));
  writeFileSync("/tmp/results/aria-focus.txt", String(focused));
  await page.keyboard.press("Escape");
  await page.locator("#btn-settings").click();
  writeFileSync("/tmp/results/aria-dlg-settings.yml", await page.locator("#dlg-settings").ariaSnapshot());
  await page.keyboard.press("Escape");
});

// The host/web split's control frames, injected through a routed socket: CSS hot swap,
// JS hot reload that keeps the draft and the open agent, resync, and host_down.
test("reload, resync and host_down frames", async ({ page }) => {
  let route: { send: (m: string) => void } | null = null;
  await page.routeWebSocket(/\/ws$/, (ws) => {
    ws.connectToServer();
    route = ws;
  });
  await page.goto("/");
  await treeNode(page, "Rows test").click();
  await expect(page.locator("#head-title")).toHaveValue("Rows test");
  await expect(page.locator(".row.stop").last()).toBeVisible();
  const inject = (m: object) => route!.send(JSON.stringify(m));

  const css = await page.evaluate(() => new URL((document.querySelector('link[rel="stylesheet"]') as HTMLLinkElement).href).pathname.slice(1));
  inject({ type: "reload", files: [css] });
  await expect(page.locator('link[rel="stylesheet"]').first()).toHaveAttribute("href", /\?v=\d+/);

  inject({ type: "host_down" });
  await expect(page.locator("#toasts .toast.error", { hasText: "engine host disconnected" })).toBeVisible();

  const users = await page.locator("#log .row.user").count();
  inject({ type: "resync" });
  await expect(page.locator("#head-title")).toHaveValue("Rows test");
  await expect(page.locator("#log .row.stop").last()).toBeVisible();
  await expect(page.locator("#log .row.user")).toHaveCount(users);

  await page.locator("#input").fill("draft survives reload");
  const reloaded = page.waitForEvent("load");
  inject({ type: "reload", files: ["app.js"] });
  await reloaded;
  await expect(page.locator("#head-title")).toHaveValue("Rows test");
  await expect(page.locator("#input")).toHaveValue("draft survives reload");
  await page.locator("#input").fill("");
});

// Hovering an agent row must not reflow the tree: same box for the row, and the row
// below it stays put (actions are revealed with visibility, never display).
test("tree rows do not change size on hover", async ({ page }) => {
  await page.goto("/");
  const rows = page.locator("#tree .node");
  const n = Math.min(await rows.count(), 6);
  expect(n).toBeGreaterThan(1);
  const boxes = async () => rows.evaluateAll((els) => els.map((e) => { const r = e.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; }));
  await page.mouse.move(1000, 700);
  const before = await boxes();
  for (let i = 0; i < n; i++) {
    await rows.nth(i).hover();
    expect(await boxes()).toEqual(before);
  }
});

// Agent questions (AskUserQuestion) are answerable cards, in auto mode too.
test("question cards: answer with an option, then with Other", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Question test", prompt: "ask me something", mode: "auto" });
  const card = page.locator(".card.question:not(.decided)");
  await expect(card).toBeVisible();
  await expect(card.locator("legend")).toContainText("Which color should the demo use?");
  await expect(card.locator("legend .badge")).toHaveText("Color");
  await expect(card.locator(".opt .desc").first()).toHaveText("Warm");
  await expect(page.locator("#head-status")).toHaveText("waiting for your answer");
  const submit = card.getByRole("button", { name: "Submit" });
  await expect(submit).toBeDisabled();
  await page.screenshot({ path: `${SHOT}/10-question.png`, animations: "disabled" });
  await card.getByLabel("Blue").check();
  await expect(submit).toBeEnabled();
  await submit.click();
  const done = page.locator(".card.question.decided");
  await expect(done).toContainText("→ Blue");
  await expect(done).toContainText("Answered by you");
  await expect(page.locator(".row.text", { hasText: "You picked Blue" })).toBeVisible();
  await expect(page.locator("#head-status")).toHaveText("idle");
  await page.screenshot({ path: `${SHOT}/11-question-answered.png`, animations: "disabled" });

  // free text through "Other…"
  await page.locator("#input").fill("ask again");
  await page.locator("#input").press("Enter");
  const card2 = page.locator(".card.question:not(.decided)");
  await expect(card2).toBeVisible();
  await card2.locator(".other-text").fill("Green");
  await card2.getByRole("button", { name: "Submit" }).click();
  await expect(page.locator(".card.question.decided").last()).toContainText("→ Green");
  await expect(page.locator(".row.text", { hasText: "You picked Green" })).toBeVisible();

  // a dark theme screenshot of a pending card
  await page.locator("#input").fill("ask once more");
  await page.locator("#input").press("Enter");
  await expect(page.locator(".card.question:not(.decided)")).toBeVisible();
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "tokyo-night"));
  await page.screenshot({ path: `${SHOT}/12-question-dark.png`, animations: "disabled" });
  await page.locator("#btn-interrupt").click();
  await expect(page.locator(".card.question.decided").last()).toContainText("Question cancelled");
});

// One kind of agent: the New dialog sets an optional profile and avatar; every agent has
// an avatar, a profile, memory and routines in the rail.
test("agents: profile and avatar from the New dialog, rail, memory, routines", async ({ page }) => {
  await page.goto("/");
  // no separate bot type any more
  await expect(page.locator("#btn-new-bot")).toHaveCount(0);
  await expect(page.locator("#bots-empty, #dlg-bot, #btn-create-bot, #btn-empty-create-bot")).toHaveCount(0);
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await expect(dlg).toBeVisible();
  await dlg.locator('[name="title"]').fill("Pixel");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator("#new-profile summary").click();
  await dlg.locator(".avatar-picker .pick", { has: page.locator(".avatar.face.antenna") }).click();
  await dlg.locator('[name="persona"]').fill("Cheerful and brief");
  await dlg.locator('[name="rules"]').fill("Never push\nKeep diffs small");
  await page.screenshot({ path: `${SHOT}/23-new-profile.png`, animations: "disabled" });
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Pixel");
  await expect(page.locator("#tree .node", { hasText: "Pixel" }).locator(".avatar.face.antenna")).toBeVisible();

  // the rail: profile (Delta's title bar has no avatar; the profile shows the chosen one)
  if (!(await page.locator("#rail").isVisible())) await page.locator("#btn-rail").click();
  await expect(page.locator("#rail")).toBeVisible();
  await page.locator("#rail-tab-profile").click();
  await expect(page.locator("#rail .avatar-picker .pick.sel .avatar.face.antenna")).toBeVisible();
  await expect(page.locator('#rail [name="persona"]')).toHaveValue("Cheerful and brief");
  await expect(page.locator('#rail [name="rules"]')).toHaveValue("Never push\nKeep diffs small");

  // memory
  await page.locator("#rail-tab-memory").click();
  await expect(page.locator("#memory-text")).toHaveValue(/^# Memory of Pixel/);
  await page.locator("#memory-text").fill("# Memory\n- likes green builds\n");
  await page.getByRole("button", { name: "Save memory" }).click();
  await expect(page.locator("#toasts .toast", { hasText: "memory saved" })).toBeVisible();
  await page.getByRole("button", { name: "Reload" }).click();
  await expect(page.locator("#memory-text")).toHaveValue("# Memory\n- likes green builds\n");

  // a routine, run now: a fresh child does the work and its report lands in this chat
  await page.locator("#rail-tab-routines").click();
  await page.locator("#btn-new-routine").click();
  const form = page.locator("#routine-form");
  await form.locator('[name="name"]').fill("Scheduled check");
  await form.locator('[name="cron"]').fill("*/30 * * * *");
  await form.locator('textarea[name="prompt"]').fill("fast scheduled check");
  await form.getByRole("button", { name: "Create routine" }).click();
  const routineItem = (name: string) => page.locator("#routine-list .routine").filter({ has: page.locator(".rt-name", { hasText: new RegExp(`^${name}$`) }) });
  const card = (name: string) => page.locator(".routine-card").filter({ has: page.locator(".rt-title", { hasText: new RegExp(`^${name}$`) }) });
  const item = routineItem("Scheduled check");
  await expect(item.locator(".rt-when")).toHaveText("every 30 minutes (America/Chicago)");
  await expect(item.locator(".rt-next")).toContainText("Next ");
  await item.getByRole("button", { name: "Run now" }).click();
  await expect(card("Scheduled check")).toBeVisible({ timeout: 30_000 });
  await expect(item.locator(".rt-tags .pill")).toContainText("reported");
  await item.getByRole("button", { name: /History/ }).click();
  await expect(item.locator(".runs .run")).toHaveCount(1);
  await expect(item.locator(".runs .run .how")).toHaveText("run now");
  // pause with the switch
  await item.getByRole("switch").uncheck();
  await expect(item.locator(".rt-next")).toHaveText("Paused");

  // a webhook routine, delivered with an HMAC signature computed in the page
  await page.locator("#btn-new-routine").click();
  await form.locator('[name="name"]').fill("CI");
  await form.getByRole("radio", { name: "Webhook" }).click();
  await form.locator('textarea[name="prompt"]').fill("fast: the build finished.");
  await form.getByRole("button", { name: "Create routine" }).click();
  await expect(page.locator("#routine-secret")).toBeVisible();
  const secret = (await page.locator("#routine-secret > code").first().textContent())!.trim();
  expect(secret).toMatch(/^[0-9a-f]{64}$/);
  const url = (await routineItem("CI").locator(".url").textContent())!.trim();
  await page.screenshot({ path: `${SHOT}/13-agent-rail.png`, animations: "disabled" });
  const status = await page.evaluate(
    async ([url, secret]) => {
      const body = JSON.stringify({ status: "success", run: 42 });
      const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
      const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(body)));
      const hex = [...mac].map((b) => b.toString(16).padStart(2, "0")).join("");
      const bad = await fetch(url, { method: "POST", body, headers: { "content-type": "application/json", "x-hub-signature-256": "sha256=00" } });
      const ok = await fetch(url, { method: "POST", body, headers: { "content-type": "application/json", "x-hub-signature-256": "sha256=" + hex } });
      return [bad.status, ok.status];
    },
    [url, secret] as const,
  );
  expect(status).toEqual([401, 202]);
  await expect(card("CI")).toBeVisible({ timeout: 30_000 });
  await expect(card("CI").locator(".facts")).toContainText("webhook");
  await page.locator("#routine-secret").getByRole("button", { name: "Done", exact: true }).click();
  await expect(page.locator("#routine-secret")).toHaveCount(0);

  // a child with a blank profile: its own default avatar, profile, memory and routines
  await newAgent(page, { title: "Pixel helper", child: true });
  await expect(treeNode(page, "Pixel helper").locator(".avatar.face")).toBeVisible();
  await expect(page.locator("#rail-tab-profile")).toBeVisible();
  await expect(page.locator("#rail-tab-memory")).toBeVisible();
  await expect(page.locator("#rail-tab-routines")).toBeVisible();
  await page.locator("#rail-tab-profile").click();
  await page.locator('#rail [name="persona"]').fill("Quiet helper");
  await page.getByRole("button", { name: "Save profile" }).click();
  await expect(page.locator(".row.status", { hasText: "profile saved" })).toBeVisible();
  // agents in the tree all show avatars, never letters
  await expect(page.locator("#tree .node .avatar:not(.face)")).toHaveCount(0);
});

// Durable history: search the full history (a hit older than the loaded page is loaded
// back to and flashed), and a compaction that shows as a quiet divider with its summary.
test("history: search and jump, visible compaction divider", async ({ page }) => {
  await page.goto("/");
  const id = await page.evaluate(async () => {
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
    const got = wait((d) => (d.type === "tree" || d.type === "hello") && d.tree.some((n: any) => n.title === "Long memory"));
    ws.send(JSON.stringify({ op: "spawn", parent: null, engine: "mock", model: "", effort: "low", title: "Long memory", cwd: "", mode: "auto", prompt: "" }));
    const node = (await got).tree.find((n: any) => n.title === "Long memory").id;
    const first = wait((d) => d.type === "turn" && d.node === node && d.state === "end");
    ws.send(JSON.stringify({ op: "send", node, text: "fast the quokka migration plan" }));
    await first;
    for (let i = 0; i < 60; i++) {
      const end = wait((d) => d.type === "turn" && d.node === node && d.state === "end");
      ws.send(JSON.stringify({ op: "send", node, text: "fast tools" }));
      await end;
    }
    ws.close();
    return node as string;
  });
  await page.goto(`/?chat=${id}`);
  await expect(page.locator("#head-title")).toHaveValue("Long memory");
  await expect(page.locator(".load-earlier")).toBeVisible();
  await expect(page.locator(".row.user", { hasText: "quokka" })).toHaveCount(0);

  // search: the hit is older than the loaded page; clicking it loads back to it
  await page.locator("#btn-search").click();
  await page.locator("#history-q").fill("quokka");
  // the user message (the agent also quoted it in its answer)
  const hit = page.locator("#search-results .hit", { hasText: "you ·" });
  await expect(hit).toBeVisible();
  await expect(hit.locator("mark")).toHaveText("quokka");
  await page.screenshot({ path: `${SHOT}/24-history-search.png`, animations: "disabled" });
  await hit.click();
  const target = page.locator(".row.user", { hasText: "the quokka migration plan" });
  await expect(target).toBeVisible();
  await expect(target).toHaveClass(/\bflash\b/);
  await expect(target).toBeInViewport();
  await page.locator("#history-q").press("Escape");
  await expect(page.locator("#search-bar")).toHaveCount(0);

  // compaction at 80% of the window: a divider, not a modal; it opens to the summary
  await page.locator("#input").fill("fast fill the context");
  await page.locator("#input").press("Enter");
  const divider = page.locator(".row.compaction");
  // the jump above left the view at the top; the divider is the newest row, at the bottom
  // (the virtualized log only mounts rows near the viewport)
  await page.locator("#log-wrap").evaluate((w) => (w.scrollTop = w.scrollHeight));
  await expect(divider).toBeVisible();
  await expect(divider).toContainText(/Context compacted · .* · \d+ earlier turns summarized/);
  await expect(page.locator("dialog[open]")).toHaveCount(0);
  await divider.locator(".divider").click();
  await expect(divider.locator(".summary pre")).toContainText("the quokka migration plan");
  await page.screenshot({ path: `${SHOT}/25-compaction.png`, animations: "disabled" });
  // the meter dropped with the new working context
  await expect(page.locator("#ctx-meter")).not.toHaveClass(/\b(warn|hot)\b/);
  // the next message goes to a new session that starts from the summary and the recent turns
  await page.locator("#input").fill("fast echo hello again");
  await page.locator("#input").press("Enter");
  await expect(page.locator(".row.text", { hasText: "Summary of earlier turns" })).toBeVisible();
});

// Every agent works in its own folder (PROJECTS_DIR=/tmp/projects in the container).
test("agent folders: new project, worktrees, last project, one owner", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Folder test" });
  await expect(page.locator("#head-cwd")).toHaveAttribute("data-path", "/tmp/projects/folder-test");
  await expect(page.locator("#head-branch")).toBeVisible();

  // a child: a worktree of the parent's folder on its own branch
  await newAgent(page, { title: "Child folder", child: true });
  await expect(page.locator("#head-cwd")).toHaveAttribute("data-path", /^\/tmp\/projects\/folder-test-worktrees\/a\d+-child-folder$/);
  await expect(page.locator("#head-branch")).toHaveText(/^agent\/a\d+-child-folder$/);

  // a top-level agent on an existing project gets its own worktree; the folder is remembered
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill("On project");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.locator('[name="cwd"]').fill("/tmp/projects/folder-test");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("On project");
  await expect(page.locator("#head-cwd")).toHaveAttribute("data-path", /^\/tmp\/projects\/folder-test-worktrees\/a\d+-on-project$/);

  // the dialog remembers the project; a second agent on it gets another worktree, never the folder itself
  await page.locator("#btn-new").click();
  await expect(dlg.locator('[name="cwd"]')).toHaveValue("/tmp/projects/folder-test");
  await expect(dlg.locator('[name="worktree"]')).toHaveCount(0);
  await dlg.locator('[name="title"]').fill("Second on project");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue("Second on project");
  await expect(page.locator("#head-cwd")).toHaveAttribute("data-path", /^\/tmp\/projects\/folder-test-worktrees\/a\d+-second-on-project$/);
});

// UI pass: a long markdown answer, a multi-line draft, the rail, the tree context menu
// (mouse and keyboard), the same transcript in a light and a dark preset, and the New
// dialog's model select. Mostly screenshots; the menu and the select are asserted.
test("ui pass: long answer, composer draft, rail, context menu, model select", async ({ page }) => {
  await page.goto("/");
  await newAgent(page, { title: "Readability", prompt: "long answer with tools", mode: "auto" });
  await expect(page.locator("#head-status")).toHaveText("idle", { timeout: 30_000 });
  await page.screenshot({ path: `${SHOT}/14-long-answer.png`, animations: "disabled" });
  const input = page.locator("#input");
  await input.fill(["First line of a longer message to the agent", "a second line", "and a third one"].join("\n"));
  await input.focus();
  await page.screenshot({ path: `${SHOT}/15-composer-draft.png`, animations: "disabled" });
  await input.fill("");
  if (!(await page.locator("#rail").isVisible())) await page.locator("#btn-rail").click();
  await page.locator("#rail-tab-profile").click();
  await page.screenshot({ path: `${SHOT}/16-rail-open.png`, animations: "disabled" });
  await page.locator("#btn-rail").click();
  await expect(page.locator("#rail")).toBeHidden();

  // right-click opens the menu; Escape closes it and returns focus to the row
  const row = treeNode(page, "Readability");
  await row.click({ button: "right" });
  const menu = page.locator(".menu[role=menu]");
  await expect(menu).toBeVisible();
  // A new agent joins the end of its project or No project. The order actions
  // depend on peers left by previous tests in the same console.
  const hasPeer = await row.evaluate(el => !!el.closest(".tl")?.previousElementSibling?.matches(".tl"));
  await expect(menu.getByRole("menuitem", { name: "Move up" })).toHaveCount(hasPeer ? 1 : 0);
  await expect(menu.getByRole("menuitem", { name: "Move down" })).toHaveCount(0);
  await expect(menu.getByRole("menuitem")).toHaveCount(hasPeer ? 9 : 8);
  await expect(menu.getByRole("menuitem", { name: /main bot/ })).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Move to project" })).toBeVisible();
  await page.screenshot({ path: `${SHOT}/17-context-menu.png`, animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(row).toBeFocused();
  // keyboard: Shift+F10 on the focused row, arrows move, Enter runs the item
  await page.keyboard.press("Shift+F10");
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem").first()).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(menu.getByRole("menuitem").last()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await row.click({ button: "right" });
  await menu.getByRole("menuitem", { name: "Switch to ask mode" }).click();
  await expect(page.locator("#btn-mode")).toContainText("ask");
  await expect(menu).toBeHidden();

  await input.fill("/theme github-light");
  await input.press("Enter");
  await page.screenshot({ path: `${SHOT}/18-long-answer-light.png`, animations: "disabled" });
  await input.fill("/theme tokyo-night");
  await input.press("Enter");
  await page.screenshot({ path: `${SHOT}/19-long-answer-tokyo.png`, animations: "disabled" });

  // the New dialog: the model field is a select with every model of the engine
  await page.keyboard.press("Control+n");
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="engine"]').selectOption("mock");
  await expect(dlg.locator('select[name="model"] option')).toHaveCount(2);
  await expect(dlg.locator('[name="model"]')).toHaveValue("mock-1");
  await page.screenshot({ path: `${SHOT}/20-new-dialog.png`, animations: "disabled" });
  await page.keyboard.press("Escape");
  await input.fill("/theme github-light");
  await input.press("Enter");

  // the slash menu and the Settings dialog
  await input.fill("/");
  await expect(page.locator("#slash-menu")).toBeVisible();
  await page.screenshot({ path: `${SHOT}/21-slash-menu.png`, animations: "disabled" });
  await input.press("Escape");
  await input.fill("");
  await page.locator("#btn-settings").click();
  await expect(page.locator("#dlg-settings")).toBeVisible();
  await page.screenshot({ path: `${SHOT}/22-settings.png`, animations: "disabled" });
  await page.keyboard.press("Escape");
});

// Settings > New agents: default engine, model and effort feed the New dialog and persist.
// Runs last: it changes the server-wide default (restores the effort at the end).
// B21: deterministic. Each save is awaited (the server answers a settings change with a
// hello), the dialog opens only after the reloaded page has its hello, and the settings
// are put back as they were even when an assertion fails, so no later test sees them.
test("settings: new agent defaults", async ({ page }) => {
  // every frame from every socket of this page, from the moment it opens
  let frames: string[] = [];
  page.on("websocket", (ws) => ws.on("framereceived", (f) => typeof f.payload === "string" && frames.push(f.payload)));
  const helloWith = (...needles: string[]) =>
    expect.poll(() => frames.some((p) => p.includes('"type":"hello"') && needles.every((n) => p.includes(n))), { timeout: 15_000 }).toBe(true);
  await page.goto("/");
  await helloWith();
  await page.locator("#btn-settings").click();
  const mode = page.locator("#set-default-mode");
  const previousMode = await mode.inputValue();
  await mode.selectOption("fixed");
  const before = {
    engine: await page.locator("#set-default-engine").inputValue(),
    model: await page.locator("#set-default-model").inputValue(),
    effort: await page.locator("#set-default-effort").inputValue(),
  };
  /** Sets the three defaults in the open Settings dialog and waits until the server saved them. */
  const setDefaults = async (v: { engine: string; model: string; effort: string }, targetMode = "fixed") => {
    frames = [];
    await mode.selectOption("fixed");
    // a value the select does not offer (the default engine may not be installed here) is left alone
    const pick = async (sel: string, value: string) => value && (await page.locator(sel).selectOption(value, { timeout: 5_000 }));
    await pick("#set-default-engine", v.engine);
    await pick("#set-default-model", v.model);
    await pick("#set-default-effort", v.effort);
    await mode.selectOption(targetMode);
    await page.getByRole("button", { name: "Done", exact: true }).click();
    await helloWith(...[`"fixed_default":${targetMode === "fixed"}`, `"default_engine":"${v.engine}"`, `"default_model":"${v.model}"`, `"default_effort":"${v.effort}"`].filter((n) => !n.includes('""')));
  };
  try {
    await setDefaults({ engine: "mock", model: "mock-fast", effort: "low" });
    frames = [];
    await page.reload();
    await helloWith('"default_effort":"low"');
    // the dialog reads the defaults when it opens: the hello frame can reach the page a
    // moment before the app has applied it, so open it again until it has
    const dlg = page.locator("#dlg-new");
    await expect(async () => {
      if (await dlg.isVisible()) await page.keyboard.press("Escape");
      await page.keyboard.press("Control+n");
      await expect(dlg.locator('[name="engine"]')).toHaveValue("mock", { timeout: 1_000 });
      await expect(dlg.locator('[name="model"]')).toHaveValue("mock-fast", { timeout: 1_000 });
      await expect(dlg.locator('[name="effort"]')).toHaveValue("low", { timeout: 1_000 });
    }).toPass({ timeout: 15_000 });
    await dlg.locator('[name="title"]').fill("Defaults used");
    await dlg.getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-model")).toContainText("mock-fast");
    await expect(page.locator("#head-effort")).toContainText("Low");

    // A one-off override records a successful launch without changing fixed mode.
    await page.locator("#btn-new").click();
    await dlg.locator('[name="model"]').selectOption("mock-1");
    await dlg.locator('[name="title"]').fill("One-off");
    await dlg.getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-model")).toContainText("mock-1");
    await page.locator("#btn-new").click();
    await expect(dlg.locator('[name="model"]')).toHaveValue("mock-fast");
    await page.keyboard.press("Escape");
    await page.locator("#btn-settings").click();
    frames = [];
    await mode.selectOption("auto");
    await helloWith('"fixed_default":false');
    await page.reload();
    await page.locator("#btn-new-section").click();
    const field = page.locator("#tree .new-section .sec-input");
    await field.fill("Defaults section");
    await field.press("Enter");
    await page.locator(".sec-name", { hasText: "Defaults section" }).hover();
    await page.getByRole("button", { name: "New agent in Defaults section", exact: true }).click({ timeout: 5000 });
    await expect(dlg.locator('[name="model"]')).toHaveValue("mock-1");
    await dlg.locator('[name="model"]').selectOption("mock-fast");
    await dlg.locator('[name="title"]').fill("From section");
    await dlg.getByRole("button", { name: "Start" }).click();
    await expect(page.locator("#head-model")).toContainText("mock-fast");
    await page.locator("#btn-new").click();
    await expect(dlg.locator('[name="model"]')).toHaveValue("mock-fast");
    await dlg.locator('[name="model"]').selectOption("mock-1");
    await page.keyboard.press("Escape");
    await page.reload();
    await expect(page.locator("#head-model")).toContainText("mock-fast");
    await page.locator("#btn-new").click();
    await expect(dlg.locator('[name="model"]')).toHaveValue("mock-fast");
    await page.keyboard.press("Escape");
    await page.locator(".sec-name", { hasText: "Defaults section" }).click({ button: "right" });
    await page.getByRole("menuitem", { name: /Delete project/ }).click();
    await page.locator("#confirm-ok").click();
  } finally {
    await page.keyboard.press("Escape");
    if (!(await page.locator("#set-default-effort").isVisible())) await page.locator("#btn-settings").click();
    // best effort: a failure above stays the failure reported
    await setDefaults(before, previousMode).catch(() => {});
  }
});
