#!/usr/bin/env bash
# Starts a Feather binary headless with system Chrome, checks that the DevTools and
# control ports answer, and shuts it down through the control API.
#
#   tools/smoke-headless.sh <feather binary> [extra feather flags]
set -euo pipefail

BIN="$1"
shift
CDP_PORT=19222
CONTROL_PORT=19223
# Feather itself gives Chrome 40 seconds, because a first start on a new CI machine
# often takes more than ten.
WAIT_SECS=45

"$BIN" --version
"$BIN" --help > /dev/null

"$BIN" --headless --remote-debugging-port "$CDP_PORT" --control-port "$CONTROL_PORT" --close-after-ms 60000 "$@" &
PID=$!
trap 'kill "$PID" 2>/dev/null || true' EXIT

SECONDS=0
until curl -sf "http://127.0.0.1:$CONTROL_PORT/state" > /dev/null; do
  if ! kill -0 "$PID" 2>/dev/null; then
    echo "Feather exited before its control API answered" >&2
    exit 1
  fi
  if (( SECONDS >= WAIT_SECS )); then
    echo "Control API did not answer within $WAIT_SECS seconds" >&2
    exit 1
  fi
  sleep 0.2
done
echo "Ready after about $SECONDS s"

curl -sSf "http://127.0.0.1:$CDP_PORT/json/version"
echo
curl -sSf "http://127.0.0.1:$CONTROL_PORT/state"
echo
curl -sSf -X POST "http://127.0.0.1:$CONTROL_PORT/quit"
echo
wait "$PID"
echo "Feather shut down cleanly"
