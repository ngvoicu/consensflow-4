# Code Signing Policy

This document is the public **code signing policy** for ConsensFlow 4. It defines which binaries may be signed as official project artifacts, where those binaries must be built, who may approve signing, and how users can interpret a signature.

## Current Status

**Status on 2026-12-07:**

- **macOS:** Developer ID signing, Apple notarization, and stapling are active for official `.dmg` and `.app.tar.gz` releases (performed in `.github/workflows/release.yml` via `scripts/sign-macos.sh`).
- **Windows direct downloads:** currently published GitHub alpha `.exe` artifacts are **not Authenticode-signed**. They must not be described as SignPath-signed.
- **Windows Authenticode target:** the intended arrangement is: “Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/)”. SignPath Foundation application/onboarding is pending. This status must be updated before any release is represented as signed by SignPath Foundation.
- **Microsoft Store MSIX:** Store distribution is planned but not yet active. If accepted, Microsoft signs the submitted MSIX package as part of Store distribution; that is separate from SignPath Authenticode signing of direct-download executables.
- **Standalone host archives:** official host-only archives use the project's Ed25519 release-manifest signature system. That cryptographic verification is independent of Windows Authenticode and does not make a Windows `.exe` Authenticode-signed.

## Scope

This policy covers Windows Authenticode signing of official ConsensFlow 4 release artifacts produced from the public repository:

<https://github.com/ngvoicu/consensflow-4>

The intended signing scope includes ConsensFlow-authored Windows executables and installers such as `cf-desktop.exe`, `cf-host.exe`, `cf4.exe`, `ConsensFlow4-<version>-x64-setup.exe`, and `ConsensFlow4-<version>-x64-portable.exe`, once SignPath Foundation onboarding is approved and repository credentials are configured (the optional, off-by-default workflow integration is already present in `.github/workflows/release.yml`).

This policy does not cover:

- private, local, experimental, or developer-machine builds;
- pull-request artifacts or untagged builds;
- Microsoft Store signing, which Microsoft performs for accepted MSIX packages;
- macOS Developer ID signing, which is executed via `scripts/sign-macos.sh` using Apple Developer ID Application certificates and `notarytool`;
- upstream or operating-system components as ConsensFlow-authored software. Required third-party/runtime components may be included in packages under their own licenses, but they must not be misrepresented as project-authored binaries.

## Build Provenance Requirements

Only binaries with verifiable build provenance may be submitted for release signing:

1. The source tree must be a tagged commit on `main` in `https://github.com/ngvoicu/consensflow-4`.
2. The build must run exclusively through automated GitHub Actions workflows stored in that repository.
3. Windows release artifacts must be built on GitHub-hosted `windows-latest` runners, not on self-hosted runners or maintainer machines.
4. The complete unsigned artifact must first be stored as a GitHub Actions workflow artifact so SignPath origin verification can bind the signing request to the repository, commit, workflow, and build job.
5. No locally built artifact may be submitted for release signing, even if it appears identical to a CI artifact.
6. Build scripts, packaging scripts, workflow files, and dependency lockfiles are part of the trusted build input and must be reviewed with the same care as application source code.

The SignPath `release-signing` policy must be restricted to the official repository and release branches/tags, with origin verification enabled. Pull requests, manual workflow experiments, candidate builds, and non-release branches must use no release certificate.

## Team Roles

ConsensFlow 4 is currently maintained by a single owner. Roles are explicit even while the same person occupies them:

| Role | Member | Responsibility |
|---|---|---|
| Authors / committers | Gabriel Voicu ([@ngvoicu](https://github.com/ngvoicu)) | May commit directly to the repository and maintain source, packaging, and release workflows. |
| Reviewers | Gabriel Voicu ([@ngvoicu](https://github.com/ngvoicu)) | Reviews every external pull request before merge, including CI, build scripts, packaging scripts, dependencies, and release workflow changes. |
| Approvers | Gabriel Voicu ([@ngvoicu](https://github.com/ngvoicu)) | Decides whether a specific tagged release may be signed and approves each release-signing request. |

All accounts with repository, GitHub Actions, or SignPath signing permissions must use multi-factor authentication. If additional maintainers receive commit, review, or approval rights, this document must be updated before those permissions are used for a signed release.

## Release Approval Rules

Release signing must remain exceptional and explicit:

1. A maintainer creates a release tag for a commit on `main`.
2. The automated release workflow builds and tests the artifacts from that exact tag.
3. The approver reviews the tag, commit, workflow run, artifact list, version metadata, hashes, and release notes.
4. The approver explicitly approves the signing request. No release-signing request may be implicitly or automatically approved.
5. Only the exact CI-produced artifacts for that approved release may be signed.
6. Signed artifacts are repackaged or collected as required, then final SHA-256 sums and signed update metadata are computed **after** signing so they describe the bytes actually published.
7. If signing fails, is incomplete, or produces unexpected output, the release must not represent the affected Windows artifact as Authenticode-signed.

A signed release artifact implies that SignPath.io verified the artifact's automated build origin according to the configured policy. It does not mean that SignPath Foundation authored, audited, or endorses the software's behavior.

## Artifact Configuration and Metadata

The SignPath artifact configuration must enforce consistent file metadata before signing:

- Product name: `ConsensFlow 4`
- Product version: the same release version across all artifacts in one signing request
- Publisher/certificate expectation once active: `SignPath Foundation`

Only artifact types and paths needed for official Windows releases may be admitted by the artifact configuration. Upstream binaries that are already signed by their own publisher must remain under that publisher's signature. Unsigned upstream/runtime binaries may be shipped inside a signed installer when permitted by SignPath Foundation rules, but they must not be signed as if ConsensFlow 4 authored them.

## Open-Source Integrity

ConsensFlow 4 is open source under the OSI-approved [MIT License](../LICENSE). The project has:

- no commercial dual-licensing arrangement;
- zero proprietary or closed-source project components;
- no separate closed-source edition whose binaries may be submitted under this open-source signing policy;
- publicly visible source code, build scripts, packaging scripts, issue tracker, and release history.

Third-party dependencies remain under their own licenses. System/runtime redistributables, when present in a Windows package, are included only as required runtime components and are not represented as ConsensFlow-authored open-source code.

The project must remain eligible under the [SignPath Foundation open-source terms](https://signpath.org/terms) for as long as SignPath Foundation signing is used. If licensing, ownership, or distribution terms change in a way that affects eligibility, SignPath signing must stop until the situation is reviewed.

## Privacy and User Security

The privacy policy is [docs/PRIVACY.md](PRIVACY.md). ConsensFlow-authored code collects zero telemetry, analytics, tracking identifiers, or crash uploads for the maintainer. Application-initiated network activity is limited to the user-directed operations described there, including third-party coding-agent tools chosen by the user, user-configured SSH remote machines, and release/update infrastructure; platform runtime diagnostic behavior is separately disclosed in the privacy policy.

Signed releases must not introduce hidden telemetry, credential collection, or undisclosed network transmission. Any material change in data collection requires a privacy-policy update before release.

## User Verification

Until SignPath onboarding is complete and a release announcement explicitly says otherwise, users should expect GitHub-distributed Windows `.exe` artifacts to be unsigned. Windows SmartScreen or installer warnings can appear for unsigned alpha artifacts.

After SignPath signing is active, users can verify a Windows artifact with a command such as:

```powershell
signtool verify /pa /v .\ConsensFlow4-<version>-x64-setup.exe
```

The expected Authenticode publisher for release artifacts signed through this program is `SignPath Foundation`. Users should also compare the artifact with the `SHA256SUMS.txt` published in the same GitHub Release and prefer the Microsoft Store MSIX package when they want Store-managed signing and updates.

Suspected abuse of a SignPath Foundation signature can be reported to `support@signpath.io`. Project-specific signing concerns can be reported through the public [GitHub Issues](https://github.com/ngvoicu/consensflow-4/issues) tracker without including secrets or private data.
