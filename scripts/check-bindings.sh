#!/bin/sh
# The window's types are written by the Rust tests (ts-rs), and so is what it reads of
# BoardCall::policy (BoardCallPolicy.ts). This fails when the ones in the repository are not the
# ones the code writes now, one left behind by a type that is gone included: run it before a commit
# that touches crates/cf-proto, and before any other test of it, which writes them in place.
#
# The bindings are left as they were found, however it ends. To take up new ones, run
# `cargo test -p cf-proto`.
set -eu
cd "$(dirname "$0")/.."
BINDINGS=apps/ui/src/bindings
SNAP=$(mktemp -d)
LOG=$(mktemp)
clean_up() { rm -rf "$SNAP" "$LOG"; }
put_back() {
    find "$BINDINGS" -type f -name '*.ts' -delete
    if cp -Rp "$SNAP/." "$BINDINGS/"; then
        clean_up
    else
        echo "$BINDINGS could not be put back: they are kept in $SNAP" >&2
    fi
}
trap clean_up EXIT
trap 'exit 1' HUP INT TERM
cp -Rp "$BINDINGS/." "$SNAP/"
# Only now is there a whole copy to put back.
trap put_back EXIT

# Written afresh into an empty folder, so a binding whose type is gone shows as deleted.
find "$BINDINGS" -type f -name '*.ts' -delete
if ! cargo test -q -p cf-proto >"$LOG" 2>&1; then
    echo "the tests that write the bindings failed:" >&2
    cat "$LOG" >&2
    exit 1
fi
if ! diff -ru "$SNAP" "$BINDINGS" >"$LOG" 2>&1; then
    echo "$BINDINGS are not as the code writes them now (cargo test -p cf-proto writes them):" >&2
    cat "$LOG" >&2
    exit 1
fi
echo "the bindings are as the code writes them"
