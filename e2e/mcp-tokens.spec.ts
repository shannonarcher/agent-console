import { test, expect } from "@playwright/test";
import { readFileSync } from "node:fs";

// Only run against the container's ephemeral mock console. Never record the reveal.
test.use({ trace: "off", screenshot: "off", video: "off" });
test("Settings creates a one-time external credential and revokes it", async ({ page, context, baseURL }) => {
  test.skip(process.env.SERVER !== "rust" || process.env.STATE_DIR !== "/tmp/state" ||
    process.env.ENGINES !== "mock" || baseURL !== "http://127.0.0.1:4810", "isolated Rust fixture only");
  const internal = readFileSync("/tmp/state/mcp-token", "utf8").trim();
  const frames: string[] = [];
  page.on("websocket", (socket) => {
    socket.on("framesent", (frame) => frames.push(String(frame.payload)));
    socket.on("framereceived", (frame) => frames.push(String(frame.payload)));
  });
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/");
  const section = page.locator("#set-mcp");
  const open = async () => {
    await page.locator("#btn-settings").click();
    await page.locator('[data-sec="set-mcp"]').click();
    await expect(section).toContainText(baseURL + "/mcp");
    await expect(section).toContainText("Bearer <YOUR_TOKEN>");
  };
  await open();
  const field = section.getByLabel("New MCP token");
  await expect(field).toHaveCount(0);
  const create = section.getByRole("button", { name: "Generate token" });
  await expect(create).toBeDisabled();
  await section.getByLabel("Client name").fill("Editor");
  const response = page.waitForResponse((r) => r.url().endsWith("/admin/mcp-tokens") &&
    r.request().postDataJSON().op === "create");
  await create.click();
  expect((await response).headers()["cache-control"]).toContain("no-store");
  const token = await field.inputValue();
  expect(token.startsWith("acm_") && token.length === 47 && token !== internal).toBe(true);
  await section.getByRole("button", { name: "Copy" }).click();
  expect(await page.evaluate(() => navigator.clipboard.readText()) === token).toBe(true);
  await page.evaluate(() => navigator.clipboard.writeText(""));
  await page.keyboard.press("Escape");
  await expect(field).toHaveCount(0);
  await open();
  await expect(section).toContainText("Editor");
  await expect(field).toHaveCount(0);
  await page.reload();
  await open();
  await expect(section).toContainText("Editor");
  await expect(field).toHaveCount(0);
  const rpc = async (key: string, method = "initialize", extra: Record<string, string> = {}) => {
    // Do not put credential-bearing API requests in Playwright diagnostics.
    const r = await fetch(baseURL + "/mcp", {
      method: "POST", headers: { Authorization: "Bearer " + key, "Content-Type": "application/json", ...extra },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params: method === "initialize" ?
        { protocolVersion: "2025-06-18" } : { name: "list_agents", arguments: {} } }),
    });
    return { status: r.status, result: r.ok ? (await r.json()).result : null };
  };
  expect((await rpc(token)).result.protocolVersion).toBe("2025-06-18");
  const call = await rpc(token, "tools/call");
  expect(call.result.isError).toBe(false);
  expect(JSON.parse(call.result.content[0].text).you).toBeNull();
  expect((await rpc("acm_" + "0".repeat(43))).status).toBe(401);
  expect((await rpc(token, "tools/call", { "X-Console-Node": "a1" })).status).toBe(403);
  expect((await rpc(token, "initialize", { Origin: baseURL! })).status).toBe(403);
  expect((await rpc(token, "initialize", { "X-Forwarded-For": "100.64.1.1" })).status).toBe(401);
  const list = await page.evaluate(async () => {
    const options = { method: "POST", mode: "same-origin" as const, body: JSON.stringify({ op: "list" }) };
    const headers = { "Content-Type": "application/json" };
    const url = "/admin/mcp-tokens";
    const blocked = await fetch(url, { ...options, headers });
    const allowed = await fetch(url, { ...options, headers: { ...headers, "X-Console-Tokens": "1" } });
    return { blocked: blocked.status, data: await allowed.json(), storage: JSON.stringify([localStorage, sessionStorage]) };
  });
  expect(list.blocked).toBe(403);
  expect(Object.keys(list.data.tokens[0]).sort()).toEqual(["created", "id", "name"]);
  const visible = JSON.stringify([list, frames, await page.content()]);
  expect(visible.includes(token) || visible.includes(internal)).toBe(false);
  expect(readFileSync("/tmp/state/mcp-clients.sqlite3").includes(token)).toBe(false);
  await section.getByText("Revoke", { exact: true }).click();
  await section.getByText("Cancel", { exact: true }).click();
  expect((await rpc(token)).status).toBe(200);
  await section.getByText("Revoke", { exact: true }).click();
  await section.getByText("Confirm revoke").click();
  await expect(section).not.toContainText("Editor");
  expect((await rpc(token)).status).toBe(401);
  expect((await rpc(internal)).status).toBe(200);
  expect(readFileSync("/tmp/state/mcp-token", "utf8").trim() === internal).toBe(true);
});
