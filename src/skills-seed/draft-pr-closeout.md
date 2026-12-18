---
name: draft-pr-closeout
description: Close out finished coding work in your worktree as a draft pull request: checks, commit, push of your branch, draft PR with a readable title and body.
when_to_use: you are a delegated coding child and your change is done (or the brief says to open a PR)
---

You never push or open PRs by hand here: `git push` is blocked for agents. The console's
`open_draft_pr` tool does the mechanical part for you, safely, and leaves the PR as a draft.

## Before you call it

1. Re-read the brief. Is the change complete and small enough to review? If you changed
   more than the brief asked for, split or trim it first.
2. Run the checks yourself once, so the close-out does not surprise you:
   - JavaScript/TypeScript with bun: `bun run check` if the package has it, else
     `bun run lint`, `bun run typecheck`, `bun test` (whichever exist). Never `npx`.
   - Rust: `cargo test` (and `cargo clippy` if the repo uses it).
   - Work in the package folder you changed (a monorepo may keep it in a subfolder).
3. Fix what fails. If a failure is unrelated to your change and was already there, note it;
   do not fix unrelated things.
4. Look at `git diff` once more: no debug prints, no stray files, no secrets or `.env` files.

## Call open_draft_pr

- `title`: what the change does for a human, in the imperative: "Show the capital's country
  on the results screen". Never a bare number, ticket id or branch name.
- `summary`: two or three sentences: the problem and the fix.
- `changes`: bullet lines, one per meaningful change (file or behaviour).
- `follow_ups`: anything left for later, open questions, risks. "None" is fine.
- `checks`: only if the repo's checks are not the usual ones (e.g. `["bun test packages/engine"]`).
  By default the console runs the package's `check` script, else `lint`/`typecheck`/`test`.
- `dir`: the package folder to run checks in, if it is not your working folder.

The console then runs the checks, commits anything uncommitted (with your title as the
message), pushes **your agent/* branch only**, and opens a draft PR against the branch you
started from. It never pushes to or merges into main and never marks the PR ready.

## Afterwards

- If checks fail, nothing is pushed: fix and call it again. `allow_failing: true` opens the
  draft anyway with the failures in the body; use it only when the brief says so or the
  failure is pre-existing, and say why in `follow_ups`.
- If the push or `gh` fails (not signed in, no remote), the branch stays as it is. Say so
  plainly in your report; do not try tokens or other workarounds.
- Calling it again after more commits updates the same PR (title and body too).
- End your turn with a short report: the PR link, branch, what changed, check results.
