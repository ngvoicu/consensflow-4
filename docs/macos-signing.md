# macOS Developer ID Code Signing & Apple Notarization

ConsensFlow 4 uses the same inside-out Developer ID signing and dual notarization (`.app` + `.dmg`) pipeline as ConsensFlow 3:

1. Build binaries and assemble unsigned `.app` with **zero Apple secrets** in the environment (`scripts/package-macos-release.sh --unsigned-only`).
2. Run `scripts/sign-macos.sh` in a secret-isolated step with the 5 Apple repository secrets:
   - Inside-out signing: `cf-host` & `cf4` (`--options runtime --timestamp`, no entitlements) → `ConsensFlow 4.app` (`--options runtime --timestamp --entitlements apps/desktop/Entitlements.plist`) → `codesign --verify --deep --strict`.
   - Native-arch signed-bundle smoke test (`--smoke-native`) before the first notarization.
   - Notarize `.app` (`xcrun notarytool submit --wait --timeout 60m`) → `stapler staple` + `validate`.
   - Package `.dmg` around the stapled `.app` → sign `.dmg` → notarize `.dmg` → `stapler staple` + `validate` + `spctl` Gatekeeper check → compute `.dmg.sha256` after stapling.

Publishing tag pushes (`v*`) **never** fall back to ad-hoc signing; if any of the 5 secrets is missing, `scripts/sign-macos.sh` fails immediately naming every missing variable.

## Required GitHub Repository Secrets (`ngvoicu/consensflow-4`)

These are the exact same 5 secrets (and `.p12` / `.p8` credentials) used by ConsensFlow 3 (`ngvoicu/consensflow`):

| Secret | Format |
|--------|--------|
| `APPLE_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` (`base64 < cert.p12 \| tr -d '\n'`) |
| `APPLE_CERTIFICATE_PASSWORD` | Password protecting the `.p12` |
| `APPLE_API_KEY` | App Store Connect `.p8` private key (raw PEM or base64-encoded PEM) |
| `APPLE_API_KEY_ID` | App Store Connect Key ID (10-char ID) |
| `APPLE_API_ISSUER` | App Store Connect Issuer UUID |

> The `Developer ID Application` SHA-1 identity is auto-discovered from the imported `.p12` inside an ephemeral keychain — no separate identity secret is required.

### Setting the 5 Secrets via `gh` CLI

Replace the paths/values below with your local Developer ID `.p12` and App Store Connect `.p8` credentials:

```sh
gh secret set APPLE_CERTIFICATE -R ngvoicu/consensflow-4 < <(base64 < /path/to/DeveloperIDApplication.p12 | tr -d '\n')
gh secret set APPLE_CERTIFICATE_PASSWORD -R ngvoicu/consensflow-4 --body 'YOUR_P12_PASSWORD'
gh secret set APPLE_API_KEY -R ngvoicu/consensflow-4 < /path/to/AuthKey_XXXXXXXXXX.p8
gh secret set APPLE_API_KEY_ID -R ngvoicu/consensflow-4 --body 'YOUR_KEY_ID'
gh secret set APPLE_API_ISSUER -R ngvoicu/consensflow-4 --body 'YOUR_ISSUER_UUID'
```

Verify all 5 are present (names only; values remain write-only):

```sh
gh secret list -R ngvoicu/consensflow-4
```

## Local Ad-Hoc Packaging & Smoke Test

Developers without Apple credentials can still verify the full inside-out signing, entitlements, `Info.plist`, icon `.icns`, signed-bundle smoke test, and `.dmg` pipeline locally:

```sh
sh scripts/package-macos-release.sh --arch arm64 --adhoc
```
