#!/bin/sh
# A stand-in for the Codex CLI in the e2e container: not signed in, `login` waits like a real one.
if [ "$1" = app-server ] && [ "${QUOTA_FIXTURE:-}" = 1 ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) echo '{"id":1,"result":{}}';;
      *'"method":"initialized"'*) ;;
      *'"method":"account/read"'*) echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"fixture-private","planType":"pro"}}}';;
      *'"method":"account/rateLimits/read"'*'"params":{"excludeResetCreditDetails":true}'*)
        echo read >> /tmp/quota-reads
        reset=$(($(date +%s) + 1600))
        echo '{"id":3,"result":{"accountId":"fixture-private","rateLimits":{"primary":{"usedPercent":42}},"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":'"$reset"'},"secondary":{"usedPercent":70,"windowDurationMins":10080,"resetsAt":'"$((reset+86400))"'}},"extra":{"limitName":"Separate pool","primary":{"usedPercent":8}}}}}'
        ;;
      *) echo unexpected >> /tmp/quota-reads; exit 1;;
    esac
  done
  exit 0
fi
case "$1 $2" in
  "login status") echo "Not logged in" >&2; exit 1;;
  "--version "*|"-V "*) echo "codex-cli 0.0.0-e2e";;
esac
case "$1" in
  --version|-V) echo "codex-cli 0.0.0-e2e";;
  login) echo "Starting local login server on http://localhost:1455."; echo "If your browser did not open, navigate to this URL to authenticate:"; echo; echo "https://auth.example.invalid/oauth/authorize?e2e=1"; sleep 600;;
esac
exit 0
