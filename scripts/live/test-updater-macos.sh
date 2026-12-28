#!/bin/sh
# The in-app updater of the packaged macOS app, end to end (UPD-21): a real `ConsensFlow 4.app`
# (release build with the `test-door` feature, ad-hoc signed) is installed in a temporary folder,
# fed by a loopback HTTPS server with a throwaway TLS root and a throwaway Ed25519 feed key, and
# driven through its own window (scripts/live/mac-app/door.py) and its own buttons.
#
#   scripts/live/test-updater-macos.sh [--keep]
#
#   --keep    keep the run's folder (it is kept anyway when a scenario fails)
#   BUILD=0   use what target/updater-e2e already holds
#
# Scenarios, each PASS or the run stops:
#   c4  min-OS floor: CF4_TEST_UPDATER_OS=10.15 against a feed asking 11.0: offered for manual
#       download only, download refused, the installed app untouched
#   c1  a feed whose signature was tampered with: error, app untouched
#   c2  an archive whose bytes differ from the feed's SHA-256: error, no .part left, app untouched
#   c3  a feed offering an older version: idle, app untouched
#   d   a signed, pinned archive with the wrong bundle ID: the install fails before the swap, the
#       verified file stays Ready (installError set, not swapped, still on disk, no re-download)
#   a   a protocol-compatible update through the window's own banner buttons: swapped, the
#       window relaunched (new pid), the local host kept running (same pid), no staging left
#   e   (with a) a descriptor opened on the first window (fd 7 on a sentinel file) is held by
#       nothing after the relaunch: not the new window, its helper, or the host
#   b   a protocol-incompatible update through "Pause projects, update & restart": the open
#       project paused and the host stopped, the app swapped, a new window and a new host, the
#       project resumed, the resume marker consumed, its conversation row unchanged
#
# Isolation: everything lives in /tmp/cf4-upd-mac.XXXXXX. The app runs with CONSENSFLOW4_HOME,
# CF4_SOCKET and HOME inside it, is built with CF4_HOME_FOLDER=.consensflow4-updater-e2e, and its
# bundle ID is dev.ngvoicu.consensflow4.updater-e2e (not the person's app's, not `.candidate`),
# so neither /Applications/ConsensFlow 4.app, ~/.consensflow4, nor any harness's settings are
# used. The relaunch is direct (CF4_TEST_UPDATER_DIRECT_RELAUNCH=1), never through
# LaunchServices. No team member is ever started: no model is called.
#
# On exit, whatever the outcome, every process whose command line names the run's folder (the
# windows, their hosts, the relaunch helper, the HTTPS server) is stopped, and the folder removed
# unless --keep was given or a scenario failed. The window's WebKit and cache folders under
# ~/Library/{WebKit,Caches}/dev.ngvoicu.consensflow4.updater-e2e are removed too.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
KEEP=0
for arg in "$@"; do
  case "$arg" in
    --keep) KEEP=1 ;;
    -h|--help) sed -n '2,40p' "$0"; exit 0 ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done
[ "$(uname -s)" = Darwin ] || { echo "macOS only" >&2; exit 2; }

# Scrub inherited CF4 member/session variables so running this script from an agent shell
# drives the isolated test host as a user rather than presenting an unrelated member pass.
unset CF4_MEMBER CF4_PROJECT CF4_ROLE CF4_CHANNEL CF4_PASS CF4_TASK CF4_SESSION \
  CF4_SESSION_FROM CF4_ROOT_SESSION_FROM CF4_BROWSER_USE CF4_COMPUTER_USE \
  CF4_SOCKET CONSENSFLOW4_HOME

BUNDLE_ID=dev.ngvoicu.consensflow4.updater-e2e
APP_NAME="ConsensFlow 4"
HOME_FOLDER=.consensflow4-updater-e2e
BUILD_DIR="$ROOT/target/updater-e2e"
case "$(uname -m)" in
  arm64) ARCH=arm64; TARGET=darwin-arm64 ;;
  x86_64) ARCH=x64; TARGET=darwin-x64 ;;
  *) echo "unsupported arch $(uname -m)" >&2; exit 2 ;;
esac
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
[ -n "$VERSION" ] || { echo "no workspace version in Cargo.toml" >&2; exit 2; }
V_A=4.0.0-alpha.98   # scenario a: compatible
V_B=4.0.0-alpha.99   # scenario b: incompatible
V_D=4.0.0-alpha.97   # scenario d: wrong bundle ID
V_C2=4.0.0-alpha.96  # scenario c2: bytes that do not match the feed
V_C4=4.0.0-alpha.95  # scenario c4: macOS 11.0 required, 10.15 claimed
V_OLD=4.0.0-alpha.1  # scenario c3: older than the installed one

T=$(mktemp -d /tmp/cf4-upd-mac.XXXXXX)
T=$(cd "$T" && pwd -P)
INSTALL_DIR="$T/apps"
APP="$INSTALL_DIR/$APP_NAME.app"
EXE="$APP/Contents/MacOS/cf-desktop"
HOME_DIR="$T/home"
SOCK="$HOME_DIR/host.sock"
DOOR="$T/door.sock"
FAKE_HOME="$T/userhome"
WWW="$T/www"
FEEDS="$T/feeds"
LOGS="$T/logs"
SENTINEL="$T/fd-leak-sentinel.txt"
mkdir -p "$INSTALL_DIR" "$HOME_DIR" "$FAKE_HOME" "$WWW" "$FEEDS" "$LOGS" "$T/keys" "$T/tls" "$T/pkg" "$T/archives"
STEPS="$LOGS/steps.log"
STARTED=$(date +%s)
FAILED=0
SERVER_PID=""
SUMMARY=""

say() { printf '%s\n' "$*" | tee -a "$STEPS"; }
fail() {
  FAILED=1
  printf 'FAIL: %s\n' "$*" >> "$STEPS"
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}
pass() { say "PASS: $*"; }
elapsed() { echo $(($(date +%s) - $1)); }

# ---- What must stay untouched: noted before, compared after. ---------------------------------
PERSON_APP="/Applications/ConsensFlow 4.app"
person_state() {
  if [ -d "$PERSON_APP" ]; then
    printf 'app inode %s plist-mtime %s\n' "$(stat -f %i "$PERSON_APP")" "$(stat -f %m "$PERSON_APP/Contents/Info.plist" 2>/dev/null || echo none)"
    python3 - "$PERSON_APP" <<'EOF'
import hashlib, os, sys
h = hashlib.sha256()
for d, dirs, files in os.walk(sys.argv[1]):
    dirs.sort()
    for f in sorted(files):
        p = os.path.join(d, f)
        h.update(p.encode())
        if os.path.islink(p):
            h.update(os.readlink(p).encode())
        else:
            with open(p, "rb") as fh:
                h.update(hashlib.sha256(fh.read()).digest())
print("app tree sha256", h.hexdigest())
EOF
  else
    echo "app: none"
  fi
  for f in .consensflow4 "$HOME_FOLDER"; do
    if [ -e "$HOME/$f" ]; then
      # shellcheck disable=SC2088
      printf '~/%s exists, inode %s\n' "$f" "$(stat -f %i "$HOME/$f")"
    else
      # shellcheck disable=SC2088
      printf '~/%s (none)\n' "$f"
    fi
  done
}
# Harness settings mtimes (external sessions running on this Mac can update e.g. ~/.claude.json
# concurrently; set STRICT_HARNESS_MTIME=1 to treat external mtime drift as fatal).
harness_state() {
  for f in .claude/settings.json .claude.json .codex/config.toml .pi/agent/settings.json .config/muse/settings.json \
    .config/devin/config.json .gemini/antigravity-cli/settings.json; do
    # shellcheck disable=SC2088
    if [ -f "$HOME/$f" ]; then printf '~/%s  %s\n' "$f" "$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$HOME/$f")"; else printf '~/%s  (none)\n' "$f"; fi
  done
}
# ~/.consensflow4 itself: names, sizes and times of what is directly in it (read, never written).
person_home_listing() {
  if [ -d "$HOME/.consensflow4" ]; then
    find "$HOME/.consensflow4" -maxdepth 1 -mindepth 1 -exec stat -f '%N %z %m' {} \; | sort
  fi
}

# ---- Stopping: every process whose command line names the run's folder. ---------------------
run_pids() {
  ps -axo pid=,command= | grep -F "$T" | grep -v -F "grep -F" | awk -v me="$$" '$1 != me {print $1}'
}
stop_all() {
  if [ -x "$BUILD_DIR/release/cf4" ] && [ -S "$SOCK" ]; then
    CONSENSFLOW4_HOME="$HOME_DIR" CF4_SOCKET="$SOCK" HOME="$FAKE_HOME" "$BUILD_DIR/release/cf4" host stop > /dev/null 2>&1 || true
  fi
  pids=$(run_pids || true)
  [ -n "$pids" ] && kill $pids 2> /dev/null || true
  n=0
  while [ -n "$(run_pids || true)" ] && [ $n -lt 30 ]; do sleep 0.2; n=$((n + 1)); done
  pids=$(run_pids || true)
  [ -n "$pids" ] && kill -9 $pids 2> /dev/null || true
  [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2> /dev/null || true
}
cleanup() {
  status=$?
  stop_all
  sleep 0.5
  # WebKit keeps its data under the real ~/Library whatever HOME says: only the folders of this
  # test's own bundle ID, which nothing else uses, are removed.
  rm -rf "${HOME:?}/Library/WebKit/dev.ngvoicu.consensflow4.updater-e2e" \
    "${HOME:?}/Library/Caches/dev.ngvoicu.consensflow4.updater-e2e"
  left=$(run_pids || true)
  if [ "$status" -ne 0 ] || [ "$FAILED" -ne 0 ]; then
    echo "FAILED (exit $status) after $(elapsed "$STARTED")s; the run's folder is kept: $T" >&2
    [ -f "$LOGS/app.log" ] && { echo "--- last lines of $LOGS/app.log" >&2; tail -20 "$LOGS/app.log" >&2; }
  elif [ "$KEEP" -eq 1 ]; then
    echo "kept: $T"
  else
    rm -rf "${T:?}"
  fi
  [ -z "$left" ] || echo "WARNING: processes still running: $left" >&2
}
trap cleanup EXIT
trap 'exit 130' INT TERM

say "run: $T"
say "version installed: $VERSION; arch $ARCH ($TARGET)"
person_state > "$LOGS/person-before.txt"
harness_state > "$LOGS/harness-before.txt"
person_home_listing > "$LOGS/person-home-before.txt"

# ---- Build. ---------------------------------------------------------------------------------
if [ "${BUILD:-1}" != 0 ]; then
  say "building (CARGO_TARGET_DIR=$BUILD_DIR, release, features pages-inside,test-door)"
  t0=$(date +%s)
  export CF4_HOME_FOLDER="$HOME_FOLDER"
  (cd "$ROOT" && CARGO_TARGET_DIR="$BUILD_DIR" cargo build -q --release -p cf-host -p cf4 --bin cf-host --bin cf4)
  sh "$ROOT/scripts/build-agent-desktop.sh" --arch "$ARCH" --out "$BUILD_DIR/release/agent-desktop"
  (cd "$ROOT/apps/ui" && pnpm build > "$LOGS/ui-build.log" 2>&1)
  TAURI_CONFIG=$(python3 - "$ROOT/apps/desktop/tauri.conf.json" "$APP_NAME" "$BUNDLE_ID" <<'EOF'
import json, sys
conf = json.load(open(sys.argv[1]))
windows = conf["app"]["windows"]
for w in windows:
    w["title"] = sys.argv[2]
print(json.dumps({"productName": sys.argv[2], "identifier": sys.argv[3], "app": {"windows": windows}}))
EOF
)
  export TAURI_CONFIG
  (cd "$ROOT/apps/desktop" && CARGO_TARGET_DIR="$BUILD_DIR" cargo build -q --release --features pages-inside,test-door)
  unset TAURI_CONFIG CF4_HOME_FOLDER
  say "built in $(elapsed "$t0")s"
fi
for bin in cf-desktop cf-host cf4 agent-desktop; do
  [ -x "$BUILD_DIR/release/$bin" ] || fail "no $BUILD_DIR/release/$bin (run without BUILD=0)"
done
strings "$BUILD_DIR/release/cf-desktop" | grep -q "$HOME_FOLDER" || fail "cf-desktop was not built with CF4_HOME_FOLDER=$HOME_FOLDER"
CFHOST="$BUILD_DIR/release/cf-host"

# ---- Bundles and archives. ------------------------------------------------------------------
BASE="$T/pkg/base/$APP_NAME.app"
mkdir -p "$BASE/Contents/MacOS" "$BASE/Contents/Resources"
cp "$BUILD_DIR/release/cf-desktop" "$BUILD_DIR/release/cf-host" "$BUILD_DIR/release/cf4" "$BUILD_DIR/release/agent-desktop" "$BASE/Contents/MacOS/"
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$BASE/Contents/Resources/THIRD_PARTY_NOTICES.md"
ICONSET="$T/pkg/App.iconset"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z $size $size "$ROOT/apps/desktop/icons/icon.png" --out "$ICONSET/icon_${size}x${size}.png" > /dev/null
  sips -z $((size * 2)) $((size * 2)) "$ROOT/apps/desktop/icons/icon.png" --out "$ICONSET/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$ICONSET" -o "$BASE/Contents/Resources/ConsensFlow4.icns"
COUNT=$(git -C "$ROOT" rev-list --count HEAD)
REVISION=$(git -C "$ROOT" rev-parse HEAD)
cat > "$BASE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>cf-desktop</string>
  <key>CFBundleIconFile</key><string>ConsensFlow4.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>${VERSION%%-*}</string>
  <key>CFBundleVersion</key><string>$COUNT</string>
  <key>CF4ReleaseVersion</key><string>$VERSION</string>
  <key>CF4SourceRevision</key><string>$REVISION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint "$BASE/Contents/Info.plist" > /dev/null

# Read the built helper's reviewed patch revision and feature list so the test bundle's manifest
# matches the updater's policy without duplicating constants here.
AD_META=$(AGENT_DESKTOP_HOME="$T/ad-meta" DO_NOT_TRACK=1 "$BUILD_DIR/release/agent-desktop" version) \
  || fail "agent-desktop version failed"
AD_PATCH_REV=$(printf '%s' "$AD_META" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; print(int(d["cf4PatchRevision"]))')
AD_FEATURES=$(printf '%s' "$AD_META" | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; print(json.dumps(d["cf4Features"]))')
rm -rf "$T/ad-meta"

# make_bundle <dir> <version> [bundle id]: a copy of the base with that version, a marker
# naming it, and an ad-hoc signature made inside-out.
make_bundle() {
  dir=$1 v=$2 id=${3:-$BUNDLE_ID}
  mkdir -p "$dir"
  cp -R "$BASE" "$dir/"
  b="$dir/$APP_NAME.app"
  plutil -replace CF4ReleaseVersion -string "$v" "$b/Contents/Info.plist"
  plutil -replace CFBundleIdentifier -string "$id" "$b/Contents/Info.plist"
  printf '%s\n' "$v" > "$b/Contents/Resources/e2e-marker.txt"
  xattr -cr "$b"
  for bin in cf-host cf4 agent-desktop; do
    codesign --force --timestamp=none --identifier "$id.$bin" --sign - "$b/Contents/MacOS/$bin" 2>> "$LOGS/codesign.log"
  done
  ad_sha=$(shasum -a 256 "$b/Contents/MacOS/agent-desktop" | awk '{print $1}')
  cat > "$b/Contents/Resources/agent-desktop.manifest.json" <<ADEOF
{
  "schemaVersion": 1,
  "cf4Reviewed": true,
  "macLegacySweepRemoved": true,
  "cf4PatchRevision": $AD_PATCH_REV,
  "features": $AD_FEATURES,
  "sha256": "$ad_sha"
}
ADEOF
  codesign --force --timestamp=none --entitlements "$ROOT/apps/desktop/Entitlements.plist" --sign - "$b" 2>> "$LOGS/codesign.log"
  codesign --verify --deep --strict "$b" 2>> "$LOGS/codesign.log" || fail "codesign --verify of $b"
}
# make_archive <version> [bundle id] -> prints the archive's path
make_archive() {
  v=$1
  make_bundle "$T/pkg/$v" "$v" "${2:-$BUNDLE_ID}"
  out="$T/archives/ConsensFlow4-$v-macos-$ARCH.app.tar.gz"
  COPYFILE_DISABLE=1 tar --format ustar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
    -C "$T/pkg/$v" -czf "$out" "$APP_NAME.app"
  "$CFHOST" release check-mac-archive --archive "$out" --arch "$ARCH" --bundle-name "$APP_NAME.app" \
    --expect-version "$v" >> "$LOGS/check-mac-archive.log" 2>&1 || fail "check-mac-archive refused $out (see $LOGS/check-mac-archive.log)"
  printf '%s\n' "$out"
}

say "assembling the installed app ($VERSION) and the update archives"
t0=$(date +%s)
make_bundle "$INSTALL_DIR" "$VERSION"
ARCH_A=$(make_archive "$V_A")
ARCH_B=$(make_archive "$V_B")
ARCH_D=$(make_archive "$V_D" dev.ngvoicu.wrongapp)
ARCH_C2=$(make_archive "$V_C2")
ARCH_C4=$(make_archive "$V_C4")
# The downgrade's feed pins a file named for its version; it is never downloaded.
ARCH_OLD="$T/archives/ConsensFlow4-$V_OLD-macos-$ARCH.app.tar.gz"
cp "$ARCH_A" "$ARCH_OLD"
say "bundles and archives in $(elapsed "$t0")s"

# ---- Keys and TLS. --------------------------------------------------------------------------
"$CFHOST" release keygen --out "$T/keys" > /dev/null
OPENSSL=/usr/bin/openssl
cat > "$T/tls/ca.cnf" <<'EOF'
[req]
distinguished_name = dn
prompt = no
[dn]
CN = cf4 updater e2e throwaway root
[v3_ca]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign,digitalSignature
subjectKeyIdentifier = hash
EOF
cat > "$T/tls/leaf.cnf" <<'EOF'
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = IP:127.0.0.1,DNS:localhost
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
EOF
(
  cd "$T/tls"
  $OPENSSL ecparam -name prime256v1 -genkey -noout -out ca.key 2> /dev/null
  $OPENSSL req -new -x509 -sha256 -key ca.key -days 2 -config ca.cnf -extensions v3_ca -out ca.pem 2> /dev/null
  $OPENSSL ecparam -name prime256v1 -genkey -noout -out leaf.key 2> /dev/null
  $OPENSSL req -new -key leaf.key -subj "/CN=127.0.0.1" -out leaf.csr 2> /dev/null
  $OPENSSL x509 -req -sha256 -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile leaf.cnf -out leaf.pem 2> /dev/null
  cat leaf.pem ca.pem > chain.pem
) || fail "could not make the TLS root and leaf"

# ---- The loopback HTTPS server: serves www/, notes each request. ------------------------------
cat > "$T/server.py" <<'EOF'
import http.server, ssl, sys
root, chain, key, portfile, hits = sys.argv[1:6]
class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k):
        super().__init__(*a, directory=root, **k)
    def log_request(self, code="-", size="-"):
        with open(hits, "a") as f:
            f.write("%s %s %s\n" % (self.command, self.path, code))
    def log_message(self, *a):
        pass
httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(chain, key)
httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)
with open(portfile + ".tmp", "w") as f:
    f.write(str(httpd.server_address[1]))
import os
os.rename(portfile + ".tmp", portfile)
httpd.serve_forever()
EOF
HITS="$LOGS/server-hits.log"
: > "$HITS"
python3 -I "$T/server.py" "$WWW" "$T/tls/chain.pem" "$T/tls/leaf.key" "$T/port" "$HITS" > "$LOGS/server.log" 2>&1 &
SERVER_PID=$!
n=0
until [ -f "$T/port" ]; do
  n=$((n + 1)); [ $n -lt 100 ] || fail "the HTTPS server did not start"; sleep 0.1
done
PORT=$(cat "$T/port")
BASE_URL="https://127.0.0.1:$PORT"
curl -sf --cacert "$T/tls/ca.pem" "$BASE_URL/" > /dev/null || fail "the HTTPS server does not answer with the throwaway root"
say "HTTPS server on $BASE_URL (pid $SERVER_PID)"

# ---- Feeds, each signed with the throwaway key. ----------------------------------------------
# make_feed <name> <version> <min protocol> <max protocol> <archive> [min macOS]
make_feed() {
  "$CFHOST" release make-feed --channel alpha --version "$2" --pub-date 2026-12-07T10:00:00Z \
    --min-protocol "$3" --max-protocol "$4" --key "$T/keys/signing.pkcs8" --out "$FEEDS/$1.json" \
    --target "$TARGET=macos-app-tar-gz:$5" --min-macos "${6:-11.0}" \
    --download-prefix "$BASE_URL/releases/download" >> "$LOGS/make-feed.log" 2>&1 || fail "make-feed $1"
  mkdir -p "$WWW/releases/download/v$2"
}
PROTOCOL_MIN=$(sed -n 's/^pub const MIN_PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);/\1/p' "$ROOT/crates/cf-proto/src/host.rs" | head -1)
PROTOCOL_MAX=$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);/\1/p' "$ROOT/crates/cf-proto/src/host.rs" | head -1)
[ -n "$PROTOCOL_MIN" ] && [ -n "$PROTOCOL_MAX" ] || { echo "no protocol version in cf-proto/src/host.rs" >&2; exit 2; }
make_feed a "$V_A" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$ARCH_A"
make_feed b "$V_B" 99 99 "$ARCH_B"
make_feed d "$V_D" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$ARCH_D"
make_feed c2 "$V_C2" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$ARCH_C2"
make_feed c4 "$V_C4" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$ARCH_C4" 11.0
make_feed old "$V_OLD" "$PROTOCOL_MIN" "$PROTOCOL_MAX" "$ARCH_OLD"
# c1: the "a" feed with one bit of its signature flipped.
python3 - "$FEEDS/a.json" "$FEEDS/c1.json" <<'EOF'
import base64, json, sys
doc = json.load(open(sys.argv[1]))
sig = bytearray(base64.b64decode(doc["signature"]))
sig[0] ^= 0x01
doc["signature"] = base64.b64encode(bytes(sig)).decode()
json.dump(doc, open(sys.argv[2], "w"), indent=2)
EOF
asset() { printf '%s/releases/download/v%s/%s' "$WWW" "$1" "$(basename "$2")"; }
cp "$ARCH_A" "$(asset "$V_A" "$ARCH_A")"
cp "$ARCH_B" "$(asset "$V_B" "$ARCH_B")"
cp "$ARCH_D" "$(asset "$V_D" "$ARCH_D")"
cp "$ARCH_C4" "$(asset "$V_C4" "$ARCH_C4")"
cp "$ARCH_OLD" "$(asset "$V_OLD" "$ARCH_OLD")"
# c2: the same size, one byte changed.
python3 - "$ARCH_C2" "$(asset "$V_C2" "$ARCH_C2")" <<'EOF'
import sys
b = bytearray(open(sys.argv[1], "rb").read())
b[len(b) // 2] ^= 0xFF
open(sys.argv[2], "wb").write(bytes(b))
EOF
serve_feed() { cp "$FEEDS/$1.json" "$WWW/alpha.json.tmp" && mv "$WWW/alpha.json.tmp" "$WWW/alpha.json"; }
hit_count() { grep -c -F "GET /releases/download/v$1/" "$HITS" || true; }

# ---- The window. ----------------------------------------------------------------------------
: > "$SENTINEL"
echo "fd-leak sentinel of $T" > "$SENTINEL"
# start_app [VAR=value...]: the installed app's program, on the run's home, with the fixture;
# fd 7 is held open on the sentinel file (scenario e).
start_app() {
  rm -f "$DOOR"
  env HOME="$FAKE_HOME" CONSENSFLOW4_HOME="$HOME_DIR" CF4_SOCKET="$SOCK" CF4_TEST_DOOR="$DOOR" \
    CF4_TEST_UPDATER_URL="$BASE_URL" CF4_TEST_UPDATER_CERT="$T/tls/ca.pem" \
    CF4_TEST_UPDATER_KEY="$T/keys/public.key" CF4_TEST_UPDATER_DIRECT_RELAUNCH=1 "$@" \
    "$EXE" >> "$LOGS/app.log" 2>&1 7< "$SENTINEL" &
  APP_PID=$!
  wait_new_window
}
# Runs a piece of script in the window's page (with I = invoke); prints its value, a string
# as it is, anything else as JSON.
js() {
  python3 "$ROOT/scripts/live/mac-app/door.py" "$DOOR" "const I = (c, a) => window.__TAURI_INTERNALS__.invoke(c, a || {}); $1" |
    python3 -c 'import json, sys
t = sys.stdin.read().strip()
if t.startswith("FAILED"):
    print(t); sys.exit(1)
v = json.loads(t)
print(v if isinstance(v, str) else json.dumps(v))'
}
# inv <command> [args as JSON]: the command's answer as JSON.
inv() {
  a=${2:-}
  [ -n "$a" ] || a='{}'
  js "return JSON.stringify(await I('$1', $a));"
}
# get <json> <python expression of s>
get() { printf '%s' "$1" | python3 -c 'import json, sys
s = json.loads(sys.stdin.read())
v = eval(sys.argv[1])
print(v if isinstance(v, str) else json.dumps(v))' "$2"; }
snap() { inv updates_snapshot; }
phase() { get "$(snap)" 's["phase"]["kind"]'; }
# Waits until the door answers a page that is not marked as an old one, and the window is
# connected to its local host.
wait_new_window() {
  n=0
  until [ "$(js 'return window.__e2eOld ? "old" : "new";' 2> /dev/null || true)" = new ]; do
    n=$((n + 1)); [ $n -lt 300 ] || fail "the window's door did not open (see $LOGS/app.log)"; sleep 0.2
  done
  n=0
  until js "await I('host_request', { request: { op: 'board', member: null, project: null, call: { call: 'projectList' }, session: null } }); return 'ok';" > /dev/null 2>&1; do
    n=$((n + 1)); [ $n -lt 300 ] || fail "the window did not connect to its local host"; sleep 0.2
  done
  js "$(cat "$ROOT/scripts/live/mac-app/page-helpers.js")" > /dev/null
}
host_pid() { get "$(inv local_host_status)" 's["pid"] if s["running"] else ""'; }
projects() { js "return JSON.stringify(await I('host_request', { request: { op: 'board', member: null, project: null, call: { call: 'projectList' }, session: null } }));"; }
# A fingerprint of the installed app: its folder's inode and every file's path and bytes.
app_print() {
  python3 - "$APP" <<'EOF'
import hashlib, os, sys
root = sys.argv[1]
h = hashlib.sha256()
for d, dirs, files in os.walk(root):
    dirs.sort()
    for f in sorted(files):
        p = os.path.join(d, f)
        h.update(p.encode())
        with open(p, "rb") as fh:
            h.update(hashlib.sha256(fh.read()).digest())
marker = open(os.path.join(root, "Contents/Resources/e2e-marker.txt")).read().strip()
print("inode=%d marker=%s tree=%s" % (os.stat(root).st_ino, marker, h.hexdigest()))
EOF
}
release_version() { plutil -extract CF4ReleaseVersion raw "$APP/Contents/Info.plist"; }
marker() { cat "$APP/Contents/Resources/e2e-marker.txt"; }
no_stage_left() {
  left=$(find "$INSTALL_DIR" -maxdepth 1 -name '.cf4-update-stage-*' 2> /dev/null)
  [ -z "$left" ] || fail "staging left beside the app: $left"
}
no_part_left() {
  left=$(find "$HOME_DIR/app/updates" -name '*.part' 2> /dev/null || true)
  [ -z "$left" ] || fail ".part left: $left"
}
holds_sentinel() { /usr/sbin/lsof -p "$1" 2> /dev/null | grep -F "fd-leak-sentinel.txt" || true; }
# A process is alive when it runs and is not a zombie waiting to be reaped.
pid_alive() {
  st=$(ps -o stat= -p "$1" 2> /dev/null || true)
  case "$st" in "" | Z*) return 1 ;; *) return 0 ;; esac
}
# Waits for an install fired from the page to end the window and for its relaunch.
wait_relaunch() {
  old=$1
  n=0
  while pid_alive "$old"; do
    n=$((n + 1)); [ $n -lt 300 ] || fail "the old window (pid $old) did not exit (snapshot: $(snap 2> /dev/null || echo unavailable))"; sleep 0.1
  done
  wait "$old" 2> /dev/null || true
  wait_new_window
  NEW_PID=""
  for p in $(ps -axo pid=,command= | grep -F "$EXE" | grep -v -F grep | awk '{print $1}'); do
    [ "$p" != "$old" ] && NEW_PID=$p
  done
  [ -n "$NEW_PID" ] || fail "no relaunched window found"
}
record() { SUMMARY="$SUMMARY
$1"; }

# ======================================================================================
# c4: the macOS floor, in a window that believes it runs 10.15.
# ======================================================================================
say "== c4: min-OS floor refusal"
t0=$(date +%s)
BEFORE=$(app_print)
start_app CF4_TEST_UPDATER_OS=10.15
S=$(snap)
[ "$(get "$S" 's["installKind"]["kind"]')" = macAppWritable ] || fail "installKind: $(get "$S" 's["installKind"]')"
[ "$(get "$S" 's["autoPoll"]')" = false ] || fail "autoPoll is not false"
serve_feed c4
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "c4 phase: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["inApp"]')" = false ] || fail "c4 offered in-app"
[ "$(get "$S" 's["phase"]["osTooOld"]["requiredOs"]')" = 11.0 ] || fail "c4 osTooOld: $(get "$S" 's["phase"]["osTooOld"]')"
[ "$(get "$S" 's["phase"]["osTooOld"]["currentOs"]')" = 10.15 ] || fail "c4 osTooOld current: $(get "$S" 's["phase"]["osTooOld"]')"
if R=$(inv updates_download 2>&1); then fail "c4: the download was not refused: $R"; fi
[ "$(hit_count "$V_C4")" = 0 ] || fail "c4: the archive was fetched"
[ "$(app_print)" = "$BEFORE" ] || fail "c4: the installed app changed"
pass "c4 min-OS floor: available, inApp false, osTooOld 11.0 > 10.15, download refused ($R), 0 archive requests, app untouched"
record "c4 PASS ($(elapsed "$t0")s)"
# The next window believes the real OS version.
js 'window.__e2eOld = true; return "marked";' > /dev/null
kill "$APP_PID"; wait "$APP_PID" 2> /dev/null || true

say "== window 1 (holds fd 7 on the sentinel)"
start_app
P1=$APP_PID
S=$(snap)
[ "$(get "$S" 's["installKind"]["kind"]')" = macAppWritable ] || fail "installKind: $(get "$S" 's["installKind"]')"
[ "$(get "$S" 's["autoPoll"]')" = false ] || fail "autoPoll is not false"
[ -n "$(holds_sentinel "$P1")" ] || fail "e: the first window does not hold the sentinel (the check would prove nothing)"
say "window 1 pid $P1 holds the sentinel: $(holds_sentinel "$P1" | awk '{print $4, $9}')"

# ======================================================================================
# c1: a tampered signature.
# ======================================================================================
say "== c1: tampered feed signature"
t0=$(date +%s)
BEFORE=$(app_print)
serve_feed c1
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = error ] || fail "c1 phase: $(get "$S" 's["phase"]')"
MSG=$(get "$S" 's["phase"]["message"]')
[ "$(app_print)" = "$BEFORE" ] || fail "c1: the installed app changed"
pass "c1 tampered signature: error ($MSG), app untouched"
record "c1 PASS ($(elapsed "$t0")s)"

# ======================================================================================
# c2: bytes that do not match the feed's SHA-256.
# ======================================================================================
say "== c2: bad SHA-256"
t0=$(date +%s)
BEFORE=$(app_print)
serve_feed c2
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "c2 check: $(get "$S" 's["phase"]')"
S=$(inv updates_download)
[ "$(get "$S" 's["phase"]["kind"]')" = error ] || fail "c2 download: $(get "$S" 's["phase"]')"
MSG=$(get "$S" 's["phase"]["message"]')
[ "$(hit_count "$V_C2")" -ge 1 ] || fail "c2: the archive was never fetched"
no_part_left
[ ! -e "$HOME_DIR/app/updates/$(basename "$ARCH_C2")" ] || fail "c2: the bad file was kept"
[ "$(app_print)" = "$BEFORE" ] || fail "c2: the installed app changed"
pass "c2 bad SHA-256: error ($MSG), no .part or file kept, app untouched"
record "c2 PASS ($(elapsed "$t0")s)"

# ======================================================================================
# c3: an older version.
# ======================================================================================
say "== c3: downgrade"
t0=$(date +%s)
BEFORE=$(app_print)
serve_feed old
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = idle ] || fail "c3 phase: $(get "$S" 's["phase"]')"
[ "$(hit_count "$V_OLD")" = 0 ] || fail "c3: the archive was fetched"
[ "$(app_print)" = "$BEFORE" ] || fail "c3: the installed app changed"
pass "c3 downgrade to $V_OLD: idle ($(get "$S" 's["phase"]')), app untouched"
record "c3 PASS ($(elapsed "$t0")s)"

# ======================================================================================
# d: the install fails before the swap; the verified file stays Ready.
# ======================================================================================
say "== d: pre-swap failure keeps the verified file"
t0=$(date +%s)
BEFORE=$(app_print)
serve_feed d
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "d check: $(get "$S" 's["phase"]')"
S=$(inv updates_download)
[ "$(get "$S" 's["phase"]["kind"]')" = ready ] || fail "d download: $(get "$S" 's["phase"]')"
FILE=$(get "$S" 's["phase"]["filePath"]')
[ "$(hit_count "$V_D")" = 1 ] || fail "d: archive requests after the download: $(hit_count "$V_D")"
js "window.__inst = null; I('updates_install', { restartHost: false }).then((v) => { window.__inst = { ok: true, v }; }, (e) => { window.__inst = { ok: false, e: String(e) }; }); return 'fired';" > /dev/null
n=0
until [ "$(js 'return window.__inst ? "done" : "wait";')" = "done" ]; do
  n=$((n + 1)); [ $n -lt 300 ] || fail "d: the install did not answer"; sleep 0.1
done
INST=$(js 'return JSON.stringify(window.__inst);')
# The install answers with the snapshot (Ready, installError set) or, refused outright, an error.
if [ "$(get "$INST" 's["ok"]')" = true ]; then
  [ -n "$(get "$INST" 's["v"]["phase"].get("installError") or ""')" ] || fail "d: the install did not fail: $INST"
fi
S=$(snap)
[ "$(get "$S" 's["phase"]["kind"]')" = ready ] || fail "d after install: $(get "$S" 's["phase"]')"
IERR=$(get "$S" 's["phase"]["installError"] or ""')
[ -n "$IERR" ] || fail "d: no installError"
[ "$(get "$S" 's["swapped"]')" = false ] || fail "d: swapped"
[ -f "$FILE" ] || fail "d: the verified file is gone: $FILE"
pid_alive "$P1" || fail "d: the window quit"
# Asked again, the same offer keeps the verified file: nothing is fetched again.
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = ready ] || fail "d re-check: $(get "$S" 's["phase"]')"
[ "$(hit_count "$V_D")" = 1 ] || fail "d: the archive was fetched again ($(hit_count "$V_D"))"
no_stage_left
[ "$(app_print)" = "$BEFORE" ] || fail "d: the installed app changed"
pass "d pre-swap failure: ready with installError ($IERR), swapped false, file kept, 1 archive request, app untouched"
record "d PASS ($(elapsed "$t0")s)"

# ======================================================================================
# a + e: a compatible update through the banner's own buttons; the host is kept.
# ======================================================================================
say "== a: compatible in-app update (and e: no inherited descriptors)"
t0=$(date +%s)
HOST_PID_BEFORE=$(host_pid)
[ -n "$HOST_PID_BEFORE" ] || fail "a: no local host pid"
HOST_SENTINEL=$(holds_sentinel "$HOST_PID_BEFORE")
serve_feed a
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "a check: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["inApp"]')" = true ] || fail "a: not in-app"
[ "$(get "$S" 's["phase"]["hostCompatibility"]["kind"]')" = compatible ] || fail "a hostCompatibility: $(get "$S" 's["phase"]["hostCompatibility"]')"
n=0
until js "return window.__t.btn('Download update', '.update-banner');" > /dev/null 2>&1; do
  n=$((n + 1)); [ $n -lt 50 ] || fail "a: no Download update button in the banner"; sleep 0.2
done
n=0
until [ "$(phase)" = ready ]; do
  n=$((n + 1)); [ $n -lt 300 ] || fail "a: the download did not become ready: $(snap)"; sleep 0.2
done
[ "$(hit_count "$V_A")" = 1 ] || fail "a: archive requests: $(hit_count "$V_A")"
js 'window.__e2eOld = true; return "marked";' > /dev/null
js "return window.__t.btn('Install and restart', '.update-banner');" > /dev/null || fail "a: no Install and restart button in the banner"
wait_relaunch "$P1"
P2=$NEW_PID
[ "$P2" != "$P1" ] || fail "a: the window was not relaunched"
[ "$(marker)" = "$V_A" ] || fail "a: marker $(marker)"
[ "$(release_version)" = "$V_A" ] || fail "a: CF4ReleaseVersion $(release_version)"
pid_alive "$HOST_PID_BEFORE" || fail "a: the host (pid $HOST_PID_BEFORE) did not survive"
HOST_AFTER_A=$(host_pid)
[ "$HOST_AFTER_A" = "$HOST_PID_BEFORE" ] || fail "a: the window reports host pid $HOST_AFTER_A, not $HOST_PID_BEFORE"
# The process holding the host's socket, as the system sees it.
SOCK_PIDS=$(/usr/sbin/lsof -t "$SOCK" 2> /dev/null | sort -u | tr '\n' ' ')
printf ' %s' "$SOCK_PIDS" | grep -q " $HOST_PID_BEFORE " || fail "a: the socket is held by [$SOCK_PIDS], not by $HOST_PID_BEFORE"
no_stage_left
S=$(snap)
[ "$(get "$S" 's["swapped"]')" = false ] || fail "a: the relaunched window says swapped"
pass "a compatible update: marker and CF4ReleaseVersion $V_A, window $P1 -> $P2, host $HOST_PID_BEFORE kept and still serving, no staging left"
record "a PASS ($(elapsed "$t0")s)"

t1=$(date +%s)
for p in "$P2" "$HOST_PID_BEFORE"; do
  [ -z "$(holds_sentinel "$p")" ] || fail "e: pid $p holds the sentinel: $(holds_sentinel "$p")"
done
for p in $(run_pids); do
  [ -z "$(holds_sentinel "$p")" ] || fail "e: pid $p ($(ps -o command= -p "$p")) holds the sentinel"
done
FDS=$(/usr/sbin/lsof -p "$P2" 2> /dev/null | awk 'NR > 1 && $4 ~ /^[0-9]+[urw]/ {print $4}' | tr '\n' ' ')
[ -z "$HOST_SENTINEL" ] || say "note: the host started by window 1 held the sentinel before the update: $HOST_SENTINEL"
[ -z "$HOST_SENTINEL" ] || fail "e: the host inherited the window's descriptor"
pass "e no inherited descriptors: the sentinel (fd 7 of window $P1) is open in no process of the run after the relaunch (window $P2 holds $(printf '%s' "$FDS" | wc -w | tr -d ' ') descriptors)"
record "e PASS ($(elapsed "$t1")s)"

# ======================================================================================
# b: an incompatible update: pause the open project, stop the host, swap, relaunch, resume.
# ======================================================================================
say "== b: incompatible update with pause and resume"
t0=$(date +%s)
PROJECT="$T/project"
mkdir -p "$PROJECT"
echo e2e > "$PROJECT/README.md"
cf() { CONSENSFLOW4_HOME="$HOME_DIR" CF4_SOCKET="$SOCK" HOME="$FAKE_HOME" "$APP/Contents/MacOS/cf4" "$@"; }
HARNESS=$(cf harnesses 2>> "$LOGS/cf4.log" | awk '/installed/ && !/not installed/ {print $1; exit}' || true)
[ -n "$HARNESS" ] || HARNESS=claude
cf project add "$PROJECT" --name "Updater e2e" --harness "$HARNESS" >> "$LOGS/cf4.log" 2>&1 || fail "b: cf4 project add (see $LOGS/cf4.log)"
SLUG=$(get "$(projects)" '[p["slug"] for p in s["reply"]["projects"] if p["dir"] == "'"$PROJECT"'"][0]')
[ -n "$SLUG" ] || fail "b: the project is not listed"
cf --project "$SLUG" team stop chief >> "$LOGS/cf4.log" 2>&1 || true
cf --project "$SLUG" team add w1 --harness "$HARNESS" --role worker >> "$LOGS/cf4.log" 2>&1 || fail "b: cf4 team add (see $LOGS/cf4.log)"
DB="$HOME_DIR/board.sqlite3"
CONV="e2e-conversation-$(uuidgen | tr 'A-Z' 'a-z')"
MEMBER_ID=$(sqlite3 "$DB" "SELECT m.id FROM members m JOIN projects p ON p.id = m.project_id WHERE p.slug = '$SLUG' AND m.name = 'w1';")
[ -n "$MEMBER_ID" ] || fail "b: no member row"
sqlite3 -cmd ".timeout 5000" "$DB" "INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms) VALUES ($MEMBER_ID, 0, '$HARNESS', '$CONV', $(date +%s)000);"
conv_row() { sqlite3 "$DB" "SELECT member_id, task_id, harness, name, began_at_ms, launched_model, launched_effort, launched_at_ms FROM conversations WHERE member_id = $MEMBER_ID;"; }
CONV_BEFORE=$(conv_row)
printf '%s' "$CONV_BEFORE" | grep -q -F "$CONV" || fail "b: the conversation row was not written"
paused() { get "$(projects)" '[p["paused"] for p in s["reply"]["projects"] if p["slug"] == "'"$SLUG"'"][0]'; }
if [ "$(paused)" = true ]; then
  cf --project "$SLUG" project resume >> "$LOGS/cf4.log" 2>&1 || fail "b: the new project could not be resumed"
fi
[ "$(paused)" = false ] || fail "b: the project is not open before the update"
say "project $SLUG open, member w1 ($HARNESS) with conversation $CONV"
HOST_PID_BEFORE=$(host_pid)
[ -n "$HOST_PID_BEFORE" ] || fail "b: no local host pid"
serve_feed b
S=$(inv updates_check '{ "force": true }')
[ "$(get "$S" 's["phase"]["kind"]')" = available ] || fail "b check: $(get "$S" 's["phase"]')"
[ "$(get "$S" 's["phase"]["hostCompatibility"]["kind"]')" = requiresHostRestart ] || fail "b hostCompatibility: $(get "$S" 's["phase"]["hostCompatibility"]')"
S=$(inv updates_download)
[ "$(get "$S" 's["phase"]["kind"]')" = ready ] || fail "b download: $(get "$S" 's["phase"]')"
R=$(inv updates_readiness)
OPEN=$(get "$R" 's["readiness"]["openProjects"]')
printf '%s' "$OPEN" | grep -q -F "\"$SLUG\"" || fail "b: readiness openProjects $OPEN lacks $SLUG ($R)"
js 'window.__e2eOld = true; return "marked";' > /dev/null
# The banner's button opens the dialog, which shows what a restart cuts; its button installs.
js "return window.__t.btn('Pause projects, update & restart', '.update-banner');" > /dev/null || fail "b: no banner button"
n=0
until js "return window.__t.btn('Pause projects, update & restart', '.updates-phase[data-phase=\"ready\"]');" > /dev/null 2>&1; do
  n=$((n + 1)); [ $n -lt 50 ] || fail "b: no Pause projects, update & restart button in the dialog"; sleep 0.2
done
n=0
while pid_alive "$HOST_PID_BEFORE"; do
  n=$((n + 1)); [ $n -lt 300 ] || fail "b: the old host (pid $HOST_PID_BEFORE) did not stop"; sleep 0.1
done
wait_relaunch "$P2"
P3=$NEW_PID
[ "$(marker)" = "$V_B" ] || fail "b: marker $(marker)"
[ "$(release_version)" = "$V_B" ] || fail "b: CF4ReleaseVersion $(release_version)"
HOST_PID_AFTER=$(host_pid)
[ -n "$HOST_PID_AFTER" ] && [ "$HOST_PID_AFTER" != "$HOST_PID_BEFORE" ] || fail "b: host pid before $HOST_PID_BEFORE, after $HOST_PID_AFTER"
pid_alive "$HOST_PID_AFTER" || fail "b: the new host is not running"
n=0
until [ "$(paused)" = false ] && [ ! -e "$HOME_DIR/app/resume-after-update.json" ]; do
  n=$((n + 1)); [ $n -lt 150 ] || fail "b: not resumed (paused $(paused), marker $(ls "$HOME_DIR/app" 2> /dev/null))"; sleep 0.2
done
NOTICE=$(inv updates_take_resume_notice)
printf '%s' "$NOTICE" | grep -q -F "\"$SLUG\"" || fail "b: the resume notice does not name $SLUG: $NOTICE"
CONV_AFTER=$(conv_row)
[ "$CONV_AFTER" = "$CONV_BEFORE" ] || fail "b: the conversation row changed: '$CONV_BEFORE' -> '$CONV_AFTER'"
no_stage_left
pass "b incompatible update: marker $V_B, window $P2 -> $P3, host $HOST_PID_BEFORE -> $HOST_PID_AFTER, resume marker consumed, $SLUG open again (notice: $(get "$NOTICE" 's["text"]')), conversation row unchanged ($CONV_AFTER)"
record "b PASS ($(elapsed "$t0")s)"

# ---- The end: stop everything, then check what must be untouched. -----------------------------
stop_all
sleep 0.5
LEFT=$(run_pids || true)
[ -z "$LEFT" ] || fail "processes of the run still running: $LEFT"
person_state > "$LOGS/person-after.txt"
harness_state > "$LOGS/harness-after.txt"
person_home_listing > "$LOGS/person-home-after.txt"
cmp -s "$LOGS/person-before.txt" "$LOGS/person-after.txt" || {
  diff "$LOGS/person-before.txt" "$LOGS/person-after.txt" | tee -a "$STEPS"
  fail "/Applications/$APP_NAME.app, ~/.consensflow4 or ~/$HOME_FOLDER changed"
}
if cmp -s "$LOGS/harness-before.txt" "$LOGS/harness-after.txt"; then
  HARNESS_NOTE="harness settings (times) unchanged"
elif [ "${STRICT_HARNESS_MTIME:-0}" = "1" ]; then
  diff "$LOGS/harness-before.txt" "$LOGS/harness-after.txt" | tee -a "$STEPS"
  fail "a harness's settings mtime changed (STRICT_HARNESS_MTIME=1)"
else
  HARNESS_NOTE="WARN: harness settings mtime changed externally (every process here ran with HOME=$FAKE_HOME): $(diff "$LOGS/harness-before.txt" "$LOGS/harness-after.txt" | grep '^[<>]' | tr '\n' ' ')"
fi
if cmp -s "$LOGS/person-home-before.txt" "$LOGS/person-home-after.txt"; then
  # shellcheck disable=SC2088
  HOME_NOTE="~/.consensflow4 listing unchanged"
else
  # shellcheck disable=SC2088
  HOME_NOTE="~/.consensflow4 listing changed (not by this run: every process here ran on $HOME_DIR): $(diff "$LOGS/person-home-before.txt" "$LOGS/person-home-after.txt" | grep '^[<>]' | tr '\n' ' ')"
fi
say ""
say "SUMMARY ($VERSION installed, $TARGET, $(sw_vers -productVersion))$SUMMARY"
say "untouched: /Applications/$APP_NAME.app (inode and tree hash), ~/.consensflow4 (inode), ~/$HOME_FOLDER (absent)"
say "$HARNESS_NOTE"
say "$HOME_NOTE"
say "no process of the run left"
say "ALL PASS in $(elapsed "$STARTED")s"
