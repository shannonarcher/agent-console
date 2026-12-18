// Standing doc: the strip pinned under an agent's chat head. The agent fills it over MCP
// (links, actions, notes) and every change appears live; links open in a new tab; an action
// the agent added asks for confirmation before its first run, then streams its output; a
// long-running one can be stopped; the user can edit the doc by hand; it survives a reload;
// a command that would kill a protected port is refused.
import { test, expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";

const SHOT = "/tmp/results";
const STATE = process.env.STATE_DIR ?? "/tmp/state";

async function mcp(caller: string, tool: string, args: Record<string, unknown>) {
  const token = readFileSync(STATE + "/mcp-token", "utf8").trim();
  const r = await fetch("http://127.0.0.1:" + (process.env.PORT ?? 4810) + "/mcp", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: "Bearer " + token, "x-console-node": caller },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
  });
  const j = await r.json();
  const text = j.result.content[0].text;
  if (j.result.isError) throw new Error(text);
  return JSON.parse(text);
}

async function newAgent(page: Page, title: string): Promise<string> {
  await page.goto("/");
  await page.locator("#btn-new").click();
  const dlg = page.locator("#dlg-new");
  await dlg.locator('[name="title"]').fill(title);
  await dlg.locator('[name="engine"]').selectOption("mock");
  await dlg.getByRole("button", { name: "Start" }).click();
  await expect(page.locator("#head-title")).toHaveValue(title);
  await page.evaluate(() => document.documentElement.setAttribute("data-theme", "delta-dark"));
  return new URL(page.url()).searchParams.get("chat")!;
}

test("standing doc: pinned links, confirmed actions with output and stop, editing, reload", async ({ page }) => {
  const id = await newAgent(page, "Demo Game dev");
  const strip = page.locator("#pin-strip");
  await expect(strip).toHaveCount(0);

  // the agent records its previews, its actions and a note
  await mcp(id, "standing_doc", { op: "upsert_link", label: "Local preview", url: "localhost:5173" });
  await expect(strip.locator(".pin-link")).toHaveCount(1);
  await mcp(id, "standing_doc", { op: "upsert_link", label: "Vercel preview", url: "dead-air-git-teaser.vercel.app" });
  await mcp(id, "standing_doc", { op: "upsert_action", label: "Start game", command: "echo booting; echo pinned-ok" });
  await mcp(id, "standing_doc", { op: "upsert_action", label: "Dev server", command: "echo listening on 5180; sleep 30" });
  await mcp(id, "standing_doc", { op: "set_notes", notes: "**Teaser build**: target/teaser/release.\n\n- Start game runs the walk build\n- Dev server serves the web preview" });
  const local = strip.locator('.pin-link[data-link="l1"]');
  await expect(local).toHaveAttribute("href", "http://localhost:5173");
  await expect(local).toHaveAttribute("target", "_blank");
  await expect(strip.locator(".pin-link")).toHaveCount(2);
  await expect(strip.locator(".pin-action")).toHaveCount(2);
  await expect(strip.locator(".pin-action.untrusted")).toHaveCount(2);
  await strip.screenshot({ path: SHOT + "/pin-strip.png" });

  // refused: an action that would kill a protected port
  await expect(mcp(id, "standing_doc", { op: "upsert_action", label: "Free port", command: "npx kill-port 4833" })).rejects.toThrow(/refused/);

  // the agent's action asks first, then runs and streams its output
  await strip.locator('[data-action="x1"] .pin-action').click();
  const confirm = page.locator("#dlg-doc-confirm");
  await expect(confirm).toBeVisible();
  await expect(confirm.locator(".doc-cmd")).toHaveText("echo booting; echo pinned-ok");
  await page.screenshot({ path: SHOT + "/pin-confirm.png" });
  await confirm.locator("#doc-confirm-ok").click();
  const out = page.locator("#pin-output");
  await expect(out.locator(".pin-out")).toContainText("pinned-ok");
  await expect(out.locator(".pin-out-state")).toHaveText(/exited · exit 0/);
  await expect(strip.locator('[data-action="x1"] .pin-action')).not.toHaveClass(/untrusted/);
  await page.screenshot({ path: SHOT + "/pin-output.png" });

  // confirmed once: it runs again without asking
  await out.getByRole("button", { name: "Run" }).click();
  await expect(confirm).toBeHidden();
  await expect(out.locator(".pin-out-state")).toHaveText(/exited/);

  // a long-running action shows as running with a stop button
  await strip.locator('[data-action="x2"] .pin-action').click();
  await confirm.locator("#doc-confirm-ok").click();
  await expect(strip.locator('[data-action="x2"] .pin-action')).toHaveClass(/running/);
  await expect(out.locator(".pin-out")).toContainText("listening on 5180");
  await page.screenshot({ path: SHOT + "/pin-running.png" });
  await strip.locator('[data-action="x2"] .pin-stop').click();
  await expect(strip.locator('[data-action="x2"] .pin-action')).toHaveClass(/stopped/);
  await expect(strip.locator(".pin-stop")).toHaveCount(0);

  // notes render as Markdown
  await strip.locator("#pin-notes").click();
  await expect(strip.locator(".pin-notes b")).toHaveText("Teaser build");
  await page.screenshot({ path: SHOT + "/pin-notes.png" });

  // the user edits the doc by hand: a new link and a new action of their own (trusted)
  await strip.locator("#pin-edit").click();
  const ed = page.locator("#pin-editor");
  await expect(ed).toBeVisible();
  await ed.locator("#pin-add-link").click();
  await ed.locator(".pin-erow.link").last().locator('[aria-label="Link label"]').fill("Itch page");
  await ed.locator(".pin-erow.link").last().locator('[aria-label="Link url"]').fill("https://example.com/dead-air");
  await ed.locator("#pin-add-action").click();
  await ed.locator(".pin-erow.action").last().locator('[aria-label="Action label"]').fill("Run tests");
  await ed.locator(".pin-erow.action").last().locator('[aria-label="Action command"]').fill("echo tests-ok");
  await page.screenshot({ path: SHOT + "/pin-editor.png" });
  await ed.locator("#pin-save").click();
  await expect(strip.locator(".pin-link")).toHaveCount(3);
  await expect(strip.locator(".pin-action")).toHaveCount(3);
  await strip.locator(".pin-action", { hasText: "Run tests" }).click();
  await expect(confirm).toBeHidden();
  await expect(out.locator(".pin-out")).toContainText("tests-ok");

  // saved with the console's state: still pinned after a reload, last runs included
  await page.reload();
  await expect(page.locator("#pin-strip .pin-link")).toHaveCount(3);
  await expect(page.locator('#pin-strip [data-action="x2"] .pin-action')).toHaveClass(/stopped/);

  // another agent has its own (empty) doc: no strip there
  await newAgent(page, "Other agent");
  await expect(page.locator("#pin-strip")).toHaveCount(0);
  await page.locator("#btn-doc").click();
  await expect(page.locator("#pin-editor")).toBeVisible();
});
