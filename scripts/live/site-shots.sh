#!/bin/sh
# The website's screenshots (the website spec's WEB-08), taken of ConsensFlow 4's own window, built
# with the test door, on a demo home of its own and a fictional project, pantry, with a real team at
# work on direct harnesses: the Chief on Claude Code, a Counsel on Codex, the leads on Codex and
# Pi, the team on Devin, Claude Code, Antigravity (agy) and Codex. No provimux model is picked, no
# process of the run reaches port 8317 or 8787 (looked at with lsof all along), and each member is
# told never to wait with a shell sleep (a picture would show "sleep 15").
#
# Into the site's uncommitted .shots-masters/ (SHOTS), each the window's content (its title bar
# cut off, its rounded corners filled), at the Retina screen's own 2x (3200x2000):
#   hero-team.png            the team at work: the Chief, the board and the team's own terminals
#   counsel-workspace.png    the Counsel's second opinion, beside the Chief and the compact board
#   board-dependencies.png   the board: the leads' features, tasks lined behind those they need
#   specs-history.png        the Specs viewer on the project's spec
#   remote-machines.png      the machine switcher: this computer and saved SSH machines
#   switch-harness.png       Switch a lead to another harness and model
#   team-setup.png           Project settings: roles, tiers, harnesses, models and backups
# and, for the Microsoft Store listing (launch-readiness REL-22), four at exactly 1920x1080, from
# a window of the same width at 16:9 (scaled down, never up):
#   store-01-team.png  store-02-board.png  store-03-specs-history.png  store-04-<remote|switch>.png
# Then the OCR gate (tesseract) reads every PNG there: each must give words, and none may show a
# home folder but the demo's (/Users/... outside /Users/Shared/cf-demo, C:\Users\), this account
# or computer's name, a key (sk-, ghp_, github_pat_), provimux, 8317, 8787, an email, a shell
# "sleep <n>", or any of SHOT_DENY_PATTERNS. What it read is kept in the run's folder (its path is
# printed first). A terminal is in a picture only when its screen passes the same list, with no
# command or test shown failing.
#
#   scripts/live/site-shots.sh                  the whole run, then the gate
#   scripts/live/site-shots.sh gate [png ...]   the gate alone (default: every PNG in SHOTS)
#   scripts/live/site-shots.sh setup            only a fresh demo home and pantry
#
#   SHOTS=<dir>     where the PNGs go (default: ../sites/consensflow-site/.shots-masters)
#   SHOT_DENY_PATTERNS=<a|b>   more the gate refuses (regular expressions, by | or new line)
#   BUILD=0         use what is already built
#   LIMIT=<s>       how long the team may take to reach each scene (default 1500)
#   STORE4=switch   the fourth Store image is the Switch (default: remote, the machines)
#   ONLY="<names>"  take only these pictures (names without .png); the others in SHOTS are left
#                   as they are
#   RESTORE_FROM=<dir>  with ONLY: before the gate, each PNG there that ONLY does not name is put
#                   back into SHOTS, and checked the same byte for byte
#   WORK=0          no brief, no work: only the views over the team at rest (to try the scenes)
#   HERO_LEAST=<n>  members at work, each terminal clean, for a team picture (default 3); it is
#                   taken again with more, up to HERO_GOOD (5), HERO_MORE s (300) past the views
#   TEAM=<lines>    another team, a line each: name|harness|role|tier|model|effort, and for a
#                   backup |harness|model|effort
#   PANORAMA=1      with ONLY=hero-team: hero-team.png is the panorama (see panorama() below),
#                   PANO_W points wide (default: the Retina screen's width, 1920 at the most);
#                   its team is TEAM_PANORAMA (no agy, no Pi; a frontend designer and two
#                   Architect / Advisors beside a worker and its backup), and DEMO_PROJECTS are
#                   added beside pantry
#   PANO_COUNSEL=<n>, PANO_CHIEF=<n>   in the panorama, the Counsel and the Chief n splitter
#                   steps (32 points each) wider than their least, taken from the board (0 and 0:
#                   at 1800 points the board then keeps its widest table)
#   PANO_PATIENCE=<s>  how long the panorama waits for the bands it keeps open (the leads' and
#                   the workers') to show three columns of tasks, before the board as a whole
#                   is enough (default 300)
#
# Your own ConsensFlow 4 is left alone: everything runs in an environment of its own (env -i: no
# CF4_SOCKET, CONSENSFLOW4_HOME or harness session of the shell it is started from), on
# CONSENSFLOW4_HOME=$DEMO/home. Only the window this run started is stopped, and only the cf-host
# that holds $DEMO/home/host.sock; both on exit, however it ends. A capture is of that window
# alone: CGWindowList's owner PID is the run's cf-desktop and its layer 0 (scripts/live/mac-app/
# shot.sh goes by the program's name, which your own app has too). screencapture first; where this
# shell may not record the screen, cua-driver's capture of that PID and window number, which
# refuses another's. It is taken only while the window is the app's one window on screen, and
# again until it is the window's own frame: with another of the app's windows up (macOS's
# Dictation orb, by a focused text field) the capture comes out smaller, at an offset. So the run
# types to a terminal without focusing it. The window is put on the Retina screen (cua-driver, or
# System Events); swiftc builds the small framer (frame.swift, below) that cuts the title bar off.
#
# Updates stay off: a test-door build without CF4_TEST_UPDATER_URL is a dev install (no check).
# Claude Code asks to trust a folder once, and no launch can say it for it: the owner trusts
# $DEMO/pantry in Claude Code before the first run (cd $DEMO/pantry && claude); the run never
# answers that question, and fails where it is asked. The harnesses' settings files: names, times
# and SHA-256 only, before and after (settings-*.txt); a change fails the run, but for
# RUNTIME_WRITTEN (~/.claude.json, which Claude Code and agy rewrite as they start), only reported.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
DEMO=${DEMO:-/Users/Shared/cf-demo}
DEMO_HOME=$DEMO/home
PROJECT=$DEMO/pantry
SHOTS=${SHOTS:-$ROOT/../sites/consensflow-site/.shots-masters}
LIMIT=${LIMIT:-1500}
CUA=${CUA:-/Applications/CuaDriver.app/Contents/MacOS/cua-driver}
RUNTIME_WRITTEN=${RUNTIME_WRITTEN:-.claude.json}
# The window's content, in points (its title bar is cut off, its rounded corners filled).
CONTENT_W=1600
MASTER_H=1000
STORE_H=900
TEAM_DEFAULT="chief|claude|chief||claude-sonnet-5-5|low
counsel|codex|counsel||gpt-6.2-sol|low
lead1|codex|lead||gpt-6.2-sol|low|claude|claude-haiku-5-5|low
lead2|pi|lead||openai/gpt-5.6-luna|low
w1|devin|worker|standard|swe-2-1-lightning|low|codex|gpt-6.1-terra|low
w2|claude|worker|standard|claude-haiku-5-5|low
w3|agy|tester|standard|gemini-4-neon-low|
w4|codex|reviewer|standard|gpt-6.1-terra|low"
# The panorama's team: a band for each role the board shows, every member on a direct harness,
# one worker (and its backup) so that every band's head fits under the leads and the workers. No
# Pi: as it starts, Pi fetches the model catalogs of every provider it has set up, whatever model
# it runs, and one of those may be a local proxy on port 8317 (the run's port look saw it so).
TEAM_PANORAMA="chief|claude|chief||claude-sonnet-5-5|low
counsel|codex|counsel||gpt-6.2-sol|low
lead1|codex|lead||gpt-6.2-sol|low
lead2|claude|lead||claude-sonnet-5-5|low
w1|devin|worker|standard|swe-2-1-lightning|low|codex|gpt-6.1-terra|low
fe1|claude|frontend|standard|claude-haiku-5-5|low
arch1|codex|architect|standard|gpt-6.1-terra|low
adv1|claude|architect|standard|claude-haiku-5-5|low
rev1|codex|reviewer|standard|gpt-6.1-terra|low
qa1|claude|tester|standard|claude-haiku-5-5|low"
if [ -n "${PANORAMA:-}" ]; then TEAM=${TEAM:-$TEAM_PANORAMA}; else TEAM=${TEAM:-$TEAM_DEFAULT}; fi
# Fictional projects beside pantry in the panorama's Projects list (name|description): folders
# under $DEMO with a README, added paused beside pantry.
DEMO_PROJECTS=${DEMO_PROJECTS:-"ledger-cli|Plain-text budgets and monthly reports
trail-map|Offline trail maps from GPX tracks
notes-sync|Markdown notes in sync across devices"}

# An environment of the run's own: nothing of the shell's ConsensFlow or harness session, and
# no ConsensFlow program on the PATH but the one the host puts first for its terminals.
CLEAN_PATH=$(printf '%s\n' "$PATH" | tr ':' '\n' | grep -v -e 'ConsensFlow' -e '^$' | paste -sd: -)
clean() {
  env -i HOME="$HOME" USER="${USER:-$(id -un)}" LOGNAME="${LOGNAME:-$(id -un)}" SHELL="${SHELL:-/bin/sh}" \
    LANG="${LANG:-en_US.UTF-8}" TMPDIR="${TMPDIR:-/tmp/}" TERM=xterm-256color PATH="$CLEAN_PATH" \
    CONSENSFLOW4_HOME="$DEMO_HOME" "$@"
}
# The same, as this process itself: its PID stays the program's.
clean_exec() {
  exec env -i HOME="$HOME" USER="${USER:-$(id -un)}" LOGNAME="${LOGNAME:-$(id -un)}" SHELL="${SHELL:-/bin/sh}" \
    LANG="${LANG:-en_US.UTF-8}" TMPDIR="${TMPDIR:-/tmp/}" TERM=xterm-256color PATH="$CLEAN_PATH" \
    CONSENSFLOW4_HOME="$DEMO_HOME" "$@"
}

# A fresh demo home and a fictional project, pantry, with a short history and a specs folder.
make_demo() {
  case "$DEMO" in /Users/Shared/*) ;; *) echo "DEMO must be under /Users/Shared: $DEMO" >&2; exit 2 ;; esac
  # The project's folder itself stays: Claude Code's trust is of its path.
  rm -rf "$DEMO_HOME"
  mkdir -p "$PROJECT"
  find "$PROJECT" -mindepth 1 -maxdepth 1 -exec rm -rf {} +
  mkdir -p "$DEMO_HOME" "$PROJECT/src" "$PROJECT/test" "$PROJECT/.specs/use-by-alerts" "$PROJECT/.specs/shopping-list"
  cat > "$PROJECT/README.md" <<'EOF'
# pantry

A small command-line helper for a home pantry: what is on the shelf, what runs out, and what to
buy next.

    pantry add "oat milk" 2 --unit carton --min 1
    pantry use "oat milk"
    pantry list
    pantry shopping

Stock lives in `pantry.json`, in the folder you run it from.

## Develop

    npm test
EOF
  cat > "$PROJECT/package.json" <<'EOF'
{
  "name": "pantry",
  "version": "0.3.0",
  "description": "A small CLI for a home pantry: stock, use-by dates and a shopping list",
  "type": "module",
  "bin": { "pantry": "src/cli.ts" },
  "scripts": { "test": "node --test" },
  "license": "MIT"
}
EOF
  printf 'node_modules/\npantry.json\n' > "$PROJECT/.gitignore"
  cat > "$PROJECT/src/pantry.ts" <<'EOF'
export type Unit = "item" | "g" | "kg" | "ml" | "l" | "carton" | "tin" | "jar";

export interface Item {
  name: string;
  quantity: number;
  unit: Unit;
  /** Below this, the item goes on the shopping list. */
  minimum: number;
}

const key = (name: string) => name.trim().toLowerCase();

/** What is on the shelf, by name (case-insensitive). */
export class Pantry {
  #items = new Map<string, Item>();

  constructor(items: Item[] = []) {
    for (const item of items) this.#items.set(key(item.name), { ...item });
  }

  add(name: string, quantity: number, unit: Unit = "item", minimum = 0): Item {
    if (!(quantity > 0)) throw new RangeError(`cannot add ${quantity} of ${name}`);
    const had = this.#items.get(key(name));
    const item = had ? { ...had, quantity: had.quantity + quantity } : { name: name.trim(), quantity, unit, minimum };
    this.#items.set(key(name), item);
    return item;
  }

  use(name: string, quantity = 1): Item {
    const had = this.#items.get(key(name));
    if (!had) throw new Error(`no ${name} in the pantry`);
    const item = { ...had, quantity: Math.max(0, had.quantity - quantity) };
    this.#items.set(key(name), item);
    return item;
  }

  list(): Item[] {
    return [...this.#items.values()].sort((a, b) => a.name.localeCompare(b.name));
  }

  /** What is below its minimum, with how many to buy. */
  shoppingList(): Array<{ name: string; buy: number; unit: Unit }> {
    return this.list()
      .filter((item) => item.quantity < item.minimum)
      .map((item) => ({ name: item.name, buy: item.minimum - item.quantity, unit: item.unit }));
  }

  toJSON(): Item[] {
    return this.list();
  }
}
EOF
  cat > "$PROJECT/src/store.ts" <<'EOF'
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { Pantry, type Item } from "./pantry.ts";

export function load(path = "pantry.json"): Pantry {
  return new Pantry(existsSync(path) ? (JSON.parse(readFileSync(path, "utf8")) as Item[]) : []);
}

export function save(pantry: Pantry, path = "pantry.json"): void {
  writeFileSync(path, JSON.stringify(pantry, null, 2) + "\n");
}
EOF
  cat > "$PROJECT/src/cli.ts" <<'EOF'
#!/usr/bin/env node
import { parseArgs } from "node:util";
import type { Unit } from "./pantry.ts";
import { load, save } from "./store.ts";

const { positionals, values } = parseArgs({
  allowPositionals: true,
  options: { unit: { type: "string" }, min: { type: "string" } },
});
const [command, name, amount] = positionals;
const pantry = load();

switch (command) {
  case "add":
    pantry.add(name, Number(amount ?? 1), (values.unit ?? "item") as Unit, Number(values.min ?? 0));
    break;
  case "use":
    pantry.use(name, Number(amount ?? 1));
    break;
  case "list":
    for (const item of pantry.list()) console.log(`${item.name.padEnd(20)} ${item.quantity} ${item.unit}`);
    break;
  case "shopping":
    for (const line of pantry.shoppingList()) console.log(`${line.name.padEnd(20)} buy ${line.buy} ${line.unit}`);
    break;
  default:
    console.error("usage: pantry add|use|list|shopping <name> [amount]");
    process.exit(2);
}
save(pantry);
EOF
  cat > "$PROJECT/test/pantry.test.ts" <<'EOF'
import { test } from "node:test";
import assert from "node:assert/strict";
import { Pantry } from "../src/pantry.ts";

test("adding the same item twice adds up, whatever its case", () => {
  const pantry = new Pantry();
  pantry.add("Oat milk", 1, "carton");
  pantry.add("oat milk", 2, "carton");
  assert.equal(pantry.list()[0].quantity, 3);
});

test("using more than there is leaves none", () => {
  const pantry = new Pantry([{ name: "rice", quantity: 1, unit: "kg", minimum: 1 }]);
  assert.equal(pantry.use("rice", 5).quantity, 0);
});

test("the shopping list holds what is below its minimum", () => {
  const pantry = new Pantry([
    { name: "eggs", quantity: 2, unit: "item", minimum: 6 },
    { name: "flour", quantity: 1, unit: "kg", minimum: 1 },
  ]);
  assert.deepEqual(pantry.shoppingList(), [{ name: "eggs", buy: 4, unit: "item" }]);
});
EOF
  cat > "$PROJECT/.specs/registry.md" <<'EOF'
# Spec Registry

| ID | Title | Status | Priority | Progress | Updated |
|----|-------|--------|----------|----------|---------|
| shopping-list | Shopping list from minimum stock | completed | high | 4/4 | 2026-12-03 |
| use-by-alerts | Use-by dates and expiring-soon alerts | active | high | 1/6 | 2026-12-10 |
EOF
  cat > "$PROJECT/.specs/shopping-list/SPEC.md" <<'EOF'
---
id: shopping-list
title: "Shopping list from minimum stock"
status: completed
created: 2026-11-29
updated: 2026-12-03
priority: high
tags: [cli, stock]
---

# Shopping list from minimum stock

Each item may carry a minimum. `pantry shopping` lists what is below it, with how many to buy.

## Phase 1: List what runs low [completed]

- [x] [SHOP-01] `minimum` on each item, `--min` on `pantry add`
- [x] [SHOP-02] `Pantry.shoppingList()`: below minimum, by name
- [x] [SHOP-03] `pantry shopping` prints the list with the amount to buy
- [x] [SHOP-04] Tests for an empty pantry, an exact minimum and a missing item
EOF
  cat > "$PROJECT/.specs/use-by-alerts/SPEC.md" <<'EOF'
---
id: use-by-alerts
title: "Use-by dates and expiring-soon alerts"
status: active
created: 2026-12-08
updated: 2026-12-10
priority: high
tags: [cli, dates, alerts]
---

# Use-by dates and expiring-soon alerts

## Overview

People open the pantry to cook, not to audit it. Each item may carry a use-by date, and
`pantry expiring` lists what to use first, so less food is thrown away.

## Requirements

- `pantry add <name> <qty> --use-by 2026-12-18` stores a date per item (ISO `YYYY-MM-DD`).
- `pantry expiring [--days 3]` lists items whose date falls within the window, soonest first.
- Past dates are shown as **expired**, never hidden.
- Items without a date are never listed as expiring.
- Dates are compared as calendar days in the local time zone.

## Design

| Piece | Where | Notes |
|---|---|---|
| `useBy?: string` | `src/pantry.ts` | validated on `add`; kept as text in `pantry.json` |
| `expiring(days, today)` | `src/pantry.ts` | pure: `today` is passed in, for tests |
| `expiring` command | `src/cli.ts` | `--days` defaults to 3 |

```mermaid
flowchart LR
  add["pantry add --use-by"] --> store[("pantry.json")]
  store --> expiring["pantry expiring --days 3"]
  expiring --> out["soonest first, expired flagged"]
```

## Phase 1: Dates on items [in-progress]

- [x] [USE-01] Agree the date format and the window's default (ISO dates, 3 days)
- [ ] [USE-02] `useBy` on `Item`, validated on `add`; `--use-by` on the CLI
- [ ] [USE-03] `Pantry.expiring(days, today)`: soonest first, expired flagged

## Phase 2: The command and its tests [pending]

- [ ] [USE-04] `pantry expiring [--days N]` prints name, quantity and days left
- [ ] [USE-05] Tests: no date, today, past dates, the window's edge
- [ ] [USE-06] README: a short section on use-by dates
EOF
  (
    cd "$PROJECT"
    git init -q -b main
    git config user.name "Alex Rivera"
    git config user.email "noreply"
    git config commit.gpgsign false
    git add README.md package.json .gitignore src/pantry.ts src/store.ts test
    GIT_AUTHOR_DATE="2026-11-28T10:12:00" GIT_COMMITTER_DATE="2026-11-28T10:12:00" git commit -q -m "Start pantry: stock with add, use and list"
    git add src/cli.ts .specs/registry.md .specs/shopping-list
    GIT_AUTHOR_DATE="2026-12-03T17:40:00" GIT_COMMITTER_DATE="2026-12-03T17:40:00" git commit -q -m "Add the command line and the shopping-list spec"
    git add .specs/use-by-alerts
    GIT_AUTHOR_DATE="2026-12-08T09:05:00" GIT_COMMITTER_DATE="2026-12-08T09:05:00" git commit -q -m "Spec: use-by dates and expiring-soon alerts"
  )
}

# Saved machines for the machine switcher: SSH aliases of no real machine, never connected to
# (the window connects only to the machine picked as the active one, and the run picks none).
seed_machines() {
  now=$(($(date +%s) * 1000))
  cat > "$DEMO_HOME/machines.json" <<EOF
{
  "version": 1,
  "machines": [
    { "id": "build-linux", "label": "Build server", "sshTarget": "build-linux", "remoteShell": "posix", "runMode": "boot", "lastOs": "linux", "lastArch": "x86_64", "lastSeenMs": $((now - 180000)) },
    { "id": "win-studio", "label": "Windows studio", "sshTarget": "win-studio", "remoteShell": "powershell", "runMode": "user", "lastOs": "windows", "lastArch": "x86_64", "lastSeenMs": $((now - 1500000)) },
    { "id": "mac-mini", "label": "Mac mini", "sshTarget": "mac-mini", "remoteShell": "posix", "runMode": "user", "lastOs": "macos", "lastArch": "aarch64", "lastSeenMs": $((now - 7200000)) }
  ]
}
EOF
  chmod 600 "$DEMO_HOME/machines.json"
}

# ---- The OCR gate. ---------------------------------------------------------------------------
# Each PNG read by tesseract twice (a page, and sparse text: a window is both); it must give words,
# and none of what is denied. What it read is kept: $GATE_DIR/<name>.txt.
gate() {
  GATE_DIR=${GATE_DIR:-$(mktemp -d /tmp/cf4-site-gate.XXXXXX)}
  mkdir -p "$GATE_DIR"
  command -v tesseract > /dev/null || { echo "gate: tesseract is not installed" >&2; return 2; }
  [ "$#" -gt 0 ] || set -- "$SHOTS"/*.png
  [ -f "$1" ] || { echo "gate: no PNG to read in $SHOTS" >&2; return 2; }
  for png in "$@"; do
    name=$(basename "$png" .png)
    # Its physical path: Leptonica reads a path that starts with /tmp as one in $TMPDIR.
    real=$(cd "$(dirname "$png")" && pwd -P)/$(basename "$png")
    { tesseract "$real" stdout --psm 3 2> /dev/null; tesseract "$real" stdout --psm 11 2> /dev/null; } > "$GATE_DIR/$name.txt" || true
  done
  SHOT_USER=$(id -un) SHOT_HOST=$(hostname -s) SHOT_DENY_PATTERNS=${SHOT_DENY_PATTERNS:-} python3 -I - "$GATE_DIR" "$@" <<'PY'
import os, re, sys
gate_dir, pngs = sys.argv[1], sys.argv[2:]
denied = [
    # /Users/Shared is no one's home; read past the OCR's slips ("Sh  d/", "St", "s}" where a menu
    # covers the rest, "cf—demo"), and the demo's path a narrow terminal wraps after "cf-".
    # /Users/<anyone else> is refused.
    ("a home folder", r"/Users/(?!\s?[Ss](?:[hHtT]|[^A-Za-z]|$))"),
    ("a shared folder but the demo's", r"/Users/Shared/(?!c.{0,3}dem|c[^\s/]{0,2}[ \t]*(?:\n|$))"),
    ("a Windows home folder", r"C:\\+Users|C:/+Users"),
    ("a key (sk-)", r"(?<![A-Za-z0-9])sk-[A-Za-z0-9]"),
    ("a GitHub token", r"(?<![A-Za-z0-9])(ghp_|github_pat_)"),
    ("provimux", r"provimux"),
    ("port 8317 or 8787", r"(?<!\d)(8317|8787)(?!\d)"),
    ("a shell sleep", r"\bsleep\s+[0-9]"),
    ("an email", r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
]
for word, label in ((os.environ.get("SHOT_USER", ""), "this account's name"), (os.environ.get("SHOT_HOST", ""), "this computer's name")):
    if len(word) >= 3:
        denied.append((label, re.escape(word)))
for extra in re.split(r"[|\n]", os.environ.get("SHOT_DENY_PATTERNS", "")):
    if extra.strip():
        denied.append(("SHOT_DENY_PATTERNS " + extra.strip(), extra.strip()))
failed = 0
for png in pngs:
    name = os.path.splitext(os.path.basename(png))[0]
    text = open(os.path.join(gate_dir, name + ".txt"), encoding="utf-8", errors="replace").read()
    words = re.findall(r"[A-Za-z]{3,}", text)
    hits = []
    for label, pattern in denied:
        for m in re.finditer(pattern, text, re.IGNORECASE):
            hits.append("%s: %r" % (label, text[max(0, m.start() - 20):m.end() + 20].replace("\n", " ")))
    if len(words) < 40:
        print("FAIL  %s: the OCR read only %d words: a blank or unreadable image" % (name, len(words)))
        failed += 1
    elif hits:
        print("FAIL  %s: %d hit(s): %s" % (name, len(hits), "; ".join(hits[:6])))
        failed += 1
    else:
        print("PASS  %s: %d words read, nothing denied" % (name, len(words)))
print("GATE: %s (%d image(s), %d failed); what was read: %s" % ("passed" if failed == 0 else "failed", len(pngs), failed, gate_dir))
sys.exit(1 if failed else 0)
PY
}

case "${1:-}" in
  setup) make_demo; echo "demo ready: $PROJECT"; exit 0 ;;
  gate) shift; gate "$@"; exit $? ;;
  "") ;;
  *) echo "usage: $0 [setup | gate [png ...]]" >&2; exit 2 ;;
esac

# ---- The whole run. ------------------------------------------------------------------------------
case "$DEMO" in /Users/Shared/*) ;; *) echo "DEMO must be under /Users/Shared: $DEMO" >&2; exit 2 ;; esac
if [ -n "${PANORAMA:-}" ] && [ "${ONLY:-}" != hero-team ]; then echo "PANORAMA=1 takes hero-team alone: run it with ONLY=hero-team" >&2; exit 2; fi
command -v tesseract > /dev/null || { echo "tesseract is not installed (brew install tesseract)" >&2; exit 2; }
RUN=$(mktemp -d /tmp/cf4-site-shots.XXXXXX)
OUT=$RUN/out
GATE_DIR=$RUN/ocr
mkdir -p "$OUT" "$GATE_DIR" "$RUN/raw" "$RUN/previews" "$SHOTS"
echo "run: $RUN"
command -v swiftc > /dev/null || { echo "swiftc is needed (Xcode's command line tools)" >&2; exit 2; }
cat > "$RUN/frame.swift" <<'SWIFT'
// The content of a window capture: its title bar cut off, its rounded bottom corners filled with
// the colour just inside them, scaled to the size asked for (same shape, never up), opaque.
// usage: frame <capture.png> <out.png> <title bar px> <width> <height>
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let a = CommandLine.arguments
guard a.count == 6, let top = Int(a[3]), let ow = Int(a[4]), let oh = Int(a[5]),
  let src = CGImageSourceCreateWithURL(URL(fileURLWithPath: a[1]) as CFURL, nil),
  let img = CGImageSourceCreateImageAtIndex(src, 0, nil)
else { FileHandle.standardError.write("frame: bad arguments or image\n".data(using: .utf8)!); exit(2) }
let w = img.width, h = img.height - top
guard let content = img.cropping(to: CGRect(x: 0, y: top, width: w, height: h)) else { exit(2) }
let space = img.colorSpace ?? CGColorSpace(name: CGColorSpace.sRGB)!
// The colour 72 px in from the bottom left corner, on the last row: the window's own ground there.
var px = [UInt8](repeating: 0, count: 4)
let probe = CGContext(data: &px, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4, space: space,
  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
probe.draw(content.cropping(to: CGRect(x: 72, y: h - 2, width: 1, height: 1))!, in: CGRect(x: 0, y: 0, width: 1, height: 1))
let ctx = CGContext(data: nil, width: ow, height: oh, bitsPerComponent: 8, bytesPerRow: 0, space: space,
  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
ctx.setFillColor(CGColor(colorSpace: space, components: [CGFloat(px[0]) / 255, CGFloat(px[1]) / 255, CGFloat(px[2]) / 255, 1])!)
ctx.fill(CGRect(x: 0, y: 0, width: ow, height: oh))
ctx.interpolationQuality = .high
ctx.draw(content, in: CGRect(x: 0, y: 0, width: ow, height: oh))
let dst = CGImageDestinationCreateWithURL(URL(fileURLWithPath: a[2]) as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dst, ctx.makeImage()!, nil)
exit(CGImageDestinationFinalize(dst) ? 0 : 1)
SWIFT
swiftc -O -o "$RUN/frame" "$RUN/frame.swift" 2> "$RUN/frame-build.txt" || { cat "$RUN/frame-build.txt" >&2; exit 2; }
DESKTOP=$ROOT/apps/desktop/target/test-door/debug/cf-desktop
CF4=$ROOT/target/debug/cf4
APP=
TITLE=
FINISHED=

log() { printf '%s  %s\n' "$(date +%H:%M:%S)" "$*" >> "$OUT/steps.log"; }
pass() { printf 'PASS  %s\n' "$*" | tee -a "$OUT/verdict.txt"; }
fail() { printf 'FAIL  %s\n' "$*" | tee -a "$OUT/verdict.txt"; finish 1; }

# The harnesses' own settings files: names, change times and SHA-256 only, nothing read out.
SETTINGS_FILES=".claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json .config/devin/config.json .gemini/antigravity-cli/settings.json"
settings_times() {
  for f in $SETTINGS_FILES; do
    if [ -f "$HOME/$f" ]; then
      printf 'home/%s  %s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")" "$(shasum -a 256 "$HOME/$f" | cut -d' ' -f1)"
    else
      printf 'home/%s  (none)\n' "$f"
    fi
  done
}
# Whether they kept their times and contents: a change fails, but for RUNTIME_WRITTEN's, said.
settings_said() {
  [ -f "$OUT/settings-before.txt" ] || return 0
  settings_times > "$OUT/settings-after.txt"
  bad=0
  for f in $SETTINGS_FILES; do
    a=$(grep -F "home/$f  " "$OUT/settings-before.txt" || true)
    b=$(grep -F "home/$f  " "$OUT/settings-after.txt" || true)
    if [ "$a" = "$b" ]; then continue; fi
    case " $RUNTIME_WRITTEN " in
      *" $f "*) printf 'NOTE  ~/%s: rewritten while the run went on (a harness it started writes it as it starts): time and SHA-256 changed\n' "$f" | tee -a "$OUT/verdict.txt" ;;
      *) printf 'FAIL  ~/%s changed during the run (settings-before.txt, settings-after.txt)\n' "$f" | tee -a "$OUT/verdict.txt"; bad=1 ;;
    esac
  done
  [ "$bad" = 1 ] || printf 'PASS  the harnesses'"'"' settings files: each the same time and SHA-256 before and after%s\n' \
    "$(for f in $RUNTIME_WRITTEN; do printf ' (but ~/%s, said above if changed)' "$f"; done)" | tee -a "$OUT/verdict.txt"
  return "$bad"
}

build_all() {
  (cd "$ROOT" && cargo build -q)
  (cd "$ROOT/apps/ui" && pnpm build > /dev/null 2>&1)
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR=target/test-door cargo build -q --features pages-inside,test-door)
}

door() { python3 "$ROOT/scripts/live/mac-app/door.py" "$RUN/door.sock" "$1"; }
cf() { clean CF4_SOCKET="$DEMO_HOME/host.sock" "$CF4" --project "$PROJECT" "$@"; }
json() { printf '%s' "$1" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read()))'; }
# A question about the board, in Python: b is the board; T(id) and M(name) find one thing on it,
# C(state) is a task state's column on the board.
q() {
  cf --json board | python3 -c "import json,sys
b=json.load(sys.stdin)['board']
T=lambda i: next((t for t in b['tasks'] if t['id']==i), None)
M=lambda n: next((m for m in b['members'] if m['name']==n), None)
st=lambda m: (m['status'] or {}).get('state') if m['running'] else None
C=lambda s: {'lined': 'queued', 'reopened': 'working', 'checked': 'finished', 'cancelled': 'finished'}.get(s, s)
$1"
}
holds() { q "sys.exit(0 if ($1) else 1)" 2> /dev/null; }

# The run's own host: the cf-host process that holds the demo home's socket open (no command line
# read). Your own host holds another socket, and is never stopped.
host_pids() {
  ps -axo pid=,comm= | while read -r pid comm; do
    case "$comm" in */cf-host | cf-host) ;; *) continue ;; esac
    if lsof -a -p "$pid" -U -F n 2> /dev/null | grep -qxF "n$DEMO_HOME/host.sock"; then echo "$pid"; fi
  done
  return 0
}
# Every process the run's window started, and theirs: the host and the team's harnesses.
demo_pids() {
  [ -n "$APP" ] || return 0
  ps -axo pid=,ppid= | python3 -c "import sys
kids = {}
for line in sys.stdin:
    pid, ppid = line.split()
    kids.setdefault(ppid, []).append(pid)
todo, seen = ['$APP'], []
while todo:
    p = todo.pop()
    seen.append(p)
    todo.extend(kids.get(p, []))
print(','.join(seen))"
}
# None of them may reach provimux's ports: looked at each time the run waits.
PORT_LOOKS=0
ports_clear() {
  pids=$(demo_pids)
  [ -n "$pids" ] || return 0
  for port in 8317 8787; do
    if lsof -nP -a -p "$pids" -iTCP:"$port" > "$OUT/port-$port.txt" 2> /dev/null && [ -s "$OUT/port-$port.txt" ]; then
      fail "a process of the run reached port $port: $(tail -n +2 "$OUT/port-$port.txt" | head -3 | tr '\n' ' ')"
    fi
  done
  PORT_LOOKS=$((PORT_LOOKS + 1))
}

# ---- The window. -------------------------------------------------------------------------------
open_window() {
  rm -f "$RUN/door.sock"
  clean_exec CF4_HOST_BIN="$ROOT/target/debug/cf-host" CF4_TEST_DOOR="$RUN/door.sock" "$DESKTOP" >> "$RUN/app.log" 2>&1 &
  APP=$!
  n=0
  until [ -S "$RUN/door.sock" ]; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the window opened no door within 60 s"
    sleep 1
  done
  case "$(ps -o comm= -p "$APP")" in */cf-desktop) ;; *) fail "process $APP is not the run's cf-desktop: $(ps -o comm= -p "$APP")" ;; esac
  sleep 2
  door "$(cat "$ROOT/scripts/live/mac-app/page-helpers.js")" > /dev/null || fail "the helpers did not load in the page"
  n=0
  until cf project list > "$OUT/window-up.txt" 2>&1; do
    n=$((n + 1))
    [ "$n" -le 60 ] || fail "the demo's host did not answer within 60 s: $(head -2 "$OUT/window-up.txt")"
    sleep 1
  done
  [ -n "$(host_pids)" ] || fail "no cf-host holds $DEMO_HOME/host.sock"
  log "window: cf-desktop $APP; host $(host_pids | tr '\n' ' ')"
}
stop_all() {
  pids=$(host_pids)
  layout_put_back
  if [ -n "$APP" ]; then
    kill "$APP" 2> /dev/null || true
    wait "$APP" 2> /dev/null || true
    APP=
  fi
  clean "$CF4" host stop > "$OUT/host-stop.txt" 2>&1 || true
  for pid in $pids; do
    n=0
    while kill -0 "$pid" 2> /dev/null; do
      n=$((n + 1))
      if [ "$n" -gt 30 ]; then kill "$pid" 2> /dev/null || true; break; fi
      sleep 1
    done
  done
}
# The window of the run's cf-desktop: CGWindowList's owner PID is $APP and its layer 0, the
# largest on screen. "number x y width height", in points.
WINDOW_JS='function run(argv) {
  ObjC.import("CoreGraphics");
  const pid = Number(argv[0]);
  const list = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0)));
  let best = null;
  for (const w of list) {
    if (w.kCGWindowOwnerPID !== pid || w.kCGWindowLayer !== 0) continue;
    const b = w.kCGWindowBounds;
    if (!best || b.Width * b.Height > best.b.Width * best.b.Height) best = { id: w.kCGWindowNumber, b: b };
  }
  return best ? [best.id, best.b.X, best.b.Y, best.b.Width, best.b.Height].map(Math.round).join(" ") : "";
}'
# The first screen at 2x or more: "scale x y width height" of what windows may use, in points.
SCREENS_JS='function run() {
  ObjC.import("AppKit");
  const s = $.NSScreen.screens, top = s.objectAtIndex(0).frame.size.height;
  for (let i = 0; i < s.count; i++) {
    const one = s.objectAtIndex(i), v = one.visibleFrame;
    if (one.backingScaleFactor >= 2) return [one.backingScaleFactor, v.origin.x, top - (v.origin.y + v.size.height), v.size.width, v.size.height].map(Math.round).join(" ");
  }
  return "";
}'
window_info() { osascript -l JavaScript -e "$WINDOW_JS" "$APP"; }
# Puts the window on the Retina screen, $1 x $2 points, at its top, and checks it is so.
place_window() {
  # shellcheck disable=SC2046 # the words of each answer, on purpose
  set -- "$1" "$2" $(osascript -l JavaScript -e "$SCREENS_JS") $(window_info)
  [ "$#" = 12 ] || fail "no Retina (2x) screen, or no window of the run's: $*"
  # $3 scale, $4 x, $5 y, $6 width, $7 height of the screen; $8 the window's number.
  [ "$1" -le "$6" ] && [ "$2" -le "$7" ] || fail "a $1 x $2 window does not fit the Retina screen ($6 x $7)"
  x=$(($4 + ($6 - $1) / 2))
  y=$5
  if [ -x "$CUA" ]; then
    "$CUA" call set_window_frame "{\"pid\":$APP,\"window_id\":$8,\"x\":$x,\"y\":$y,\"width\":$1,\"height\":$2}" > "$OUT/place.json" 2>&1 \
      || fail "the window could not be placed: $(head -3 "$OUT/place.json")"
  else
    osascript -e "tell application \"System Events\" to tell (first process whose unix id is $APP) to set {position, size} of window 1 to {{$x, $y}, {$1, $2}}" > "$OUT/place.txt" 2>&1 \
      || fail "the window could not be placed (System Events needs Accessibility): $(cat "$OUT/place.txt")"
  fi
  sleep 2
  # shellcheck disable=SC2046
  set -- "$1" "$2" $(window_info)
  [ "$6" = "$1" ] && [ "$7" = "$2" ] || fail "the window is $6 x $7, not $1 x $2"
  log "window $3 placed at $x,$y, $1 x $2 points"
}
# Every window of the run's cf-desktop on screen, any layer: "number layer x y width height" each.
WINDOWS_JS='function run(argv) {
  ObjC.import("CoreGraphics");
  const pid = Number(argv[0]);
  const list = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0)));
  return list.filter((w) => w.kCGWindowOwnerPID === pid).map((w) => [w.kCGWindowNumber, w.kCGWindowLayer, w.kCGWindowBounds.X, w.kCGWindowBounds.Y, w.kCGWindowBounds.Width, w.kCGWindowBounds.Height].map(Math.round).join(" ")).join("\n");
}'
# Whether a capture is the window's own frame, drawn: opaque at the middle of its left, right, top
# and bottom edges (a capture of the window with another of the app's on screen beside it comes out
# smaller, at an offset, with clear edges), and not one flat colour.
EDGES_JS='function run(argv) {
  ObjC.import("AppKit");
  const rep = $.NSBitmapImageRep.imageRepWithData($.NSData.dataWithContentsOfFile(argv[0]));
  const w = Number(rep.pixelsWide), h = Number(rep.pixelsHigh);
  const at = [[3, h / 2], [w - 4, h / 2], [w / 2, 3], [w / 2, h - 4], [3, h / 4], [w - 4, (3 * h) / 4]];
  if (!at.every(([x, y]) => rep.colorAtXY(Math.round(x), Math.round(y)).alphaComponent > 0.98)) return "unframed";
  // A window not drawn yet comes out one flat colour: a grid of its points must show several.
  const seen = new Set();
  for (let i = 1; i < 12; i++) for (let j = 1; j < 12; j++) {
    const c = rep.colorAtXY(Math.round((w * i) / 12), Math.round((h * j) / 12));
    seen.add([c.redComponent, c.greenComponent, c.blueComponent].map((v) => Math.round(v * 255)).join(","));
  }
  return seen.size >= 4 ? "framed" : "blank";
}'
# The run's window alone, by its number, at its screen's own scale: $1 the PNG. Taken only while
# it is the app's one window on screen, and again (up to 6 times) until the capture is its frame.
capture() {
  [ "$(door "return document.querySelectorAll('.update-banner').length")" = 0 ] || fail "an update banner is shown: $(door "return window.__t.text('.update-banner')")"
  tries=0
  while :; do
    tries=$((tries + 1))
    others=$(osascript -l JavaScript -e "$WINDOWS_JS" "$APP" | grep -c . || true)
    if [ "$others" != 1 ]; then
      log "capture $1: $others windows of cf-desktop $APP on screen: $(osascript -l JavaScript -e "$WINDOWS_JS" "$APP" | tr '\n' ';')"
    else
      capture_once "$1"
      said=$(osascript -l JavaScript -e "$EDGES_JS" "$1")
      [ "$said" != framed ] || return 0
      log "capture $1: $said (not the window's own frame, or not drawn yet), taken again"
      # A window another covers whole is not drawn (macOS stops drawing what no one sees): the
      # second time, the run's window is brought to the front (cua-driver; the app it was over
      # keeps running, and is yours to bring back).
      if [ "$said" = blank ] && [ "$tries" = 2 ] && [ -x "$CUA" ]; then
        "$CUA" call bring_to_front "{\"pid\":$APP,\"window_id\":$(window_info | cut -d' ' -f1)}" > "$OUT/raise.json" 2>&1 || true
        log "capture $1: the window brought to the front: $(tr '\n' ' ' < "$OUT/raise.json" | cut -c1-160)"
      fi
    fi
    [ "$tries" -lt 6 ] || fail "no capture of the window's own frame in 6 tries: $1 (steps.log)"
    sleep 3
  done
}
capture_once() {
  # shellcheck disable=SC2046
  set -- "$1" $(window_info)
  [ "$#" = 6 ] || fail "the run's window is not on screen"
  rm -f "$1"
  if screencapture -x -o -l "$2" "$1" 2> /dev/null && [ -s "$1" ]; then
    how=screencapture
  elif [ -x "$CUA" ]; then
    "$CUA" call get_window_state "{\"pid\":$APP,\"window_id\":$2,\"include_accessibility_tree\":false,\"max_image_dimension\":0,\"screenshot_out_file\":\"$1\"}" > "$1.json" 2>&1 \
      || fail "cua-driver could not capture window $2 of $APP: $(head -3 "$1.json")"
    python3 -c 'import json, sys
d = json.load(open(sys.argv[1]))
sys.exit(0 if (d.get("pid"), d.get("window_id")) == (int(sys.argv[2]), int(sys.argv[3])) else 1)' "$1.json" "$APP" "$2" \
      || fail "cua-driver captured another window than $2 of $APP: $(head -c 300 "$1.json")"
    how=cua-driver
  else
    fail "screencapture may not record the screen here, and there is no cua-driver"
  fi
  px=$(sips -g pixelWidth "$1" | awk '/pixelWidth/ {print $2}')
  [ "$px" = $(($5 * 2)) ] || fail "captured $px pixels wide for a $5-point window: not 2x"
  log "captured window $2 of cf-desktop $APP ($how): $px pixels wide"
}
px_of() { sips -g "pixel$2" "$1" | awk "/pixel$2/ {print \$2}"; }
# The content of a capture at $3 x $4 pixels ($RUN/frame, from frame.swift below): its title bar
# cut off, its rounded bottom corners filled with the window's own ground beside them, and scaled
# to the size asked for when it is not that already: at the same shape, never up, never stretched.
frame() {
  w=$(px_of "$1" Width)
  h=$(($(px_of "$1" Height) - TITLE * 2))
  [ "$3" -le "$w" ] && [ "$4" -le "$h" ] || fail "$2 would be scaled up from $w x $h to $3 x $4"
  [ $(($3 * h)) = $(($4 * w)) ] || fail "$2 would be stretched from $w x $h to $3 x $4"
  "$RUN/frame" "$1" "$2" $((TITLE * 2)) "$3" "$4" || fail "$2 could not be framed"
  [ "$(px_of "$2" Width)x$(px_of "$2" Height)" = "${3}x$4" ] || fail "$2 is not $3 x $4"
  sips -Z 1400 "$2" --out "$RUN/previews/$(basename "$2")" > /dev/null
}
master_size() { place_window "$CONTENT_W" $((MASTER_H + TITLE)); }
store_size() { place_window "$CONTENT_W" $((STORE_H + TITLE)); }
# Whether this run takes the picture $1 (ONLY names those it takes; without it, every one).
wanted() {
  [ -n "${ONLY:-}" ] || return 0
  case " $ONLY " in *" $1 "*) return 0 ;; esac
  return 1
}
# Before each picture: no terminal shown whose screen the gate would refuse, no focus ring.
ready_to_shoot() {
  clean_terminals
  door "if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur(); return 1" > /dev/null
  sleep 1
}
# A master, at 2x: $1 its name.
shot() {
  wanted "$1" || { log "$1: not taken (not in ONLY)"; return 0; }
  stries=0
  while :; do
    ready_to_shoot
    capture "$RUN/raw/$1.png"
    frame "$RUN/raw/$1.png" "$SHOTS/$1.png" $((CONTENT_W * 2)) $((MASTER_H * 2))
    read_at_once "$1" || break
  done
  pass "$1.png: $((CONTENT_W * 2)) x $((MASTER_H * 2))"
}
# The picture $1 read by the gate at once: 1 (take it again) while it shows what the gate refuses
# (a screen changes between its check and the capture), SHOT_TRIES times (3) at the most.
read_at_once() {
  if gate "$SHOTS/$1.png" > "$OUT/gate-$1.txt" 2>&1; then return 1; fi
  stries=$((stries + 1))
  log "$1: the gate refused it ($(grep '^FAIL' "$OUT/gate-$1.txt" | head -1 | cut -c1-160)), try $stries"
  [ "$stries" -lt "${SHOT_TRIES:-3}" ] || return 1
  sleep 8
  return 0
}
# A Store image, at 16:9 and then 1920 x 1080: $1 its name; $2, a piece of script for the page
# once the window has its new size. The window is put back after.
store_shot() {
  wanted "$1" || { log "$1: not taken (not in ONLY)"; return 0; }
  store_size
  sleep "${SETTLE:-5}"
  [ -z "${2:-}" ] || door "$2" > /dev/null
  stries=0
  while :; do
    ready_to_shoot
    capture "$RUN/raw/$1.png"
    frame "$RUN/raw/$1.png" "$SHOTS/$1.png" 1920 1080
    read_at_once "$1" || break
  done
  pass "$1.png: 1920 x 1080"
  master_size
  sleep 2
}

# ---- The page, as a person uses it. --------------------------------------------------------------
press_label() { door "const b = [...document.querySelectorAll('button[aria-label]')].find((x) => x.getAttribute('aria-label') === $(json "$1")); if (!b) return 'none'; b.click(); return 'pressed'"; }
show_terminal() { press_label "Show @$1's terminal" > /dev/null; }
hide_terminal() { press_label "Hide @$1's terminal" > /dev/null; }
# Types into a member's terminal, its screen shown: as page-helpers.js's type(), but without
# focusing its text area first. A focused text field brings up macOS's Dictation orb, a window of
# the app's own beside it, which stays and comes out in the capture of the window.
type_to() {
  door "const term = document.querySelector('article[data-member=\"$1\"]'); if (!term) throw new Error('no terminal of $1'); (term.querySelector('.xterm-screen') || term).scrollIntoView({ block: 'nearest' }); const input = term.querySelector('.xterm-helper-textarea'); if (!input) throw new Error('no input in the terminal of $1'); input.dispatchEvent(new InputEvent('input', { data: $2, inputType: 'insertText', bubbles: true })); return 1"
}
close_dialogs() { door "for (const d of [...document.querySelectorAll('dialog[open]')].reverse()) d.close(); return 1" > /dev/null; sleep 0.5; }
# What was written to you, read (the inbox opened and closed), so no strip waits on the board.
read_inbox() {
  if holds "b['unreadForYou'] > 0"; then
    door "const t = window.__t; try { t.btn('Read them'); } catch (e) { t.btn('Read it'); } return 1" > /dev/null 2>&1 || true
    sleep 1.5
    close_dialogs
  fi
}

# A team member that waits in its terminal: none should, each is started without asking. Claude
# Code's own news of a setting ("dialog open") is closed with Esc, choosing nothing; a question to
# trust a folder, a sign-in, or a quota reached stops the run (no member is dropped silently).
answer_prompts() {
  stuck=$(q "print(' '.join(m['name'] for m in b['members'] if m['running'] and st(m) in ('blocked', 'error')))")
  for name in $stuck; do
    msg=$(q "m = M('$name'); print(((m['status'] or {}).get('msg') or '') + ' ' + (m['held'] or ''))")
    harness=$(q "print(M('$name')['harness'])")
    cf screen "$name" > "$OUT/stuck-$name.txt" 2>&1 || true
    case "$msg" in
      *[Tt]rust*) fail "$name ($harness) asks to trust $PROJECT: not answered (it would be saved). The owner trusts it once in $harness (cd $PROJECT && $harness), then runs this again" ;;
      *[Ss]ign*in* | *[Ll]og*in* | *[Qq]uota* | *[Cc]redit* | *[Ll]imit*) fail "$name ($harness) cannot work: $msg (stuck-$name.txt)" ;;
    esac
    if [ "$harness" = claude ] && [ "$msg" = "dialog open " ]; then
      show_terminal "$name"
      type_to "$name" "'\u001b'" > /dev/null || true
      log "$name: Claude Code's own dialog closed with Esc, nothing chosen"
      sleep 2
      continue
    fi
    # agy says blocked for a moment as it starts, and goes on by itself: only a wait that lasts.
    since=$RUN/stuck-since-$name
    [ -f "$since" ] || date +%s > "$since"
    if [ $(($(date +%s) - $(cat "$since"))) -gt 90 ]; then fail "$name ($harness) waits in its terminal for 90 s: $msg (stuck-$name.txt)"; fi
  done
  for f in "$RUN"/stuck-since-*; do
    [ -f "$f" ] || continue
    case " $stuck " in *" ${f##*stuck-since-} "*) ;; *) rm -f "$f" ;; esac
  done
}
# A question to you: answered in the inbox, as you would, "your call".
answer_you() {
  cf --json messages --all > "$OUT/messages-now.json"
  waiting=$(python3 -c "import json
ms = json.load(open('$OUT/messages-now.json'))['messages']
answered = {m.get('replyTo') for m in ms if m['kind'] == 'answer'}
print(' '.join(m['id'] for m in ms if m['kind'] == 'question' and m['to'] == 'you' and m['id'] not in answered))")
  [ -n "$waiting" ] || return 0
  door "const t = window.__t; try { t.btn('Read them'); } catch (e) { t.btn('Read it'); } return 1" > /dev/null 2>&1 || return 0
  sleep 1.5
  for id in $waiting; do
    # Its value set as typing would, without focus (no Dictation orb: see type_to).
    door "const el = document.querySelector('input[aria-label=\"Your answer to $id\"]'); if (!el) throw new Error('no answer field for $id'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, 'Your call: decide it yourself and go on.'); el.dispatchEvent(new Event('input', { bubbles: true })); return 1" > /dev/null || continue
    sleep 0.3
    door "const li = [...document.querySelectorAll('dialog[open] li')].find((l) => (l.querySelector('.strip-number') || {}).textContent === '$id'); const b = li && [...li.querySelectorAll('button')].find((x) => x.textContent.trim() === 'Answer' && !x.disabled); if (!b) throw new Error('no Answer for $id'); b.click(); return 1" > /dev/null || true
    log "answered $id in the inbox: your call"
    sleep 1
  done
  close_dialogs
}
# The words a member's terminal shows now must pass the gate's own list (a harness's banner:
# its extensions, its account): checked before a terminal is in a picture.
screen_clean() {
  cf screen "$1" > "$OUT/screen-$1.txt" 2>&1 || return 0
  SHOT_USER=$(id -un) SHOT_HOST=$(hostname -s) SHOT_DENY_PATTERNS=${SHOT_DENY_PATTERNS:-} python3 -I -c 'import os, re, sys
text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
# A path the terminal wrapped ("/Users/Shared/cf-" over "demo/pantry") is read whole.
home = re.search(r"/Users/(?!Shared/cf-demo)", re.sub(r"[ \t]*\n[ \t]*", "", text), re.I)
bad = [r"C:\\+Users|C:/+Users", r"provimux", r"(?<!\d)(8317|8787)(?!\d)", r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", r"(?<![A-Za-z0-9])(sk-|ghp_|github_pat_)"]
# A shell "sleep <n>" waiting on teammates, and a command or test shown failing.
bad += [r"\bsleep\s+[0-9]", "[\u00d7\u2717\u2716\u2718]", r"\bnot ok\b"]
bad += [re.escape(w) for w in (os.environ["SHOT_USER"], os.environ["SHOT_HOST"]) if len(w) >= 3]
bad += [p.strip() for p in re.split(r"[|\n]", os.environ.get("SHOT_DENY_PATTERNS", "")) if p.strip()]
sys.exit(1 if home or any(re.search(p, text, re.I) for p in bad) else 0)' "$OUT/screen-$1.txt"
}
# Shown terminals whose screen is not clean: waited for (a harness's banner scrolls away, a test
# run ends), up to CLEAN_TRIES looks 8 s apart; then hidden for the picture (the Chief's and a
# Counsel's by folding their column).
clean_terminals() {
  looks=0
  while :; do
    unclean=
    for name in $(door "return [...document.querySelectorAll('article.terminal-card[data-member]')].map((a) => a.dataset.member).join(' ')" | tr -d '"'); do
      screen_clean "$name" || unclean="$unclean $name"
    done
    [ -n "$unclean" ] || return 0
    looks=$((looks + 1))
    [ "$looks" -lt "${CLEAN_TRIES:-4}" ] || break
    log "waiting for the screen of$unclean: it holds what the gate refuses"
    sleep 8
  done
  for name in $unclean; do
    case "$(q "print(M('$name')['role'])")" in
      chief) press_label "Hide Chief" > /dev/null ;;
      counsel) press_label "Hide Counsel" > /dev/null ;;
      *) hide_terminal "$name" ;;
    esac
    log "hid $name's terminal for the picture: its screen holds what the gate refuses (screen-$name.txt)"
  done
}

# The backups TEAM names, added once the work is pictured, as you would in Project settings
# later: on the board they are a row each, which the board's picture has no room for.
add_backups() {
  printf '%s\n' "$TEAM" | while IFS='|' read -r name _ _ _ _ _ bh bm be; do
    [ -n "$bh" ] || continue
    set -- team backup "$name" --harness "$bh"
    [ -z "$bm" ] || set -- "$@" --model "$bm"
    [ -z "$be" ] || set -- "$@" --effort "$be"
    cf "$@" >> "$OUT/team.txt" 2>&1 || echo "FAIL backup of $name" >> "$OUT/team.txt"
  done
  ! grep -q '^FAIL backup' "$OUT/team.txt" || fail "a backup could not be added: $(grep '^FAIL backup' "$OUT/team.txt" | tr '\n' ' ')"
}

# The board from its table's head (what waits for you is said in the bar above), its first row
# just under the head, which stays.
BOARD_TOP="const t = document.querySelector('table.kanban'); if (!t) return 0; t.scrollIntoView({ block: 'start' }); const th = t.querySelector('thead th'), row = t.tBodies[0] && t.tBodies[0].rows[0]; let c = t.parentElement; while (c && c.scrollHeight <= c.clientHeight) c = c.parentElement; if (c && th && row) c.scrollTop += row.getBoundingClientRect().top - th.getBoundingClientRect().bottom; return 1"

# ---- The panorama (PANORAMA=1, with ONLY=hero-team). -------------------------------------------
# hero-team.png as the site's head shows it: four columns side by side in a window PANO_W points
# wide: the Projects list (pantry, the current one, and the fictional DEMO_PROJECTS, with no
# team), the Counsel's second opinion, the Chief, and the whole board. No member's terminal is
# shown, so no Terminals column takes room, and the splitters are moved with the keyboard as a
# person would: the Counsel and the Chief to their least, then PANO_COUNSEL and PANO_CHIEF steps
# wider, so the board keeps its table of six columns. While the table is taller than the board,
# role bands are folded, the lowest first (a folded band still says how many of it are at work):
# those with no card, then those with finished ones only, then any; never the leads' nor the
# first under them (the workers', with their backups). The backups TEAM names are added first.
# The layout it changes (cf4.layout.*, in the test window's own storage, which other test runs
# share) is put back after. 1 (not now) while the Chief's or the Counsel's screen holds what the
# gate refuses, or tells of trouble.
PANO_BACKUPS=
PANO_FOLDED=
PANO_FIT=
role_member() { printf '%s\n' "$TEAM" | awk -F'|' -v r="$1" '$3 == r {print $1; exit}'; }
# Whether to take it now: tasks in three columns or more, one at work and one done or finished;
# the leads' and the workers' (the bands kept open) in three columns or more too, until
# PANO_PATIENCE s after the Counsel's answer; and the Chief's and the Counsel's screens clean,
# with words on them, and telling of no trouble (pano_calm).
panorama_ready() {
  holds "len(b['tasks']) >= 6 and len({C(t['state']) for t in b['tasks']}) >= 3 and any(C(t['state']) == 'working' for t in b['tasks']) and any(C(t['state']) in ('done', 'finished') for t in b['tasks'])" || return 1
  case "$COUNSEL_DONE" in
    *[!0-9]*) ;;
    *)
      [ $(($(date +%s) - COUNSEL_DONE)) -ge "${PANO_PATIENCE:-300}" ] \
        || holds "len({C(t['state']) for t in b['tasks'] if t['assignee'] and M(t['assignee']) and M(t['assignee'])['role'] in ('lead', 'worker')}) >= 3" || return 1
      ;;
  esac
  for name in $(role_member chief) $(role_member counsel); do
    screen_clean "$name" && [ "$(grep -c '[[:alpha:]]' "$OUT/screen-$name.txt")" -ge 8 ] && pano_calm "$name" || return 1
  done
}
# Whether the screen screen_clean last read of $1 tells of no trouble, as the site's head should
# not: a stall, a retry, an error (but code's ".error"), a quota or a limit, a failure (but
# "0 failed").
pano_calm() {
  ! grep -Eiq '\bstall(s|ed)?\b|\bretr(y|ying|ies)\b|(^|[^.[:alnum:]_])errors?\b|\bquota\b|rate.?limit|cooldown|([^0] |^)failed\b|\bfailure\b' "$OUT/screen-$1.txt"
}
# What the panorama must show, said by the page: "ok", or what is not so.
PANO_CHECK='const has = (l) => document.querySelector("button[aria-label=\"" + l + "\"]") !== null;
const why = [];
for (const l of ["Hide Projects", "Hide Counsel", "Hide Chief", "Hide Board"]) if (!has(l)) why.push(l.slice(5) + " folded");
if (document.querySelector(".col-divider[aria-label=\"Resize board and terminals\"]")) why.push("a Terminals column");
const board = document.querySelector(".col-body.board"), t = board && board.querySelector("table.kanban"), head = t && t.querySelector("thead");
if (!head || getComputedStyle(head).display !== "table-header-group") why.push("the board is not its table");
else if (head.querySelectorAll("th[data-state]").length !== 6) why.push("the board has not six columns");
if (board && board.scrollWidth > board.clientWidth + 1) why.push("the board scrolls sideways");
const cur = document.querySelector("li.project[data-current=\"true\"] .project-name");
if (!cur || cur.textContent !== "pantry") why.push("pantry is not the current project");
if (document.querySelectorAll("li.project").length < 3) why.push("fewer than three projects");
return why.length ? why.join("; ") : "ok";'
# One splitter ($1, its label) moved with key $2 at most $3 times, one key a time; ArrowLeft
# stops at the left column's least.
pano_split() {
  said=moved
  i=0
  while [ "$i" -lt "$3" ]; do
    i=$((i + 1))
    said=$(door "const d = document.querySelector('.col-divider[aria-label=\"$1\"]'); if (!d) return 'none'; if ('$2' === 'ArrowLeft' && Number(d.getAttribute('aria-valuenow')) <= Number(d.getAttribute('aria-valuemin'))) return 'least'; d.dispatchEvent(new KeyboardEvent('keydown', { key: '$2', bubbles: true })); return 'moved'" | tr -d '"')
    [ "$said" = moved ] || break
    sleep 0.3
  done
  [ "$said" != none ] || fail "no splitter \"$1\" for the panorama"
}
# The bands to fold while the table is taller than the board: $1 empty (no card), finished
# (finished cards only) or any; never the leads' nor the first under them. Each folded one is
# kept in PANO_FOLDED; PANO_FIT is then "fits", or "none" (nothing more to fold).
pano_fold() {
  while :; do
    door "$BOARD_TOP" > /dev/null
    sleep 0.5
    said=$(door "const board = document.querySelector('.col-body.board'), t = board && board.querySelector('table.kanban'); if (!t) return 'none'; if (t.getBoundingClientRect().bottom <= board.getBoundingClientRect().bottom) return 'fits'; const cards = (g, states) => [...g.querySelectorAll('td[data-state] .card, td[data-state] .stack')].filter((c) => states.includes(c.closest('td').dataset.state)).length; const busy = '$1' === 'empty' ? ['backlog', 'queued', 'working', 'waiting', 'done', 'finished'] : ['queued', 'working', 'waiting', 'done']; const bands = [...t.querySelectorAll('tbody.role-group')].filter((one) => one.dataset.group !== 'lead'); const g = bands.filter((one, i) => i > 0 && one.dataset.open === 'true' && ('$1' === 'any' || cards(one, busy) === 0)).pop(); if (!g) return 'none'; g.querySelector('button.fold-group').click(); return g.dataset.group" | tr -d '"')
    case "$said" in fits | none) PANO_FIT=$said; return 0 ;; esac
    PANO_FOLDED="$PANO_FOLDED $said"
    sleep 1
  done
}
# The window's layout storage put back as it was before the panorama (when it was taken).
layout_put_back() {
  [ -n "$APP" ] && [ -s "$OUT/layout-before.json" ] || return 0
  if door "const was = JSON.parse($(cat "$OUT/layout-before.json")); for (let i = localStorage.length - 1; i >= 0; i--) { const k = localStorage.key(i); if (k.startsWith('cf4.layout.') && !(k in was)) localStorage.removeItem(k); } for (const k of Object.keys(was)) localStorage.setItem(k, was[k]); return 1" > /dev/null 2>&1; then
    log "the window's layout storage put back as before the panorama"
  else
    log "the window's layout storage could not be put back"
  fi
}
pano_restore() {
  for role in $PANO_FOLDED; do
    door "const g = document.querySelector('tbody.role-group[data-group=\"$role\"][data-open=\"false\"]'); if (g) g.querySelector('button.fold-group').click(); return 1" > /dev/null || true
  done
  PANO_FOLDED=
  layout_put_back
}
panorama() {
  chief=$(role_member chief)
  counsel=$(role_member counsel)
  if [ -z "$PANO_BACKUPS" ]; then add_backups; PANO_BACKUPS=1; sleep 3; fi
  for name in $chief $counsel; do screen_clean "$name" && pano_calm "$name" || return 1; done
  read_inbox
  close_dialogs
  PANO_W=${PANO_W:-$(osascript -l JavaScript -e "$SCREENS_JS" | awk '{print ($4 > 1920 ? 1920 : $4)}')}
  [ "$PANO_W" -ge "$CONTENT_W" ] || fail "the Retina screen gives $PANO_W points: less than $CONTENT_W for the panorama"
  [ -s "$OUT/layout-before.json" ] \
    || door "const o = {}; for (let i = 0; i < localStorage.length; i++) { const k = localStorage.key(i); if (k.startsWith('cf4.layout.')) o[k] = localStorage.getItem(k); } return JSON.stringify(o)" > "$OUT/layout-before.json" \
    || fail "the window's layout storage could not be read"
  door "const li = [...document.querySelectorAll('li.project')].find((l) => l.querySelector('.project-name').textContent === 'pantry'); if (!li) throw new Error('no pantry'); if (li.dataset.current !== 'true') li.querySelector('.project-select').click(); return 1" > /dev/null || fail "pantry is not in the Projects list"
  sleep 1
  for label in "Show Projects" "Show Counsel" "Show Chief" "Show Board"; do press_label "$label" > /dev/null; done
  n=0
  # The board's own eye on each member's row: a lead's card stays in the page while hidden.
  until [ "$(door "const bs = [...document.querySelectorAll('.col-body.board button[aria-label]')].filter((b) => /^Hide @[^ ]+'s terminal\$/.test(b.getAttribute('aria-label'))); bs.forEach((b) => b.click()); return bs.length")" = 0 ]; do
    n=$((n + 1))
    [ "$n" -le 5 ] || fail "the members' terminals could not be hidden for the panorama"
    sleep 1
  done
  place_window "$PANO_W" $((MASTER_H + TITLE))
  pano_split "Resize counsel and chief" ArrowLeft 40
  pano_split "Resize chief and board" ArrowLeft 40
  pano_split "Resize chief and board" ArrowRight $((${PANO_CHIEF:-0} + ${PANO_COUNSEL:-0}))
  pano_split "Resize counsel and chief" ArrowRight "${PANO_COUNSEL:-0}"
  sleep "${SETTLE:-5}"
  pano_fold empty
  [ "$PANO_FIT" = fits ] || pano_fold finished
  [ "$PANO_FIT" = fits ] || pano_fold any
  # The board from its top (what waits for you, then the table) when the table fits so, else
  # from the table's head: never a box cut in half at the top.
  [ "$(door "const board = document.querySelector('.col-body.board'), t = board && board.querySelector('table.kanban'); if (!t) return 'no'; for (let c = t.parentElement; c; c = c.parentElement) { c.scrollTop = 0; if (c === board) break; } return t.getBoundingClientRect().bottom <= board.getBoundingClientRect().bottom ? 'whole' : 'no'" | tr -d '"')" = whole ] \
    || door "$BOARD_TOP" > /dev/null
  why=$(door "$PANO_CHECK" | tr -d '"')
  [ "$why" = ok ] || fail "the panorama's layout: $why"
  stries=0
  while :; do
    for name in $chief $counsel; do
      if ! { screen_clean "$name" && pano_calm "$name"; }; then pano_restore; return 1; fi
    done
    ports_clear
    door "if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur(); return 1" > /dev/null
    sleep 1
    capture "$RUN/raw/hero-team.png"
    why=$(door "$PANO_CHECK" | tr -d '"')
    [ "$why" = ok ] || fail "the panorama's layout changed as it was taken: $why"
    frame "$RUN/raw/hero-team.png" "$SHOTS/hero-team.png" $((PANO_W * 2)) $((MASTER_H * 2))
    read_at_once hero-team || break
  done
  pass "hero-team.png: $((PANO_W * 2)) x $((MASTER_H * 2)), the panorama (bands folded to fit:${PANO_FOLDED:- none})"
  HERO=$(q "print(', '.join(m['name'] + ' (' + m['harness'] + ')' for m in b['members'] if st(m) == 'working'))")
  [ -n "$HERO" ] || HERO="the team at rest"
  log "panorama: at work $HERO; tasks $(q "print(', '.join(t['id'] + ' ' + t['state'] for t in b['tasks']))")"
  pano_restore
}

# ---- How a run ends. ---------------------------------------------------------------------------
finish() {
  code=$1
  FINISHED=1
  stop_all
  [ -z "$(host_pids)" ] || code=1
  settings_said || code=1
  python3 -I -c 'import os, re, sys
for top, _, names in os.walk(sys.argv[1]):
    for name in names:
        path = os.path.join(top, name)
        try:
            text = open(path, encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue
        masked = re.sub(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", "[an email]", text)
        if masked != text:
            open(path, "w", encoding="utf-8").write(masked)' "$RUN" 2> /dev/null || true
  if [ "$code" = 0 ]; then echo "VERDICT: passed" | tee -a "$OUT/verdict.txt"; else echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"; fi
  echo "kept: $RUN"
  exit "$code"
}
# shellcheck disable=SC2329 # called by the trap below
on_exit() {
  code=$?
  if [ -z "$FINISHED" ]; then
    FINISHED=1
    stop_all
    settings_said || true
    echo "FAIL  the run stopped at a step that did not finish (exit $code); see $OUT/steps.log and $RUN/app.log" | tee -a "$OUT/verdict.txt"
    echo "VERDICT: failed" | tee -a "$OUT/verdict.txt"
  fi
}
trap on_exit EXIT
trap 'exit 130' INT TERM HUP

# ---- 1. A fresh demo, the window on it, and the team. ----------------------------------------------
settings_times > "$OUT/settings-before.txt"
if [ "${BUILD:-1}" != 0 ]; then build_all; fi
make_demo
seed_machines
open_window
# The Local Network notice (shown once to a home that ran before: machines.json is there), read
# and dismissed as you would.
door "const n = [...document.querySelectorAll('.update-banner')].find((x) => x.textContent.includes('Local Network')); const b = n && [...n.querySelectorAll('button')].find((x) => x.textContent.trim() === 'Dismiss'); if (b) b.click(); return 1" > /dev/null
TITLE=0
place_window "$CONTENT_W" $((MASTER_H + 60))
TITLE=$(( $(window_info | cut -d' ' -f5) - $(door "return window.innerHeight") ))
[ "$TITLE" -ge 0 ] && [ "$TITLE" -le 60 ] || fail "the title bar measures $TITLE points"
master_size
log "title bar $TITLE points; the window $CONTENT_W x $((MASTER_H + TITLE))"

CHIEF_ROW=$(printf '%s\n' "$TEAM" | awk -F'|' '$3 == "chief" {print; exit}')
[ -n "$CHIEF_ROW" ] || fail "TEAM has no chief row"
IFS='|' read -r CHIEF_NAME CHIEF_HARNESS _ _ CHIEF_MODEL CHIEF_EFFORT _ <<EOF
$CHIEF_ROW
EOF
add_project_with_chief() {
  dir=$1; pname=$2
  set -- project add "$dir" --name "$pname" --harness "$CHIEF_HARNESS" --chief-name "$CHIEF_NAME"
  [ -z "$CHIEF_MODEL" ] || set -- "$@" --model "$CHIEF_MODEL"
  [ -z "$CHIEF_EFFORT" ] || set -- "$@" --effort "$CHIEF_EFFORT"
  cf "$@"
}
add_project_with_chief "$PROJECT" pantry > "$OUT/project.txt" 2>&1 || fail "the project could not be added: $(cat "$OUT/project.txt")"
cf project specs --on --folder .specs --variant core >> "$OUT/project.txt" 2>&1 || fail "Specmint could not be turned on: $(tail -2 "$OUT/project.txt")"
if [ -n "${PANORAMA:-}" ]; then
  cf project describe "A small CLI for a home pantry: stock, use-by dates" >> "$OUT/project.txt" 2>&1 || fail "pantry could not be described"
  printf '%s\n' "$DEMO_PROJECTS" | while IFS='|' read -r name about; do
    [ -n "$name" ] || continue
    rm -rf "${DEMO:?}/$name"
    mkdir -p "$DEMO/$name"
    printf '# %s\n\n%s.\n' "$name" "$about" > "$DEMO/$name/README.md"
    { add_project_with_chief "$DEMO/$name" "$name" \
      && clean CF4_SOCKET="$DEMO_HOME/host.sock" "$CF4" --project "$DEMO/$name" project close \
      && clean CF4_SOCKET="$DEMO_HOME/host.sock" "$CF4" --project "$DEMO/$name" project describe "$about"; } >> "$OUT/project.txt" 2>&1 \
      || echo "FAIL project $name" >> "$OUT/project.txt"
  done
  ! grep -q '^FAIL project' "$OUT/project.txt" || fail "a demo project could not be added: $(grep '^FAIL project' "$OUT/project.txt" | tr '\n' ' ')"
fi
# shellcheck disable=SC2034 # the backup's fields are read by add_backups
printf '%s\n' "$TEAM" | while IFS='|' read -r name harness role tier model effort bh bm be; do
  [ "$role" = chief ] && continue
  set -- team add "$name" --harness "$harness" --role "$role"
  [ -z "$tier" ] || set -- "$@" --tier "$tier"
  [ -z "$model" ] || set -- "$@" --model "$model"
  [ -z "$effort" ] || set -- "$@" --effort "$effort"
  cf "$@" >> "$OUT/team.txt" 2>&1 || echo "FAIL $name" >> "$OUT/team.txt"
done
! grep -q '^FAIL' "$OUT/team.txt" || fail "the team could not be made: $(grep -B1 '^FAIL' "$OUT/team.txt" | head -4 | tr '\n' ' ')"
COORDS=$(printf '%s\n' "$TEAM" | awk -F'|' '$3 == "chief" || $3 == "lead" || $3 == "counsel" {printf "%s ", $1}')
for name in $COORDS; do cf team start "$name" >> "$OUT/team.txt" 2>&1 || true; done
COORDS_PY=$(printf '%s\n' "$COORDS" | python3 -c 'import sys; print(repr(sys.stdin.read().split()))')
n=0
until holds "all(M(n) and M(n)['running'] and st(M(n)) in ('idle', 'done') for n in $COORDS_PY)"; do
  answer_prompts
  n=$((n + 3))
  [ "$n" -le 180 ] || fail "the Chief and the leads were not at rest within 180 s: $(cf board 2>&1 | head -12 | tr '\n' ' ')"
  sleep 3
done
pass "1 team on the board: $(q "print('; '.join(m['name'] + ' ' + m['harness'] + ' ' + (m['model'] or '') for m in b['members']))")"

# ---- 2. The work: the Chief briefed in its terminal, as you would. ---------------------------------
press_label "Hide Projects" > /dev/null
for name in $(printf '%s\n' "$TEAM" | awk -F'|' '$3 == "lead" {print $1}'); do show_terminal "$name"; done
if [ "${WORK:-1}" != 0 ]; then
# One rule to each lead first, as you would type it: no shell sleep to wait. A harness left to
# itself may run "sleep 15" while its team works, and the picture would show it.
NO_SLEEP="One rule from me before work starts: never run shell sleep or a polling loop to wait for teammates or results. End your turn instead; the board brings you every result. Put the same rule in each task brief you give. Reply with only OK."
LEADS=$(printf '%s\n' "$TEAM" | awk -F'|' '$3 == "lead" {printf "%s ", $1}')
for name in $LEADS; do
  type_to "$name" "$(json "$NO_SLEEP")" > /dev/null || fail "$name's terminal could not be typed in"
  sleep 1
  type_to "$name" "'\r'" > /dev/null
done
sleep 5
n=0
until holds "all(st(M(n)) in ('idle', 'done') for n in $COORDS_PY)"; do
  answer_prompts
  n=$((n + 3))
  [ "$n" -le 180 ] || fail "the leads did not come back to rest after the rule within 180 s"
  sleep 3
done
log "the no-sleep rule typed to $LEADS"
BRIEF="Please build the use-by alerts in .specs/use-by-alerts/SPEC.md. Do not ask me anything: decide yourself. With cf4 task new, give lead1 Phase 1 (useBy on items, validated on add, and Pantry.expiring(days, today)) and lead2 Phase 2 (the pantry expiring command in src/cli.ts and the README section), both at once: lead2 codes against the API the spec gives, without waiting for lead1. In each lead's brief, ask it to split its feature into three small tasks for the team, by role and tier: the code to a standard worker; then, each with --needs on that code task, its tests to a standard tester and a review of the change to a standard reviewer. Never run shell sleep or a polling loop to wait: end your turn, and the board brings you every result; put the same rule in each lead's brief. Use only this folder and the board. When both features are finished and you have run npm test yourself, tell me with cf4 say you."
# The panorama's brief: the same work, with a task for each role on its board.
[ -z "${PANORAMA:-}" ] || BRIEF="Please build the use-by alerts in .specs/use-by-alerts/SPEC.md. Do not ask me anything: decide yourself. With cf4 task new, give lead1 Phase 1 (useBy on items, validated on add, and Pantry.expiring(days, today)) and lead2 Phase 2 (the pantry expiring command in src/cli.ts and the README section), both at once: lead2 codes against the API the spec gives, without waiting for lead1. In each lead's brief, ask it to split its feature into small tasks for the team with cf4 task new, by role and tier. lead1: a short read-only check of the date API to a standard architect; the code to a standard worker; then, each with --needs on that code task, its tests to a standard tester and a review of the change to a standard reviewer. lead2: the expiring command's output (columns, soonest first, expired flagged) to a standard frontend designer; the README section to a standard worker, with --needs on that output task; a short read-only note on the --days default to a standard architect. Never run shell sleep or a polling loop to wait: end your turn, and the board brings you every result; put the same rule in each lead's brief. Use only this folder and the board. When both features are finished and you have run npm test yourself, tell me with cf4 say you."
printf '%s\n' "$BRIEF" > "$OUT/brief.txt"
type_to chief "$(json "$BRIEF")" > /dev/null || fail "the Chief's terminal could not be typed in"
sleep 1
type_to chief "'\r'" > /dev/null
log "the brief typed to the Chief"

# Scenes taken as the work reaches them: the team at work, taken again each time more of it is at
# work (each terminal shown clean), and the board once work is done, lined up and under way.
HERO=
HERO_BEST=0
HERO_LEAST=${HERO_LEAST:-3}
HERO_GOOD=${HERO_GOOD:-5}
BOARD=
# How many members are at work with a terminal fit to be shown, on three harnesses or more and
# with a team member among them (not only the Chief and the leads); 0 when not.
hero_score() {
  working=$(q "print(' '.join(m['name'] for m in b['members'] if st(m) == 'working' and m['role'] != 'counsel'))")
  fit=
  for name in $working; do
    # Clean, and showing some of its work: eight lines of words at the least.
    screen_clean "$name" && [ "$(grep -c '[[:alpha:]]' "$OUT/screen-$name.txt")" -ge 8 ] && fit="$fit $name"
  done
  # shellcheck disable=SC2086 # one word each
  set -- $fit
  [ "$#" -ge "$HERO_LEAST" ] || { echo 0; return 0; }
  FIT_PY=$(printf '%s\n' "$fit" | python3 -c 'import sys; print(repr(sys.stdin.read().split()))')
  if holds "len({M(n)['harness'] for n in $FIT_PY}) >= 3 and any(M(n)['role'] not in ('chief', 'lead') for n in $FIT_PY)"; then echo "$#"; else echo 0; fi
}
# The terminals beside the board: the leads', and those of the team members at work.
arrange_terminals() {
  for name in $(q "print(' '.join(m['name'] for m in b['members'] if m['running'] and m['role'] not in ('chief', 'counsel')))"); do
    if holds "M('$name')['role'] == 'lead' or st(M('$name')) == 'working'"; then show_terminal "$name"; else hide_terminal "$name"; fi
  done
  # A terminal just shown draws its screen anew.
  sleep 5
}
# One look: the harnesses' questions and yours, the ports, and the team picture, taken again
# when more of the team is at work than in the last.
look() {
  answer_prompts
  answer_you
  ports_clear
  # With PANORAMA, the team picture is the panorama, taken once the Counsel has answered.
  [ -z "${PANORAMA:-}" ] || return 0
  score=$(hero_score)
  if [ "$score" -gt "$HERO_BEST" ]; then
    read_inbox
    # The team picture is the Chief, the board and the terminals: a Counsel's column is folded.
    press_label "Hide Counsel" > /dev/null
    arrange_terminals
    shot hero-team
    store_shot store-01-team
    press_label "Show Counsel" > /dev/null
    HERO_BEST=$score
    HERO=$(q "print(', '.join(m['name'] + ' (' + m['harness'] + ')' for m in b['members'] if st(m) == 'working'))")
    log "hero ($score at work, each terminal clean): $HERO"
  fi
}
# The Counsel's second opinion, asked in its terminal once the leads have split their features, and
# pictured beside the Chief and the compact board once it has answered.
COUNSEL=$(printf '%s\n' "$TEAM" | awk -F'|' '$3 == "counsel" {print $1; exit}')
COUNSEL_ASKED=
COUNSEL_DONE=
if [ -z "$COUNSEL" ] || { ! wanted counsel-workspace && [ -z "${PANORAMA:-}" ]; }; then COUNSEL_DONE=no; fi
COUNSEL_ASK="Second opinion, please, read only: look at .specs/use-by-alerts/SPEC.md and at the board (cf4 board), then tell me here in at most five short bullets whether the split between lead1 and lead2 is sound and the one risk you would watch. Do not run shell sleep or wait for anyone: answer from what you see now."
counsel_step() {
  if [ -z "$COUNSEL_ASKED" ]; then
    holds "len(b['tasks']) >= 4 and st(M('$COUNSEL')) in ('idle', 'done')" || return 0
    type_to "$COUNSEL" "$(json "$COUNSEL_ASK")" > /dev/null || fail "$COUNSEL's terminal could not be typed in"
    sleep 1
    type_to "$COUNSEL" "'\r'" > /dev/null
    COUNSEL_ASKED=$(date +%s)
    log "asked $COUNSEL for a second opinion"
    return 0
  fi
  [ $(($(date +%s) - COUNSEL_ASKED)) -ge 30 ] || return 0
  holds "st(M('$COUNSEL')) in ('idle', 'done')" || return 0
  screen_clean "$COUNSEL" || return 0
  read_inbox
  press_label "Show Counsel" > /dev/null
  press_label "Show Chief" > /dev/null
  press_label "Hide Terminals" > /dev/null
  sleep 3
  shot counsel-workspace
  press_label "Show Terminals" > /dev/null
  COUNSEL_DONE=$(date +%s)
  log "the Counsel's second opinion pictured"
}
started=$(date +%s)
until [ -n "$HERO" ] && { [ -n "${PANORAMA:-}" ] || { [ -n "$BOARD" ] && [ -n "$COUNSEL_DONE" ]; }; }; do
  [ $(($(date +%s) - started)) -le "$LIMIT" ] || fail "the team did not reach the scenes within $LIMIT s (hero: ${HERO:-no}, board: ${BOARD:-no}, counsel: ${COUNSEL_DONE:-no}): $(cf board 2>&1 | head -20 | tr '\n' ' ')"
  look
  [ -n "$COUNSEL_DONE" ] || counsel_step
  if [ -n "${PANORAMA:-}" ] && [ -n "$COUNSEL_DONE" ] && panorama_ready; then
    panorama || log "panorama: not yet (the Chief's or the Counsel's screen holds what the gate refuses, or tells of trouble)"
  fi
  if [ -n "${PANORAMA:-}" ] && [ -z "$HERO" ] && [ -n "$COUNSEL_DONE" ] \
    && holds "len(b['tasks']) >= 6 and not any(C(t['state']) in ('backlog', 'queued', 'working', 'waiting', 'done') for t in b['tasks'])"; then
    fail "the work ended before the panorama could be taken (steps.log, screen-*.txt): run it again"
  fi
  if [ -n "$HERO" ] && [ -z "$BOARD" ] && holds "len(b['tasks']) >= 5 and any(t['state'] in ('done', 'finished', 'checked') for t in b['tasks']) and any(t['state'] in ('lined', 'queued') for t in b['tasks']) and any(t['state'] == 'working' for t in b['tasks'])"; then
    if wanted board-dependencies || wanted store-02-board; then
      read_inbox
      press_label "Hide Counsel" > /dev/null
      press_label "Hide Chief" > /dev/null
      press_label "Hide Terminals" > /dev/null
      sleep 1
      door "$BOARD_TOP" > /dev/null
      shot board-dependencies
      store_shot store-02-board "$BOARD_TOP"
      press_label "Show Counsel" > /dev/null
      press_label "Show Chief" > /dev/null
      press_label "Show Terminals" > /dev/null
    fi
    BOARD=$(q "print(', '.join(t['id'] + ' ' + t['state'] for t in b['tasks']))")
    log "board: $BOARD"
  fi
  [ -n "$BOARD" ] && [ -n "$COUNSEL_DONE" ] && [ -z "${PANORAMA:-}" ] || sleep 8
done
pass "2 the team at work ($HERO), the board ($BOARD), the Counsel ($COUNSEL_DONE)"
fi
# With PANORAMA and WORK=0: the panorama of the team at rest, to try its layout.
if [ -n "${PANORAMA:-}" ] && [ "${WORK:-1}" = 0 ]; then
  n=0
  until panorama; do
    n=$((n + 1))
    [ "$n" -lt 6 ] || fail "no panorama in 6 tries: the Chief's or the Counsel's screen holds what the gate refuses"
    sleep 8
  done
fi

if [ -n "${PANORAMA:-}" ]; then
  pass "3 the panorama ($HERO); $PORT_LOOKS looks at ports 8317 and 8787, none reached"
else

# ---- 3. The views over it: Specs, Switch, the machines, Project settings. ------------------------
close_dialogs
if wanted specs-history || wanted store-03-specs-history; then
  read_inbox
  door "window.__t.btn('Project specs'); return 1" > /dev/null || fail "no Project specs"
  sleep 2
  door "const a = document.querySelector('.specs-tree button[data-path\$=\"use-by-alerts/SPEC.md\"]'); if (!a) throw new Error('no use-by-alerts/SPEC.md'); a.click(); return 1" > /dev/null || fail "the spec could not be opened"
  sleep 2
  shot specs-history
  store_shot store-03-specs-history
  close_dialogs
fi

read_inbox
door "window.__t.btnWhere('Switch', 'article.terminal-card[data-member=\"lead1\"]', ''); return 1" > /dev/null || fail "no Switch on lead1's card"
sleep 1
door "window.__t.set('select[aria-label=\"Harness for the switch of lead1\"]', 'claude'); return 1" > /dev/null || fail "no harness to switch lead1 to"
n=0
until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for the switch of lead1\"]'); return s !== null && [...s.options].some((o) => o.value.includes('sonnet'))")" = true ]; do
  n=$((n + 1)); [ "$n" -le 60 ] || fail "Claude Code listed no model to switch lead1 to"; sleep 1
done
door "const t = window.__t, s = document.querySelector('select[aria-label=\"Model for the switch of lead1\"]'); t.set('select[aria-label=\"Model for the switch of lead1\"]', [...s.options].map((o) => o.value).find((v) => v.includes('sonnet'))); const e = document.querySelector('select[aria-label=\"Effort for the switch of lead1\"]'); if (e && [...e.options].some((o) => o.value === 'medium')) t.set('select[aria-label=\"Effort for the switch of lead1\"]', 'medium'); return 1" > /dev/null
sleep 1
[ "$(door "return document.querySelector('dialog[open]').innerText.toLowerCase().includes('provimux')")" = false ] || fail "the Switch shows provimux"
shot switch-harness
[ "${STORE4:-remote}" != switch ] || store_shot store-04-switch
door "window.__t.btn('Cancel', 'dialog'); return 1" > /dev/null || close_dialogs

read_inbox
press_label "Active machine: Local" > /dev/null
sleep 1
[ "$(door "return document.querySelectorAll('.machine-menu .machine-option').length")" -ge 4 ] || fail "the machine menu does not list the saved machines"
shot remote-machines
if [ "${STORE4:-remote}" = remote ] && wanted store-04-remote; then
  store_size
  sleep 2
  stries=0
  while :; do
    clean_terminals
    [ "$(door "return document.querySelector('.machine-menu') !== null")" = true ] || press_label "Active machine: Local" > /dev/null
    sleep 1
    capture "$RUN/raw/store-04-remote.png"
    frame "$RUN/raw/store-04-remote.png" "$SHOTS/store-04-remote.png" 1920 1080
    read_at_once store-04-remote || break
  done
  pass "store-04-remote.png: 1920 x 1080"
  master_size
fi
door "document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); return 1" > /dev/null

# The team picture, taken again while more of the team comes to work at once, HERO_MORE s at the
# most (the views above are taken first, while the Chief's terminal still holds its plan).
if [ "${WORK:-1}" != 0 ]; then
  more=$(date +%s)
  while [ "$HERO_BEST" -lt "$HERO_GOOD" ] && [ $(($(date +%s) - more)) -lt "${HERO_MORE:-300}" ] && holds "any(st(m) == 'working' for m in b['members'])"; do
    look
    sleep 8
  done
  pass "the team picture: $HERO_BEST at work ($HERO); $PORT_LOOKS looks at ports 8317 and 8787, none reached"
fi
add_backups
sleep 2
read_inbox
door "window.__t.btn('Project settings'); return 1" > /dev/null || fail "no Project settings"
sleep 3
shot team-setup
close_dialogs
press_label "Show Projects" > /dev/null
pass "3 Specs, Switch (cancelled), the machines and Project settings captured"
fi

# ---- 4. The gate, then the end. ------------------------------------------------------------------
stop_all
# The pictures this run did not take, put back as they were approved (RESTORE_FROM, with ONLY).
if [ -n "${RESTORE_FROM:-}" ] && [ -n "${ONLY:-}" ]; then
  kept=
  for png in "$RESTORE_FROM"/*.png; do
    [ -f "$png" ] || continue
    name=$(basename "$png" .png)
    ! wanted "$name" || continue
    cp -p "$png" "$SHOTS/$name.png"
    cmp -s "$png" "$SHOTS/$name.png" || fail "$name.png is not the same as in $RESTORE_FROM"
    kept="$kept $name"
  done
  pass "kept as approved, the same byte for byte as in $RESTORE_FROM:$kept"
fi
if gate "$SHOTS"/*.png > "$OUT/gate.txt" 2>&1; then
  pass "4 OCR gate: $(tail -1 "$OUT/gate.txt")"
else
  cat "$OUT/gate.txt"
  fail "4 the OCR gate refused: $(grep '^FAIL' "$OUT/gate.txt" | head -3 | tr '\n' ' ')"
fi
for png in "$SHOTS"/*.png; do
  printf '%s  %sx%s  %s bytes\n' "$png" "$(px_of "$png" Width)" "$(px_of "$png" Height)" "$(stat -f %z "$png")" | tee -a "$OUT/verdict.txt"
done
pass "5 previews (1400 px wide) to look at: $RUN/previews"
finish 0
