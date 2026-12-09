#!/bin/sh
# Captures the cf-desktop window alone, by its window number, whatever is over it.
# usage: scripts/live/mac-app/shot.sh <out.png>   (also writes <out>-s.png, 1200 px wide)
id=$(osascript -l JavaScript -e 'ObjC.import("CoreGraphics"); var l=ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionAll, 0)); var out=""; for (var i=0;i<l.count;i++){var w=l.objectAtIndex(i); var o=ObjC.unwrap(w.objectForKey("kCGWindowOwnerName")); var n=ObjC.unwrap(w.objectForKey("kCGWindowName")); var layer=ObjC.unwrap(w.objectForKey("kCGWindowLayer")); if (o=="cf-desktop" && layer==0 && n=="ConsensFlow 4"){out=ObjC.unwrap(w.objectForKey("kCGWindowNumber")); break;}} out')
[ -n "$id" ] || { echo "no cf-desktop window"; exit 1; }
screencapture -x -o -l "$id" "$1" && sips -Z 1200 "$1" --out "${1%.png}-s.png" >/dev/null && echo "window $id"
