# The slot scenario of scripts/app-run.sh (SCENARIO=slots): the team's slots, a role and tier
# each, in the built window. Sourced by it in step 1, before Start project; its functions run
# there and after step 1. No task is given to anyone: no model turn is spent.
#   S1  in the New project form the run fills (its Lead, its standard team member w1), "Suggest
#       a team": every slot it filled is checked against cf4 team suggested, and each member it
#       skipped is said so in the form; started, each suggested member holds its roles and
#       tier on the board;
#   S2  in Project settings, w1 is given a second role from an empty slot of its tier: the grid
#       and the board show it in both slots; another member added to that slot is refused,
#       naming w1;
#   S3  "Add a backup for w1", on the run's harness at a model of its list: the grid shows
#       "backup @w1-backup"; changed to another model (or effort) of the list, then removed; the
#       board agrees after each;
#   S4  the second role taken from w1 again; w1 edited, to the light tier.
# The functions it uses (door, cf, q, holds, wait_for, log, pass, fail, finish) are
# app-run.sh's, the same on this Mac and on Windows. Each press is one a person could make.

# A role as the window says it.
role_words() {
  case "$1" in
    frontend) echo "frontend designer" ;;
    designer) echo "image designer" ;;
    *) echo "$1" ;;
  esac
}
OWN_ROLE=$(role_words "$ROLE")
# The cards of every slot in the open dialog's grid: whose each is, and what it says.
GRID_JS="const cells = {}; for (const td of document.querySelectorAll('dialog[open] table.slots td[aria-label]')) { cells[td.getAttribute('aria-label')] = [...td.querySelectorAll('.slot-card')].map((card) => ({ name: card.dataset.member, meta: [...card.querySelectorAll('.member-meta')].map((m) => m.textContent.trim()) })); } return cells;"
# The card of $1 in the slot $2 ("standard worker"), as a selector.
card_of() { printf 'dialog[open] td[aria-label=\\"the %s slot\\"] .slot-card[data-member=\\"%s\\"]' "$2" "$1"; }
# What a piece of page script returns, as text (the door gives it as JSON); fails as the door does.
value() {
  v=$(door "$1") || return 1
  printf '%s' "$v" | python3 -c 'import json,sys; print(json.load(sys.stdin))'
}
# Waits up to 15 s for a piece of page script to be true; fails with $1 when it is not.
until_page() {
  n=0
  until [ "$(door "$2")" = true ]; do
    n=$((n + 1))
    [ "$n" -le 15 ] || fail "$1: not within 15 s"
    sleep 1
  done
}
# Waits up to 90 s for the model of the form's $1 (as its labels name it) to be picked from
# its harness's list.
until_model() {
  n=0
  until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for $1\"]'); return s !== null && s.value !== ''")" = true ]; do
    n=$((n + 1))
    [ "$n" -le 90 ] || fail "no model picked for $1 within 90 s: $(door "return window.__t.text('dialog[open] .model-wait')")"
    sleep 1
  done
}

# What the form said of the suggestion and how many cards its grid holds: a press's answer
# changes one of them, or is the same as the press before.
SUGGEST_STATE="JSON.stringify([window.__t.text('dialog[open] .slot-suggest .dialog-note'), document.querySelectorAll('dialog[open] .slot-card').length])"

# S1, in the form: Suggest a team, before Start project. A harness whose models are still being
# read is said as "not read fresh": pressed again, as a person would, until none is (30 presses).
# Each press waits for its answer first, so that no answer lands after the next press.
slots_suggested_in_the_form() {
  [ "$ROLE" != designer ] || fail "SCENARIO=slots needs w1 in a slot with a tier: ROLE=designer has none"
  presses=0
  while :; do
    door "window.__said = $SUGGEST_STATE; window.__t.btn('Suggest a team', 'dialog[open]'); return 1" > /dev/null || fail "no Suggest a team in New project"
    presses=$((presses + 1))
    n=0
    until [ "$(door "return document.querySelector('dialog[open] .slot-suggest .dialog-help') !== null && $SUGGEST_STATE !== window.__said")" = true ]; do
      n=$((n + 1))
      if [ "$n" -ge 5 ]; then
        [ "$presses" -gt 1 ] || fail "Suggest a team said nothing within 5 s"
        break # the same answer as the press before: nothing more is read fresh yet
      fi
      sleep 1
    done
    door "return window.__t.text('dialog[open] .slot-suggest .dialog-note')" > "$OUT/suggest-said.json"
    grep -q 'not read fresh' "$OUT/suggest-said.json" || break
    [ "$presses" -lt 30 ] || break
    sleep 2
  done
  door "return window.__t.text('dialog[open] .slot-suggest .dialog-help')" > "$OUT/suggest-about.json"
  door "$GRID_JS" > "$OUT/suggest-grid.json" || fail "the New project grid could not be read"
  log "Suggest a team pressed $presses time(s); said: $(cat "$OUT/suggest-said.json")"
}

# S1, on the board, then S2 to S4.
slots_on_the_board() {
  cf --json team suggested > "$OUT/suggested-team.json" || fail "cf4 team suggested did not answer"
  cf --json board > "$OUT/board-after-suggest.json"
  python3 - "$OUT/suggested-team.json" "$OUT/suggest-grid.json" "$OUT/suggest-said.json" "$OUT/suggest-about.json" "$OUT/board-after-suggest.json" w1 > "$OUT/suggest-check.txt" 2>&1 << 'PY' || fail "S1 the suggestion and the board do not agree: $(tr '\n' ' ' < "$OUT/suggest-check.txt")"
import json, sys
team = json.load(open(sys.argv[1]))["team"]
grid = json.load(open(sys.argv[2]))
said = json.load(open(sys.argv[3]))
about = json.load(open(sys.argv[4]))
board = json.load(open(sys.argv[5]))["board"]
own = sys.argv[6]
NAMES = {"claude": "Claude Code", "codex": "Codex", "pi": "Pi", "devin": "Devin", "muse": "Muse Code"}
WORDS = {"frontend": "frontend designer", "designer": "image designer"}
words = lambda role: WORDS.get(role, role)
slot = lambda role, tier: f"the {words(role)} slot" if role == "designer" else f"the {tier} {words(role)} slot"
together = lambda w: w[0] if len(w) < 2 else ", ".join(w[:-1]) + " and " + w[-1]
problems = []
if about != [team["about"]]:
    problems.append(f"the form says {about}, not the team's about")
filled = {}
for m in team["members"]:
    tier = None if m.get("designer") else m.get("tier")
    harness = NAMES.get(m["harness"], m["harness"])
    def runs_on(meta):
        if m.get("designer"):
            return meta == harness
        return meta.startswith(harness + " · ") and m.get("model") in meta and (m.get("effort") is None or meta.endswith(" · " + m.get("effort")))
    held = [r for r in m["roles"] if any(c["name"] == own for c in grid.get(slot(r, tier), []))]
    got = {}
    for r in m["roles"]:
        for c in grid.get(slot(r, tier), []):
            if c["name"] != own and c["meta"] and runs_on(c["meta"][0]):
                got[r] = c["name"]
    empty = [r for r in m["roles"] if r not in held]
    who = "image designer" if m.get("designer") else f"{tier} {together([words(r) for r in empty])}"
    if got:
        names = set(got.values())
        if len(names) != 1 or sorted(got) != sorted(empty):
            problems.append(f"{who}: filled as {got}, its empty slots are {empty}")
            continue
        filled[names.pop()] = (m, empty, tier)
    elif empty and not any(line.startswith(f"The {who} is skipped: ") for line in said):
        problems.append(f"{who}: neither filled nor said skipped ({said})")
members = {x["name"]: x for x in board["members"]}
for name, (m, roles, tier) in filled.items():
    x = members.get(name)
    if x is None:
        problems.append(f"{name} is not on the board")
        continue
    has = x["roles"] or [x["role"]]
    model = x["modelName"] or x["model"]
    # The model as the suggestion names it, within what the board has (a provider before it).
    same_model = model is None if m.get("model") is None else (model is not None and m.get("model") in model)
    if has != roles or x["tier"] != tier or x["harness"] != m["harness"] or not same_model or x["effort"] != m.get("effort"):
        problems.append(f"{name} on the board: {has} {x['tier']} {x['harness']} {model} {x['effort']}; suggested {roles} {tier} {m['harness']} {m['model']} {m['effort']}")
taking = sorted(x["name"] for x in board["members"] if x["role"] not in ("chief", "lead"))
if taking != sorted([own] + list(filled)):
    problems.append(f"the team that takes tasks is {taking}, not {own} and those filled ({sorted(filled)})")
if board["tasks"]:
    problems.append(f"a task is on the board: {[t['id'] for t in board['tasks']]}")
if not filled:
    problems.append(f"Suggest a team filled no slot: the run shows nothing of it (said: {said})")
for line in problems:
    print(line)
print(f"filled {len(filled)}: " + ", ".join(f"{n} ({' '.join(r)})" for n, (_, r, _) in sorted(filled.items())))
sys.exit(1 if problems else 0)
PY
  pass "S1 Suggest a team: $(tail -1 "$OUT/suggest-check.txt"); each slot as cf4 team suggested has it, each other member said skipped in the form ($(python3 -c 'import json,sys; print(len([l for l in json.load(open(sys.argv[1])) if " is skipped: " in l]))' "$OUT/suggest-said.json") skipped); on the board with its roles and tier; no task given"

  # S2. A second role for w1, from an empty slot of its tier.
  door "window.__t.btn('Project settings'); return 1" > /dev/null || fail "no Project settings"
  sleep 1
  GIVE=$(q "held=[r for m in b['members'] if m['tier']=='standard' and not m['backupOf'] for r in (m['roles'] or [m['role']])]; print(next(r for r in ['integrator', 'architect', 'advisor'] if r not in held))") \
    || fail "no standard slot of an integrator, an architect or an advisor is empty"
  door "window.__t.set('select[aria-label=\"Give the standard $GIVE slot to\"]', 'w1'); return 1" > /dev/null || fail "the standard $GIVE slot offers no w1"
  sleep 0.3
  door "window.__t.btn('Give', 'dialog[open] td[aria-label=\"the standard $GIVE slot\"]'); return 1" > /dev/null || fail "the standard $GIVE slot could not be given to w1"
  wait_for 30 "w1 to hold the standard $GIVE slot too" "(M('w1')['roles'] or [M('w1')['role']])==['$ROLE', '$GIVE'] and M('w1')['tier']=='standard'"
  until_page "the grid to show w1 in both its slots" "return document.querySelectorAll('$(card_of w1 "standard $OWN_ROLE")').length === 1 && document.querySelectorAll('$(card_of w1 "standard $GIVE")').length === 1"
  until_page "the dialog to say w1 holds the standard $GIVE slot too" "return window.__t.text('dialog[open] [role=status]').includes('w1 holds the standard $(role_words "$GIVE") slot too now.')"
  door "$GRID_JS" > "$OUT/grid-s2.json"
  # Another member, added to that slot from Add a worker: refused, naming w1.
  door "window.__t.btn('Add a worker', 'dialog[open]'); return 1" > /dev/null || fail "no Add a worker in Project settings"
  sleep 0.5
  door "const t = window.__t; t.set('select[aria-label=\"Role of the new team member\"]', '$GIVE'); t.set('select[aria-label=\"Tier of the new team member\"]', 'standard'); t.set('select[aria-label=\"Harness for the new team member\"]', '$HARNESS'); return 1" > /dev/null \
    || fail "the new member's role, tier and harness could not be chosen"
  until_model "the new team member"
  NEW=$(value "return document.querySelector('input[aria-label=\"Name of the team member\"]').value") || fail "the new member's name could not be read"
  door "window.__t.btn('Add', 'dialog[open]'); return 1" > /dev/null || fail "Add was not pressed"
  until_page "a refusal for $NEW" "return document.querySelector('dialog[open] .dialog-refusal') !== null"
  REFUSED=$(door "return window.__t.text('dialog[open] .dialog-refusal')")
  case "$REFUSED" in *"the standard $GIVE slot is @w1's"*) ;; *) fail "adding $NEW to the standard $GIVE slot was not refused naming w1: $REFUSED" ;; esac
  holds "M('$NEW') is None" || fail "$NEW is on the board though it was refused"
  door "window.__t.btn('Cancel', 'dialog[open]'); return 1" > /dev/null || fail "no Cancel in the form"
  pass "S2 w1 given the standard $GIVE slot from the grid: the grid and the board show it a standard $ROLE and $GIVE; $NEW added to that slot refused: $REFUSED"

  # S3. A backup for w1: added, changed, removed.
  OWN_CARD=$(card_of w1 "standard $OWN_ROLE")
  door "window.__t.btn('Add backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Add backup on w1's card"
  sleep 0.5
  door "window.__t.set('select[aria-label=\"Harness for the backup of w1\"]', '$HARNESS'); return 1" > /dev/null || fail "the backup's harness could not be chosen"
  until_model "the backup of w1"
  BNAME=$(value "return document.querySelector('input[aria-label=\"Name of the backup of w1\"]').value") || fail "the backup's name could not be read"
  BMODEL=$(value "return document.querySelector('select[aria-label=\"Model for the backup of w1\"]').value") || fail "the backup's model could not be read"
  door "window.__t.btn('Add', 'dialog[open]'); return 1" > /dev/null || fail "the backup's Add was not pressed"
  wait_for 30 "$BNAME to be w1's backup" "M('$BNAME') is not None and M('$BNAME')['backupOf']=='w1' and M('$BNAME')['harness']=='$HARNESS' and '$BMODEL' in (M('$BNAME')['model'], M('$BNAME')['modelName'])"
  until_page "w1's card to say backup @$BNAME" "return window.__t.text('$OWN_CARD .member-meta').includes('backup @$BNAME')"
  door "window.__t.btn('Change backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Change backup on w1's card"
  sleep 0.5
  CHANGED=$(value "const t = window.__t; const m = document.querySelector('select[aria-label=\"Model for $BNAME\"]'); const other = [...m.options].find((o) => o.value !== '' && o.value !== m.value && !o.disabled && !/contributor|not run/.test(o.textContent)); if (other) { t.set('select[aria-label=\"Model for $BNAME\"]', other.value); return 'model ' + other.value; } const e = document.querySelector('select[aria-label=\"Effort for $BNAME\"]'); const effort = e && [...e.options].find((o) => o.value !== '' && o.value !== e.value); if (effort) { t.set('select[aria-label=\"Effort for $BNAME\"]', effort.value); return 'effort ' + effort.value; } throw new Error('its list has no other model or effort');") \
    || fail "$BNAME could not be changed to another model or effort of its list"
  door "window.__t.btn('Save', 'dialog[open]'); return 1" > /dev/null || fail "the backup's Save was not pressed"
  case "$CHANGED" in
    model\ *) wait_for 30 "$BNAME to run on ${CHANGED#model }" "'${CHANGED#model }' in (M('$BNAME')['model'], M('$BNAME')['modelName'])" ;;
    *) wait_for 30 "$BNAME to run at ${CHANGED#effort }" "M('$BNAME')['effort']=='${CHANGED#effort }'" ;;
  esac
  door "window.__t.btn('Remove backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Remove backup on w1's card"
  wait_for 30 "$BNAME to be taken off" "M('$BNAME') is None and M('w1') is not None"
  until_page "w1's card to say no backup" "return !window.__t.text('$OWN_CARD .member-meta').some((m) => m.startsWith('backup @'))"
  pass "S3 w1's backup $BNAME added on $HARNESS at $BMODEL (the card said backup @$BNAME), changed to $CHANGED, and removed; the board agreed after each"

  # S4. The second role taken back; w1 edited, to the light tier.
  door "window.__t.btn('Remove', '$(card_of w1 "standard $GIVE")'); return 1" > /dev/null || fail "no Remove on w1's $GIVE card"
  wait_for 30 "w1 to be a standard $ROLE alone" "(M('w1')['roles'] or [M('w1')['role']])==['$ROLE']"
  until_page "the grid to show w1 in its one slot" "return document.querySelectorAll('$(card_of w1 "standard $GIVE")').length === 0 && document.querySelectorAll('$OWN_CARD').length === 1"
  door "window.__t.btn('Edit', '$OWN_CARD'); return 1" > /dev/null || fail "no Edit on w1's card"
  sleep 0.5
  door "window.__t.set('select[aria-label=\"Tier of w1\"]', 'light'); return 1" > /dev/null || fail "w1's tier could not be chosen"
  door "window.__t.btn('Save', 'dialog[open]'); return 1" > /dev/null || fail "w1's Save was not pressed"
  wait_for 30 "w1 to be a light $ROLE" "M('w1')['tier']=='light' and (M('w1')['roles'] or [M('w1')['role']])==['$ROLE']"
  until_page "the grid to show w1 in the light $OWN_ROLE slot" "return document.querySelectorAll('$(card_of w1 "light $OWN_ROLE")').length === 1 && document.querySelectorAll('$OWN_CARD').length === 0"
  door "$GRID_JS" > "$OUT/grid-s4.json"
  holds "not b['tasks']" || fail "a task is on the board"
  pass "S4 $GIVE taken from w1 with its slot's Remove (a standard $ROLE alone again); w1 edited to the light tier: the grid and the board show it there; no task was given"
  door "window.__t.btn('Close', 'dialog[open]'); return 1" > /dev/null || true
  cf --json board > "$OUT/board-at-end.json"
  finish 0
}
