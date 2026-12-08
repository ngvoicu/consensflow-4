#!/bin/sh
# Packages signed host-only release archives for Install A remote machines (`RM-09`):
#   darwin-arm64, darwin-x64, linux-x64 (musl static), linux-arm64 (musl static), windows-x64 (+ ConPTY)
#
# Usage:
#   scripts/package-host.sh [--target <target>] [--out <dir>] [--key <pkcs8> | --unsigned]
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

while [ $# -gt 0 ]; do
    case "$1" in
        --target) TARGET="$2"; shift 2 ;;
        --out) OUT_DIR="$2"; shift 2 ;;
        --key) SIGNING_KEY="$2"; shift 2 ;;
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

if [ -z "$TARGET" ]; then
    TARGET=$(detect_host_target)
fi

VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
MIN_PROTO=$(sed -n 's/^pub const MIN_PROTOCOL_VERSION: u32 = \([0-9]*\);/\1/p' crates/cf-proto/src/host.rs | head -n 1)
MAX_PROTO=$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9]*\);/\1/p' crates/cf-proto/src/host.rs | head -n 1)

case "$TARGET" in
    darwin-arm64) RUST_TARGET="aarch64-apple-darwin"; EXT=""; ARCHIVE="consensflow4-host-darwin-arm64.tar.gz" ;;
    darwin-x64)   RUST_TARGET="x86_64-apple-darwin"; EXT=""; ARCHIVE="consensflow4-host-darwin-x64.tar.gz" ;;
    linux-x64)    RUST_TARGET="x86_64-unknown-linux-musl"; EXT=""; ARCHIVE="consensflow4-host-linux-x64.tar.gz" ;;
    linux-arm64)  RUST_TARGET="aarch64-unknown-linux-musl"; EXT=""; ARCHIVE="consensflow4-host-linux-arm64.tar.gz" ;;
    windows-x64)  RUST_TARGET="x86_64-pc-windows-gnu"; EXT=".exe"; ARCHIVE="consensflow4-host-windows-x64.zip" ;;
    *) echo "unsupported target: $TARGET" >&2; exit 2 ;;
esac

PYTHON=python3
if ! python3 -c "import sys" >/dev/null 2>&1; then
    PYTHON=python
fi

echo "── building host-only binaries for $TARGET ($RUST_TARGET)"
HOST_NATIVE=$(detect_host_target)
native_path() {
    if [ "$HOST_NATIVE" = "windows-x64" ] && command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        printf '%s' "$1"
    fi
}

if [ "$TARGET" = "$HOST_NATIVE" ] && [ "$TARGET" != "linux-x64" ] && [ "$TARGET" != "linux-arm64" ]; then
    cargo build --locked --release -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/release"
elif [ "$TARGET" = "windows-x64" ]; then
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}" \
    CC_x86_64_pc_windows_gnu="${CC_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-gcc}" \
    AR_x86_64_pc_windows_gnu="${AR_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-ar}" \
        cargo build --locked --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/$RUST_TARGET/release"
else
    cargo build --locked --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/$RUST_TARGET/release"
fi

# Unless --unsigned, ensure native cf-host exists for Ed25519 signing/keygen.
if [ "$UNSIGNED" != true ]; then
    cargo build -q --locked --release -p cf-host --bin cf-host
    if [ "$HOST_NATIVE" = "windows-x64" ]; then
        SIGNER="$ROOT/target/release/cf-host.exe"
    else
        SIGNER="$ROOT/target/release/cf-host"
    fi
fi

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp "$BIN_DIR/cf-host$EXT" "$STAGE/cf-host$EXT"
cp "$BIN_DIR/cf4$EXT" "$STAGE/cf4$EXT"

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
else
    tar -czf "$DEST/$ARCHIVE" -C "$STAGE" .
fi

sha256_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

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
