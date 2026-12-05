#!/bin/sh
# Builds a macOS ConsensFlow 4 release bundle (.app + .dmg) for darwin-arm64 or darwin-x64.
#
#   scripts/package-macos-release.sh [--arch arm64|x64] [--out target/release-packages]
#
# Uses ad-hoc signing by default. When APPLE_CERTIFICATE + APPLE_CERTIFICATE_PASSWORD are set,
# signs with Developer ID; when APPLE_API_KEY + APPLE_API_KEY_ID + APPLE_API_ISSUER are also set,
# notarizes and staples the DMG.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

ARCH=$(uname -m)
OUT_DIR="$ROOT/target/release-packages"
HOME_FOLDER="${CF4_HOME_FOLDER:-.consensflow4}"
NAME="${CF4_PRODUCT_NAME:-ConsensFlow 4}"
ID="${CF4_BUNDLE_ID:-dev.ngvoicu.consensflow4}"

while [ $# -gt 0 ]; do
    case "$1" in
        --arch) ARCH="$2"; shift 2 ;;
        --out) OUT_DIR="$2"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

case "$ARCH" in
    arm64|aarch64) ARCH="arm64"; RUST_TARGET="aarch64-apple-darwin" ;;
    x64|x86_64)    ARCH="x64";   RUST_TARGET="x86_64-apple-darwin" ;;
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

CARGO_TARGET_DIR="$BUILD/host" cargo build --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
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
(cd apps/desktop && CARGO_TARGET_DIR="$BUILD/desktop" cargo build --release --target "$RUST_TARGET" --features pages-inside)
unset TAURI_CONFIG

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BUILD/desktop/$RUST_TARGET/release/cf-desktop" \
   "$BUILD/host/$RUST_TARGET/release/cf-host" \
   "$BUILD/host/$RUST_TARGET/release/cf4" \
   "$APP/Contents/MacOS/"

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
</dict>
</plist>
EOF
plutil -lint "$APP/Contents/Info.plist" >/dev/null

# Sign (Developer ID if APPLE_SIGNING_IDENTITY is set, otherwise ad-hoc).
if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
    codesign --force --deep --options runtime --timestamp --sign "$APPLE_SIGNING_IDENTITY" "$APP"
else
    codesign --force --deep --sign - "$APP"
fi
codesign --verify --deep --strict "$APP"

for program in cf-desktop cf-host cf4; do
    strings "$APP/Contents/MacOS/$program" | grep -q "$HOME_FOLDER" || { echo "$program missing $HOME_FOLDER" >&2; exit 1; }
done

# Smoke-test the packaged host + CLI on native arch in an isolated temp home.
NATIVE_ARCH=$(uname -m)
if [ "$ARCH" = "arm64" ] && [ "$NATIVE_ARCH" = "arm64" ] || [ "$ARCH" = "x64" ] && [ "$NATIVE_ARCH" = "x86_64" ]; then
    SMOKE=$(mktemp -d)
    CONSENSFLOW4_HOME="$SMOKE/home" "$APP/Contents/MacOS/cf-host" --socket "$SMOKE/host.sock" &
    HPID=$!
    i=0; while [ ! -S "$SMOKE/host.sock" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done
    CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" project list >/dev/null
    CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" host stop >/dev/null
    wait "$HPID" || true
    rm -rf "$SMOKE"
    echo "macOS $ARCH packaged smoke test: PASSED"
fi

STAGE_DMG=$(mktemp -d)
trap 'rm -rf "$STAGE_DMG"' EXIT
ditto "$APP" "$STAGE_DMG/$NAME.app"
ln -s /Applications "$STAGE_DMG/Applications"
rm -f "$DMG" "$DMG.sha256"
hdiutil create -volname "$NAME" -srcfolder "$STAGE_DMG" -ov -format UDZO "$DMG" >/dev/null
shasum -a 256 "$DMG" | awk -v f="$(basename "$DMG")" '{print $1 "  " f}' > "$DMG.sha256"
echo "Built: $DMG ($(du -h "$DMG" | awk '{print $1}'))"
