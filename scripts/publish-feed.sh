#!/usr/bin/env bash
# Publishes signed desktop update feeds (`alpha.json`, `stable.json`, `canary.json`) onto the
# orphan `feeds` branch, in one commit, through the GitHub Git Data API (`UPD-08`).
#
#   publish-feed.sh --repo <owner/name> [--branch feeds] [--message <msg>]
#                   [--prove | --skip-prove] [--prove-timeout 600] [--poll-interval 10]
#                   [--decide-only [--existing-dir <dir>]]
#                   <feed-name>=<local-json-path>...
#
# - Never force-updates the branch: the ref moves only by fast-forward (`force: false`). A 422
#   (someone else moved it, or created it first) re-reads the tip and decides again, up to 3 times.
# - No `feeds` branch yet: the first run makes a parentless root commit (with a README.md) and
#   creates `refs/heads/feeds` with it.
# - Forward only, per file: missing -> Write; same bytes -> Keep; newer version -> Write; older
#   version -> LeaveNewer (the branch keeps its newer file); the same version with other bytes ->
#   refused. When nothing is to be written, no commit is made.
# - `--prove` polls every written file on raw.githubusercontent.com with no Accept-Encoding,
#   with `identity` and with `gzip`, until all three serve exactly the committed bytes.
# - `--decide-only` prints the decisions and writes nothing. With `--existing-dir` it reads the
#   "branch" files from that folder (missing file = not on the branch) and needs no network.
#
# Needs `gh` with GH_TOKEN (contents: write to publish; read is enough for --decide-only),
# python3, curl and gzip. The feeds are checked for shape and channel here; their signatures are
# checked by `cf-host release verify-feed` before this script is called.
set -euo pipefail

PROG=publish-feed.sh
REPO=""
BRANCH="feeds"
MESSAGE=""
PROVE=0
PROVE_TIMEOUT=600
POLL_INTERVAL=10
DECIDE_ONLY=0
EXISTING_DIR=""
MAX_ATTEMPTS=4 # the first try plus 3 retries after a 422
SPECS=()

die() { echo "$PROG: error: $*" >&2; exit 1; }
usage() {
  sed -n '4,8p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}
need_value() {
  if [ $# -lt 2 ] || [ -z "$2" ] || [ "${2#--}" != "$2" ]; then
    echo "$PROG: $1 needs a value" >&2
    usage
  fi
}
is_uint() { case "$1" in '' | *[!0-9]*) return 1 ;; *) return 0 ;; esac; }

while [ $# -gt 0 ]; do
  case "$1" in
    --repo) need_value "$@"; REPO=$2; shift 2 ;;
    --branch) need_value "$@"; BRANCH=$2; shift 2 ;;
    --message) need_value "$@"; MESSAGE=$2; shift 2 ;;
    --prove) PROVE=1; shift ;;
    --skip-prove) PROVE=0; shift ;;
    --prove-timeout) need_value "$@"; PROVE_TIMEOUT=$2; shift 2 ;;
    --poll-interval) need_value "$@"; POLL_INTERVAL=$2; shift 2 ;;
    --decide-only) DECIDE_ONLY=1; shift ;;
    --existing-dir) need_value "$@"; EXISTING_DIR=$2; shift 2 ;;
    -h | --help) usage ;;
    --*) echo "$PROG: unknown flag $1" >&2; usage ;;
    *=*) SPECS+=("$1"); shift ;;
    *) echo "$PROG: unexpected argument $1 (expected <feed-name>=<local-json-path>)" >&2; usage ;;
  esac
done

[ ${#SPECS[@]} -gt 0 ] || { echo "$PROG: at least one <feed-name>=<local-json-path> is required" >&2; usage; }
is_uint "$PROVE_TIMEOUT" || die "--prove-timeout must be whole seconds"
is_uint "$POLL_INTERVAL" && [ "$POLL_INTERVAL" -gt 0 ] || die "--poll-interval must be whole seconds > 0"
if [ -n "$EXISTING_DIR" ]; then
  [ "$DECIDE_ONLY" = 1 ] || die "--existing-dir is only for --decide-only"
  [ -d "$EXISTING_DIR" ] || die "--existing-dir $EXISTING_DIR is not a folder"
fi
NEED_GITHUB=1
[ "$DECIDE_ONLY" = 1 ] && [ -n "$EXISTING_DIR" ] && NEED_GITHUB=0
if [ "$NEED_GITHUB" = 1 ]; then
  case "$REPO" in
    */*) ;;
    *) die "--repo <owner/name> is required" ;;
  esac
  case "$REPO" in *[!A-Za-z0-9._/-]* | */*/* | /* | */) die "bad --repo $REPO" ;; esac
  case "$BRANCH" in '' | *[!A-Za-z0-9._/-]* | /* | */ | *..*) die "bad --branch $BRANCH" ;; esac
  command -v gh >/dev/null || die "gh is required"
fi
command -v python3 >/dev/null || die "python3 is required"

WORK=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/publish-feed.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT

NAMES=()
PATHS=()
for spec in "${SPECS[@]}"; do
  name=${spec%%=*}
  path=${spec#*=}
  case "$name" in
    alpha.json | stable.json | canary.json) ;;
    *) die "feed name $name: must be alpha.json, stable.json or canary.json" ;;
  esac
  for seen in "${NAMES[@]+"${NAMES[@]}"}"; do
    [ "$seen" != "$name" ] || die "$name given more than once"
  done
  [ -f "$path" ] || die "$name: $path is not a file"
  NAMES+=("$name")
  PATHS+=("$path")
done

sha256_of() { python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$1"; }

# decide <feed-name> <incoming> [<existing>] -> prints "Write|Keep|LeaveNewer <detail>".
# Exits 3 for the same version with different bytes, 1 for anything malformed.
decide() {
  python3 - "$@" <<'PY'
import json, re, sys

name, incoming = sys.argv[1], sys.argv[2]
existing = sys.argv[3] if len(sys.argv) > 3 else None
SEMVER = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)

def fail(msg, code=1):
    print(f"publish-feed.sh: error: {name}: {msg}", file=sys.stderr)
    sys.exit(code)

def feed_version(path, label):
    raw = open(path, "rb").read()
    if len(raw) > 1024 * 1024:
        fail(f"{label} feed is over 1 MiB")
    try:
        env = json.loads(raw)
        if not isinstance(env, dict):
            raise ValueError("not an object")
        for k in ("envelope", "keyId", "signature", "payload"):
            if k not in env:
                raise ValueError(f"no {k!r}")
        payload = json.loads(env["payload"])
        version, channel = payload["version"], payload["channel"]
    except Exception as e:  # noqa: BLE001 - any malformed feed is refused
        fail(f"{label} feed {path} is not a signed feed envelope ({e})")
    if f"{channel}.json" != name:
        fail(f"{label} feed is for channel {channel!r}, not {name}")
    m = SEMVER.match(version) if isinstance(version, str) else None
    if not m:
        fail(f"{label} feed version {version!r} is not SemVer 2.0")
    return raw, version, m

def key(m):
    core = tuple(int(m.group(i)) for i in (1, 2, 3))
    pre = m.group(4)
    if pre is None:
        return core, (1,)  # a release outranks every prerelease of the same core
    ids = []
    for part in pre.split("."):
        # numeric identifiers rank below alphanumeric ones, and compare numerically
        ids.append((0, int(part), "") if part.isdigit() else (1, 0, part))
    return core, (0, tuple(ids))

def cmp(a, b):
    ka, kb = key(a), key(b)
    if ka[0] != kb[0]:
        return -1 if ka[0] < kb[0] else 1
    pa, pb = ka[1], kb[1]
    if pa == pb:
        return 0
    if pa == (1,) or pb == (1,):
        return 1 if pa == (1,) else -1
    ia, ib = pa[1], pb[1]
    for x, y in zip(ia, ib):
        if x != y:
            return -1 if x < y else 1
    return (len(ia) > len(ib)) - (len(ia) < len(ib))  # a longer identifier list ranks higher

new_raw, new_v, new_m = feed_version(incoming, "incoming")
if existing is None:
    print(f"Write {new_v} (not on the branch yet)")
    sys.exit(0)
old_raw = open(existing, "rb").read()
if old_raw == new_raw:
    print(f"Keep {new_v} (identical bytes)")
    sys.exit(0)
_, old_v, old_m = feed_version(existing, "published")
c = cmp(new_m, old_m)
if c > 0:
    print(f"Write {new_v} (replaces {old_v})")
elif c < 0:
    print(f"LeaveNewer {old_v} (the branch keeps it; incoming {new_v} is older)")
else:
    fail(f"version {new_v} is already published with different bytes; refusing to replace it", 3)
PY
}

API_ERR="$WORK/api.err"
# api <args...>: gh api, its stderr kept in $API_ERR. `api_code` then gives the HTTP status of the
# last failure ("error" if none was printed). Read from the file, so it works after `$(api ...)` too.
api() { gh api "$@" 2>"$API_ERR"; }
api_code() {
  local code
  code=$(sed -n 's/.*(HTTP \([0-9][0-9][0-9]\)).*/\1/p' "$API_ERR" 2>/dev/null | tail -n 1)
  echo "${code:-error}"
}
api_fail() { cat "$API_ERR" >&2; die "$1 (HTTP $(api_code))"; }

TIP="" # commit at refs/heads/$BRANCH, empty if the branch does not exist
TREE=""
# read_branch: sets TIP/TREE and fills $WORK/existing/<name> for every feed on the branch.
read_branch() {
  rm -rf "${WORK:?}/existing"
  mkdir -p "$WORK/existing"
  TIP="" TREE=""
  if [ "$NEED_GITHUB" = 0 ]; then
    for name in "${NAMES[@]}"; do
      if [ -f "$EXISTING_DIR/$name" ]; then cp "$EXISTING_DIR/$name" "$WORK/existing/$name"; fi
    done
    return 0
  fi
  if ! TIP=$(api "repos/$REPO/git/ref/heads/$BRANCH" --jq '.object.sha'); then
    if [ "$(api_code)" = 404 ]; then
      TIP=""
      echo "branch $BRANCH does not exist yet on $REPO"
      return 0
    fi
    api_fail "cannot read refs/heads/$BRANCH"
  fi
  case "$TIP" in *[!0-9a-f]* | '') die "unexpected ref answer for refs/heads/$BRANCH: $TIP" ;; esac
  TREE=$(api "repos/$REPO/git/commits/$TIP" --jq '.tree.sha') || api_fail "cannot read commit $TIP"
  api "repos/$REPO/git/trees/$TREE" > "$WORK/tree.json" || api_fail "cannot read tree $TREE"
  for name in "${NAMES[@]}"; do
    blob=$(python3 - "$WORK/tree.json" "$name" <<'PY'
import json, sys
tree = json.load(open(sys.argv[1]))
if tree.get("truncated"):
    sys.exit("the feeds tree listing is truncated")
for e in tree.get("tree", []):
    if e.get("path") == sys.argv[2]:
        if e.get("type") != "blob":
            sys.exit(f"{sys.argv[2]} on the branch is a {e.get('type')}, not a file")
        print(e["sha"])
PY
)
    [ -n "$blob" ] || continue
    api "repos/$REPO/git/blobs/$blob" > "$WORK/blob.json" || api_fail "cannot read blob $blob ($name)"
    python3 - "$WORK/blob.json" "$WORK/existing/$name" "$blob" <<'PY'
import base64, hashlib, json, sys
b = json.load(open(sys.argv[1]))
if b.get("encoding") != "base64":
    sys.exit(f"blob {sys.argv[3]} has encoding {b.get('encoding')!r}")
data = base64.b64decode(b["content"])
if hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest() != sys.argv[3]:
    sys.exit(f"blob {sys.argv[3]} does not hash to its own id")
open(sys.argv[2], "wb").write(data)
PY
  done
  echo "branch $BRANCH is at $TIP"
}

DECISIONS=()
WRITES=()
# decide_all: one decision per feed into DECISIONS; WRITES lists the indexes to write.
decide_all() {
  DECISIONS=()
  WRITES=()
  local i rc out
  for i in "${!NAMES[@]}"; do
    rc=0
    if [ -f "$WORK/existing/${NAMES[$i]}" ]; then
      out=$(decide "${NAMES[$i]}" "${PATHS[$i]}" "$WORK/existing/${NAMES[$i]}") || rc=$?
    else
      out=$(decide "${NAMES[$i]}" "${PATHS[$i]}") || rc=$?
    fi
    [ "$rc" = 0 ] || exit "$rc"
    DECISIONS+=("$out")
    echo "  ${NAMES[$i]}: $out"
    case "$out" in Write\ *) WRITES+=("$i") ;; esac
  done
}

# post_json <endpoint> <json-file> <jq>: POST and print the jq result.
post_json() { api -X POST "repos/$REPO/$1" --input "$2" --jq "$3"; }

make_commit() {
  local i name blob want
  : > "$WORK/entries.txt"
  for i in "${WRITES[@]}"; do
    name=${NAMES[$i]}
    python3 - "${PATHS[$i]}" "$WORK/blob-req.json" <<'PY'
import base64, json, sys
json.dump({"content": base64.b64encode(open(sys.argv[1], "rb").read()).decode(), "encoding": "base64"},
          open(sys.argv[2], "w"))
PY
    blob=$(post_json git/blobs "$WORK/blob-req.json" .sha) || api_fail "cannot create the blob for $name"
    want=$(python3 -c 'import hashlib,sys; d=open(sys.argv[1],"rb").read(); print(hashlib.sha1(b"blob %d\0" % len(d) + d).hexdigest())' "${PATHS[$i]}")
    [ "$blob" = "$want" ] || die "GitHub stored $name as blob $blob, local bytes hash to $want"
    printf '%s %s\n' "$name" "$blob" >> "$WORK/entries.txt"
  done
  if [ -z "$TIP" ]; then
    cat > "$WORK/README.md" <<'EOF'
# ConsensFlow 4 update feeds

This orphan branch holds only the signed desktop update feeds, one per channel:
`alpha.json`, `stable.json` and `canary.json`. The desktop app reads them from
`https://raw.githubusercontent.com/<repo>/refs/heads/feeds/<channel>.json` and trusts a
feed only if its Ed25519 signature verifies against a key built into the app.

The branch is written only by CI (`scripts/publish-feed.sh`, from `release.yml` and
`feeds.yml`), one fast-forward commit at a time and never force-pushed. A feed only ever
moves to a newer version. Do not commit here by hand.
EOF
    sed -i.bak "s|<repo>|$REPO|" "$WORK/README.md" && rm -f "$WORK/README.md.bak"
    python3 - "$WORK/README.md" "$WORK/blob-req.json" <<'PY'
import base64, json, sys
json.dump({"content": base64.b64encode(open(sys.argv[1], "rb").read()).decode(), "encoding": "base64"},
          open(sys.argv[2], "w"))
PY
    blob=$(post_json git/blobs "$WORK/blob-req.json" .sha) || api_fail "cannot create the README blob"
    printf '%s %s\n' README.md "$blob" >> "$WORK/entries.txt"
  fi
  python3 - "$WORK/entries.txt" "$TREE" "$WORK/tree-req.json" <<'PY'
import json, sys
entries = [l.split(" ", 1) for l in open(sys.argv[1]).read().splitlines() if l]
req = {"tree": [{"path": n, "mode": "100644", "type": "blob", "sha": s} for n, s in entries]}
if sys.argv[2]:
    req["base_tree"] = sys.argv[2]
json.dump(req, open(sys.argv[3], "w"))
PY
  NEW_TREE=$(post_json git/trees "$WORK/tree-req.json" .sha) || api_fail "cannot create the tree"
  python3 - "$MSG" "$NEW_TREE" "$TIP" "$WORK/commit-req.json" <<'PY'
import json, sys
msg, tree, tip, out = sys.argv[1:]
json.dump({"message": msg, "tree": tree, "parents": [tip] if tip else []}, open(out, "w"))
PY
  NEW_COMMIT=$(post_json git/commits "$WORK/commit-req.json" .sha) || api_fail "cannot create the commit"
}

# move_ref: fast-forward (or create) the branch. Returns 1 on a 422 race, dies on anything else.
move_ref() {
  if [ -z "$TIP" ]; then
    python3 -c 'import json,sys; json.dump({"ref": "refs/heads/"+sys.argv[1], "sha": sys.argv[2]}, open(sys.argv[3], "w"))' \
      "$BRANCH" "$NEW_COMMIT" "$WORK/ref-req.json"
    api -X POST "repos/$REPO/git/refs" --input "$WORK/ref-req.json" > /dev/null && return 0
  else
    python3 -c 'import json,sys; json.dump({"sha": sys.argv[1], "force": False}, open(sys.argv[2], "w"))' \
      "$NEW_COMMIT" "$WORK/ref-req.json"
    api -X PATCH "repos/$REPO/git/refs/heads/$BRANCH" --input "$WORK/ref-req.json" > /dev/null && return 0
  fi
  if [ "$(api_code)" = 422 ]; then
    sed 's/^/  /' "$API_ERR" >&2
    return 1
  fi
  api_fail "cannot move refs/heads/$BRANCH to $NEW_COMMIT"
}

# ---------------------------------------------------------------------------------------------

if [ "$DECIDE_ONLY" = 1 ]; then
  read_branch
  echo "decisions (decide only, nothing is written):"
  decide_all
  exit 0
fi

NEW_COMMIT=""
attempt=1
while :; do
  echo "attempt $attempt of $MAX_ATTEMPTS"
  read_branch
  decide_all
  if [ ${#WRITES[@]} -eq 0 ]; then
    echo "nothing to write: every feed is kept or already newer on $BRANCH; no commit made"
    exit 0
  fi
  MSG=$MESSAGE
  if [ -z "$MSG" ]; then
    MSG="feeds: publish"
    for i in "${WRITES[@]}"; do
      MSG="$MSG ${NAMES[$i]} $(echo "${DECISIONS[$i]}" | awk '{print $2}')"
    done
  fi
  make_commit
  if move_ref; then
    break
  fi
  if [ "$attempt" -ge "$MAX_ATTEMPTS" ]; then
    die "refs/heads/$BRANCH kept moving (HTTP 422) after $MAX_ATTEMPTS attempts; nothing was published"
  fi
  echo "refs/heads/$BRANCH moved under us (HTTP 422); re-reading the tip and deciding again"
  attempt=$((attempt + 1))
done
echo "published $NEW_COMMIT on $BRANCH ($MSG)"

WRITTEN=()
for i in "${WRITES[@]}"; do WRITTEN+=("${NAMES[$i]}"); done
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Feeds published to \`$BRANCH\` ($NEW_COMMIT)"
    for i in "${!NAMES[@]}"; do echo "- \`${NAMES[$i]}\`: ${DECISIONS[$i]}"; done
  } >> "$GITHUB_STEP_SUMMARY"
fi

[ "$PROVE" = 1 ] || { echo "public CDN proof skipped (--skip-prove)"; exit 0; }

# ---------------------------------------------------------------------------------------------
# Public CDN proof: every written file, three Accept-Encoding modes, the exact committed bytes.
command -v curl >/dev/null || die "curl is required for --prove"
command -v gzip >/dev/null || die "gzip is required for --prove"

# fetch_mode <url> <mode> <out>: prints "<http-status> <content-encoding>" and writes the decoded body.
fetch_mode() {
  local url=$1 mode=$2 out=$3 code enc
  local hdr="$WORK/hdr" raw="$WORK/raw"
  rm -f "$hdr" "$raw" "$out"
  case "$mode" in
    omitted) code=$(curl -sS --max-time 30 -o "$raw" -D "$hdr" -w '%{http_code}' "$url" 2>/dev/null) || code=000 ;;
    identity) code=$(curl -sS --max-time 30 -H 'Accept-Encoding: identity' -o "$raw" -D "$hdr" -w '%{http_code}' "$url" 2>/dev/null) || code=000 ;;
    gzip) code=$(curl -sS --max-time 30 -H 'Accept-Encoding: gzip' -o "$raw" -D "$hdr" -w '%{http_code}' "$url" 2>/dev/null) || code=000 ;;
  esac
  enc=$(tr -d '\r' < "$hdr" 2>/dev/null | awk 'tolower($1)=="content-encoding:" {print tolower($2)}' | tail -n 1)
  [ -n "$enc" ] || enc=none
  if [ -f "$raw" ]; then
    case "$enc" in
      gzip) gzip -dc < "$raw" > "$out" 2>/dev/null || rm -f "$out" ;;
      none | identity) cp "$raw" "$out" ;;
      *) : ;; # an encoding we did not ask for: no body, the mode fails
    esac
  fi
  echo "$code $enc"
}

deadline=$(( $(date +%s) + PROVE_TIMEOUT ))
for i in "${WRITES[@]}"; do
  name=${NAMES[$i]}
  want=$(sha256_of "${PATHS[$i]}")
  url="https://raw.githubusercontent.com/$REPO/refs/heads/$BRANCH/$name"
  echo "proving $url serves sha256 $want"
  while :; do
    ok=1
    report=""
    for mode in omitted identity gzip; do
      read -r code enc <<< "$(fetch_mode "$url" "$mode" "$WORK/body")"
      got=none
      [ -f "$WORK/body" ] && got=$(sha256_of "$WORK/body")
      report="$report $mode=$code/$enc/${got:0:12}"
      if [ "$code" != 200 ] || [ "$got" != "$want" ]; then ok=0; fi
    done
    if [ "$ok" = 1 ]; then
      echo "  proven:$report"
      break
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
      die "$url still does not serve the committed bytes after ${PROVE_TIMEOUT}s:$report (the commit $NEW_COMMIT is on $BRANCH)"
    fi
    echo "  not yet:$report; retrying in ${POLL_INTERVAL}s"
    sleep "$POLL_INTERVAL"
  done
done
echo "public CDN proof ok for: ${WRITTEN[*]}"
