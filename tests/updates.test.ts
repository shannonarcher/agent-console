// Settings > Updates and the update card helpers (web/src/updates.ts).
import { describe, expect, test } from "bun:test";
import { buildLine, cardHeadline, statusText } from "../web/src/updates";
import type { UpdateStatus } from "../web/src/types";

const DATE = Date.UTC(2026, 11, 8, 12) / 1000;

describe("updates", () => {
  test("a build in one line", () => {
    expect(buildLine({ version: "0.1.0", commit: "abc1234", channel: "nightly", date: DATE })).toMatch(/^Nightly v0\.1\.0 · Dec 8, 2026 · abc1234$/);
    expect(buildLine({ version: "0.2.0", commit: "abc1234", channel: "stable", date: DATE })).toMatch(/^Stable v0\.2\.0 · Dec 8, 2026 · abc1234$/);
    expect(buildLine({ version: "0.1.0", commit: "abc1234", channel: "dev", date: 0 })).toBe("Local build v0.1.0 · abc1234");
    expect(buildLine(undefined)).toBe("");
  });

  test("card headlines", () => {
    expect(cardHeadline({ state: "updated", to: "nightly 2026-12-08 (abc1234)", count: 3 })).toBe("Updated to nightly 2026-12-08, 3 changes");
    expect(cardHeadline({ state: "updated", to: "v0.2.0 (abc1234)", count: 1 })).toBe("Updated to v0.2.0, 1 change");
    expect(cardHeadline({ state: "rolled_back", to: "nightly 2026-12-09 (bad0000)" })).toBe("Update to nightly 2026-12-09 rolled back");
    expect(cardHeadline({ state: "waiting", to: "nightly 2026-12-09 (bad0000)" })).toBe("Update to nightly 2026-12-09 is waiting");
    expect(cardHeadline({ state: "restarted", how: "restart", to: "v0.2.0 (abc1234)" })).toBe("Restarted v0.2.0");
    expect(cardHeadline({ state: "failed", how: "restart" })).toBe("Restart failed");
    expect(cardHeadline({ state: "error" })).toBe("Update check failed");
  });

  test("status text", () => {
    const s = { status: "idle", message: "" } as UpdateStatus;
    expect(statusText(null)).toBe("");
    expect(statusText(s)).toBe("Not checked yet");
    expect(statusText({ ...s, status: "up_to_date" })).toBe("up to date");
    expect(statusText({ ...s, status: "available", message: "nightly is available" })).toBe("nightly is available");
  });
});
