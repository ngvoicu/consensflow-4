#!/usr/bin/env bash
# Passes only where the latest run of ci.yml on a commit passed; waits for one that is under way.
# Run by release.yml before it signs and publishes a tag.
#
#   GH_REPO=<owner/name> scripts/require-green-ci.sh <commit sha>
#
# Needs `gh` and a token with Actions: read. Only runs of a push or started by hand count: a pull
# request's checks the merge, not the commit.
set -euo pipefail

SHA="${1:?usage: require-green-ci.sh <commit sha>}"
: "${GH_REPO:?the repository, as owner/name}"

POLL=20
# A tag may be pushed a moment before its branch, and GitHub may be out of reach for a moment.
STARTS_WITHIN=180
ENDS_WITHIN=1500

refuse() {
  echo "::error::not published: $1" >&2
  exit 1
}

API_ERR=$(mktemp)
trap 'rm -f "$API_ERR"' EXIT

# Each run on the commit: when its latest attempt started, its status, conclusion and page. The
# newest comes first.
runs_newest_first() {
  gh api --paginate "repos/$GH_REPO/actions/workflows/ci.yml/runs?head_sha=$SHA&per_page=100" \
    --jq '.workflow_runs[] | select(.event == "push" or .event == "workflow_dispatch")
      | "\(.run_started_at // .created_at)\t\(.status)\t\(.conclusion)\t\(.html_url)"' 2> "$API_ERR" |
    LC_ALL=C sort -r
}

[[ "$SHA" =~ ^[0-9a-fA-F]{40}$ ]] || refuse "'$SHA' is not a full commit SHA."

waited=0
unanswered=0
while :; do
  if runs=$(runs_newest_first); then
    unanswered=0
    under_way=$(awk -F '\t' '$2 != "completed" { print $4; exit }' <<< "$runs")
    if [ -n "$under_way" ]; then
      state="under way: $under_way"
    elif [ -n "$runs" ]; then
      IFS=$'\t' read -r _ _ conclusion url <<< "$runs"
      if [ "$conclusion" = success ]; then
        echo "CI passed on $SHA: $url"
        exit 0
      fi
      refuse "CI ended as $conclusion on $SHA: $url. Rerun it if a runner was at fault, and once it passes rerun this job."
    elif [ "$waited" -ge "$STARTS_WITHIN" ]; then
      refuse "CI never ran on $SHA. Start it (gh workflow run ci.yml --ref <tag>), and once it passes rerun this job."
    else
      state="not started"
    fi
  else
    cat "$API_ERR" >&2
    if grep -qE 'HTTP (401|403|404|422)' "$API_ERR"; then
      refuse "GitHub refused to say whether CI passed on $SHA: $(tail -n 1 "$API_ERR")"
    elif [ "$unanswered" -ge "$STARTS_WITHIN" ]; then
      refuse "GitHub did not say within $((STARTS_WITHIN / 60)) minutes whether CI passed on $SHA. Rerun this job."
    fi
    unanswered=$((unanswered + POLL))
    state=unknown
  fi

  if [ "$waited" -ge "$ENDS_WITHIN" ]; then
    refuse "CI did not end on $SHA within $((ENDS_WITHIN / 60)) minutes ($state). Once it passes, rerun this job."
  fi
  echo "CI on $SHA is $state; asked again in ${POLL}s"
  sleep "$POLL"
  waited=$((waited + POLL))
done
