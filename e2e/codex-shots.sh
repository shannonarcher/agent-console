#!/usr/bin/env bash
# Builds the e2e image and takes the dropdown and Codex banner screenshots in the locked-down container
# (never on the host). Pictures land in e2e/out-shots/shots/.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${E2E_OUT:-e2e/out-shots}"
mkdir -p "$OUT"
docker build -q -f e2e/Dockerfile -t agent-console-e2e-shots . > /dev/null
exec docker run --rm --network none --read-only --tmpfs /tmp:rw,exec,size=1g --cap-drop ALL \
  --security-opt no-new-privileges --memory 2g --pids-limit 512 \
  -e ENGINES=mock,codex -e CODEX_BIN=/app/e2e/fake-codex.sh -e CODEX_SHOTS=1 \
  -v "$(cd "$OUT" && (pwd -W 2>/dev/null || pwd)):/out" \
  agent-console-e2e-shots bash e2e/run-inside.sh e2e/codex-ui.spec.ts
