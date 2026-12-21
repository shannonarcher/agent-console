#!/usr/bin/env bash
# Disposable, writable install in the locked-down test container. No network or real releases.
set -euo pipefail
test "$SERVER" = rust
test "$STATE_DIR" = /tmp/state
export PORT=4810 HOST_PORT=0 ENGINES=mock MOCK_STEP_MS=16
export UPGRADE_FIXTURE=1 UPDATE_BASE_URL=/tmp/releases UPDATE_HEALTH_SECS=12
export STATIC_DIR=/tmp/installed/static
mkdir -p /tmp/installed /tmp/releases/nightly /tmp/state
cp /usr/local/bin/agent-console /usr/local/bin/agent-console-host /tmp/installed/
cp -r /app/static /tmp/installed/
echo '{"channel":"nightly","version":"0.1.20","commit":"51d001a","date":1797552000}' > /tmp/installed/version.json
echo '{"settings":{"auto":false,"channel":"nightly","time":"04:00"}}' > /tmp/state/update.json
export PATH="/tmp/installed:$PATH"
exec bash e2e/run-inside.sh upgrade.spec.ts
