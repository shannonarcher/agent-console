#!/usr/bin/env bash
# Runs inside the container: start the console on the mock engine, run Playwright, copy results to /out.
set -euo pipefail
cd /app
if [[ "${1:-}" == upgrade.spec.ts && -z "${UPGRADE_FIXTURE:-}" ]]; then
  exec bash e2e/upgrade-inside.sh
fi
mkdir -p /tmp/state /tmp/home /tmp/results
if [ "${SERVER:-rust}" = "rust" ]; then
  # Operator-registered snapshots for chat-documents.spec.ts, outside the project.
  mkdir -p "/tmp/document examples"
  node - <<'JS'
const { writeFileSync } = require("node:fs");
writeFileSync("/tmp/document examples/ADDENDUM.md", [
  "## Verification complete", "**12 checks passed** on the final build.",
  "- Reopened all saved entries", "- Verified the recovery index", "- Compared record counts",
  "", "![external](https://example.invalid/a.png) [nested](file:///tmp/missing.json)",
  "<img src=x onerror=alert(1)>", "All entries matched. ".repeat(80)
].join("\n"));
writeFileSync("/tmp/document examples/recovered.json", JSON.stringify({
  status: "verified", entries: Array.from({length: 500}, (_, id) => ({id, status: "recovered", records: 12})),
  end: "<script>example</script>"
}));
JS
  export CONSOLE_DOCUMENT_FILES="/tmp/document examples/ADDENDUM.md:/tmp/document examples/recovered.json"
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
