#!/bin/sh
# Inside-out macOS Developer ID code signing, signed-bundle smoke test, and 2x Apple notarization
# (.app + .dmg) for ConsensFlow 4 (`A2-22`).
#
#   scripts/sign-macos.sh --app <path/to/App.app> --dmg <path/to/Out.dmg> \
#                         --entitlements <path/to/Entitlements.plist> \
#                         [--smoke-native] [--adhoc] \
#                         [--tar <path/to/Out.app.tar.gz>] \
#                         [--check-bin <path/to/cf-host> --arch <arm64|x64>] \
#                         [--max-minos <ver>] [--expect-version <semver>]
#
# --tar writes the signed (and, without --adhoc, stapled) .app as a clean ustar .app.tar.gz for
# the in-app updater, plus <tar>.sha256. --check-bin then checks that archive with
# `cf-host release check-mac-archive` (UPD-07).
#
# Without --adhoc, ALL FIVE Apple secrets MUST be present in the environment:
#   APPLE_CERTIFICATE, APPLE_CERTIFICATE_PASSWORD, APPLE_API_KEY, APPLE_API_KEY_ID, APPLE_API_ISSUER
# Missing any secret fails immediately (never silently falls back to ad-hoc signing).
set -eu

APP=""
DMG=""
ENTITLEMENTS=""
SMOKE_NATIVE=0
ADHOC=0
TAR=""
CHECK_BIN=""
ARCH=""
MAX_MINOS="11.0"
EXPECT_VERSION=""

need_value() {
    case "${2-}" in
        ""|--*) echo "sign-macos.sh: $1 needs a value" >&2; exit 2 ;;
    esac
}

while [ $# -gt 0 ]; do
    case "$1" in
        --app) APP="$2"; shift 2 ;;
        --dmg) DMG="$2"; shift 2 ;;
        --entitlements) ENTITLEMENTS="$2"; shift 2 ;;
        --smoke-native) SMOKE_NATIVE=1; shift ;;
        --adhoc) ADHOC=1; shift ;;
        --tar) need_value "$1" "${2-}"; TAR="$2"; shift 2 ;;
        --check-bin) need_value "$1" "${2-}"; CHECK_BIN="$2"; shift 2 ;;
        --arch) need_value "$1" "${2-}"; ARCH="$2"; shift 2 ;;
        --max-minos) need_value "$1" "${2-}"; MAX_MINOS="$2"; shift 2 ;;
        --expect-version) need_value "$1" "${2-}"; EXPECT_VERSION="$2"; shift 2 ;;
        *) echo "sign-macos.sh: unknown option: $1" >&2; exit 2 ;;
    esac
done

[ -n "$APP" ] && [ -d "$APP" ] || { echo "sign-macos.sh: --app must point to an existing .app bundle" >&2; exit 2; }
[ -n "$DMG" ] || { echo "sign-macos.sh: --dmg is required" >&2; exit 2; }
[ -n "$ENTITLEMENTS" ] && [ -f "$ENTITLEMENTS" ] || { echo "sign-macos.sh: --entitlements file not found" >&2; exit 2; }
case "$TAR" in
    ""|*.app.tar.gz) ;;
    *) echo "sign-macos.sh: --tar must name a .app.tar.gz file" >&2; exit 2 ;;
esac
if [ -n "$CHECK_BIN" ]; then
    [ -n "$TAR" ] || { echo "sign-macos.sh: --check-bin needs --tar" >&2; exit 2; }
    [ -x "$CHECK_BIN" ] || { echo "sign-macos.sh: --check-bin is not an executable file: $CHECK_BIN" >&2; exit 2; }
    case "$ARCH" in
        arm64|x64) ;;
        *) echo "sign-macos.sh: --check-bin needs --arch arm64|x64" >&2; exit 2 ;;
    esac
fi

plutil -lint "$APP/Contents/Info.plist" >/dev/null
plutil -lint "$ENTITLEMENTS" >/dev/null

BUNDLE_ID=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$APP/Contents/Info.plist")
APP_NAME=$(basename "$APP" .app)
mkdir -p "$(dirname "$DMG")"
[ -z "$TAR" ] || mkdir -p "$(dirname "$TAR")"

SCRATCH=$(mktemp -d)
chmod 700 "$SCRATCH"
KEYCHAIN=""
ORIG_KEYCHAINS_FILE="$SCRATCH/orig-keychains.txt"

cleanup() {
    if [ -n "$KEYCHAIN" ]; then
        if [ -f "$ORIG_KEYCHAINS_FILE" ]; then
            # Restore original user keychain search list.
            set --
            while IFS= read -r kc; do
                [ -n "$kc" ] && set -- "$@" "$kc"
            done < "$ORIG_KEYCHAINS_FILE"
            if [ $# -gt 0 ]; then
                security list-keychains -d user -s "$@" >/dev/null 2>&1 || true
            fi
        fi
        security delete-keychain "$KEYCHAIN" >/dev/null 2>&1 || true
    fi
    rm -rf "$SCRATCH"
}
trap cleanup EXIT

verify_patched_agent_desktop_binary() {
    AD_BIN="$APP/Contents/MacOS/agent-desktop"
    [ -f "$AD_BIN" ] && [ ! -L "$AD_BIN" ] && [ -x "$AD_BIN" ] || {
        echo "sign-macos.sh: missing regular executable $AD_BIN" >&2
        exit 1
    }
    if strings "$AD_BIN" | grep -Fq 'AGENT_DESKTOP_INTERNAL_COMMAND_HOST'; then
        echo "sign-macos.sh: refusing unpatched agent-desktop binary containing AGENT_DESKTOP_INTERNAL_COMMAND_HOST" >&2
        exit 1
    fi
    if nm -n "$AD_BIN" 2>/dev/null | grep -Fq 'stop_legacy_command_hosts'; then
        echo "sign-macos.sh: refusing unpatched agent-desktop binary containing stop_legacy_command_hosts symbol" >&2
        exit 1
    fi
}

verify_third_party_notices() {
    NOTICES="$APP/Contents/Resources/THIRD_PARTY_NOTICES.md"
    [ -f "$NOTICES" ] && [ ! -L "$NOTICES" ] && [ -s "$NOTICES" ] || {
        echo "sign-macos.sh: missing Apache-2.0 license notice $NOTICES" >&2
        exit 1
    }
    if ! grep -Fq 'Apache License' "$NOTICES" || ! grep -Fq 'agent-desktop' "$NOTICES"; then
        echo "sign-macos.sh: $NOTICES is missing required Apache-2.0 / agent-desktop notice text" >&2
        exit 1
    fi
}

write_agent_desktop_manifest() {
    verify_patched_agent_desktop_binary
    verify_third_party_notices
    AD_BIN="$APP/Contents/MacOS/agent-desktop"
    AD_MANIFEST="$APP/Contents/Resources/agent-desktop.manifest.json"
    if [ -e "$APP/Contents/MacOS/agent-desktop.manifest.json" ]; then
        echo "sign-macos.sh: stray Contents/MacOS/agent-desktop.manifest.json violates Apple bundle rules" >&2
        exit 1
    fi
    mkdir -p "$APP/Contents/Resources"
    # Only the binary digest changes when signing. Preserve the audited feature
    # list from the verified unsigned build instead of granting features here.
    python3 - "$AD_BIN" "$AD_MANIFEST" <<'PYTHON'
import hashlib, json, os, sys
binary, manifest = sys.argv[1:]
if os.path.islink(manifest) or not os.path.isfile(manifest):
    sys.exit("sign-macos.sh: missing regular agent-desktop manifest")
with open(manifest, "rb") as source:
    data = json.load(source)
with open(binary, "rb") as source:
    data["sha256"] = hashlib.sha256(source.read()).hexdigest()
with open(manifest, "w") as out:
    print(json.dumps(data, indent=2), file=out)
PYTHON
    chmod 644 "$AD_MANIFEST"
}

verify_agent_desktop_manifest() {
    verify_patched_agent_desktop_binary
    verify_third_party_notices
    AD_BIN="$APP/Contents/MacOS/agent-desktop"
    AD_MANIFEST="$APP/Contents/Resources/agent-desktop.manifest.json"
    if [ -e "$APP/Contents/MacOS/agent-desktop.manifest.json" ]; then
        echo "sign-macos.sh: forbidden Contents/MacOS/agent-desktop.manifest.json present" >&2
        exit 1
    fi
    python3 - "$AD_BIN" "$AD_MANIFEST" <<'PY'
import hashlib, json, os, sys
bin_path, manifest_path = sys.argv[1:]
if os.path.islink(manifest_path) or not os.path.isfile(manifest_path):
    sys.exit(f"sign-macos.sh: missing regular manifest {manifest_path}")
if os.path.islink(bin_path) or not os.path.isfile(bin_path):
    sys.exit(f"sign-macos.sh: missing regular binary {bin_path}")
data = json.load(open(manifest_path, "rb"))
actual = hashlib.sha256(open(bin_path, "rb").read()).hexdigest()
if (
    data.get("schemaVersion") != 1
    or data.get("cf4Reviewed") is not True
    or data.get("macLegacySweepRemoved") is not True
    or data.get("cf4PatchRevision") != 4
    or data.get("features") != ["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]
    or data.get("sha256") != actual
):
    sys.exit(f"sign-macos.sh: agent-desktop manifest mismatch for {bin_path}: {data!r} vs sha256={actual}")
PY
}

run_signed_smoke() {
    echo "Running signed-bundle native smoke test on $APP..."
    codesign --verify --strict "$APP/Contents/MacOS/agent-desktop"
    verify_agent_desktop_manifest
    SMOKE="$SCRATCH/smoke"
    mkdir -p "$SMOKE/ad-home"
    AD_VER_JSON=$(AGENT_DESKTOP_HOME="$SMOKE/ad-home" DO_NOT_TRACK=1 "$APP/Contents/MacOS/agent-desktop" version)
    python3 - "$AD_VER_JSON" <<'PY'
import json, sys
doc = json.loads(sys.argv[1])
data = doc.get("data") or {}
if (
    doc.get("ok") is not True
    or doc.get("command") != "version"
    or data.get("os") != "macos"
    or not isinstance(data.get("version"), str)
    or data.get("version") != "1.4.1"
    or data.get("cf4PatchRevision") != 4
    or data.get("cf4Features") != ["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]
):
    sys.exit(f"sign-macos.sh: unexpected signed agent-desktop version response: {doc!r}")
PY
    CONSENSFLOW4_HOME="$SMOKE/home" "$APP/Contents/MacOS/cf-host" --socket "$SMOKE/host.sock" &
    HPID=$!
    i=0
    while [ ! -S "$SMOKE/host.sock" ] && [ $i -lt 50 ]; do
        sleep 0.1
        i=$((i + 1))
    done
    if [ ! -S "$SMOKE/host.sock" ]; then
        kill "$HPID" 2>/dev/null || true
        echo "sign-macos.sh: signed cf-host did not bind socket" >&2
        exit 1
    fi
    env -u CF4_PASS -u CF4_PROJECT -u CF4_MEMBER -u CF4_ROLE \
        CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" project list >/dev/null
    env -u CF4_PASS -u CF4_PROJECT -u CF4_MEMBER -u CF4_ROLE \
        CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" host stop >/dev/null
    wait "$HPID" || true
    rm -rf "$SMOKE"
    echo "Signed-bundle smoke test: PASSED"
}

# Re-verify the (stapled) bundle, then pack it for the in-app updater: ustar, no AppleDouble
# `._` files, xattrs (quarantine, provenance), ACLs or file flags, and entry names that start at
# "<Name>.app/" (no "./"), as `cf-host release check-mac-archive` and the app's unpacker require.
make_update_tar() {
    codesign --verify --deep --strict "$APP"
    [ -n "$TAR" ] || return 0
    rm -f "$TAR" "$TAR.sha256"
    COPYFILE_DISABLE=1 tar --format ustar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
        -C "$(dirname "$APP")" -czf "$TAR" "$(basename "$APP")"
    shasum -a 256 "$TAR" | awk -v f="$(basename "$TAR")" '{print $1 "  " f}' > "$TAR.sha256"
    echo "Update archive: $TAR ($(du -h "$TAR" | awk '{print $1}'))"
    if [ -n "$CHECK_BIN" ]; then
        if [ -n "$EXPECT_VERSION" ]; then
            "$CHECK_BIN" release check-mac-archive --archive "$TAR" --arch "$ARCH" \
                --max-minos "$MAX_MINOS" --expect-version "$EXPECT_VERSION"
        else
            "$CHECK_BIN" release check-mac-archive --archive "$TAR" --arch "$ARCH" \
                --max-minos "$MAX_MINOS"
        fi
    fi
}

notarize_and_check() {
    ARTIFACT="$1"
    LABEL="$2"
    echo "Submitting $LABEL to Apple notarization service..."
    JSON_OUT="$SCRATCH/notary-${LABEL}.json"
    if ! xcrun notarytool submit "$ARTIFACT" \
        --key "$P8_PATH" \
        --key-id "$APPLE_API_KEY_ID" \
        --issuer "$APPLE_API_ISSUER" \
        --wait \
        --timeout 60m \
        --output-format json > "$JSON_OUT"; then
        echo "sign-macos.sh: notarytool failed for $LABEL" >&2
        cat "$JSON_OUT" >&2 || true
        exit 1
    fi
    STATUS=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("status",""))' "$JSON_OUT")
    SUB_ID=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("id",""))' "$JSON_OUT")
    echo "Notarization ($LABEL) status=$STATUS id=$SUB_ID"
    if [ "$STATUS" != "Accepted" ]; then
        echo "sign-macos.sh: notarization rejected for $LABEL (status=$STATUS); fetching notarytool log:" >&2
        if [ -n "$SUB_ID" ]; then
            xcrun notarytool log "$SUB_ID" \
                --key "$P8_PATH" \
                --key-id "$APPLE_API_KEY_ID" \
                --issuer "$APPLE_API_ISSUER" >&2 || true
        fi
        exit 1
    fi
}

if [ "$ADHOC" -eq 1 ]; then
    echo "Signing $APP inside-out (ad-hoc, --timestamp=none; skipping notarization)..."
    verify_agent_desktop_manifest
    for bin in cf-host cf4 agent-desktop; do
        [ -f "$APP/Contents/MacOS/$bin" ] || { echo "sign-macos.sh: missing $APP/Contents/MacOS/$bin" >&2; exit 1; }
        codesign --force --timestamp=none --identifier "${BUNDLE_ID}.${bin}" --sign - "$APP/Contents/MacOS/$bin"
        codesign --verify --strict "$APP/Contents/MacOS/$bin"
    done
    write_agent_desktop_manifest
    codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" --sign - "$APP"
    codesign --verify --deep --strict "$APP"
    verify_agent_desktop_manifest
    make_update_tar

    if [ "$SMOKE_NATIVE" -eq 1 ]; then
        run_signed_smoke
    fi

    STAGE_DMG="$SCRATCH/stage-dmg"
    mkdir -p "$STAGE_DMG"
    ditto "$APP" "$STAGE_DMG/$(basename "$APP")"
    ln -s /Applications "$STAGE_DMG/Applications"
    rm -f "$DMG" "$DMG.sha256"
    hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE_DMG" -ov -format UDZO "$DMG" >/dev/null
    codesign --force --timestamp=none --sign - "$DMG"
    shasum -a 256 "$DMG" | awk -v f="$(basename "$DMG")" '{print $1 "  " f}' > "$DMG.sha256"
    echo "Signed (ad-hoc): $DMG ($(du -h "$DMG" | awk '{print $1}'))"
    exit 0
fi

# Strict Developer ID + notarization mode: fail loudly naming every missing secret.
MISSING=""
for var in APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_API_KEY APPLE_API_KEY_ID APPLE_API_ISSUER; do
    eval "val=\${$var:-}"
    if [ -z "$val" ]; then
        MISSING="$MISSING $var"
    fi
done
if [ -n "$MISSING" ]; then
    echo "sign-macos.sh: missing required Apple signing/notarization environment variable(s):$MISSING" >&2
    echo "Pass --adhoc explicitly for local unsigned testing; publishing builds require all 5 Apple repository secrets." >&2
    exit 1
fi

# Record original user keychain search list before adding ephemeral keychain.
security list-keychains -d user | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//' > "$ORIG_KEYCHAINS_FILE"

KEYCHAIN="$SCRATCH/signing.keychain-db"
KEYCHAIN_PASS=$(openssl rand -hex 24)
P12_PATH="$SCRATCH/certificate.p12"
P8_PATH="$SCRATCH/AuthKey.p8"

printf '%s' "$APPLE_CERTIFICATE" | base64 --decode > "$P12_PATH"
chmod 600 "$P12_PATH"

# Accept either raw PEM or base64-encoded PEM for APPLE_API_KEY.
case "$APPLE_API_KEY" in
    *"-----BEGIN PRIVATE KEY-----"*)
        printf '%s\n' "$APPLE_API_KEY" > "$P8_PATH"
        ;;
    *)
        printf '%s' "$APPLE_API_KEY" | base64 --decode > "$P8_PATH"
        ;;
esac
chmod 600 "$P8_PATH"

security create-keychain -p "$KEYCHAIN_PASS" "$KEYCHAIN"
security set-keychain-settings -lut 21600 "$KEYCHAIN"
security unlock-keychain -p "$KEYCHAIN_PASS" "$KEYCHAIN"
security import "$P12_PATH" -k "$KEYCHAIN" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign -T /usr/bin/security >/dev/null
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASS" "$KEYCHAIN" >/dev/null

# Prepend ephemeral keychain to user search list.
set -- "$KEYCHAIN"
while IFS= read -r kc; do
    [ -n "$kc" ] && set -- "$@" "$kc"
done < "$ORIG_KEYCHAINS_FILE"
security list-keychains -d user -s "$@"

IDENTITY=$(security find-identity -v -p codesigning "$KEYCHAIN" | awk '/Developer ID Application:/ {print $2; exit}')
if [ -z "$IDENTITY" ]; then
    echo "sign-macos.sh: no Developer ID Application identity found in APPLE_CERTIFICATE" >&2
    security find-identity -v -p codesigning "$KEYCHAIN" >&2 || true
    exit 1
fi
echo "Using Developer ID Application identity: $IDENTITY"

# Inside-out signing: verify patched agent-desktop provenance and Apache-2.0 notices first, sign
# non-main Mach-Os (hardened runtime, no entitlements), seal Contents/Resources/agent-desktop.manifest.json
# for the signed Mach-O, then sign .app with Entitlements.plist.
verify_agent_desktop_manifest
for bin in cf-host cf4 agent-desktop; do
    [ -f "$APP/Contents/MacOS/$bin" ] || { echo "sign-macos.sh: missing $APP/Contents/MacOS/$bin" >&2; exit 1; }
    codesign --force --timestamp --options runtime \
        --identifier "${BUNDLE_ID}.${bin}" \
        --sign "$IDENTITY" --keychain "$KEYCHAIN" \
        "$APP/Contents/MacOS/$bin"
    codesign --verify --strict "$APP/Contents/MacOS/$bin"
done

write_agent_desktop_manifest

codesign --force --timestamp --options runtime \
    --entitlements "$ENTITLEMENTS" \
    --sign "$IDENTITY" --keychain "$KEYCHAIN" \
    "$APP"
codesign --verify --deep --strict "$APP"
verify_agent_desktop_manifest

# Verify signed bundle executes cleanly under Hardened Runtime BEFORE first notarization.
if [ "$SMOKE_NATIVE" -eq 1 ]; then
    run_signed_smoke
fi

# Notarization 1: .app bundle (zip -> notarytool -> staple -> validate).
APP_ZIP="$SCRATCH/app.zip"
ditto -c -k --keepParent "$APP" "$APP_ZIP"
notarize_and_check "$APP_ZIP" "app"
xcrun stapler staple "$APP"
xcrun stapler validate "$APP"
make_update_tar

# Assemble DMG around the already-stapled .app bundle.
STAGE_DMG="$SCRATCH/stage-dmg"
mkdir -p "$STAGE_DMG"
ditto "$APP" "$STAGE_DMG/$(basename "$APP")"
ln -s /Applications "$STAGE_DMG/Applications"
rm -f "$DMG" "$DMG.sha256"
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE_DMG" -ov -format UDZO "$DMG" >/dev/null

# Sign + Notarization 2: .dmg -> staple -> validate -> Gatekeeper spctl -> post-staple SHA-256.
codesign --force --timestamp --sign "$IDENTITY" --keychain "$KEYCHAIN" "$DMG"
notarize_and_check "$DMG" "dmg"
xcrun stapler staple "$DMG"
xcrun stapler validate "$DMG"
spctl -a -t open --context context:primary-signature -v "$DMG"

shasum -a 256 "$DMG" | awk -v f="$(basename "$DMG")" '{print $1 "  " f}' > "$DMG.sha256"
echo "Signed & notarized: $DMG ($(du -h "$DMG" | awk '{print $1}'))"
