# shellcheck shell=sh
# The slot scenario of scripts/live/app-run.sh (SCENARIO=slots): the team's slots, a role and tier
# each, in the built window. Sourced by it in step 1, before Start project; its functions run
# there and after step 1. No task is given to anyone: no model turn is spent.
#   S1  in the New project form, verify Leadership + slot grid have no Suggest a team or Give-to;
#   S2  in Project settings, hire a light tester from its empty slot (locked Role/Tier badge),
#       verify the board and grid show it;
#   S3  "Add backup" for w1 on the run's harness, change its model/effort, and fire the backup;
#   S4  edit w1's tier to light, and fire the hired light tester with inline confirmation.

role_words() {
  case "$1" in
    frontend) echo "frontend designer" ;;
    designer) echo "image designer" ;;
    *) echo "$1" ;;
  esac
}
OWN_ROLE=$(role_words "$ROLE")
GRID_JS="const cells = {}; for (const td of document.querySelectorAll('dialog[open] table.slots td[aria-label]')) { cells[td.getAttribute('aria-label')] = [...td.querySelectorAll('.slot-card')].map((card) => ({ name: card.dataset.member, meta: [...card.querySelectorAll('.member-meta')].map((m) => m.textContent.trim()) })); } return cells;"
card_of() { printf 'dialog[open] td[aria-label=\\"the %s slot\\"] .slot-card[data-member=\\"%s\\"]' "$2" "$1"; }
value() {
  v=$(door "$1") || return 1
  printf '%s' "$v" | python3 -c 'import json,sys; print(json.load(sys.stdin))'
}
until_page() {
  n=0
  until [ "$(door "$2")" = true ]; do
    n=$((n + 1))
    [ "$n" -le 15 ] || fail "$1: not within 15 s"
    sleep 1
  done
}
until_model() {
  n=0
  until [ "$(door "const s = document.querySelector('select[aria-label=\"Model for $1\"]'); return s !== null && s.value !== ''")" = true ]; do
    n=$((n + 1))
    [ "$n" -le 90 ] || fail "no model picked for $1 within 90 s: $(door "return window.__t.text('dialog[open] .model-wait')")"
    sleep 1
  done
}

slots_checked_in_the_form() {
  [ "$ROLE" != designer ] || fail "SCENARIO=slots needs w1 in a slot with a tier: ROLE=designer has none"
  until_page "wide New project dialog without Suggest a team" "return document.querySelector('dialog[open].dialog-wide') !== null && ![...document.querySelectorAll('dialog[open] button')].some((b) => /Suggest a team|Add a worker/.test(b.textContent))"
  door "$GRID_JS" > "$OUT/new-project-grid.json" || fail "the New project grid could not be read"
  pass "S1 New project uses dialog-wide Leadership + Hire/Fire slot grid with no Suggest a team or Add a worker"
}

slots_on_the_board() {
  # S2. Hire a light tester from its empty slot (locked Role & Tier).
  door "window.__t.btn('Project settings'); return 1" > /dev/null || fail "no Project settings"
  sleep 1
  door "document.querySelector('dialog[open] button[aria-label=\"Hire light tester\"]').click(); return 1" > /dev/null || fail "no Hire light tester"
  sleep 0.5
  until_page "locked slot badge and no Role/Tier dropdowns" "return document.querySelector('dialog[open] .slot-open-row .slot-badge') !== null && document.querySelector('dialog[open] select[aria-label^=\"Role of\"]') === null && document.querySelector('dialog[open] select[aria-label^=\"Tier of\"]') === null"
  door "window.__t.set('select[aria-label=\"Harness for the new team member\"]', '$HARNESS'); return 1" > /dev/null || fail "tester harness could not be chosen"
  until_model "the new team member"
  TNAME=$(value "return document.querySelector('input[aria-label=\"Name of the team member\"]').value") || fail "tester name could not be read"
  door "window.__t.btn('Hire', 'dialog[open] .slot-open-row'); return 1" > /dev/null || fail "Hire was not pressed"
  wait_for 30 "$TNAME to be hired as a light tester" "M('$TNAME') is not None and M('$TNAME')['role']=='tester' and M('$TNAME')['tier']=='light'"
  until_page "the grid to show $TNAME in light tester" "return document.querySelectorAll('$(card_of "$TNAME" "light tester")').length === 1"
  pass "S2 hired $TNAME into light tester with locked Role & Tier badge"

  # S3. A backup for w1: added, changed, fired.
  OWN_CARD=$(card_of w1 "standard $OWN_ROLE")
  door "window.__t.btn('Add backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Add backup on w1's card"
  sleep 0.5
  door "window.__t.set('select[aria-label=\"Harness for the backup of w1\"]', '$HARNESS'); return 1" > /dev/null || fail "the backup's harness could not be chosen"
  until_model "the backup of w1"
  BNAME=$(value "return document.querySelector('input[aria-label=\"Name of the backup of w1\"]').value") || fail "the backup's name could not be read"
  BMODEL=$(value "return document.querySelector('select[aria-label=\"Model for the backup of w1\"]').value") || fail "the backup's model could not be read"
  door "window.__t.btn('Hire', 'dialog[open] .slot-open-row'); return 1" > /dev/null || fail "the backup's Hire was not pressed"
  wait_for 30 "$BNAME to be w1's backup" "M('$BNAME') is not None and M('$BNAME')['backupOf']=='w1' and M('$BNAME')['harness']=='$HARNESS' and '$BMODEL' in (M('$BNAME')['model'], M('$BNAME')['modelName'])"
  until_page "w1's card to say backup @$BNAME" "return window.__t.text('$OWN_CARD .member-meta').includes('backup @$BNAME')"
  door "window.__t.btn('Change backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Change backup on w1's card"
  sleep 0.5
  CHANGED=$(value "const t = window.__t; const m = document.querySelector('select[aria-label=\"Model for $BNAME\"]'); const other = [...m.options].find((o) => o.value !== '' && o.value !== m.value && !o.disabled && !/contributor|not run/.test(o.textContent)); if (other) { t.set('select[aria-label=\"Model for $BNAME\"]', other.value); return 'model ' + other.value; } const e = document.querySelector('select[aria-label=\"Effort for $BNAME\"]'); const effort = e && [...e.options].find((o) => o.value !== '' && o.value !== e.value); if (effort) { t.set('select[aria-label=\"Effort for $BNAME\"]', effort.value); return 'effort ' + effort.value; } throw new Error('its list has no other model or effort');") \
    || fail "$BNAME could not be changed to another model or effort of its list"
  door "window.__t.btn('Save', 'dialog[open] .slot-open-row'); return 1" > /dev/null || fail "the backup's Save was not pressed"
  case "$CHANGED" in
    model\ *) wait_for 30 "$BNAME to run on ${CHANGED#model }" "'${CHANGED#model }' in (M('$BNAME')['model'], M('$BNAME')['modelName'])" ;;
    *) wait_for 30 "$BNAME to run at ${CHANGED#effort }" "M('$BNAME')['effort']=='${CHANGED#effort }'" ;;
  esac
  door "window.__t.btn('Fire backup', '$OWN_CARD'); return 1" > /dev/null || fail "no Fire backup on w1's card"
  wait_for 30 "$BNAME to be fired" "M('$BNAME') is None and M('w1') is not None"
  until_page "w1's card to say no backup" "return !window.__t.text('$OWN_CARD .member-meta').some((m) => m.startsWith('backup @'))"
  pass "S3 w1's backup $BNAME added on $HARNESS at $BMODEL, changed to $CHANGED, and fired"

  # S4. Edit w1 to light tier and fire the hired light tester with inline confirmation.
  door "window.__t.btn('Edit', '$OWN_CARD'); return 1" > /dev/null || fail "no Edit on w1's card"
  sleep 0.5
  door "window.__t.set('select[aria-label=\"Tier of w1\"]', 'light'); return 1" > /dev/null || fail "w1's tier could not be chosen"
  door "window.__t.btn('Save', 'dialog[open] .slot-open-row'); return 1" > /dev/null || fail "w1's Save was not pressed"
  wait_for 30 "w1 to be a light $ROLE" "M('w1')['tier']=='light'"
  until_page "the grid to show w1 in light $OWN_ROLE" "return document.querySelectorAll('$(card_of w1 "light $OWN_ROLE")').length === 1"
  TESTER_CARD=$(card_of "$TNAME" "light tester")
  door "window.__t.btn('Fire', '$TESTER_CARD'); return 1" > /dev/null || fail "no Fire on $TNAME's card"
  door "window.__t.btn('Yes, fire', '$TESTER_CARD'); return 1" > /dev/null || fail "no Yes, fire confirmation on $TNAME's card"
  wait_for 30 "$TNAME to be fired" "M('$TNAME') is None"
  holds "not b['tasks']" || fail "a task is on the board"
  pass "S4 edited w1 to light tier and fired $TNAME with inline confirmation"
  door "window.__t.btn('Close', 'dialog[open]'); return 1" > /dev/null || true
  cf --json board > "$OUT/board-at-end.json"
  finish 0
}
