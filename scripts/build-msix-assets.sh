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

MAX_TILE_BYTES=204800 # Microsoft Store WACK #45 hard limit per tile PNG

optimize_tile() { # path
    file_bytes=$(wc -c < "$1" | tr -d ' ')
    [ "$file_bytes" -lt "$MAX_TILE_BYTES" ] && return 0
    command -v python3 >/dev/null 2>&1 || { echo "$1 is $file_bytes bytes (>= $MAX_TILE_BYTES) and python3 is missing" >&2; exit 1; }
    python3 - "$1" "$MAX_TILE_BYTES" <<'PY'
import os, struct, sys, zlib

path, limit = sys.argv[1], int(sys.argv[2])
data = open(path, "rb").read()
assert data[:8] == b"\x89PNG\r\n\x1a\n", f"not a PNG: {path}"
pos, ihdr, idat = 8, None, bytearray()
while pos < len(data):
    length = struct.unpack(">I", data[pos:pos + 4])[0]
    ctype = data[pos + 4:pos + 8]
    cdata = data[pos + 8:pos + 8 + length]
    pos += 12 + length
    if ctype == b"IHDR":
        ihdr = cdata
    elif ctype == b"IDAT":
        idat.extend(cdata)

w, h, bd, ct, comp, flt, inter = struct.unpack(">IIBBBBB", ihdr)
assert bd == 8 and ct in (2, 6) and inter == 0, f"unsupported PNG mode in {path}: ct={ct} bd={bd}"
raw = zlib.decompress(bytes(idat))
bpp = 4 if ct == 6 else 3
stride = w * bpp
recon = bytearray(h * stride)

def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else (b if pb <= pc else c)

for y in range(h):
    ft = raw[y * (stride + 1)]
    row = raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)]
    oo = y * stride
    for x in range(stride):
        v = row[x]
        a = recon[oo + x - bpp] if x >= bpp else 0
        b = recon[oo - stride + x] if y > 0 else 0
        c = recon[oo - stride + x - bpp] if (x >= bpp and y > 0) else 0
        if ft == 0:
            r = v
        elif ft == 1:
            r = (v + a) & 0xFF
        elif ft == 2:
            r = (v + b) & 0xFF
        elif ft == 3:
            r = (v + ((a + b) >> 1)) & 0xFF
        else:
            r = (v + paeth(a, b, c)) & 0xFF
        recon[oo + x] = r

opaque = ct == 2 or all(recon[i] == 255 for i in range(3, len(recon), 4))
out_ct = 2 if opaque else 6
out_bpp = 3 if opaque else 4

def make_chunk(ctype, payload):
    return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", zlib.crc32(ctype + payload) & 0xFFFFFFFF)

def encode(mask):
    if opaque and ct == 6:
        px = bytearray(w * h * 3)
        px[0::3] = bytes(x & mask for x in recon[0::4])
        px[1::3] = bytes(x & mask for x in recon[1::4])
        px[2::3] = bytes(x & mask for x in recon[2::4])
    elif mask == 0xFF:
        px = recon
    else:
        px = bytearray(x & mask if (out_bpp == 3 or (i % 4) != 3) else x for i, x in enumerate(recon))
    ns = w * out_bpp
    best_idat = None
    for fid in (1, 2, 4):
        fbuf = bytearray(h * (ns + 1))
        for y in range(h):
            fbuf[y * (ns + 1)] = fid
            so, do = y * ns, y * (ns + 1) + 1
            for x in range(ns):
                v = px[so + x]
                a = px[so + x - out_bpp] if x >= out_bpp else 0
                b = px[so - ns + x] if y > 0 else 0
                c = px[so - ns + x - out_bpp] if (x >= out_bpp and y > 0) else 0
                if fid == 1:
                    fbuf[do + x] = (v - a) & 0xFF
                elif fid == 2:
                    fbuf[do + x] = (v - b) & 0xFF
                else:
                    fbuf[do + x] = (v - paeth(a, b, c)) & 0xFF
        comp_bytes = zlib.compress(bytes(fbuf), 9)
        if best_idat is None or len(comp_bytes) < len(best_idat):
            best_idat = comp_bytes
    new_ihdr = struct.pack(">IIBBBBB", w, h, 8, out_ct, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + make_chunk(b"IHDR", new_ihdr) + make_chunk(b"IDAT", best_idat) + make_chunk(b"IEND", b"")

for mask in (0xFF, 0xFE, 0xFC, 0xF8):
    out = encode(mask)
    if len(out) < limit:
        tmp = path + ".tmp"
        with open(tmp, "wb") as f:
            f.write(out)
        os.replace(tmp, path)
        sys.exit(0)
sys.exit(f"could not shrink {path} below {limit} bytes")
PY
}

check_file() { # path width height [enforce_tile_limit]
    if [ "${4:-1}" = "1" ]; then
        optimize_tile "$1"
    fi
    w=$(sips -g pixelWidth "$1" | awk '/pixelWidth/ {print $2}')
    h=$(sips -g pixelHeight "$1" | awk '/pixelHeight/ {print $2}')
    [ "$w" = "$2" ] && [ "$h" = "$3" ] || { echo "$1 is ${w}x${h}, not $2x$3" >&2; exit 1; }
    [ -s "$1" ] || { echo "$1 is empty" >&2; exit 1; }
    file_bytes=$(wc -c < "$1" | tr -d ' ')
    if [ "${4:-1}" = "1" ] && [ "$file_bytes" -ge "$MAX_TILE_BYTES" ]; then
        echo "$1 is $file_bytes bytes (must be < $MAX_TILE_BYTES for WACK #45)" >&2
        exit 1
    fi
    echo "$(basename "$1") ${w}x${h} (${file_bytes} B)"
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
