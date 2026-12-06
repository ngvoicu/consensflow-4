#!/bin/sh
# Builds "ConsensFlow4 Candidate.app" from this repository's HEAD, the same way each time, so that
# each next build installs over the one before and keeps your projects:
#
#   scripts/package-candidate.sh                 builds target/candidate/ConsensFlow4 Candidate.app
#   ALLOW_DIRTY=1 scripts/package-candidate.sh   also from a tree with uncommitted changes (the
#                                                bundle then says so in CF4SourceRevision)
#
# What stays the same from build to build, so that the next one is the same app to macOS and to
# you:
#   - the bundle ID dev.ngvoicu.consensflow4.candidate and the name "ConsensFlow4 Candidate";
#   - the board at ~/.consensflow4-candidate: compiled into the window, the host and cf4 (the
#     build-time CF4_HOME_FOLDER, cf_base::env::HOME_FOLDER), apart from ~/.consensflow4 of the
#     builds from source (scripts/app.sh). CONSENSFLOW4_HOME still wins when it is set.
# What changes: CFBundleVersion (the number of commits to HEAD), CF4SourceRevision (HEAD's id),
# CF4CandidateVersion (the workspace's version).
#
# Inside the bundle: Contents/MacOS/cf-desktop (the window, its pages inside, no test door),
# cf-host beside it (the window starts it when none answers: apps/desktop/src/main.rs
# host_beside) and cf4. Signed ad hoc (no Apple identity: Gatekeeper asks once, on the first
# open). The builds go to target/candidate-build, apart from every other build.
#
# To install it over the one you have (the script prints these at its end):
#   1. quit ConsensFlow4 Candidate;
#   2. stop the host it left running, which goes on without its window (a new window would use
#      it, old as it is, where it speaks the same protocol):
#        "/Applications/ConsensFlow4 Candidate.app/Contents/MacOS/cf4" host stop
#   3. ditto "target/candidate/ConsensFlow4 Candidate.app" "/Applications/ConsensFlow4 Candidate.app"
#   4. open it: it starts the new host, which brings your board up to the new store layout, with a
#      copy of the old one kept beside it. Your projects stay paused until you resume them.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
NAME="ConsensFlow4 Candidate"
ID=dev.ngvoicu.consensflow4.candidate
HOME_FOLDER=.consensflow4-candidate
OUT=${OUT:-$ROOT/target/candidate}
BUILD=$ROOT/target/candidate-build
APP="$OUT/$NAME.app"

cd "$ROOT"
if [ -n "$(git status --porcelain --untracked-files=no)" ] && [ "${ALLOW_DIRTY:-}" != 1 ]; then
  echo "uncommitted changes: commit them, or ALLOW_DIRTY=1" >&2
  git status --short --untracked-files=no >&2
  exit 2
fi
REVISION=$(git rev-parse HEAD)
[ -z "$(git status --porcelain --untracked-files=no)" ] || REVISION="$REVISION+changes"
COUNT=$(git rev-list --count HEAD)
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
SHORT=${VERSION%%-*}
[ -n "$VERSION" ] || { echo "no workspace version in Cargo.toml" >&2; exit 2; }

echo "Building $NAME $VERSION ($COUNT, $REVISION) on ~/$HOME_FOLDER"
export CF4_HOME_FOLDER=$HOME_FOLDER
CARGO_TARGET_DIR="$BUILD/host" cargo build -q --release -p cf-host -p cf4
(cd apps/ui && pnpm install --frozen-lockfile --silent && pnpm build > /dev/null)
# The window's name and bundle ID, for this build only (Tauri merges TAURI_CONFIG into
# apps/desktop/tauri.conf.json as it compiles).
TAURI_CONFIG=$(python3 - "$NAME" "$ID" <<'EOF'
import json, sys
name, ident = sys.argv[1], sys.argv[2]
conf = json.load(open("apps/desktop/tauri.conf.json"))
windows = conf["app"]["windows"]
for window in windows:
    window["title"] = name
print(json.dumps({"productName": name, "identifier": ident, "app": {"windows": windows}}))
EOF
)
export TAURI_CONFIG
(cd apps/desktop && CARGO_TARGET_DIR="$BUILD/desktop" cargo build -q --release --features pages-inside)
unset TAURI_CONFIG

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BUILD/desktop/release/cf-desktop" "$BUILD/host/release/cf-host" "$BUILD/host/release/cf4" "$APP/Contents/MacOS/"

# The icon, from the window's own.
ICONSET="$BUILD/Candidate.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z $size $size apps/desktop/icons/icon.png --out "$ICONSET/icon_${size}x${size}.png" > /dev/null
  sips -z $((size * 2)) $((size * 2)) apps/desktop/icons/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Candidate.icns"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleExecutable</key><string>cf-desktop</string>
  <key>CFBundleIconFile</key><string>Candidate.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$SHORT</string>
  <key>CFBundleVersion</key><string>$COUNT</string>
  <key>CF4CandidateVersion</key><string>$VERSION</string>
  <key>CF4SourceRevision</key><string>$REVISION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>A program running in ConsensFlow would like to use your microphone.</string>
  <key>NSAppleEventsUsageDescription</key><string>A program running in ConsensFlow would like to control another app.</string>
  <key>NSLocalNetworkUsageDescription</key><string>ConsensFlow's agents connect to model providers and tools on your local network.</string>
</dict>
</plist>
EOF
plutil -lint "$APP/Contents/Info.plist" > /dev/null
for bin in cf-host cf4; do
  codesign --force --timestamp=none --identifier "${ID}.${bin}" --sign - "$APP/Contents/MacOS/$bin" 2> /dev/null
done
codesign --force --timestamp=none --entitlements "$ROOT/apps/desktop/Entitlements.plist" --sign - "$APP" 2> /dev/null
codesign --verify --deep --strict "$APP"

# Each program knows the board's folder, and the window its name and ID.
for program in cf-desktop cf-host cf4; do
  strings "$APP/Contents/MacOS/$program" | grep -q "^$HOME_FOLDER$\|$HOME_FOLDER" || { echo "$program does not know ~/$HOME_FOLDER" >&2; exit 1; }
done
strings "$APP/Contents/MacOS/cf-desktop" | grep -q "$ID" || { echo "the window does not carry $ID" >&2; exit 1; }
echo "Built: $APP"
echo "  $ID $VERSION ($COUNT), from $REVISION; board at ~/$HOME_FOLDER"
INSTALLED="/Applications/$NAME.app"
echo "To install it over $INSTALLED: quit it, then"
echo "  \"$INSTALLED/Contents/MacOS/cf4\" host stop"
echo "  ditto \"$APP\" \"$INSTALLED\""
echo "  open \"$INSTALLED\""
