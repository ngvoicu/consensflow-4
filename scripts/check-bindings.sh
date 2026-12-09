#!/bin/sh
# The window's types are written by the Rust tests (ts-rs). This fails when the ones in the
# repository are not the ones the code writes now, one left behind by a type that is gone
# included: run it before a commit that touches crates/cf-proto.
set -eu
cd "$(dirname "$0")/.."
SNAP=$(mktemp -d)
GEN=$(mktemp -d)
DIFF=$(mktemp)
trap 'rm -rf "$SNAP" "$GEN"; rm -f "$DIFF"' EXIT HUP INT TERM
for f in apps/ui/src/bindings/*.ts; do
    [ -e "$f" ] || continue
    cp "$f" "$SNAP/"
done
# Written afresh into an empty folder, so a binding whose type is gone shows as deleted.
find apps/ui/src/bindings -type f -name '*.ts' -delete
cargo test -q -p cf-proto >/dev/null
for f in apps/ui/src/bindings/*.ts; do
    [ -e "$f" ] || continue
    cp "$f" "$GEN/"
done
if ! diff -ru "$SNAP" "$GEN" >"$DIFF" 2>&1; then
    echo "apps/ui/src/bindings are not as the code writes them now:" >&2
    cat "$DIFF" >&2
    find apps/ui/src/bindings -type f -name '*.ts' -delete
    for f in "$SNAP"/*.ts; do
        [ -e "$f" ] || continue
        cp "$f" apps/ui/src/bindings/
    done
    exit 1
fi
echo "the bindings are as the code writes them"
