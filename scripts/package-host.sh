#!/bin/sh
# Packages signed host-only release archives for Install A remote machines (`RM-09`):
#   darwin-arm64, darwin-x64, linux-x64 (musl static), linux-arm64 (musl static), windows-x64 (+ ConPTY)
#
# Usage:
#   scripts/package-host.sh [--target <target>] [--out <dir>] [--key <pkcs8>]
#
# Output layout (compatible with both GitHub Releases and CF4_HOST_RELEASES_DIR):
#   <out>/<version>/<target>/consensflow4-host-<target>.(tar.gz|zip)
#   <out>/<version>/<target>/manifest.json
#   <out>/<version>/<target>/manifest.sig
#   <out>/public.key   (generated dev key when --key / CF4_RELEASE_SIGNING_KEY is omitted)
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

TARGET=""
OUT_DIR="${CF4_HOST_RELEASES_DIR:-$ROOT/target/host-releases}"
SIGNING_KEY="${CF4_RELEASE_SIGNING_KEY:-}"

while [ $# -gt 0 ]; do
    case "$1" in
        --target) TARGET="$2"; shift 2 ;;
        --out) OUT_DIR="$2"; shift 2 ;;
        --key) SIGNING_KEY="$2"; shift 2 ;;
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

echo "── building host-only binaries for $TARGET ($RUST_TARGET)"
HOST_NATIVE=$(detect_host_target)
if [ "$TARGET" = "$HOST_NATIVE" ]; then
    cargo build --release -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/release"
elif [ "$TARGET" = "windows-x64" ]; then
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}" \
    CC_x86_64_pc_windows_gnu="${CC_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-gcc}" \
    AR_x86_64_pc_windows_gnu="${AR_x86_64_pc_windows_gnu:-x86_64-w64-mingw32-ar}" \
        cargo build --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/$RUST_TARGET/release"
else
    cargo build --release --target "$RUST_TARGET" -p cf-host -p cf4 --bin cf-host --bin cf4
    BIN_DIR="$ROOT/target/$RUST_TARGET/release"
fi

# Always ensure native cf-host exists for Ed25519 signing/keygen.
cargo build -q --release -p cf-host --bin cf-host
SIGNER="$ROOT/target/release/cf-host"

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
cp "$BIN_DIR/cf-host$EXT" "$STAGE/cf-host$EXT"
cp "$BIN_DIR/cf4$EXT" "$STAGE/cf4$EXT"

if [ "$TARGET" = "windows-x64" ]; then
    echo "── bundling pinned ConPTY beside Windows host binaries"
    cargo build -q -p cf-conpty
    CONPTY_SEED="${CONPTY_SEED:-$ROOT/../consensflow/app/.cache/microsoft.windows.console.conpty.1.25.260930003.nupkg}"
    "$ROOT/target/debug/cf-conpty" --cache "$ROOT/.cache/conpty" --into "$STAGE" --seed "$CONPTY_SEED"
fi

DEST="$OUT_DIR/$VERSION/$TARGET"
mkdir -p "$DEST"
DEST=$(cd "$DEST" && pwd)

if [ "$TARGET" = "windows-x64" ]; then
    (cd "$STAGE" && zip -q -r "$DEST/$ARCHIVE" .)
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
python3 - "$STAGE" "$DEST/manifest.json" "$VERSION" "$MIN_PROTO" "$MAX_PROTO" "$TARGET" "$ARCHIVE" "$ARCHIVE_SHA" << 'PY'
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

if [ -z "$SIGNING_KEY" ]; then
    if [ ! -f "$OUT_DIR/signing.pkcs8" ]; then
        "$SIGNER" release keygen --out "$OUT_DIR"
    fi
    SIGNING_KEY="$OUT_DIR/signing.pkcs8"
fi

"$SIGNER" release sign --manifest "$DEST/manifest.json" --key "$SIGNING_KEY" --out "$DEST/manifest.sig"
echo "── packaged & signed $DEST/$ARCHIVE (sha256=$ARCHIVE_SHA)"
