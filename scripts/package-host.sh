#!/bin/sh
# Packages signed host-only release archives for Install A remote machines (`RM-09`):
#   darwin-arm64, darwin-x64, linux-x64 (musl static), linux-arm64 (musl static), windows-x64 (+ ConPTY)
#
# Usage:
#   scripts/package-host.sh [--target <target>] [--out <dir>] [--key <pkcs8> | --unsigned]
#                           [--prebuilt-dir <dir>] [--agent-desktop-manifest <path>]
#                           [--verify-codesign] [--require-developer-id]
#
# --prebuilt-dir <dir>: reuse already-built (and, on macOS, already Developer ID-signed) cf-host,
# cf4, and (on macOS and Windows) agent-desktop binaries from <dir> instead of recompiling them.
# --agent-desktop-manifest <path>: explicit reviewed agent-desktop.manifest.json for macOS or Windows
# (auto-discovered at <prebuilt-dir>/agent-desktop.manifest.json or ../Resources/agent-desktop.manifest.json).
# --verify-codesign: verify macOS Mach-O signatures (`codesign --verify --strict`) before and after
# archiving (enabled automatically on macOS when --prebuilt-dir is used).
# --require-developer-id: on macOS, also require a timestamped Hardened Runtime Developer ID
# Application signature and stable TeamIdentifier on all archived macOS binaries.
#
# Output layout (compatible with both GitHub Releases and CF4_HOST_RELEASES_DIR):
#   <out>/<version>/<target>/consensflow4-host-<target>.(tar.gz|zip)
#   <out>/<version>/<target>/manifest.json
#   <out>/<version>/<target>/manifest.sig
#   <out>/public.key   (generated dev key when --key / CF4_RELEASE_SIGNING_KEY is omitted)
#
# --unsigned: build the archive, manifest.json and the flat consensflow4-host-<target>-manifest.json
# only; no key is generated or read and nothing is signed. Release CI builds this way so build jobs
# never hold the signing key; its publish job signs the manifests (`UPD-04`).
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

TARGET=""
OUT_DIR="${CF4_HOST_RELEASES_DIR:-$ROOT/target/host-releases}"
SIGNING_KEY="${CF4_RELEASE_SIGNING_KEY:-}"
UNSIGNED=false
PREBUILT_DIR=""
AGENT_DESKTOP_MANIFEST=""
VERIFY_CODESIGN=false
REQUIRE_DEVELOPER_ID=false

need_value() {
    case "${2-}" in
        ""|--*) echo "package-host.sh: $1 needs a value" >&2; exit 2 ;;
    esac
}

while [ $# -gt 0 ]; do
    case "$1" in
        --target) need_value "$1" "${2-}"; TARGET="$2"; shift 2 ;;
        --out) need_value "$1" "${2-}"; OUT_DIR="$2"; shift 2 ;;
        --key) need_value "$1" "${2-}"; SIGNING_KEY="$2"; shift 2 ;;
        --prebuilt-dir) need_value "$1" "${2-}"; PREBUILT_DIR="$2"; shift 2 ;;
        --agent-desktop-manifest) need_value "$1" "${2-}"; AGENT_DESKTOP_MANIFEST="$2"; shift 2 ;;
        --verify-codesign) VERIFY_CODESIGN=true; shift ;;
        --require-developer-id) REQUIRE_DEVELOPER_ID=true; VERIFY_CODESIGN=true; shift ;;
        --unsigned) UNSIGNED=true; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

detect_host_target() {
    os=$(uname -s | tr '[:upper:]' '[:lower:]')
    arch=$(uname -m | tr '[:upper:]' '[:lower:]')
    case "$os/$arch" in
        darwin/arm64|darwin/aarch64) echo "darwin-arm64" ;;
        darwin/x86_64) echo "darwin-x64" ;;
        linux/x86_64|linux/amd64) echo "linux-x64" ;;
        linux/aarch64|linux/arm64) echo "linux-arm64" ;;
        mingw*/x86_64|msys*/x86_64|cygwin*/x86_64) echo "windows-x64" ;;
        *) echo "unsupported host platform: $os/$arch" >&2; exit 1 ;;
    esac
}

HOST_NATIVE=$(detect_host_target)
if [ -z "$TARGET" ]; then
    TARGET=$HOST_NATIVE
fi

VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
MIN_PROTO=$(sed -n 's/^pub const MIN_PROTOCOL_VERSION: u32 = \([0-9]*\);/\1/p' crates/cf-proto/src/host.rs | head -n 1)
MAX_PROTO=$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9]*\);/\1/p' crates/cf-proto/src/host.rs | head -n 1)

case "$TARGET" in
    darwin-arm64) RUST_TARGET="aarch64-apple-darwin"; EXT=""; ARCHIVE="consensflow4-host-darwin-arm64.tar.gz" ;;
    darwin-x64)   RUST_TARGET="x86_64-apple-darwin"; EXT=""; ARCHIVE="consensflow4-host-darwin-x64.tar.gz" ;;
    linux-x64)    RUST_TARGET="x86_64-unknown-linux-musl"; EXT=""; ARCHIVE="consensflow4-host-linux-x64.tar.gz" ;;
    linux-arm64)  RUST_TARGET="aarch64-unknown-linux-musl"; EXT=""; ARCHIVE="consensflow4-host-linux-arm64.tar.gz" ;;
    windows-x64)
        RUST_TARGET="x86_64-pc-windows-gnu"
        if [ "$HOST_NATIVE" = "windows-x64" ]; then RUST_TARGET="x86_64-pc-windows-msvc"; fi
        EXT=".exe"
        ARCHIVE="consensflow4-host-windows-x64.zip" ;;
    *) echo "unsupported target: $TARGET" >&2; exit 2 ;;
esac

PYTHON=python3
if ! python3 -c "import sys" >/dev/null 2>&1; then
    PYTHON=python
fi

HOST_OS=$(uname -s | tr '[:upper:]' '[:lower:]')
native_path() {
    if [ "$HOST_NATIVE" = "windows-x64" ] && command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        printf '%s' "$1"
    fi
}

sha256_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

MACOS_ARCH=""
case "$TARGET" in
    darwin-arm64) MACOS_ARCH="arm64" ;;
    darwin-x64)   MACOS_ARCH="x86_64" ;;
esac

if [ -n "$PREBUILT_DIR" ] && [ -n "$MACOS_ARCH" ] && [ "$HOST_OS" = "darwin" ]; then
    VERIFY_CODESIGN=true
fi

if [ "$VERIFY_CODESIGN" = true ]; then
    if [ -z "$MACOS_ARCH" ] || [ "$HOST_OS" != "darwin" ]; then
        echo "package-host.sh: --verify-codesign / --require-developer-id require a darwin-* target on macOS" >&2
        exit 2
    fi
fi

verify_macos_binary() {
    _path="$1"
    _name="$2"
    if command -v lipo >/dev/null 2>&1; then
        _archs=$(lipo -archs "$_path")
        case " $_archs " in
            *" $MACOS_ARCH "*) ;;
            *)
                echo "package-host.sh: $_name has Mach-O arch '$_archs', expected '$MACOS_ARCH'" >&2
                exit 1
                ;;
        esac
    fi
    codesign --verify --strict --verbose=2 "$_path"
    if [ "$REQUIRE_DEVELOPER_ID" = true ]; then
        _info=$(codesign -dv --verbose=4 "$_path" 2>&1)
        printf '%s\n' "$_info" | grep -q '^Authority=Developer ID Application:' || {
            echo "package-host.sh: $_name is not signed with a Developer ID Application certificate" >&2
            printf '%s\n' "$_info" >&2
            exit 1
        }
        printf '%s\n' "$_info" | grep -q '^Timestamp=' || {
            echo "package-host.sh: $_name is missing a secure signing timestamp" >&2
            printf '%s\n' "$_info" >&2
            exit 1
        }
        printf '%s\n' "$_info" | grep -Eq '^CodeDirectory .*flags=[^ ]*\(([^)]*,)?runtime(,[^)]*)?\)' || {
            echo "package-host.sh: $_name is not signed with Hardened Runtime (--options runtime)" >&2
            printf '%s\n' "$_info" >&2
            exit 1
        }
        _team=$(printf '%s\n' "$_info" | sed -n 's/^TeamIdentifier=//p' | head -n 1)
        if [ -z "$_team" ] || [ "$_team" = "not set" ]; then
            echo "package-host.sh: $_name has no TeamIdentifier" >&2
            printf '%s\n' "$_info" >&2
            exit 1
        fi
        _ident=$(printf '%s\n' "$_info" | sed -n 's/^Identifier=//p' | head -n 1)
        case "$_ident" in
            *."$_name") ;;
            *)
                echo "package-host.sh: $_name has unexpected codesign Identifier '$_ident' (expected '*.$_name')" >&2
                printf '%s\n' "$_info" >&2
                exit 1
                ;;
        esac
        echo "── verified Developer ID signature on $_name (identifier=$_ident, team=$_team)"
    fi
}

verify_agent_desktop_manifest() {
    _bin_path="$1"
    _manifest_path="$2"
    if command -v strings >/dev/null 2>&1; then
        if strings "$_bin_path" | grep -Fq 'AGENT_DESKTOP_INTERNAL_COMMAND_HOST'; then
            echo "package-host.sh: refusing unpatched agent-desktop binary containing AGENT_DESKTOP_INTERNAL_COMMAND_HOST" >&2
            exit 1
        fi
    fi
    "$PYTHON" - "$_bin_path" "$_manifest_path" "$TARGET" << 'PY'
import hashlib, json, os, sys
bin_path, manifest_path, target = sys.argv[1:]
if os.path.islink(manifest_path) or not os.path.isfile(manifest_path):
    sys.exit(f"package-host.sh: missing regular agent-desktop manifest: {manifest_path}")
if os.path.islink(bin_path) or not os.path.isfile(bin_path):
    sys.exit(f"package-host.sh: missing regular agent-desktop binary: {bin_path}")
data = json.load(open(manifest_path, "rb"))
actual = hashlib.sha256(open(bin_path, "rb").read()).hexdigest()
want_features = ["safe-find-stdin"]
if target.startswith("darwin-"):
    want_features.extend(["target-verify", "contained-screenshot", "guarded-input"])
features = data.get("features")
if (
    data.get("schemaVersion") != 1
    or data.get("cf4Reviewed") is not True
    or data.get("macLegacySweepRemoved") is not True
    or data.get("cf4PatchRevision") != 4
    or not isinstance(features, list)
    or len(features) != len(want_features)
    or set(features) != set(want_features)
    or data.get("sha256") != actual
):
    sys.exit(f"package-host.sh: agent-desktop.manifest.json mismatch for {bin_path}: {data!r} vs sha256={actual}")
PY
}

verify_third_party_notices() {
    _notices_path="$1"
    [ -f "$_notices_path" ] && [ ! -L "$_notices_path" ] && [ -s "$_notices_path" ] || {
        echo "package-host.sh: missing Apache-2.0 license notice: $_notices_path" >&2
        exit 1
    }
    if ! grep -Fq 'Apache License' "$_notices_path" || ! grep -Fq 'agent-desktop' "$_notices_path"; then
        echo "package-host.sh: $_notices_path is missing required Apache-2.0 / agent-desktop notice text" >&2
        exit 1
    fi
}

if [ -n "$PREBUILT_DIR" ]; then
    if [ ! -d "$PREBUILT_DIR" ]; then
        echo "package-host.sh: --prebuilt-dir not found: $PREBUILT_DIR" >&2
        exit 2
    fi
    BIN_DIR=$(cd "$PREBUILT_DIR" && pwd)
    for _bin in "cf-host$EXT" "cf4$EXT"; do
        if [ ! -f "$BIN_DIR/$_bin" ]; then
            echo "package-host.sh: missing $_bin in --prebuilt-dir $BIN_DIR" >&2
            exit 1
        fi
        if [ "$TARGET" != "windows-x64" ] && [ ! -x "$BIN_DIR/$_bin" ]; then
            echo "package-host.sh: $_bin in --prebuilt-dir $BIN_DIR is not executable" >&2
            exit 1
        fi
    done
    if [ -n "$MACOS_ARCH" ] || [ "$TARGET" = "windows-x64" ]; then
        if [ ! -f "$BIN_DIR/agent-desktop$EXT" ] || { [ -n "$MACOS_ARCH" ] && [ ! -x "$BIN_DIR/agent-desktop" ]; }; then
            echo "package-host.sh: missing executable agent-desktop$EXT in --prebuilt-dir $BIN_DIR" >&2
            exit 1
        fi
        if [ -n "$AGENT_DESKTOP_MANIFEST" ]; then
            [ -f "$AGENT_DESKTOP_MANIFEST" ] || {
                echo "package-host.sh: --agent-desktop-manifest not found: $AGENT_DESKTOP_MANIFEST" >&2
                exit 2
            }
        elif [ -f "$BIN_DIR/agent-desktop.manifest.json" ]; then
            AGENT_DESKTOP_MANIFEST="$BIN_DIR/agent-desktop.manifest.json"
        elif [ -n "$MACOS_ARCH" ] && [ "$(basename "$BIN_DIR")" = "MacOS" ] \
            && [ "$(basename "$(dirname "$BIN_DIR")")" = "Contents" ] \
            && [ -f "$BIN_DIR/../Resources/agent-desktop.manifest.json" ]; then
            AGENT_DESKTOP_MANIFEST="$BIN_DIR/../Resources/agent-desktop.manifest.json"
        else
            echo "package-host.sh: missing agent-desktop.manifest.json for $BIN_DIR/agent-desktop$EXT" >&2
            exit 1
        fi
    fi
    echo "── reusing prebuilt host-only binaries for $TARGET from $BIN_DIR"
else
    echo "── building host-only binaries for $TARGET ($RUST_TARGET)"
    if [ "$TARGET" = "$HOST_NATIVE" ] && [ "$TARGET" != "linux-x64" ] && [ "$TARGET" != "linux-arm64" ]; then
        cargo build --locked --release -p cf-host -p cf4 --bin cf-host --bin cf4
        BIN_DIR="$ROOT/target/release"
    elif [ "$TARGET" = "windows-x64" ]; then
        export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"
        export CC_x86_64_pc_windows_gnu="${CC_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-gcc}"
        export AR_x86_64_pc_windows_gnu="${AR_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-ar}"
        cargo build --locked --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
        BIN_DIR="$ROOT/target/$RUST_TARGET/release"
    else
        cargo build --locked --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
        BIN_DIR="$ROOT/target/$RUST_TARGET/release"
    fi
fi

# Unless --unsigned, ensure native cf-host exists for Ed25519 signing/keygen.
if [ "$UNSIGNED" != true ]; then
    if [ -n "$PREBUILT_DIR" ] && [ "$TARGET" = "$HOST_NATIVE" ]; then
        SIGNER="$BIN_DIR/cf-host$EXT"
    else
        cargo build -q --locked --release -p cf-host --bin cf-host
        if [ "$HOST_NATIVE" = "windows-x64" ]; then
            SIGNER="$ROOT/target/release/cf-host.exe"
        else
            SIGNER="$ROOT/target/release/cf-host"
        fi
    fi
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
STAGE="$WORK/stage"
mkdir -p "$STAGE"
cp -p "$BIN_DIR/cf-host$EXT" "$STAGE/cf-host$EXT"
cp -p "$BIN_DIR/cf4$EXT" "$STAGE/cf4$EXT"

if [ -n "$MACOS_ARCH" ] || [ "$TARGET" = "windows-x64" ]; then
    NOTICES_SRC="$ROOT/THIRD_PARTY_NOTICES.md"
    if [ -n "$PREBUILT_DIR" ]; then
        cp -p "$BIN_DIR/agent-desktop$EXT" "$STAGE/agent-desktop$EXT"
        cp -p "$AGENT_DESKTOP_MANIFEST" "$STAGE/agent-desktop.manifest.json"
        if [ -f "$BIN_DIR/THIRD_PARTY_NOTICES.md" ]; then
            NOTICES_SRC="$BIN_DIR/THIRD_PARTY_NOTICES.md"
        elif [ -n "$MACOS_ARCH" ] && [ "$(basename "$BIN_DIR")" = "MacOS" ] \
            && [ "$(basename "$(dirname "$BIN_DIR")")" = "Contents" ] \
            && [ -f "$BIN_DIR/../Resources/THIRD_PARTY_NOTICES.md" ]; then
            NOTICES_SRC="$BIN_DIR/../Resources/THIRD_PARTY_NOTICES.md"
        fi
    else
        echo "── building patched agent-desktop for $TARGET ($RUST_TARGET)"
        sh "$ROOT/scripts/build-agent-desktop.sh" \
            --target "$RUST_TARGET" \
            --out "$STAGE/agent-desktop$EXT" \
            --manifest "$STAGE/agent-desktop.manifest.json"
    fi
    cp "$NOTICES_SRC" "$STAGE/THIRD_PARTY_NOTICES.md"
    chmod 644 "$STAGE/THIRD_PARTY_NOTICES.md"
    verify_agent_desktop_manifest "$STAGE/agent-desktop$EXT" "$STAGE/agent-desktop.manifest.json"
    verify_third_party_notices "$STAGE/THIRD_PARTY_NOTICES.md"
fi

if [ "$VERIFY_CODESIGN" = true ]; then
    verify_macos_binary "$STAGE/cf-host" "cf-host"
    verify_macos_binary "$STAGE/cf4" "cf4"
    verify_macos_binary "$STAGE/agent-desktop" "agent-desktop"
fi

if [ "$TARGET" = "windows-x64" ]; then
    echo "── bundling pinned ConPTY beside Windows host binaries"
    cargo build -q --locked -p cf-conpty
    CONPTY_BIN="$ROOT/target/debug/cf-conpty"
    [ "$HOST_NATIVE" = "windows-x64" ] && CONPTY_BIN="$ROOT/target/debug/cf-conpty.exe"
    # An optional local copy of the pinned ConPTY package, named by CONPTY_SEED.
    CONPTY_SEED="${CONPTY_SEED:-}"
    if [ -n "$CONPTY_SEED" ] && [ -f "$CONPTY_SEED" ]; then
        "$CONPTY_BIN" --cache "$(native_path "$ROOT/.cache/conpty")" --into "$(native_path "$STAGE")" --seed "$(native_path "$CONPTY_SEED")"
    else
        "$CONPTY_BIN" --cache "$(native_path "$ROOT/.cache/conpty")" --into "$(native_path "$STAGE")"
    fi
fi

DEST="$OUT_DIR/$VERSION/$TARGET"
mkdir -p "$DEST"
DEST=$(cd "$DEST" && pwd)

if [ "$TARGET" = "windows-x64" ]; then
    if command -v zip >/dev/null 2>&1; then
        (cd "$STAGE" && zip -q -r "$DEST/$ARCHIVE" .)
    else
        "$PYTHON" - "$STAGE" "$DEST/$ARCHIVE" << 'PY'
import os, sys, zipfile
stage, out_zip = sys.argv[1:]
with zipfile.ZipFile(out_zip, "w", zipfile.ZIP_DEFLATED) as zf:
    for root, _, files in os.walk(stage):
        for name in sorted(files):
            full = os.path.join(root, name)
            zf.write(full, os.path.relpath(full, stage))
PY
    fi
elif [ "$HOST_OS" = "darwin" ]; then
    COPYFILE_DISABLE=1 tar --format ustar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
        -czf "$DEST/$ARCHIVE" -C "$STAGE" .
else
    tar -czf "$DEST/$ARCHIVE" -C "$STAGE" .
fi

if [ "$VERIFY_CODESIGN" = true ]; then
    VERIFY_DIR="$WORK/verify"
    mkdir -p "$VERIFY_DIR"
    tar -xzf "$DEST/$ARCHIVE" -C "$VERIFY_DIR"
    EXTRA_ENTRIES=$(find "$VERIFY_DIR" -mindepth 1 \( ! -type f -o \( ! -name cf-host -a ! -name cf4 -a ! -name agent-desktop -a ! -name agent-desktop.manifest.json -a ! -name THIRD_PARTY_NOTICES.md \) \))
    if [ -n "$EXTRA_ENTRIES" ]; then
        echo "package-host.sh: unexpected entries unpacked from $ARCHIVE: $EXTRA_ENTRIES" >&2
        exit 1
    fi
    for _bin in cf-host cf4 agent-desktop; do
        if [ ! -f "$VERIFY_DIR/$_bin" ]; then
            echo "package-host.sh: unpacked $ARCHIVE is missing $_bin" >&2
            exit 1
        fi
        _want_sha=$(sha256_of "$STAGE/$_bin")
        _got_sha=$(sha256_of "$VERIFY_DIR/$_bin")
        if [ "$_got_sha" != "$_want_sha" ]; then
            echo "package-host.sh: unpacked $_bin SHA-256 ($_got_sha) differs from staged ($_want_sha)" >&2
            exit 1
        fi
        verify_macos_binary "$VERIFY_DIR/$_bin" "$_bin"
    done
    for _data in agent-desktop.manifest.json THIRD_PARTY_NOTICES.md; do
        if [ ! -f "$VERIFY_DIR/$_data" ]; then
            echo "package-host.sh: unpacked $ARCHIVE is missing $_data" >&2
            exit 1
        fi
        _want_dsha=$(sha256_of "$STAGE/$_data")
        _got_dsha=$(sha256_of "$VERIFY_DIR/$_data")
        if [ "$_got_dsha" != "$_want_dsha" ]; then
            echo "package-host.sh: unpacked $_data SHA-256 ($_got_dsha) differs from staged ($_want_dsha)" >&2
            exit 1
        fi
    done
    verify_agent_desktop_manifest "$VERIFY_DIR/agent-desktop" "$VERIFY_DIR/agent-desktop.manifest.json"
    verify_third_party_notices "$VERIFY_DIR/THIRD_PARTY_NOTICES.md"
fi

ARCHIVE_SHA=$(sha256_of "$DEST/$ARCHIVE")

# Build manifest.json with per-file SHA-256 and sizes.
"$PYTHON" - "$STAGE" "$DEST/manifest.json" "$VERSION" "$MIN_PROTO" "$MAX_PROTO" "$TARGET" "$ARCHIVE" "$ARCHIVE_SHA" << 'PY'
import hashlib, json, os, sys
stage, out_path, version, min_p, max_p, target, archive, archive_sha = sys.argv[1:]
files = []
for name in sorted(os.listdir(stage)):
    full = os.path.join(stage, name)
    if os.path.isfile(full):
        data = open(full, "rb").read()
        files.append({"name": name, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)})
manifest = {
    "version": version,
    "minProtocol": int(min_p),
    "maxProtocol": int(max_p),
    "target": target,
    "archiveName": archive,
    "archiveSha256": archive_sha,
    "files": files,
}
with open(out_path, "w") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PY

# Flat GitHub Release asset filename expected by cf-host HTTPS Install A (`RM-09`).
cp "$DEST/manifest.json" "$DEST/consensflow4-host-$TARGET-manifest.json"

if [ "$UNSIGNED" = true ]; then
    rm -f "$DEST/manifest.sig" "$DEST/consensflow4-host-$TARGET-manifest.sig"
    echo "── packaged (unsigned) $DEST/$ARCHIVE (sha256=$ARCHIVE_SHA)"
    exit 0
fi

if [ -z "$SIGNING_KEY" ]; then
    if [ ! -f "$OUT_DIR/signing.pkcs8" ]; then
        mkdir -p "$OUT_DIR"
        "$SIGNER" release keygen --out "$(native_path "$OUT_DIR")"
    fi
    SIGNING_KEY="$OUT_DIR/signing.pkcs8"
fi

"$SIGNER" release sign --manifest "$(native_path "$DEST/manifest.json")" --key "$(native_path "$SIGNING_KEY")" --out "$(native_path "$DEST/manifest.sig")"
cp "$DEST/manifest.sig" "$DEST/consensflow4-host-$TARGET-manifest.sig"
echo "── packaged & signed $DEST/$ARCHIVE (sha256=$ARCHIVE_SHA)"
