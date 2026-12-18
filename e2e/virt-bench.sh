#!/usr/bin/env bash
# Large-chat benchmark in the locked-down e2e container. LABEL=before|after names the result file.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="e2e/out-bench"
mkdir -p "$OUT"
docker build -q -f e2e/Dockerfile -t agent-console-e2e . > /dev/null
exec docker run --rm --network none --read-only --tmpfs /tmp:rw,exec,size=1g --cap-drop ALL \
  --security-opt no-new-privileges --memory 3g --pids-limit 512 \
  -e BENCH=1 -e LABEL="${LABEL:-run}" -e TURNS="${TURNS:-600}" \
  -v "$(cd "$OUT" && (pwd -W 2>/dev/null || pwd)):/out" \
  agent-console-e2e bash e2e/run-inside.sh e2e/virt.bench.ts
