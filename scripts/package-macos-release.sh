#!/bin/sh
# Builds a macOS ConsensFlow 4 release bundle (.app + .dmg) for darwin-arm64 or darwin-x64.
#
#   scripts/package-macos-release.sh [--arch arm64|x64] [--out target/release-packages]
#                                    [--unsigned-only] [--adhoc]
#
# --unsigned-only: Builds binaries (including patched agent-desktop v1.4.1 from verified pinned source)
#                  and assembles the unsigned .app (zero Apple secrets needed), leaving signing,
#                  agent-desktop manifest sealing, notarization, and DMG creation to `scripts/sign-macos.sh`.
# --adhoc:         Runs `scripts/sign-macos.sh --adhoc` (inside-out ad-hoc signing + DMG, no notarization).
# Default:         Runs `scripts/sign-macos.sh` with Developer ID signing + Apple notarization
#                  (fails loudly if any of the 5 APPLE_* secrets is missing).
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

ARCH=$(uname -m)
OUT_DIR="$ROOT/target/release-packages"
HOME_FOLDER="${CF4_HOME_FOLDER:-.consensflow4}"
NAME="${CF4_PRODUCT_NAME:-ConsensFlow 4}"
ID="${CF4_BUNDLE_ID:-dev.ngvoicu.consensflow4}"
UNSIGNED_ONLY=0
ADHOC=0

while [ $# -gt 0 ]; do
    case "$1" in
        --arch) ARCH="$2"; shift 2 ;;
        --out) OUT_DIR="$2"; shift 2 ;;
        --unsigned-only) UNSIGNED_ONLY=1; shift ;;
        --adhoc) ADHOC=1; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

case "$ARCH" in
    arm64|aarch64) ARCH="arm64"; RUST_TARGET="aarch64-apple-darwin"; MACOS_LIPO_ARCH="arm64" ;;
    x64|x86_64)    ARCH="x64";   RUST_TARGET="x86_64-apple-darwin";  MACOS_LIPO_ARCH="x86_64" ;;
    *) echo "unsupported macOS arch: $ARCH" >&2; exit 2 ;;
esac

mkdir -p "$OUT_DIR"
OUT_DIR=$(cd "$OUT_DIR" && pwd)

REVISION=$(git rev-parse HEAD)
COUNT=$(git rev-list --count HEAD)
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
SHORT=${VERSION%%-*}
[ -n "$VERSION" ] || { echo "no workspace version in Cargo.toml" >&2; exit 2; }

BUILD="$ROOT/target/macos-release-build-$ARCH"
APP="$BUILD/$NAME.app"
DMG="$OUT_DIR/ConsensFlow4-$VERSION-macos-$ARCH.dmg"

echo "Building macOS $ARCH release: $NAME $VERSION ($COUNT, $REVISION) on ~/$HOME_FOLDER"
export CF4_HOME_FOLDER="$HOME_FOLDER"

CARGO_TARGET_DIR="$BUILD/host" cargo build --locked --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
AGENT_DESKTOP_BIN="$BUILD/agent-desktop/$RUST_TARGET/agent-desktop"
AGENT_DESKTOP_MANIFEST="$BUILD/agent-desktop/$RUST_TARGET/agent-desktop.manifest.json"
sh "$ROOT/scripts/build-agent-desktop.sh" \
    --target "$RUST_TARGET" \
    --out "$AGENT_DESKTOP_BIN" \
    --manifest "$AGENT_DESKTOP_MANIFEST"
(cd apps/ui && pnpm install --frozen-lockfile --silent && pnpm build >/dev/null)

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
(cd apps/desktop && CARGO_TARGET_DIR="$BUILD/desktop" cargo build --locked --release --target "$RUST_TARGET" --features pages-inside)
unset TAURI_CONFIG

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BUILD/desktop/$RUST_TARGET/release/cf-desktop" \
   "$BUILD/host/$RUST_TARGET/release/cf-host" \
   "$BUILD/host/$RUST_TARGET/release/cf4" \
   "$APP/Contents/MacOS/"
cp "$AGENT_DESKTOP_BIN" "$APP/Contents/MacOS/agent-desktop"
chmod 755 "$APP/Contents/MacOS/agent-desktop"
AD_ARCHS=$(lipo -archs "$APP/Contents/MacOS/agent-desktop")
case " $AD_ARCHS " in
    *" $MACOS_LIPO_ARCH "*) ;;
    *) echo "package-macos-release.sh: agent-desktop has Mach-O arch '$AD_ARCHS', expected '$MACOS_LIPO_ARCH'" >&2; exit 1 ;;
esac
if strings "$APP/Contents/MacOS/agent-desktop" | grep -Fq 'AGENT_DESKTOP_INTERNAL_COMMAND_HOST'; then
    echo "package-macos-release.sh: refusing unpatched agent-desktop containing AGENT_DESKTOP_INTERNAL_COMMAND_HOST" >&2
    exit 1
fi
cp "$AGENT_DESKTOP_MANIFEST" "$APP/Contents/Resources/agent-desktop.manifest.json"
chmod 644 "$APP/Contents/Resources/agent-desktop.manifest.json"
if [ -e "$APP/Contents/MacOS/agent-desktop.manifest.json" ]; then
    echo "package-macos-release.sh: forbidden Contents/MacOS/agent-desktop.manifest.json present" >&2
    exit 1
fi
python3 - "$APP/Contents/MacOS/agent-desktop" "$APP/Contents/Resources/agent-desktop.manifest.json" <<'PY'
import hashlib, json, os, sys
bin_path, manifest_path = sys.argv[1:]
if os.path.islink(manifest_path) or not os.path.isfile(manifest_path):
    sys.exit(f"package-macos-release.sh: missing regular manifest {manifest_path}")
if os.path.islink(bin_path) or not os.path.isfile(bin_path):
    sys.exit(f"package-macos-release.sh: missing regular binary {bin_path}")
data = json.load(open(manifest_path, "rb"))
actual = hashlib.sha256(open(bin_path, "rb").read()).hexdigest()
want_features = ["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]
features = data.get("features")
if (
    data.get("schemaVersion") != 1
    or data.get("cf4Reviewed") is not True
    or data.get("macLegacySweepRemoved") is not True
    or data.get("cf4PatchRevision") != 5
    or not isinstance(features, list)
    or len(features) != len(want_features)
    or set(features) != set(want_features)
    or data.get("sha256") != actual
):
    sys.exit(f"package-macos-release.sh: agent-desktop manifest mismatch: {data!r} vs sha256={actual}")
PY
[ -f "$ROOT/THIRD_PARTY_NOTICES.md" ] || { echo "package-macos-release.sh: missing THIRD_PARTY_NOTICES.md" >&2; exit 1; }
cp "$ROOT/THIRD_PARTY_NOTICES.md" "$APP/Contents/Resources/THIRD_PARTY_NOTICES.md"
chmod 644 "$APP/Contents/Resources/THIRD_PARTY_NOTICES.md"

ICONSET="$BUILD/App.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
    sips -z $size $size apps/desktop/icons/icon.png --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) apps/desktop/icons/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/ConsensFlow4.icns"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>$ID</string>
  <key>CFBundleExecutable</key><string>cf-desktop</string>
  <key>CFBundleIconFile</key><string>ConsensFlow4.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$SHORT</string>
  <key>CFBundleVersion</key><string>$COUNT</string>
  <key>CF4ReleaseVersion</key><string>$VERSION</string>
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
plutil -lint "$APP/Contents/Info.plist" >/dev/null

for program in cf-desktop cf-host cf4; do
    strings "$APP/Contents/MacOS/$program" | grep -q "$HOME_FOLDER" || { echo "$program missing $HOME_FOLDER" >&2; exit 1; }
done

if [ "$UNSIGNED_ONLY" -eq 1 ]; then
    echo "Assembled unsigned bundle: $APP"
    exit 0
fi

NATIVE_ARCH=$(uname -m)
case "$ARCH/$NATIVE_ARCH" in
    arm64/arm64|x64/x86_64)
        set -- --smoke-native
        ;;
    *)
        set --
        ;;
esac
if [ "$ADHOC" -eq 1 ]; then
    set -- "$@" --adhoc
fi

exec sh "$ROOT/scripts/sign-macos.sh" \
    --app "$APP" \
    --dmg "$DMG" \
    --entitlements "$ROOT/apps/desktop/Entitlements.plist" \
    "$@"
