#!/bin/sh
# ConsensFlow 4: builds and opens the app, on your own home (~/.consensflow4, or
# CONSENSFLOW4_HOME when you set it). Everything is done from the window: New project (a
# plain folder; a Chief, one to three leads, or both; workers; each Chief's and lead's "do with
# your own hands"), briefing a lead or the Chief in its terminal, and reading what comes to you.
#
#   scripts/app.sh
#
# The app starts the host itself when none is running, and the host goes on when the window
# is closed: reopening the app brings the projects back, paused until you resume them. To end
# the host and every terminal it runs: target/debug/cf4 host stop
#
# A store made by an earlier build of this alpha is refused, with the reason, rather than read
# wrongly: move that home aside, or set CONSENSFLOW4_HOME to a new folder.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
echo "Building the host, the pages and the app..."
(cd "$ROOT" && cargo build -q)
(cd "$ROOT/apps/ui" && pnpm install --frozen-lockfile --silent && pnpm build >/dev/null)
(cd "$ROOT/apps/desktop" && cargo build -q --features pages-inside)

# The host the app starts when none answers; it finds the agents' cf4 beside itself.
export CF4_HOST_BIN="$ROOT/target/debug/cf-host"
echo "Opening ConsensFlow 4 on ${CONSENSFLOW4_HOME:-$HOME/.consensflow4}"
exec "$ROOT/apps/desktop/target/debug/cf-desktop"
