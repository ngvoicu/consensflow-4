#!/bin/sh
# Renders the Microsoft Store (MSIX) tile images (`UPD-25`) from the app icon
# (`apps/desktop/icons/icon.png`, 1024x1024, made by scripts/build-icons.sh) into
# apps/desktop/msix/assets/, as apps/desktop/msix/AppxManifest.xml.in names them:
#   StoreLogo.png           50x50     the icon
#   Square44x44Logo.png     44x44     the icon
#   Square150x150Logo.png   150x150   the icon
#   Wide310x150Logo.png     310x150   the icon, 120x120, centred on the window's ink (#09090b)
# The icon is a full-bleed square, so the square tiles are the icon itself, scaled; nothing is
# stretched. macOS `sips` only: run it on a Mac, then commit the PNGs.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
ICON="$ROOT/apps/desktop/icons/icon.png"
OUT="$ROOT/apps/desktop/msix/assets"
# tokens.css --ink, the colour the manifest's BackgroundColor names too.
INK="09090B"

[ -f "$ICON" ] || { echo "missing app icon: $ICON (run scripts/build-icons.sh)" >&2; exit 1; }
command -v sips >/dev/null 2>&1 || { echo "needs macOS sips" >&2; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT"

square() { # name size
    sips -s format png -z "$2" "$2" "$ICON" --out "$OUT/$1" >/dev/null
}

square StoreLogo.png 50
square Square44x44Logo.png 44
square Square150x150Logo.png 150

sips -s format png -z 120 120 "$ICON" --out "$WORK/wide-icon.png" >/dev/null
sips --padToHeightWidth 150 310 --padColor "$INK" "$WORK/wide-icon.png" --out "$OUT/Wide310x150Logo.png" >/dev/null

check() { # name width height
    w=$(sips -g pixelWidth "$OUT/$1" | awk '/pixelWidth/ {print $2}')
    h=$(sips -g pixelHeight "$OUT/$1" | awk '/pixelHeight/ {print $2}')
    [ "$w" = "$2" ] && [ "$h" = "$3" ] || { echo "$1 is ${w}x${h}, not $2x$3" >&2; exit 1; }
    [ -s "$OUT/$1" ] || { echo "$1 is empty" >&2; exit 1; }
    echo "$1 ${w}x${h}"
}
check StoreLogo.png 50 50
check Square44x44Logo.png 44 44
check Square150x150Logo.png 150 150
check Wide310x150Logo.png 310 150
