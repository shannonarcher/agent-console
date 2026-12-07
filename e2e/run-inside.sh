#!/usr/bin/env bash
# Runs inside the container: start the console on the mock engine, run Playwright, copy results to /out.
set -euo pipefail
cd /app
mkdir -p /tmp/state /tmp/home /tmp/results
if [ "${SERVER:-rust}" = "rust" ]; then
  agent-console > /tmp/server.log 2>&1 &
else
  bun run server/index.ts > /tmp/server.log 2>&1 &
fi
SERVER_PID=$!
for i in $(seq 1 50); do
  if curl -fsS "http://127.0.0.1:${PORT}/healthz" > /dev/null 2>&1; then break; fi
  sleep 0.2
done
curl -fsS "http://127.0.0.1:${PORT}/healthz" || { echo "server did not start"; cat /tmp/server.log; exit 1; }
echo
set +e
node node_modules/playwright/cli.js test -c e2e/playwright.config.ts "$@"
CODE=$?
set -e
curl -fsS "http://127.0.0.1:${PORT}/metrics" > /tmp/results/metrics.json 2>/dev/null || true
kill $SERVER_PID 2>/dev/null || true
if [ -d /out ]; then
  cp -r /tmp/results/. /out/ 2>/dev/null || true
  cp /tmp/server.log /out/server.log 2>/dev/null || true
fi
exit $CODE
