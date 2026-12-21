import { expect, test } from "bun:test";
import { countdown, duration, quotaStatus, ringWindow } from "../web/src/quota";
import type { QuotaSnapshot } from "../web/src/types";

const now = 1_800_000_000_000;
const usage: QuotaSnapshot = {
  checkedAt: now, allowed: null,
  pools: [{ label: "Codex", primary: { minutes: 300, used: 42, reset: now + 90_000 }, secondary: null }],
};

test("local countdown never reports recovery or a negative time at rollover", () => {
  expect(countdown(null, now)).toBeNull();
  expect(countdown(now, now)).toBeNull();
  expect(countdown(now - 10, now)).toBeNull();
  expect(countdown(now + 450, now)).toBe("1s");
  expect(countdown(now + 90_000, now)).toBe("1m 30s");
  expect(countdown(now + 7_200_000, now)).toBe("2h 0m");
  expect(countdown(now + 90_000_000, now)).toBe("1d 1h");
});

test("only display durations that Codex reported", () => {
  const w = usage.pools[0].primary!;
  expect(duration(w, "Primary")).toBe("5-hour");
  expect(duration({ ...w, minutes: null }, "Secondary")).toBe("Secondary");
  expect(duration({ ...w, minutes: 10080 }, "Primary")).toBe("Weekly");
  expect(duration({ ...w, minutes: 10080 }, "Secondary")).toBe("Weekly");
});

test("an account snapshot cannot masquerade as live while disconnected or stale", () => {
  expect(quotaStatus(usage, true, now, true)).toBe("");
  expect(quotaStatus(usage, true, now + 370_000, true)).toBe("Stale");
  expect(quotaStatus(usage, false, now, true)).toBe("Offline");
  expect(quotaStatus(null, true, now, true)).toBe("Checking");
  expect(quotaStatus(null, true, now, false)).toBe("Unavailable");
  expect(quotaStatus({ ...usage, pools: [] }, true, now, true)).toBe("Unavailable");
});

test("the ring uses the highest live window of the first pool only", () => {
  const w = usage.pools[0].primary!;
  const weekly = { used: 25, minutes: 10080, reset: null };
  const data = { ...usage, pools: [
    { label: "Gemini Models", primary: { ...w, used: 0 }, secondary: weekly },
    { label: "Other", primary: { ...w, used: 100 }, secondary: null },
  ] };
  expect(ringWindow(data, now)).toBe(weekly);
  data.pools[0].primary.used = 100;
  expect(ringWindow(data, now)?.used).toBe(100);
  expect(ringWindow(data, now + 90_000)).toBe(weekly);
  weekly.used = 101;
  expect(ringWindow(data, now + 90_000)).toBeUndefined();
  data.pools[0].primary.used = 0;
  expect(ringWindow(data, now)?.used).toBe(0);
  expect(ringWindow(null, now)).toBeUndefined();
});
