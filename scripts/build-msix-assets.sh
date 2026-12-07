#!/bin/sh
# Renders the Microsoft Store (MSIX) HiDPI tile images and Partner Center Store listing logo
# (`UPD-25`, `REL-08`) from the app icon (`apps/desktop/icons/icon.png`, 1024x1024, made by
# scripts/build-icons.sh).
#
# Inside apps/desktop/msix/assets/ (indexed into resources.pri by makepri.exe):
#   StoreLogo.scale-{100,125,150,200,400}.png                50, 63, 75, 100, 200 square
#   Square44x44Logo.scale-{100,125,150,200,400}.png          44, 55, 66, 88, 176 square
#   Square44x44Logo.targetsize-{24,32,48,256}.png            24, 32, 48, 256 square
#   Square44x44Logo.targetsize-{24,32,48,256}_altform-unplated.png
#   Square150x150Logo.scale-{100,125,150,200,400}.png        150, 188, 225, 300, 600 square
#   Wide310x150Logo.scale-{100,125,150,200,400}.png          310x150 .. 1240x600 on #09090b
#
# Unqualified duplicates (e.g. StoreLogo.png alongside StoreLogo.scale-100.png) are intentionally
# removed so makepri.exe maps AppxManifest.xml's unqualified `Assets\*.png` paths cleanly without
# duplicate resource collisions.
#
# Outside Assets/ (for Partner Center Store listing upload, NOT packed inside the MSIX):
#   apps/desktop/msix/store-listing/StoreListingLogo-300x300.png
#
# macOS `sips` only: run on a Mac, then commit the generated PNGs.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
ICON="$ROOT/apps/desktop/icons/icon.png"
OUT="$ROOT/apps/desktop/msix/assets"
LISTING_OUT="$ROOT/apps/desktop/msix/store-listing"
# tokens.css --ink, the colour the manifest's BackgroundColor names too.
INK="09090B"

[ -f "$ICON" ] || { echo "missing app icon: $ICON (run scripts/build-icons.sh)" >&2; exit 1; }
command -v sips >/dev/null 2>&1 || { echo "needs macOS sips" >&2; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT" "$LISTING_OUT"

# Remove legacy unqualified 1x tiles so makepri.exe never sees duplicate default entries.
rm -f "$OUT/StoreLogo.png" "$OUT/Square44x44Logo.png" "$OUT/Square150x150Logo.png" "$OUT/Wide310x150Logo.png"

check_file() { # path width height
    w=$(sips -g pixelWidth "$1" | awk '/pixelWidth/ {print $2}')
    h=$(sips -g pixelHeight "$1" | awk '/pixelHeight/ {print $2}')
    [ "$w" = "$2" ] && [ "$h" = "$3" ] || { echo "$1 is ${w}x${h}, not $2x$3" >&2; exit 1; }
    [ -s "$1" ] || { echo "$1 is empty" >&2; exit 1; }
    echo "$(basename "$1") ${w}x${h}"
}

square() { # name size
    sips -s format png -z "$2" "$2" "$ICON" --out "$OUT/$1" >/dev/null
    check_file "$OUT/$1" "$2" "$2"
}

wide() { # name width height icon_size
    tmp="$WORK/$1"
    sips -s format png -z "$4" "$4" "$ICON" --out "$tmp" >/dev/null
    sips --padToHeightWidth "$3" "$2" --padColor "$INK" "$tmp" --out "$OUT/$1" >/dev/null
    check_file "$OUT/$1" "$2" "$3"
}

# StoreLogo (50x50 base)
square StoreLogo.scale-100.png 50
square StoreLogo.scale-125.png 63
square StoreLogo.scale-150.png 75
square StoreLogo.scale-200.png 100
square StoreLogo.scale-400.png 200

# Square44x44Logo (44x44 base)
square Square44x44Logo.scale-100.png 44
square Square44x44Logo.scale-125.png 55
square Square44x44Logo.scale-150.png 66
square Square44x44Logo.scale-200.png 88
square Square44x44Logo.scale-400.png 176

# Square44x44Logo targetsize + unplated taskbar icons
for sz in 24 32 48 256; do
    square "Square44x44Logo.targetsize-${sz}.png" "$sz"
    square "Square44x44Logo.targetsize-${sz}_altform-unplated.png" "$sz"
done

# Square150x150Logo (150x150 base)
square Square150x150Logo.scale-100.png 150
square Square150x150Logo.scale-125.png 188
square Square150x150Logo.scale-150.png 225
square Square150x150Logo.scale-200.png 300
square Square150x150Logo.scale-400.png 600

# Wide310x150Logo (310x150 base, icon 80% of height centred on --ink)
wide Wide310x150Logo.scale-100.png 310 150 120
wide Wide310x150Logo.scale-125.png 388 188 150
wide Wide310x150Logo.scale-150.png 465 225 180
wide Wide310x150Logo.scale-200.png 620 300 240
wide Wide310x150Logo.scale-400.png 1240 600 480

# Standalone Partner Center Store listing logo (300x300 PNG, uploaded in web portal)
sips -s format png -z 300 300 "$ICON" --out "$LISTING_OUT/StoreListingLogo-300x300.png" >/dev/null
check_file "$LISTING_OUT/StoreListingLogo-300x300.png" 300 300
