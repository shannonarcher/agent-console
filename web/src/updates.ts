// Settings > Updates and the update card, the pure parts (bun tests them).
import type { Build, UpdateStatus } from "./types";

export const CHANNEL_LABEL: Record<string, string> = { stable: "Stable", nightly: "Nightly", dev: "Local build" };

/** "Nightly · Dec 8, 2026 · abc1234" */
export function buildLine(b: Build | undefined): string {
  if (!b) return "";
  const day = b.date ? new Date(b.date * 1000).toLocaleDateString([], { month: "short", day: "numeric", year: "numeric" }) : "";
  const ch = CHANNEL_LABEL[b.channel] ?? b.channel;
  return [b.version ? `${ch} v${b.version.replace(/^v/, "")}` : ch, day, b.commit].filter(Boolean).join(" · ");
}

/** What the status row says. */
export function statusText(s: UpdateStatus | null): string {
  if (!s) return "";
  if (s.message) return s.message;
  return s.status === "idle" ? "Not checked yet" : s.status.replace(/_/g, " ");
}

/** The update card's headline: "Updated to nightly 2026-12-08, 3 changes". */
export function cardHeadline(ev: Record<string, unknown>): string {
  const to = String(ev.to ?? "").replace(/ \([0-9a-f]+\)$/, "");
  const n = Number(ev.count ?? 0);
  if (ev.how === "restart") return ev.state === "restarted" ? `Restarted ${to}` : "Restart failed";
  switch (ev.state) {
    case "updated":
      return `Updated to ${to}${n ? `, ${n} change${n === 1 ? "" : "s"}` : ""}`;
    case "rolled_back":
      return `Update to ${to} rolled back`;
    case "failed":
      return `Update to ${to} failed`;
    case "waiting":
      return `Update to ${to} is waiting`;
    default:
      return "Update check failed";
  }
}
