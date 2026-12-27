#!/bin/sh
# Every check a change passes before it is committed, in one run:
#   the Rust code's format (rustfmt.toml) and clippy; the bindings as the code writes them, before
#   the tests, which write them anew; the tests, for the workspace and the desktop window's own;
#   the window's pages' types and tests.
#
#   scripts/check.sh
#
# Builds go to target/dev, apart from the app's (scripts/app.sh) and the Candidate's.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
export CARGO_TARGET_DIR="$ROOT/target/dev"

step() { printf '%s\n' "── $*"; }

step "format"
cargo fmt --all -- --check
cargo fmt --manifest-path apps/desktop/Cargo.toml --all -- --check
step "clippy"
cargo clippy -q --workspace --all-targets -- -D warnings
(cd apps/desktop && cargo clippy -q --all-targets --features pages-inside -- -D warnings)
step "bindings"
sh scripts/check-bindings.sh
step "tests"
cargo test -q --workspace
(cd apps/desktop && cargo test -q --features pages-inside)
(cd apps/desktop && cargo test -q --features pages-inside,test-door -- test_door test_override)
step "the window's pages"
(cd apps/ui && pnpm exec tsc --noEmit && pnpm exec vitest run --silent)
step "all checks passed"
