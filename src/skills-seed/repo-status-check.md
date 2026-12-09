---
name: repo-status-check
description: Read-only health check of a git repo and its agent branches: uncommitted work, branches ahead/behind, unmerged agent/* work, open PRs, stale worktrees.
when_to_use: the user asks "what state is <project> in", before starting work in a repo, or for a routine that watches a repo
---

Read-only: never commit, reset, stash, checkout, delete branches or worktrees, or push.
Report what you find; the user decides what to clean up.

## Steps

1. Find the repo root: `git -C <folder> rev-parse --show-toplevel`. Note the checked-out
   branch: `git rev-parse --abbrev-ref HEAD`.
2. Uncommitted work: `git status --short` (count modified, added, untracked; name up to 10).
3. Remote state, if there is a remote: `git fetch --prune --quiet` is safe (it changes no
   local branch). Then `git rev-list --left-right --count @{upstream}...HEAD` for
   behind/ahead. No upstream: say "not pushed".
4. Agent branches: `git for-each-ref --format="%(refname:short) %(committerdate:relative) %(subject)" refs/heads/agent/`.
   For each: `git rev-list --count <base>..<branch>` commits ahead of the branch it came
   from (usually the checked-out branch), and whether it is merged:
   `git branch --merged <base> --list "agent/*"`.
5. Worktrees: `git worktree list --porcelain`. Flag worktrees whose folder is missing
   (`prunable`) and worktrees of merged branches.
6. Pull requests, if `gh` is signed in (`gh auth status`): `gh pr list --state open --json number,title,headRefName,isDraft,url`.
   Match PRs to agent branches.
7. Checks, only if asked: the package's `check` script (`bun run check`) or `cargo test`.

## Report

One short block, most important first:

- **State:** branch, clean or N files changed, ahead/behind.
- **Agent branches:** one line each: branch, N commits, merged or not, PR link if any.
- **Needs attention:** dirty files nobody owns, unmerged work older than a few days,
  prunable worktrees, failing checks.

For a routine with "quiet unless something changed": keep the last report's facts in a
notes file in your working folder and compare; report only the differences.
