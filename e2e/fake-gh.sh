#!/bin/sh
# A stand-in for the GitHub CLI in the e2e container (no network): signed in, no open PR
# for the branch, `pr create` prints a PR URL, `pr view` says it is still a draft.
case "$1 $2" in
  "auth status") echo "Logged in to github.com account e2e";;
  "pr list") echo "[]";;
  "pr create") echo "https://github.com/octocat/demo/pull/14";;
  "pr edit") ;;
  "pr view") echo '{"state":"OPEN","isDraft":true}';;
esac
exit 0
