#!/bin/sh
# Runs Tier 2 opt-in live role tests (`crates/cf4/tests/live_roles.rs`) against installed real
# harnesses (`A2-23`). Pass specific harness ids as arguments (e.g. `codex claude`), or run with
# no arguments to exercise every installed harness found on PATH.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"

if [ $# -gt 0 ]; then
    TARGETS="$*"
else
    TARGETS=""
    for h in codex claude pi devin muse agy grok; do
        if command -v "$h" >/dev/null 2>&1; then
            TARGETS="$TARGETS $h"
        fi
    done
fi

if [ -z "${TARGETS# }" ]; then
    echo "test-live-roles.sh: no supported harnesses found on PATH" >&2
    exit 1
fi

echo "Running Tier 2 live role tests for:$TARGETS"
for h in $TARGETS; do
    echo "=== live_roles: $h ==="
    cargo test -p cf4 --test live_roles "live_${h}_" -- --ignored --nocapture --test-threads=1
done
