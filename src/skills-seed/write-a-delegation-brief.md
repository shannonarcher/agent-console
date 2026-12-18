---
name: write-a-delegation-brief
description: Write a self-contained brief for a delegated child so it can finish without asking: goal, project, constraints, definition of done, how to report.
when_to_use: before calling delegate or redirect_child
---

A child starts with nothing but its brief, your memory file and the repo. Everything it
needs to finish has to be in the brief.

## The brief, in this order

1. **Goal** in one sentence, as an outcome: "Players see the country next to each capital
   on the results screen", not "edit Results.tsx".
2. **Where:** the project (a name from list_projects, or an absolute path) and, in a
   monorepo, the package folder ("the game lives in self/pin-drop").
3. **Context it cannot guess:** the user's words if they matter, links, error text, the
   file or function you already know is involved. Keep it to what you actually know.
4. **Constraints:** what not to touch, size limits ("one small change"), tools the repo
   uses (bun, never npx; oxlint), behaviour that must not change.
5. **Done means:** the checks that must pass and what to verify by hand.
6. **Close-out:** "Commit on your branch. When done and checks pass, call open_draft_pr
   with a readable title" (load the draft-pr-closeout skill), or "commit only, no PR" for
   exploratory work. Never push or merge by hand.
7. **Report:** what to put in the final message (PR link, files changed, check results,
   anything that needs the user's decision).

## Size and model

- One brief, one outcome. Two unrelated fixes are two delegations.
- Quick lookups and read-only reviews: model `sonnet`. Real code changes: the default
  (opus).
- If you would need more than ~25 lines to explain it, split it or do a short read-only
  delegation first ("find where X is computed and report").

## Redirecting

redirect_child replaces the brief: write the new one in full (it is not a diff), and say
what to keep from the work so far.
