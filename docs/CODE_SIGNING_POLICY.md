# Code Signing Policy

This document describes how official ConsensFlow 4 releases are built, signed, and verified.

## Current Status

- **macOS:** Developer ID signing, Apple notarization, and stapling are active for official `.dmg` and `.app.tar.gz` releases (performed in `.github/workflows/release.yml` via `scripts/sign-macos.sh`). Standalone macOS remote host archives (`consensflow4-host-darwin-{arm64,x64}.tar.gz`) reuse the Developer ID–signed `cf-host`, `cf4`, and `agent-desktop` binaries from the notarized `.app` bundle.
- **Microsoft Store MSIX (Windows):** live and certified on the Microsoft Store (product ID `9PN2QM9955QW`, package identity `ngvoicu.ConsensFlow4`). CI builds an outer-unsigned `.msix` for Partner Center upload, where Microsoft signs the Store package at distribution time and manages Store updates.
- **Windows direct downloads:** GitHub-distributed Windows `.exe` artifacts (installer, portable executable, portable ZIP, and inner executables inside `consensflow4-host-windows-x64.zip`) are currently **not Authenticode-signed**. This includes `cf-desktop.exe`, `cf-host.exe`, `cf4.exe`, and `agent-desktop.exe`. Windows SmartScreen warnings can appear when running direct `.exe` downloads.
- **Standalone host archives & update feeds:** official host archives and in-app update feeds are signed with ConsensFlow's Ed25519 release key (`manifest.json` + `manifest.sig`, and signed feed JSON files). That cryptographic verification is independent of Windows Authenticode and is verified automatically by the desktop app.

## Build Provenance

Official release artifacts are produced exclusively from tagged commits on `main` in:

<https://github.com/ngvoicu/consensflow-4>

1. Releases are built on GitHub-hosted runners (`macos-*`, `windows-latest`, `ubuntu-*`) via `.github/workflows/release.yml`, never on developer workstations.
2. Each build job records SHA-256 digests of the exact files it uploads; the `publish` job verifies every downloaded artifact against its build job's recorded digests before publishing.
3. Final `SHA256SUMS.txt` digests and Ed25519 signatures are computed over the exact bytes published in the GitHub Release.

## Open-Source Integrity & Privacy

ConsensFlow 4 is open source under the OSI-approved [MIT License](../LICENSE) with zero proprietary or closed-source project components. Third-party dependencies and bundled runtime components remain under their own licenses.

The privacy policy is [docs/PRIVACY.md](PRIVACY.md). ConsensFlow-authored code collects zero telemetry, analytics, tracking identifiers, or crash uploads.

## User Verification

- **macOS:** Verify Gatekeeper / notarization status on the `.app` or `.dmg` (`spctl -a -vv /Applications/ConsensFlow\ 4.app`) and compare digests with `SHA256SUMS.txt`.
- **Windows:** Install from the **Microsoft Store** (`9PN2QM9955QW`) for Microsoft-signed packaging and automatic Store updates, or verify direct GitHub downloads against `SHA256SUMS.txt` attached to the release:

```powershell
Get-FileHash .\ConsensFlow4-<version>-x64-setup.exe -Algorithm SHA256
```

- **Host archives:** The desktop app automatically verifies each archive's Ed25519 signature (`manifest.sig`) and per-file SHA-256 hashes before staging or installing remote binaries.

Security or signing concerns can be reported through the public [GitHub Issues](https://github.com/ngvoicu/consensflow-4/issues) tracker without including secrets or private data.
