#!/bin/sh
# The window's types are written by the Rust tests (ts-rs). This fails when the ones in the
# repository are not the ones the code writes now, one left behind by a type that is gone
# included: run it before a commit that touches crates/cf-proto.
set -eu
cd "$(dirname "$0")/.."
# Written afresh into an empty folder, so a binding whose type is gone shows as deleted.
find apps/ui/src/bindings -type f -name '*.ts' -delete
cargo test -q -p cf-proto >/dev/null
if ! git diff --quiet -- apps/ui/src/bindings; then
    echo "apps/ui/src/bindings are not as the code writes them now:" >&2
    git --no-pager diff --stat -- apps/ui/src/bindings >&2
    exit 1
fi
untracked="$(git ls-files --others --exclude-standard -- apps/ui/src/bindings)"
if [ -n "$untracked" ]; then
    echo "new bindings are not in the repository yet:" >&2
    echo "$untracked" >&2
    exit 1
fi
echo "the bindings are as the code writes them"
