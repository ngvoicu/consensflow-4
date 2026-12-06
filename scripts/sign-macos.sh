#!/bin/sh
# Inside-out macOS Developer ID code signing, signed-bundle smoke test, and 2x Apple notarization
# (.app + .dmg) for ConsensFlow 4 (`A2-22`).
#
#   scripts/sign-macos.sh --app <path/to/App.app> --dmg <path/to/Out.dmg> \
#                         --entitlements <path/to/Entitlements.plist> \
#                         [--smoke-native] [--adhoc]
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

while [ $# -gt 0 ]; do
    case "$1" in
        --app) APP="$2"; shift 2 ;;
        --dmg) DMG="$2"; shift 2 ;;
        --entitlements) ENTITLEMENTS="$2"; shift 2 ;;
        --smoke-native) SMOKE_NATIVE=1; shift ;;
        --adhoc) ADHOC=1; shift ;;
        *) echo "sign-macos.sh: unknown option: $1" >&2; exit 2 ;;
    esac
done

[ -n "$APP" ] && [ -d "$APP" ] || { echo "sign-macos.sh: --app must point to an existing .app bundle" >&2; exit 2; }
[ -n "$DMG" ] || { echo "sign-macos.sh: --dmg is required" >&2; exit 2; }
[ -n "$ENTITLEMENTS" ] && [ -f "$ENTITLEMENTS" ] || { echo "sign-macos.sh: --entitlements file not found" >&2; exit 2; }

plutil -lint "$APP/Contents/Info.plist" >/dev/null
plutil -lint "$ENTITLEMENTS" >/dev/null

BUNDLE_ID=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$APP/Contents/Info.plist")
APP_NAME=$(basename "$APP" .app)
mkdir -p "$(dirname "$DMG")"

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

run_signed_smoke() {
    echo "Running signed-bundle native smoke test on $APP..."
    SMOKE="$SCRATCH/smoke"
    mkdir -p "$SMOKE"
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
    CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" project list >/dev/null
    CONSENSFLOW4_HOME="$SMOKE/home" CF4_SOCKET="$SMOKE/host.sock" "$APP/Contents/MacOS/cf4" host stop >/dev/null
    wait "$HPID" || true
    rm -rf "$SMOKE"
    echo "Signed-bundle smoke test: PASSED"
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
    for bin in cf-host cf4; do
        if [ -f "$APP/Contents/MacOS/$bin" ]; then
            codesign --force --timestamp=none --identifier "${BUNDLE_ID}.${bin}" --sign - "$APP/Contents/MacOS/$bin"
        fi
    done
    codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" --sign - "$APP"
    codesign --verify --deep --strict "$APP"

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
    echo "Pass --adhoc explicitly for local unsigned testing; publishing builds require all 5 secrets (see docs/macos-signing.md)." >&2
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

# Inside-out signing: non-main Mach-Os first (hardened runtime, no entitlements), then .app with Entitlements.plist.
for bin in cf-host cf4; do
    if [ -f "$APP/Contents/MacOS/$bin" ]; then
        codesign --force --timestamp --options runtime \
            --identifier "${BUNDLE_ID}.${bin}" \
            --sign "$IDENTITY" --keychain "$KEYCHAIN" \
            "$APP/Contents/MacOS/$bin"
    fi
done

codesign --force --timestamp --options runtime \
    --entitlements "$ENTITLEMENTS" \
    --sign "$IDENTITY" --keychain "$KEYCHAIN" \
    "$APP"
codesign --verify --deep --strict "$APP"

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
