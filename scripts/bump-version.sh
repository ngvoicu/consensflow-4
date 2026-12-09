#!/bin/sh
# Stamp a new release version everywhere it is recorded, and nothing else:
#   sh scripts/bump-version.sh <version>   (e.g. 4.0.0-alpha.14)
# Updates the four manifests the release workflow cross-checks, refreshes both
# lockfiles offline, re-reads every manifest back, and shows the diff. It does
# not commit, tag, or push.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

if [ $# -ne 1 ] || ! printf '%s' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
  echo "usage: sh scripts/bump-version.sh <version>  (e.g. 4.0.0-alpha.14)" >&2
  exit 2
fi
VERSION=$1
export VERSION

python3 - <<'PY'
import os, re
from pathlib import Path

version = os.environ["VERSION"]

def set_toml_version(path, header):
    text = Path(path).read_text()
    start = text.index(header)
    match = re.search(r'(?m)^version = "[^"]*"', text[start:])
    if match is None:
        raise SystemExit(f"no version under {header} in {path}")
    at = start + match.start()
    end = start + match.end()
    Path(path).write_text(text[:at] + f'version = "{version}"' + text[end:])

def set_json_version(path):
    text = Path(path).read_text()
    updated, count = re.subn(r'"version": "[^"]*"', f'"version": "{version}"', text, count=1)
    if count != 1:
        raise SystemExit(f"no version in {path}")
    Path(path).write_text(updated)

set_toml_version("Cargo.toml", "[workspace.package]")
set_toml_version("apps/desktop/Cargo.toml", "[package]")
set_json_version("apps/desktop/tauri.conf.json")
set_json_version("apps/ui/package.json")
PY

cargo update --workspace --offline
cargo update --manifest-path apps/desktop/Cargo.toml --workspace --offline

python3 - <<'PY'
import json, os, sys, tomllib

version = os.environ["VERSION"]

def toml(path):
    with open(path, "rb") as f:
        return tomllib.load(f)

versions = {
    "Cargo.toml": toml("Cargo.toml")["workspace"]["package"]["version"],
    "apps/desktop/Cargo.toml": toml("apps/desktop/Cargo.toml")["package"]["version"],
    "apps/desktop/tauri.conf.json": json.load(open("apps/desktop/tauri.conf.json"))["version"],
    "apps/ui/package.json": json.load(open("apps/ui/package.json"))["version"],
}
for where, found in versions.items():
    if found != version:
        print(f"version mismatch: {where} = {found!r}, want {version!r}", file=sys.stderr)
        sys.exit(1)
print(f"all versions are {version}")
PY

cargo metadata --locked --no-deps --format-version 1 >/dev/null
cargo metadata --manifest-path apps/desktop/Cargo.toml --locked --no-deps --format-version 1 >/dev/null

git diff --stat
