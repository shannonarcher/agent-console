// The Knowledge tab, the pure parts (bun tests them): how a proposal reads on its card, where it
// came from and where it lands, which other places it could be moved to, and a project key.
import type { Proposal } from "./types";

const clip = (s: string, n: number) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);

/** One line saying what approving the proposal would change. */
export function proposalLine(p: Proposal): string {
  if (p.kind === "doc") {
    const where = p.section ? `${p.doc} › ${p.section}` : String(p.doc);
    return p.action === "write" ? `Rewrite the ${p.doc} doc` : `Add to the ${where} doc`;
  }
  const sec = p.section ? ` in ${p.section}` : "";
  if (p.action === "remove") return `Remove${sec}`;
  if (p.action === "replace") return `Replace${sec}`;
  return `Add${sec}`;
}

/** The text the card shows under the line: the entry, or the start of a doc's text. */
export function proposalBody(p: Proposal): string {
  if (p.action === "remove") return p.old ?? "";
  return p.kind === "doc" ? clip(p.text, 600) : p.text;
}

/** "dreaming", "a write-up by fixer (claude)", or "fixer (claude)" for an agent's proposal. */
export function proposedBy(p: Proposal, titleOf: (id: string) => string | undefined): string {
  if (p.source.via === "dream") return "dreaming";
  const who = (p.source.agent && titleOf(p.source.agent)) || p.source.agent || "an agent";
  const by = p.source.engine ? `${who} (${p.source.engine})` : who;
  return p.source.via === "writeup" ? `write-up by ${by}` : by;
}

/** Where a proposal lands: a library, or the project's own knowledge. */
export function targetLabel(p: Proposal): string {
  return p.library ? `Library · ${p.library}` : `Project · ${p.project ?? ""}`;
}

/** The other places a rule could be approved into: the libraries attached to the project, and
 * the project itself when the proposal is for a library. Docs stay where they are. */
export function moveTargets(p: Proposal, attached: string[]): { target: string; label: string }[] {
  if (p.kind !== "rule") return [];
  const out = attached.filter((l) => l !== p.library).map((l) => ({ target: l, label: `Approve for ${l}` }));
  if (p.library && p.project) out.push({ target: "project", label: "Approve for the project" });
  return out;
}

/** A project's (or library's) key from what a person types ("My Project 2" -> "my-project-2"); mirrors knowledge::slug. */
export function projectKey(name: string): string {
  return name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_.]+/g, "-")
    .replace(/^[-.]+|[-.]+$/g, "");
}
