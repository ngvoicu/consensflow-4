#!/bin/sh
# Builds a clean, portable Windows x64 release bundle of ConsensFlow 4 from this repository's HEAD:
#
#   scripts/package-windows.sh
#   ALLOW_DIRTY=1 scripts/package-windows.sh
#   CF4_HOME_FOLDER=.consensflow4-candidate scripts/package-windows.sh
#
# Output:
#   target/release-packages/ConsensFlow4-windows-x64.zip
#   target/release-packages/ConsensFlow4-windows-x64.zip.sha256
#   target/windows-release/ConsensFlow4/   (unpacked portable directory)
#
# Inside the portable directory:
#   cf-desktop.exe         Tauri desktop window with UI embedded (`pages-inside`, NO `test-door`)
#   cf-host.exe            ConsensFlow 4 host daemon (found beside cf-desktop.exe)
#   cf4.exe                ConsensFlow 4 CLI / MCP / SSH relay binary
#   WebView2Loader.dll     WebView2 runtime loader from Tauri build
#   conpty.dll             Pinned Microsoft ConPTY 1.25.260930003 (SHA-256 verified via cf-conpty)
#   OpenConsole.exe        Pinned OpenConsole host matching conpty.dll
#   OpenConsole-LICENSE.txt
#   RELEASE-INFO.json      Version, revision, target, and per-file SHA-256 manifest
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WTARGET=x86_64-pc-windows-gnu
HOME_FOLDER=${CF4_HOME_FOLDER:-.consensflow4}
NAME=${CF4_PRODUCT_NAME:-ConsensFlow 4}
ID=${CF4_BUNDLE_ID:-dev.ngvoicu.consensflow4}
OUT_PKG=${OUT_PKG:-$ROOT/target/release-packages}
STAGE_ROOT=${OUT_DIR:-$ROOT/target/windows-release}
BUILD=$ROOT/target/windows-release-build
APP_DIR="$STAGE_ROOT/ConsensFlow4"
ZIP_PATH="$OUT_PKG/ConsensFlow4-windows-x64.zip"

cd "$ROOT"
if [ -n "$(git status --porcelain --untracked-files=no)" ] && [ "${ALLOW_DIRTY:-}" != 1 ]; then
  echo "uncommitted changes: commit them, or ALLOW_DIRTY=1" >&2
  git status --short --untracked-files=no >&2
  exit 2
fi

command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 || {
  echo "x86_64-w64-mingw32-gcc not found (install mingw-w64)" >&2
  exit 2
}

REVISION=$(git rev-parse HEAD)
[ -z "$(git status --porcelain --untracked-files=no)" ] || REVISION="$REVISION+changes"
COUNT=$(git rev-list --count HEAD)
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$VERSION" ] || { echo "no workspace version in Cargo.toml" >&2; exit 2; }

echo "Building Windows x64 portable release: $NAME $VERSION ($COUNT, $REVISION) on ~/$HOME_FOLDER"
export CF4_HOME_FOLDER="$HOME_FOLDER"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"
export CC_x86_64_pc_windows_gnu="${CC_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-gcc}"
export AR_x86_64_pc_windows_gnu="${AR_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-ar}"

echo "── compiling cf-host.exe and cf4.exe ($WTARGET)"
CARGO_TARGET_DIR="$BUILD/host" cargo build -q --release --target "$WTARGET" -p cf-host -p cf4 --bin cf-host --bin cf4

echo "── building frontend UI bundle (apps/ui/dist)"
(cd apps/ui && pnpm install --frozen-lockfile --silent && pnpm build > /dev/null)

echo "── compiling cf-desktop.exe ($WTARGET, pages-inside, no test-door)"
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
(cd apps/desktop && CARGO_TARGET_DIR="$BUILD/desktop" cargo build -q --release --target "$WTARGET" --features pages-inside)
unset TAURI_CONFIG

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR" "$OUT_PKG"

DESKTOP_REL="$BUILD/desktop/$WTARGET/release"
HOST_REL="$BUILD/host/$WTARGET/release"
cp "$DESKTOP_REL/cf-desktop.exe" "$HOST_REL/cf-host.exe" "$HOST_REL/cf4.exe" "$APP_DIR/"

WEBVIEW_DLL="$DESKTOP_REL/WebView2Loader.dll"
if [ ! -f "$WEBVIEW_DLL" ]; then
  WEBVIEW_DLL=$(find "$DESKTOP_REL/build" -name 'WebView2Loader.dll' -path '*x64*' | head -1 || true)
fi
[ -f "$WEBVIEW_DLL" ] || { echo "WebView2Loader.dll not found under $DESKTOP_REL" >&2; exit 1; }
cp "$WEBVIEW_DLL" "$APP_DIR/WebView2Loader.dll"

echo "── bundling pinned ConPTY (SHA-256 verified)"
cargo build -q -p cf-conpty
CONPTY_SEED="${CONPTY_SEED:-$ROOT/../consensflow/app/.cache/microsoft.windows.console.conpty.1.25.260930003.nupkg}"
"$ROOT/target/debug/cf-conpty" --cache "$ROOT/.cache/conpty" --into "$APP_DIR" --seed "$CONPTY_SEED"

# Verify compiled home folder and bundle identity inside binaries.
for program in cf-desktop.exe cf-host.exe cf4.exe; do
  strings "$APP_DIR/$program" | grep -q "$HOME_FOLDER" || { echo "$program does not carry $HOME_FOLDER" >&2; exit 1; }
done
strings "$APP_DIR/cf-desktop.exe" | grep -q "$ID" || { echo "cf-desktop.exe does not carry $ID" >&2; exit 1; }

# Write RELEASE-INFO.json with per-file SHA-256 and sizes.
python3 - "$APP_DIR" "$VERSION" "$COUNT" "$REVISION" "$HOME_FOLDER" "$ID" <<'PY'
import hashlib, json, os, sys
app_dir, version, count, revision, home_folder, bundle_id = sys.argv[1:]
files = []
for name in sorted(os.listdir(app_dir)):
    full = os.path.join(app_dir, name)
    if os.path.isfile(full) and name != "RELEASE-INFO.json":
        data = open(full, "rb").read()
        files.append({"name": name, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)})
manifest = {
    "product": "ConsensFlow 4",
    "bundleId": bundle_id,
    "version": version,
    "commitCount": int(count),
    "revision": revision,
    "target": "windows-x64",
    "homeFolder": home_folder,
    "files": files,
}
with open(os.path.join(app_dir, "RELEASE-INFO.json"), "w") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PY

rm -f "$ZIP_PATH" "$ZIP_PATH.sha256"
(cd "$STAGE_ROOT" && zip -q -r "$ZIP_PATH" "ConsensFlow4")
if command -v shasum >/dev/null 2>&1; then
  ZIP_SHA=$(shasum -a 256 "$ZIP_PATH" | awk '{print $1}')
else
  ZIP_SHA=$(sha256sum "$ZIP_PATH" | awk '{print $1}')
fi
printf '%s  %s\n' "$ZIP_SHA" "$(basename "$ZIP_PATH")" > "$ZIP_PATH.sha256"

echo "Built: $ZIP_PATH"
echo "  sha256: $ZIP_SHA"
echo "  unpacked: $APP_DIR"
echo "  $ID $VERSION ($COUNT), from $REVISION; board at ~/$HOME_FOLDER"
