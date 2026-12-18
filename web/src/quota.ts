import type { CodexUsage, QuotaWindow } from "./types";

export function countdown(reset: number | null, now: number) {
  if (!reset || reset <= now) return null;
  const seconds = Math.ceil((reset - now) / 1000);
  if (seconds < 60) return `${seconds}s`;
  const mins = Math.floor(seconds / 60);
  if (mins < 60) return `${mins}m ${seconds % 60}s`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ${mins % 60}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

export function duration(w: QuotaWindow, slot: string) {
  const m = w.minutes;
  if (!m) return slot;
  if (m === 10080) return "Weekly";
  if (m === 1440) return "Daily";
  if (m % 1440 === 0) return `${m / 1440}-day`;
  return m % 60 === 0 ? `${m / 60}-hour` : `${m}-minute`;
}

export function quotaStatus(data: CodexUsage | null, online: boolean, now: number, installed: boolean) {
  if (!online) return "Offline";
  if (!installed) return "Unavailable";
  if (!data) return "Checking";
  if (!data.pools.length) return "Unavailable";
  if (now - data.checkedAt > 360_000 || data.checkedAt - now > 60_000) return "Stale";
  return "";
}
