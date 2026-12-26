#!/usr/bin/env bash
set -euo pipefail

# Generic verification pipeline: runs the browser with TLA+ tracing enabled
# and validates all recorded traces against their respective TLA+ trace specs.
# Supports multiple specs (Navigation, RenderingOpportunity, etc.).
# Add new specs by writing {Name}.tla, {Name}Trace.tla, and adding trace
# events via verification::tla_log!(..., -> "Name", "EventName", ...) in the code.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PORT="${FORMAL_WEB_WEBDRIVER_PORT:-4451}"
TLA2TOOLS_JAR="${FORMAL_WEB_TLA2TOOLS_JAR:-/Applications/TLA+ Toolbox.app/Contents/Eclipse/tla2tools.jar}"
TLC_WORKERS="${FORMAL_WEB_TLC_WORKERS:-8}"

if [[ -n "${FORMAL_WEB_VERIFY_WORK_DIR:-}" ]]; then
    WORK_DIR="$FORMAL_WEB_VERIFY_WORK_DIR"
    WORK_DIR_CREATED=0
    mkdir -p "$WORK_DIR"
else
    WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/formal-web-verify-specs.XXXXXX")"
    WORK_DIR_CREATED=1
fi

if [[ -n "${FORMAL_WEB_VERIFY_LOG_FILE:-}" ]]; then
    LOG_FILE="$FORMAL_WEB_VERIFY_LOG_FILE"
    LOG_FILE_CREATED=0
else
    LOG_FILE="$WORK_DIR/verify.log"
    LOG_FILE_CREATED=1
fi

FORMAL_WEB_PID=""
SESSION_ID=""

cleanup() {
    local exit_code=$?
    if [[ -n "$SESSION_ID" ]]; then
        curl --silent --show-error -X DELETE "http://127.0.0.1:${PORT}/session/${SESSION_ID}" >/dev/null 2>&1 || true
    fi
    if [[ -n "$FORMAL_WEB_PID" ]] && kill -0 "$FORMAL_WEB_PID" 2>/dev/null; then
        kill "$FORMAL_WEB_PID" 2>/dev/null || true
        wait "$FORMAL_WEB_PID" 2>/dev/null || true
    fi
    if [[ $exit_code -eq 0 ]]; then
        if [[ $LOG_FILE_CREATED -eq 1 ]]; then
            rm -f "$LOG_FILE"
        fi
        if [[ $WORK_DIR_CREATED -eq 1 ]]; then
            rm -rf "$WORK_DIR"
        fi
    else
        echo "verification log: $LOG_FILE" >&2
        echo "verification artifacts: $WORK_DIR" >&2
    fi
}
trap cleanup EXIT

fail_with_log() {
    echo "$1" >&2
    if [[ -f "$LOG_FILE" ]]; then
        tail -n 50 "$LOG_FILE" >&2 || true
    fi
    exit 1
}

json_value() {
    local path="$1"
    python3 -c '
import json
import sys

raw = sys.stdin.read()
path_arg = sys.argv[1]
try:
    data = json.loads(raw)
except Exception as exc:
    raise SystemExit(f"json_value({path_arg}) failed to parse input: {exc}; input={raw[:400]!r}")

path = [part for part in path_arg.split(".") if part]
try:
    for part in path:
        if isinstance(data, list):
            data = data[int(part)]
        else:
            data = data[part]
except Exception as exc:
    preview = json.dumps(data, separators=(",", ":"))[:400]
    raise SystemExit(f"json_value({path_arg}) failed: {exc}; current={preview}")

if isinstance(data, (dict, list)):
    json.dump(data, sys.stdout, separators=(",", ":"))
elif isinstance(data, bool):
    sys.stdout.write("true" if data else "false")
elif data is None:
    pass
else:
    sys.stdout.write(str(data))
' "$path"
}

webdriver_request() {
    local method="$1"
    local path="$2"
    if [[ $# -ge 3 ]]; then
        local body="$3"
        curl --silent --show-error -X "$method" \
            -H 'Content-Type: application/json' \
            -d "$body" \
            "http://127.0.0.1:${PORT}${path}"
    else
        curl --silent --show-error -X "$method" \
            "http://127.0.0.1:${PORT}${path}"
    fi
}

if [[ ! -f "$TLA2TOOLS_JAR" ]]; then
    echo "missing TLA+ Toolbox jar: $TLA2TOOLS_JAR" >&2
    exit 1
fi

# Kill any embedder processes left over from a previous interrupted run.
pkill -f "$ROOT/target/release/formal-web-embedder" 2>/dev/null || true

cd "$ROOT"

# Build all required binaries.
echo "building workspace..."
cargo build --release \
    -p embedder --bin formal-web-embedder \
    -p content  --bin formal-web-content \
    -p net      --bin formal-web-net \
    -p graphics --bin formal-web-graphics

FORMAL_WEB_TLA2TOOLS_JAR="$TLA2TOOLS_JAR" \
FORMAL_WEB_TLC_WORKERS="$TLC_WORKERS" \
FORMAL_WEB_STORAGE_DIR="$WORK_DIR/indexeddb" \
"$ROOT/target/release/formal-web-embedder" --verify webdriver --headless --port "$PORT" \
    >"$LOG_FILE" 2>&1 &
FORMAL_WEB_PID="$!"

echo "waiting for webdriver server on port ${PORT}..."
status_response=""
for i in {1..200}; do
    if ! kill -0 "$FORMAL_WEB_PID" 2>/dev/null; then
        fail_with_log "formal-web exited before the webdriver server became ready"
    fi
    status_response="$(curl --silent --show-error "http://127.0.0.1:${PORT}/status" 2>/dev/null || true)"
    if [[ "$status_response" == *'"ready":true'* ]]; then
        echo "webdriver server ready (${i}0ms)"
        break
    fi
    if (( i % 50 == 0 )); then
        echo "  ... still waiting (${i}0ms elapsed)..."
    fi
    sleep 0.1
done

if [[ "$status_response" != *'"ready":true'* ]]; then
    fail_with_log "webdriver server did not become ready on port ${PORT}"
fi

session_response="$(webdriver_request POST "/session" '{}')"
SESSION_ID="$(printf '%s' "$session_response" | json_value "value.sessionId")"
if [[ -z "$SESSION_ID" ]]; then
    echo "failed to create webdriver session" >&2
    printf '%s\n' "$session_response" >&2
    exit 1
fi

# Each trace page runs the work it exists to record while it is the current
# document, so the session settles once per page before navigating away: the
# next navigation tears the page down, and a step whose work is still due
# records nothing.
settle() {
    local ticks=0
    while (( ticks < $1 )); do
        if ! kill -0 "$FORMAL_WEB_PID" 2>/dev/null; then
            fail_with_log "formal-web exited while a trace page was running"
        fi
        sleep 0.1
        ticks=$(( ticks + 1 ))
    done
}

navigate() {
    webdriver_request POST "/session/${SESSION_ID}/url" "{\"url\":\"file://$ROOT/$1\"}" >/dev/null
}

# A page embedding an iframe triggers initial rendering events for both the
# top-level frame and a child frame (cross-site file:// URLs run the child in
# its own content process), plus navigation tracing. The child frame's
# rendering side effects (note/frame-needed/update/computed) are traced from
# the UA so the RenderingOpportunity model validates them.
navigate "verification/iframe-trace-page.html"
settle 10

# A page whose child navigables navigate while each other's navigation is in
# flight, plus one child that navigates twice in one task (the second
# navigation replaces the first): the Navigation model sees several navigation
# ids used at the same time and a navigation abandoned by its successor.
navigate "verification/concurrent-navigation-trace-page.html"
settle 20

# A page exercising the MessagePort workflow (channel creation, routed
# messaging, and a transfer), so the MessagePort trace consumer has events to
# validate.
navigate "verification/messageport-trace.html"
settle 10

# A page whose canvas commits land while the content event loop is blocked:
# the graphics process's composition deadline expires first and composes the
# committed root, recording the RenderingOpportunity model's Deadline action.
navigate "verification/deadline-trace-page.html"
settle 30

# A page playing a video: the graphics process decodes the frames and composes
# the video's layer without a content render cycle, recording the model's
# OutOfBandComputed action.
navigate "verification/outofband-trace-page.html"
settle 30

# A page with a pending animation frame callback: every composed frame reports
# the document animating, so the user agent notes the next cycle's UI state
# updates and the model's animated-content path (traced as NoteUiStateUpdate)
# keeps the pipeline going.
navigate "verification/animating-trace-page.html"
settle 30

# A page that opens a database, creates an object store in the upgrade
# transaction, lets the upgrade transaction commit, aborts a transaction,
# closes a connection during an upgrade, and runs two environments.
navigate "verification/indexeddb-trace-page.html"
settle 40

# A page whose document load lifecycle the Navigation model records: a head
# style sheet and a deferred external script gate script execution, two images
# delay the load event, and the script's abort of the second image's fetch
# releases that delay before `load`.
navigate "verification/document-load-trace-page.html"
settle 20

# A page exercising the File System Standard workflow in a window and a
# dedicated worker: root directory creation, file creation, writable streams
# (including a copy from a File and a rejected chunk), abort, getFile, get
# stream, removal, and synchronous access handles.
navigate "verification/filesystem-trace-page.html"
settle 40

webdriver_request DELETE "/session/${SESSION_ID}" >/dev/null
SESSION_ID=""

if ! wait "$FORMAL_WEB_PID"; then
    FORMAL_WEB_PID=""
    fail_with_log "formal-web exited with a failure status during verification"
fi
FORMAL_WEB_PID=""

# Collect and report verification results for all specs.
any_failed=0
spec_results="$(grep -E '^(CHECK|SKIP|NONE) ' "$LOG_FILE" || true)"
if [[ -z "$spec_results" ]]; then
    fail_with_log "verification output did not contain any spec results"
fi

echo ""
echo "=== TLA+ verification results ==="
echo "$spec_results"
echo ""

while IFS= read -r line; do
    if [[ "$line" == CHECK*"FAIL"* ]]; then
        any_failed=1
    fi
done <<< "$spec_results"

if [[ $any_failed -eq 1 ]]; then
    fail_with_log "one or more specifications failed verification"
fi

echo "All specifications verified successfully"
