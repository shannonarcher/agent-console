#!/usr/bin/env bash
# Build and run the Playwright e2e suite in a locked-down Docker container.
# Never runs browsers on the host: no network, read-only root, no capabilities,
# no privilege escalation, memory and pid limits. Results land in e2e/out/.
#
# Optional environment:
#   STATIC_DIR=static-next  serve that frontend build instead of static/
#   BENCH=1                 run the browser benchmark (e2e/*.bench.ts) instead of the suite
#   E2E_OUT=e2e/out-solid   host folder for screenshots and results (default e2e/out)
#   E2E_IMAGE=name          image tag (default agent-console-e2e)
set -euo pipefail
cd "$(dirname "$0")/.."
IMAGE="${E2E_IMAGE:-agent-console-e2e}"
OUT="${E2E_OUT:-e2e/out}"
mkdir -p "$OUT"
docker build -q -f e2e/Dockerfile -t "$IMAGE" . > /dev/null
exec docker run --rm \
  --network none \
  --read-only \
  --tmpfs /tmp:rw,exec,size=1g \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  --memory 2g \
  --pids-limit 512 \
  ${STATIC_DIR:+-e STATIC_DIR=$STATIC_DIR} \
  ${BENCH:+-e BENCH=1} \
  -v "$(cd "$OUT" && (pwd -W 2>/dev/null || pwd)):/out" \
  "$IMAGE" "$@"
