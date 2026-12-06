#!/bin/sh
# Reproducibly renders ConsensFlow 4's canonical vector icon (`apps/desktop/icons/icon.svg`)
# into:
#   - apps/desktop/icons/icon.png (1024x1024 RGBA PNG for macOS .icns & Tauri)
#   - apps/desktop/icons/icon.ico (multi-resolution 16, 24, 32, 48, 64, 128, 256px Windows ICO)
#
# Uses `rsvg-convert` when installed, or macOS built-in `qlmanage` + `sips`, plus Python stdlib
# to assemble the multi-resolution PNG-encoded ICO (zero third-party pip packages required).
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SVG="$ROOT/apps/desktop/icons/icon.svg"
PNG="$ROOT/apps/desktop/icons/icon.png"
ICO="$ROOT/apps/desktop/icons/icon.ico"

[ -f "$SVG" ] || { echo "missing canonical SVG: $SVG" >&2; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w 1024 -h 1024 "$SVG" -o "$PNG"
elif command -v qlmanage >/dev/null 2>&1; then
    qlmanage -t -s 1024 -o "$WORK" "$SVG" >/dev/null 2>&1
    RENDERED="$WORK/$(basename "$SVG").png"
    [ -f "$RENDERED" ] || { echo "qlmanage did not emit $RENDERED" >&2; exit 1; }
    sips -z 1024 1024 "$RENDERED" --out "$PNG" >/dev/null
else
    echo "need either rsvg-convert or macOS qlmanage to render $SVG" >&2
    exit 1
fi

# Generate multi-resolution PNG frames for Windows ICO.
for size in 16 24 32 48 64 128 256; do
    if command -v rsvg-convert >/dev/null 2>&1; then
        rsvg-convert -w "$size" -h "$size" "$SVG" -o "$WORK/ico_${size}.png"
    else
        sips -z "$size" "$size" "$PNG" --out "$WORK/ico_${size}.png" >/dev/null
    fi
done

python3 - "$WORK" "$ICO" <<'PY'
import os, struct, sys

work_dir, out_ico = sys.argv[1], sys.argv[2]
sizes = [16, 24, 32, 48, 64, 128, 256]
frames = []
for sz in sizes:
    with open(os.path.join(work_dir, f"ico_{sz}.png"), "rb") as f:
        frames.append((sz, f.read()))

# ICONDIR header: reserved=0, type=1 (ICO), count=len(frames)
header = struct.pack("<HHH", 0, 1, len(frames))
offset = 6 + 16 * len(frames)
entries = bytearray()
payload = bytearray()
for sz, data in frames:
    dim = 0 if sz == 256 else sz
    # ICONDIRENTRY: width, height, colorCount, reserved, planes, bitCount, bytesInRes, imageOffset
    entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
    payload.extend(data)
    offset += len(data)

with open(out_ico, "wb") as f:
    f.write(header)
    f.write(entries)
    f.write(payload)
PY

mkdir -p "$ROOT/apps/ui/public"
cp "$SVG" "$ROOT/apps/ui/public/favicon.svg"

echo "Generated $PNG ($(wc -c < "$PNG" | tr -d ' ') bytes), $ICO ($(wc -c < "$ICO" | tr -d ' ') bytes), and apps/ui/public/favicon.svg"
