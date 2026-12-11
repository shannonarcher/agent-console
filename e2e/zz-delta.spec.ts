// Screenshots of the Delta restyle, dark and
// light, at 1680x1080. Runs last (zz-) so the sidebar is full of the other specs' agents and
// nothing here shifts what they assert. A running terminal and an edit diff are injected
// through a routed socket (the mock's tools finish in milliseconds).
import { test, expect, type Page } from "@playwright/test";

const SHOT = "/tmp/results";
test.use({ viewport: { width: 1680, height: 1080 } });

const shot = (page: Page, name: string) => page.screenshot({ path: `${SHOT}/delta-${name}.png`, animations: "disabled" });
const setTheme = (page: Page, id: string) => page.evaluate((t) => document.documentElement.setAttribute("data-theme", t), id);
const currentId = (page: Page) => page.evaluate(() => new URLSearchParams(location.search).get("chat")!);

async function newAgent(page: Page, o: { title: string; prompt?: string; mode?: "auto" | "ask"; cwd?: string }) {
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await expect(dlg).toBeVisible();
  await dlg.locator('[name="title"]').fill(o.title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  if (o.mode) await dlg.locator('[name="mode"]').selectOption(o.mode);
  if (o.cwd) await dlg.locator('[name="cwd"]').fill(o.cwd);
  if (o.prompt) await dlg.locator('[name="prompt"]').fill(o.prompt);
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(dlg).toBeHidden();
  await expect(page.locator("#head-title")).toHaveValue(o.title);
}

/** Dark, then the same frame in Delta Light. */
async function both(page: Page, name: string) {
  await setTheme(page, "delta-dark");
  await shot(page, `${name}-dark`);
  await setTheme(page, "delta-light");
  await shot(page, `${name}-light`);
  await setTheme(page, "delta-dark");
}

test("Delta screenshots: thread, tools, terminal, cards, composer, panes, dialogs", async ({ page }) => {
  let route: { send: (m: string) => void } | null = null;
  let server: { send: (m: string) => void } | null = null;
  await page.routeWebSocket(/\/ws$/, (ws) => {
    server = ws.connectToServer();
    route = ws;
  });
  await page.goto("/");
  await setTheme(page, "delta-dark");

  // Fewer one-agent folders: the earlier specs leave an agent per project behind. Delete the
  // ones alone in their folder (no other spec runs after this one); folders with nesting stay.
  await expect(page.locator("#tree-projects .project").first()).toBeVisible();
  const lone = await page.$$eval("#tree-projects .project", (ps) =>
    ps.flatMap((p) => {
      const ids = [...p.querySelectorAll<HTMLElement>(".node[data-id]")].map((n) => n.dataset.id!);
      return ids.length === 1 ? ids : [];
    }),
  );
  const folders = await page.locator("#tree-projects .project").count();
  for (const node of lone) server!.send(JSON.stringify({ op: "delete", node }));
  await expect(page.locator("#tree-projects .project")).toHaveCount(folders - lone.length);
  const WEB = "/tmp/projects/update-base-ui-version";

  // a thread with tool calls and an approval, in ask mode
  await newAgent(page, { title: "Update Base UI version", mode: "ask", prompt: "run tools then approve" });
  const pending = page.locator(".card.approval:not(.decided)");
  await expect(pending).toBeVisible({ timeout: 30_000 });
  await both(page, "approval-pending");
  await pending.getByRole("button", { name: "Allow", exact: true }).click();
  await expect(page.locator(".card.decided")).toContainText("Allowed by you");
  await expect(page.locator("#head-status")).toHaveText("idle", { timeout: 30_000 });
  await both(page, "thread");
  await both(page, "approval-resolved");

  // the tool summary, expanded
  await page.locator(".row.toolgroup .sum").first().click();
  await expect(page.locator(".row.toolgroup.open")).toBeVisible();
  await both(page, "toolcalls-expanded");

  // the composer's slash menu
  await page.locator("#input").fill("/");
  await expect(page.locator("#slash-menu")).toBeVisible();
  await both(page, "slash-menu");
  await page.locator("#input").fill("");

  // a hard-deny card (auto mode still asks)
  await newAgent(page, { title: "Clean the build", cwd: WEB, mode: "auto", prompt: "danger" });
  await expect(page.locator(".card.approval.hard")).toBeVisible({ timeout: 30_000 });
  await both(page, "hard-deny");
  await page.locator(".card.approval.hard").getByRole("button", { name: "Deny" }).click();

  // a question card
  await newAgent(page, { title: "Pick a colour", cwd: WEB, mode: "auto", prompt: "ask me something" });
  await expect(page.locator(".card.question:not(.decided)")).toBeVisible({ timeout: 30_000 });
  await page.locator(".card.question .opt").first().click();
  await both(page, "question");
  await page.getByRole("button", { name: "Submit" }).click();
  await expect(page.locator(".card.question.decided")).toBeVisible();

  // a running terminal and an edit's diff, injected (the mock's tools are instant)
  await newAgent(page, { title: "Install and build", cwd: WEB, mode: "auto", prompt: "fast hello" });
  await expect(page.locator("#head-status")).toHaveText("idle", { timeout: 30_000 });
  const id = await currentId(page);
  const send = (m: object) => route!.send(JSON.stringify(m));
  const out = [
    ...Array.from({ length: 24 }, (_, i) => `Progress: resolved ${i * 40}, reused ${i * 38}, downloaded ${i}, added ${i}`),
    "√ Lockfile passes supply-chain policies (verified 7s ago)",
    "Lockfile is up to date, resolution step is skipped",
    "Packages: +10 -10",
    "++++++++++----------",
    "Progress: resolved 10, reused 10, downloaded 0, added 7, done",
    "Done in 622ms using bun v1.4.4",
  ].join("\n");
  send({ type: "event", node: id, event: { seq: 900001, kind: "text", text: "Updating `@base-ui/react` from **1.6.0** to **1.8.0** in [package.json](https://example.com), then a clean install:" } });
  send({
    type: "event", node: id,
    event: { seq: 900002, kind: "tool_call", name: "Edit", toolKind: "edit", title: "/tmp/projects/web/package.json", status: "done", input: { file_path: "/tmp/projects/web/package.json", old_string: '    "@base-ui/react": "^1.6.0",\n    "astro": "^7.0.4",', new_string: '    "@base-ui/react": "^1.8.0",\n    "astro": "^7.3.2",' }, output: "Updated package.json" },
  });
  send({ type: "turn", node: id, state: "start" });
  send({ type: "event", node: id, event: { seq: 900003, kind: "tool_call", name: "Bash", toolKind: "execute", title: "bun install --frozen-lockfile && bun run build", status: "running", input: { command: "bun install --frozen-lockfile && bun run build" }, output: out } });
  await expect(page.locator(".row.tool.term.running")).toBeVisible();
  await page.locator(".row.tool.k-edit .tool-line").click();
  await expect(page.locator(".diff")).toBeVisible();
  await both(page, "running-terminal");
  send({ type: "turn", node: id, state: "end" });

  // the right rail: profile, routines, skills
  await page.locator("#btn-rail").click();
  await expect(page.locator("#rail")).toBeVisible();
  await page.locator("#rail-tab-profile").click();
  await both(page, "rail-profile");
  await page.locator("#rail-tab-routines").click();
  await both(page, "rail-routines");
  await page.locator("#rail-tab-skills").click();
  await both(page, "rail-skills");
  await page.locator("#rail-close").click();

  // settings
  await page.locator("#btn-settings").click();
  await expect(page.locator("#dlg-settings")).toBeVisible();
  await both(page, "settings");
  await page.getByRole("button", { name: "Done", exact: true }).click();

  // the new-agent dialog
  await page.locator("#btn-new").click();
  await expect(page.locator("#dlg-new")).toBeVisible();
  await both(page, "new-agent-dialog");
  await page.keyboard.press("Escape");

  // the command palette
  await page.keyboard.press("Control+k");
  await expect(page.locator("#dlg-palette")).toBeVisible();
  await page.locator("#palette-q").fill("upd");
  await both(page, "palette");
  await page.keyboard.press("Escape");

  // a row's context menu
  await page.locator("#tree .node", { hasText: "Pick a colour" }).click({ button: "right" });
  await expect(page.getByRole("menuitem").first()).toBeVisible();
  await both(page, "context-menu");
  await page.keyboard.press("Escape");

  // archive: one agent archived, the group opened (month subgroups, muted rows)
  await page.locator("#tree .node", { hasText: "Clean the build" }).click();
  await page.locator("#btn-agent-menu").click();
  await page.locator("#btn-archive").click();
  const title = page.locator(".tree-group-title", { hasText: "Archived" });
  await expect(title).toBeVisible();
  if (!(await page.locator("#archived-list").isVisible())) await title.click();
  await expect(page.locator("#archived-list .node").first()).toBeVisible();
  await page.locator("#tree .node", { hasText: "Update Base UI version" }).click();
  await both(page, "archive");
});
