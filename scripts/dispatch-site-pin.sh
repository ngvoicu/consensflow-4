#!/usr/bin/env bash
# Asks ngvoicu/consensflow-site to pin the release the public feed now names, by dispatching its
# `pin.yml` (`REL-35`). Run by release.yml and feeds.yml after alpha.json or stable.json is published.
#
# Needs `gh` and SITE_DISPATCH_TOKEN: a fine-grained token for the site repository only, with
# Actions: write. The release and its feed are already public here, so a missing token or a failed
# dispatch is reported and exits 0: the site's daily cron pins the release instead.
set -euo pipefail

SITE_REPO="ngvoicu/consensflow-site"

summary() { echo "$1" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"; }

if [ -z "${SITE_DISPATCH_TOKEN:-}" ]; then
  note="Site sync skipped: SITE_DISPATCH_TOKEN is not set; the daily cron of $SITE_REPO will pin this release."
  echo "::notice::$note"
  summary "$note"
  exit 0
fi

# The workflow's own token cannot reach another repository, so `gh` gets only the dispatch token.
if run=$(GH_TOKEN="$SITE_DISPATCH_TOKEN" gh workflow run pin.yml --repo "$SITE_REPO" --ref main 2>&1); then
  note="Site sync requested: pin.yml of $SITE_REPO dispatched. $run"
  echo "$note"
else
  echo "$run" >&2
  note="Site sync failed: pin.yml of $SITE_REPO was not dispatched; check SITE_DISPATCH_TOKEN. The site's daily cron will pin this release."
  echo "::warning::$note"
fi
summary "$note"
