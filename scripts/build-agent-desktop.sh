#!/bin/sh
# Builds the pinned, CF4-patched `vercel-labs/agent-desktop` v1.4.1 helper from source in an
# isolated Cargo target directory, completely separate from the ConsensFlow 4 Cargo workspace.
#
# Usage:
#   scripts/build-agent-desktop.sh (--target <rust-target> | --arch arm64|x64) --out <path>
#                                  [--manifest <path>] [--source-tarball <path>]
#                                  [--cache-dir <dir>] [--target-dir <dir>] [--windows-tests]
#
# Security & reproducibility guarantees:
# - Hard-pins upstream commit e00ed7ab4b53e5dbbe2a01600783b33ca97fbd29 (v1.4.1) and verifies its
#   SHA-256 checksum strictly before extracting (failing closed on any mismatch).
# - Applies `scripts/patches/agent-desktop-v1.4.1.patch` strictly (zero fuzz) to remove the
#   unscoped macOS `stop_legacy_command_hosts()` SIGKILL sweep, add CF4 patch revision 5 desktop
#   safety features (`safe-find-stdin`, `target-verify`, `contained-screenshot`, `guarded-input`,
#   plus `CF4_DESKTOP_WINDOW_GEOMETRY` list-windows scale enrichment), and embed Apache-2.0
#   Section 4(b) modification notices.
# - Builds with `--locked` in an isolated `CARGO_TARGET_DIR` so ConsensFlow 4's `Cargo.lock` and
#   zero-`aws-lc-rs` workspace graph remain completely untouched.
# - Optionally emits a reviewed `agent-desktop.manifest.json` (`--manifest <path>`) sealing the
#   exact binary SHA-256 and v2 feature flags.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)

AGENT_DESKTOP_VERSION="1.4.1"
AGENT_DESKTOP_COMMIT="e00ed7ab4b53e5dbbe2a01600783b33ca97fbd29"
AGENT_DESKTOP_URL="https://github.com/vercel-labs/agent-desktop/archive/${AGENT_DESKTOP_COMMIT}.tar.gz"
AGENT_DESKTOP_SHA256="08f228f1cb6377d2f679baf7115f277e3f8173d697b92780baaaf704918fe0d2"
PATCH_FILE="$ROOT/scripts/patches/agent-desktop-v1.4.1.patch"

RUST_TARGET=""
ARCH=""
OUT_BIN=""
OUT_MANIFEST=""
WINDOWS_TESTS=0
SOURCE_TARBALL="${CF4_AGENT_DESKTOP_TARBALL:-}"
CACHE_DIR="$ROOT/.cache/agent-desktop"
BUILD_TARGET_DIR="$ROOT/target/agent-desktop-build"

need_value() {
    case "${2-}" in
        ""|--*) echo "build-agent-desktop.sh: $1 needs a value" >&2; exit 2 ;;
    esac
}

while [ $# -gt 0 ]; do
    case "$1" in
        --target) need_value "$1" "${2-}"; RUST_TARGET="$2"; shift 2 ;;
        --arch) need_value "$1" "${2-}"; ARCH="$2"; shift 2 ;;
        --out) need_value "$1" "${2-}"; OUT_BIN="$2"; shift 2 ;;
        --manifest) need_value "$1" "${2-}"; OUT_MANIFEST="$2"; shift 2 ;;
        --source-tarball) need_value "$1" "${2-}"; SOURCE_TARBALL="$2"; shift 2 ;;
        --cache-dir) need_value "$1" "${2-}"; CACHE_DIR="$2"; shift 2 ;;
        --windows-tests) WINDOWS_TESTS=1; shift ;;
        --target-dir) need_value "$1" "${2-}"; BUILD_TARGET_DIR="$2"; shift 2 ;;
        *) echo "build-agent-desktop.sh: unknown option: $1" >&2; exit 2 ;;
    esac
done

if [ -n "$ARCH" ] && [ -z "$RUST_TARGET" ]; then
    case "$ARCH" in
        arm64|aarch64) RUST_TARGET="aarch64-apple-darwin" ;;
        x64|x86_64)    RUST_TARGET="x86_64-apple-darwin" ;;
        *) echo "build-agent-desktop.sh: unsupported --arch: $ARCH" >&2; exit 2 ;;
    esac
fi

[ -n "$RUST_TARGET" ] || { echo "build-agent-desktop.sh: --target or --arch is required" >&2; exit 2; }
[ -n "$OUT_BIN" ] || { echo "build-agent-desktop.sh: --out is required" >&2; exit 2; }
[ -f "$PATCH_FILE" ] || { echo "build-agent-desktop.sh: patch file missing: $PATCH_FILE" >&2; exit 1; }

# Git Bash receives native paths from PowerShell. Keep tar and checksum inputs POSIX.
if command -v cygpath >/dev/null 2>&1; then
    OUT_BIN=$(cygpath -u "$OUT_BIN")
    if [ -n "$OUT_MANIFEST" ]; then OUT_MANIFEST=$(cygpath -u "$OUT_MANIFEST"); fi
    if [ -n "$SOURCE_TARBALL" ]; then SOURCE_TARBALL=$(cygpath -u "$SOURCE_TARBALL"); fi
    CACHE_DIR=$(cygpath -u "$CACHE_DIR")
    BUILD_TARGET_DIR=$(cygpath -u "$BUILD_TARGET_DIR")
fi

PYTHON=python3
if ! python3 -c 'import sys; sys.exit(sys.version_info.major != 3)' >/dev/null 2>&1; then
    PYTHON=python
    python -c 'import sys; sys.exit(sys.version_info.major != 3)' >/dev/null 2>&1 || {
        echo "build-agent-desktop.sh: Python 3 is required" >&2
        exit 1
    }
fi

MACOS_ARCH=""
EXT=""
case "$RUST_TARGET" in
    aarch64-apple-darwin) MACOS_ARCH="arm64" ;;
    x86_64-apple-darwin)  MACOS_ARCH="x86_64" ;;
    x86_64-pc-windows-msvc|x86_64-pc-windows-gnu) EXT=".exe" ;;
    *) echo "build-agent-desktop.sh: unsupported target: $RUST_TARGET" >&2; exit 2 ;;
esac
FEATURES='["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]'

sha256_of() {
    # Hash stdin so checksum tools never escape a filename into the digest.
    "$PYTHON" -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest(), end="")' < "$1"
}

verify_tarball_sha() {
    _file="$1"
    [ -f "$_file" ] || { echo "build-agent-desktop.sh: tarball not found: $_file" >&2; exit 1; }
    _got=$(sha256_of "$_file")
    if [ "$_got" != "$AGENT_DESKTOP_SHA256" ]; then
        echo "build-agent-desktop.sh: SHA-256 mismatch for $_file" >&2
        echo "  expected: $AGENT_DESKTOP_SHA256" >&2
        echo "  actual:   $_got" >&2
        exit 1
    fi
}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

if [ -n "$SOURCE_TARBALL" ]; then
    verify_tarball_sha "$SOURCE_TARBALL"
    TARBALL="$SOURCE_TARBALL"
else
    mkdir -p "$CACHE_DIR"
    CACHED="$CACHE_DIR/agent-desktop-${AGENT_DESKTOP_COMMIT}.tar.gz"
    if [ -f "$CACHED" ]; then
        verify_tarball_sha "$CACHED"
    else
        echo "Downloading pinned agent-desktop v${AGENT_DESKTOP_VERSION} (${AGENT_DESKTOP_COMMIT})..."
        TMP_DL="$WORK/agent-desktop.tar.gz"
        curl -fsSL --retry 3 --retry-delay 2 "$AGENT_DESKTOP_URL" -o "$TMP_DL"
        verify_tarball_sha "$TMP_DL"
        TMP_CACHE="$CACHE_DIR/.agent-desktop-${AGENT_DESKTOP_COMMIT}.$$.tmp"
        cp "$TMP_DL" "$TMP_CACHE"
        mv "$TMP_CACHE" "$CACHED"
    fi
    TARBALL="$CACHED"
fi

SRC="$WORK/src"
mkdir -p "$SRC"
tar -xzf "$TARBALL" -C "$SRC" --strip-components=1

# Apply our security patch strictly (zero fuzz, fail closed on any mismatch).
if command -v git >/dev/null 2>&1; then
    (cd "$SRC" && git apply --check "$PATCH_FILE" && git apply "$PATCH_FILE")
else
    patch -p1 -N -F 0 -t -d "$SRC" < "$PATCH_FILE"
fi

# Belt-and-suspenders post-patch audit: the legacy process sweep and its libc::kill stay removed,
# the release guard posts only through the PID route (never a global HID tap), and every CF4 patch
# revision 5 capability is present.
audit_failed() {
    echo "build-agent-desktop.sh: post-patch check failed: $1" >&2
    exit 1
}
require_text() {
    grep -Fq -- "$2" "$SRC/$1" 2>/dev/null || audit_failed "$1 lacks $2"
}
forbid_text() {
    if grep -Fq -- "$2" "$SRC/$1"; then audit_failed "$1 still contains $2"; fi
}
if grep -Eq '^[[:space:]]*agent_desktop_macos::stop_legacy_command_hosts\(' "$SRC/src/main.rs"; then
    audit_failed "stop_legacy_command_hosts call still present in src/main.rs"
fi
forbid_text crates/macos/src/system/process/legacy_host.rs 'libc::kill'
forbid_text crates/macos/src/system/release_guard.rs 'CGEventTapLocation'
require_text crates/core/src/commands/version.rs '"cf4PatchRevision": 5'
require_text src/cli_args/mod.rs 'name-stdin'
require_text crates/core/src/commands/screenshot.rs 'CF4_DESKTOP_SCOPED_SCREENSHOT'
require_text crates/macos/src/system/screenshot.rs 'run_with_deadline_in_current_group'
require_text crates/core/src/cf4_png.rs 'fn strip_png_metadata'
require_text crates/windows/src/system/release_guard.rs 'CF4_DESKTOP_RELEASE_GUARD'
require_text crates/windows/src/system/release_guard.rs 'baseline_held'
require_text crates/windows/src/system/release_guard.rs 'post_state_held'
require_text crates/windows/src/system/target_verify.rs 'GetWindowDisplayAffinity'
require_text crates/windows/src/system/target_verify.rs 'capture_scan::scan_window'
require_text crates/windows/src/system/capture_scan.rs 'TreeProperty::IsPassword'
require_text crates/windows/src/system/capture/scoped_screenshot.rs 'target_verify::verify(Effect::Capture'
require_text crates/windows/src/system/capture/scoped_screenshot.rs 'encode_scoped_frame'
forbid_text crates/windows/src/system/capture/scoped_screenshot.rs 'capture_display'
forbid_text crates/windows/src/system/capture/scoped_screenshot.rs 'BitBlt'
require_text crates/macos/src/system/target_verify.rs 'CF4_DESKTOP_EXPECTED_TARGET'
require_text crates/macos/src/system/target_verify.rs 'capture_scan::scan_window'
require_text crates/core/src/commands/list_windows.rs 'CF4_DESKTOP_WINDOW_GEOMETRY'
require_text crates/macos/src/system/release_guard.rs 'fn refuse_hid_down'
require_text crates/macos/src/system/release_guard.rs 'fn post_down'
require_text crates/macos/src/input/keyboard/keyboard_event.rs 'armed.post_down'
require_text crates/macos/src/system/target_verify.rs 'require_focus_match(effect.element'
require_text crates/core/src/locator/live_locator/observed_tree.rs 'Snapshot protection evidence is incomplete'
require_text crates/core/src/refs/ref_root_read.rs 'require_safe_root'
require_text crates/macos/src/tree/query/node_read.rs 'keep_own_labels'
require_text crates/core/src/locator/live_locator/safe_find.rs 'fn restrict_to_safe_matches'
require_text crates/core/src/cf4.rs 'cf4_menu_leaf'
require_text src/main.rs 'release_guard_from_env'

# Use the active repo/CI pinned Rust toolchain (with cross targets already installed) instead of
# upstream's rust-toolchain.toml (1.89.0).
rm -f "$SRC/rust-toolchain.toml"

mkdir -p "$BUILD_TARGET_DIR"
BUILD_TARGET_DIR=$(cd "$BUILD_TARGET_DIR" && pwd)

echo "Building patched agent-desktop v${AGENT_DESKTOP_VERSION} for ${RUST_TARGET} (isolated CARGO_TARGET_DIR=${BUILD_TARGET_DIR})..."
(
    cd "$SRC"
    # Never inherit offline mode forced for the main workspace when resolving upstream crates if
    # not already cached in ~/.cargo; isolated CARGO_TARGET_DIR keeps the main workspace untouched.
    unset CARGO_NET_OFFLINE
    if [ -z "${RUSTUP_TOOLCHAIN:-}" ] && [ -f "$ROOT/rust-toolchain.toml" ]; then
        REPO_TOOLCHAIN=$(tr -d '\r' < "$ROOT/rust-toolchain.toml" | sed -n 's/^channel = "\([^"]*\)"$/\1/p')
        if [ -n "$REPO_TOOLCHAIN" ]; then
            export RUSTUP_TOOLCHAIN="$REPO_TOOLCHAIN"
        fi
    fi
    if [ -n "$MACOS_ARCH" ]; then
        # Upstream Objective-C bridges compile with -Werror and default to 10.15 (<= 11.0 minos),
        # avoiding -Wdeprecated-declarations on macOS 11.0+ APIs while staying <= --max-minos 11.0.
        export MACOSX_DEPLOYMENT_TARGET="10.15"
    fi
    if [ "$WINDOWS_TESTS" = 1 ]; then
        [ "$EXT" = ".exe" ] || { echo "--windows-tests requires a Windows target" >&2; exit 2; }
        # Limit the helper suite to tests that do not require a signed-in desktop.
        cargo test --locked -p agent-desktop-core -p agent-desktop-windows --lib \
            --target-dir "$BUILD_TARGET_DIR" --target "$RUST_TARGET" -- \
            cf4_png:: version_reports_package_version_target_and_os list_windows:: \
            system::target_verify:: system::capture_scan:: system::capture::scoped_screenshot:: \
            system::release_guard:: cf4_guarded
    fi
    cargo build --target-dir "$BUILD_TARGET_DIR" --locked --release --target "$RUST_TARGET" --bin agent-desktop
)

BUILT="$BUILD_TARGET_DIR/$RUST_TARGET/release/agent-desktop$EXT"
[ -f "$BUILT" ] || { echo "build-agent-desktop.sh: expected binary not produced: $BUILT" >&2; exit 1; }

if [ -n "$MACOS_ARCH" ] && command -v lipo >/dev/null 2>&1; then
    GOT_ARCHS=$(lipo -archs "$BUILT")
    case " $GOT_ARCHS " in
        *" $MACOS_ARCH "*) ;;
        *)
            echo "build-agent-desktop.sh: built binary arch '$GOT_ARCHS' does not match expected '$MACOS_ARCH'" >&2
            exit 1
            ;;
    esac
fi

if [ -n "$MACOS_ARCH" ] && command -v strings >/dev/null 2>&1; then
    if strings "$BUILT" | grep -Fq 'AGENT_DESKTOP_INTERNAL_COMMAND_HOST'; then
        echo "build-agent-desktop.sh: compiled binary still contains removed legacy-host marker AGENT_DESKTOP_INTERNAL_COMMAND_HOST" >&2
        exit 1
    fi
fi

if [ -n "$MACOS_ARCH" ] && command -v nm >/dev/null 2>&1; then
    if nm -n "$BUILT" 2>/dev/null | grep -Fq 'stop_legacy_command_hosts'; then
        echo "build-agent-desktop.sh: compiled binary still contains removed stop_legacy_command_hosts symbol" >&2
        exit 1
    fi
fi

# Check the actual binary when it can run on this host. Never touch the user's state.
case "$(uname -s):$(uname -m):$RUST_TARGET" in
    Darwin:arm64:aarch64-apple-darwin|Darwin:x86_64:x86_64-apple-darwin|\
    MINGW*:x86_64:x86_64-pc-windows-*|MSYS*:x86_64:x86_64-pc-windows-*|CYGWIN*:x86_64:x86_64-pc-windows-*)
        CAN_RUN_SMOKE=1 ;;
    *) CAN_RUN_SMOKE=0 ;;
esac
if [ "$CAN_RUN_SMOKE" = 1 ]; then
    SMOKE_HOME="$WORK/version-smoke-home"
    mkdir -p "$SMOKE_HOME"
    if command -v cygpath >/dev/null 2>&1; then SMOKE_HOME=$(cygpath -w "$SMOKE_HOME"); fi
    AGENT_DESKTOP_HOME="$SMOKE_HOME" DO_NOT_TRACK=1 "$BUILT" version > "$WORK/version.json"
    "$PYTHON" - "$WORK/version.json" "$AGENT_DESKTOP_VERSION" "$FEATURES" <<'PY'
import json, sys
with open(sys.argv[1], "rb") as f:
    doc = json.load(f)
want_version = sys.argv[2]
data = doc.get("data") or {}
want = json.loads(sys.argv[3])
got = data.get("cf4Features")
if (
    doc.get("ok") is not True
    or doc.get("command") != "version"
    or data.get("version") != want_version
    or data.get("cf4PatchRevision") != 5
    or got != want
):
    sys.exit(f"build-agent-desktop.sh: unexpected version capabilities from built binary: {doc!r}")
PY
fi

OUT_DIR=$(dirname "$OUT_BIN")
mkdir -p "$OUT_DIR"
TMP_OUT="$OUT_DIR/.agent-desktop.$$.tmp"
cp "$BUILT" "$TMP_OUT"
chmod 755 "$TMP_OUT"
mv "$TMP_OUT" "$OUT_BIN"
OUT_SHA=$(sha256_of "$OUT_BIN")
echo "Built patched agent-desktop: $OUT_BIN (sha256=$OUT_SHA)"

if [ -n "$OUT_MANIFEST" ]; then
    MANIFEST_DIR=$(dirname "$OUT_MANIFEST")
    mkdir -p "$MANIFEST_DIR"
    TMP_MANIFEST="$MANIFEST_DIR/.agent-desktop.manifest.$$.tmp"
    cat > "$TMP_MANIFEST" <<EOF
{
  "schemaVersion": 1,
  "cf4Reviewed": true,
  "macLegacySweepRemoved": true,
  "cf4PatchRevision": 5,
  "features": $FEATURES,
  "sha256": "$OUT_SHA"
}
EOF
    chmod 644 "$TMP_MANIFEST"
    mv "$TMP_MANIFEST" "$OUT_MANIFEST"
    echo "Wrote reviewed manifest: $OUT_MANIFEST"
fi
