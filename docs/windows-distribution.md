# Windows Distribution & Update Handbook

This is the maintainer-facing handbook for distributing ConsensFlow 4 on Windows. It covers the Microsoft Store MSIX path, the three direct GitHub Release formats, the planned zero-cost signing stack, and the operational checks needed before submission or release.

> **Status baseline on 2026-12-07 at `main` commit `870c8dc` (`v4.0.0-alpha.6`):** `setup.exe`, `portable.exe`, and `portable.zip` are already produced for Windows x64 GitHub alpha releases but are **not Authenticode-signed** and do **not** yet contain the completed desktop auto-updater. MSIX packaging, Microsoft Store submission, signed update feeds, and SignPath Foundation Authenticode signing are prepared design/application work but are **not yet active**. Do not describe current alpha Windows binaries as signed or Store-managed.

## Goals and Non-Goals

- Keep all four Windows formats: Microsoft Store MSIX, per-user `setup.exe`, single-file `portable.exe`, and unpacked `portable.zip`.
- Keep the direct-download signing cost at `$0` by applying for SignPath Foundation open-source signing.
- Use Microsoft Store signing and Store-managed updates for MSIX at zero certificate cost.
- Keep Windows direct-download updates authenticated by the project's Ed25519 release/feed signatures and SHA-256 hashes.
- Do not use a local Windows NT service in the Microsoft Store build.
- Do not pursue the Mac App Store; macOS distribution is documented separately in [macos-signing.md](macos-signing.md).

## Format Matrix

The detection and update rows describe the target behavior after the distribution-and-updates implementation is complete. The status column separates that target from the current alpha state.

| Format | Install/runtime detection | Signing | Update behavior | Status on 2026-12-07 |
|---|---|---|---|---|
| **Microsoft Store MSIX** | Packaged process detected with `GetCurrentPackageFullName`; mapped to `InstallKind::WinMsixStore`. The package directory under `WindowsApps` is read-only. | CI produces an unsigned MSIX for Partner Center upload. Microsoft re-signs it during Store certification/distribution at zero cost. No independent code-signing certificate is required for Store MSIX. | Store-managed updates only. The app makes zero update-feed requests, hides self-update actions, and displays “Managed by Microsoft Store”. Store builds skip versioned local runtime copying because each package version is already read-only and isolated. The local NT service “Boot” mode is hidden. | Planned/pending live MSIX spike, packaging script, and Partner Center submission. No MSIX is currently published. |
| **`setup.exe`** | NSIS per-user installation detected through `Uninstall.exe` and/or `HKCU\Software\ConsensFlow4\InstallDir`; default install root is `%LOCALAPPDATA%\Programs\ConsensFlow 4`. | Target: Authenticode-signed inner executables and installer through SignPath Foundation. Current alpha: unsigned. | Target: signed feed check, verified download, then silent per-user installer update (`setup.exe /S` with the designed `/KEEP_HOST` and `/RELAUNCH` flow when compatible). Protocol-incompatible updates use the pause/update/restart flow. | Artifact is already produced in GitHub Releases, but unsigned and without the completed in-app desktop updater. |
| **`portable.exe`** | Single-file self-extracting launcher. Target detection uses the portable launcher path/environment (`CF4_PORTABLE_EXE`) and extraction under `%LOCALAPPDATA%\ConsensFlow4\portable\<version>-<revision>\`. No NSIS install registry entry is created. | Target: Authenticode-signed launcher and inner executables through SignPath Foundation. Current alpha: unsigned. | Target: signed feed check, then an “Open download page” action because a running portable extraction cannot safely replace itself. Stale unlocked extraction folders are pruned safely. | Artifact is already produced in GitHub Releases, but unsigned and manual-update only. |
| **`portable.zip`** | Unpacked folder with no MSIX package identity and no NSIS install registry entry. This is the fallback portable mode. | A `.zip` container cannot itself carry Authenticode. Target: inner `.exe` files are Authenticode-signed and the zip is covered by `SHA256SUMS.txt`. Current alpha: unsigned inner binaries. | Target: signed feed check, then an “Open download page” action; the user downloads and replaces the folder manually. | Artifact is already produced in GitHub Releases, but unsigned and manual-update only. |

### Practical Consequences

- Prefer **MSIX** for most Windows users once the Store listing is live: no SmartScreen certificate problem, Microsoft-managed signing, clean install/uninstall, and automatic updates.
- Prefer **`setup.exe`** for users who need direct GitHub distribution plus in-app updates.
- Keep **`portable.exe`** and **`portable.zip`** for no-install scenarios, but make clear that they require a manual download step.
- Every release note must state the actual signing state. Until SignPath is active, say explicitly that direct-download Windows executables are unsigned.

## Microsoft Partner Center Registration

Microsoft's current onboarding flow offers free registration for both individual and company developer accounts. Use the current Microsoft documentation rather than old paid-registration instructions:

1. Go to <https://storedeveloper.microsoft.com> and choose **Get started for free**.
2. Choose the correct account type:
   - **Individual** for publishing under Gabriel Voicu's own name outside a business/trade flow.
   - **Company** if publishing under a registered organization. Company verification can require a DUNS number or official business documents.
3. Complete identity verification. Individual verification uses a Microsoft account plus government-issued ID/selfie flow.
4. Open Partner Center's **Apps and games** area.
5. Reserve the product name, preferably `ConsensFlow 4`, before building the final MSIX identity.
6. Record the Store-assigned package identity fields needed by `AppxManifest.xml` (and optionally set them as GitHub Actions repository variables so `.github/workflows/release.yml` stamps the Store identity directly; when unset, CI falls back to `dev.ngvoicu.consensflow4.dev`):
   - `Identity Name` (`MSIX_IDENTITY_NAME`)
   - `Publisher` (`MSIX_PUBLISHER`, the exact Store publisher subject string starting with `CN=`)
   - `PublisherDisplayName` (`MSIX_PUBLISHER_DISPLAY_NAME`)
7. Do not reuse the development identity in a Store submission package.

## MSIX Package Checklist

Use this checklist once `scripts/package-windows-msix.ps1` and `apps/desktop/msix/AppxManifest.xml.in` exist:

- [ ] Build the MSIX on a GitHub-hosted `windows-latest` runner from the tagged source.
- [ ] Use the Partner Center identity values exactly; keep the separate unsigned/dev identity only for local spike packages.
- [ ] Map the semantic version to the required four-part MSIX version as `4.0.<commitCount>.0`:
      `4.0.0-alpha.6` at commit count `1234` becomes `4.0.1234.0`.
  - MSIX cannot use semver prerelease text.
  - The fourth segment must remain `0` because the Store reserves it.
  - `<commitCount>` must fit the MSIX integer limit and must increase for subsequent submissions.
- [ ] Include the same runtime payload as the other Windows formats: `cf-desktop.exe`, `cf-host.exe`, `cf4.exe`, WebView2 loader/runtime glue, pinned ConPTY runtime, license notices, icons, and release metadata.
- [ ] Include required Store tile assets (`Square44x44Logo`, `Square150x150Logo`, `StoreLogo`, and wide/logo variants required by the listing/package).
- [x] Declare `rescap:runFullTrust` because this is a full-trust Win32/Desktop Bridge style application.
- [x] Live MSIX spike (`UPD-24`, `2026-12-07` on Windows 11): **omit** `rescap:unvirtualizedResources` (child harness CLIs run without package identity, `%USERPROFILE%\.consensflow4` is unvirtualized, and default `LocalCache` keeps WebView2 `EBWebView` across MSIX upgrades — never flip this later or `localStorage` moves) and **declare** `cf4.exe` and `cf-host.exe` as hidden `<Application AppListEntry="none">` entries so identity-less child harnesses can execute them from `WindowsApps`.
- [ ] Detect package identity at runtime with `GetCurrentPackageFullName` and map it to the Store install kind.
- [ ] In Store builds, disable all direct update-feed requests and show “Managed by Microsoft Store”.
- [ ] In Store builds, hide the local NT service **“Boot”** mode. Do not install or require a local Windows service.
- [ ] Skip versioned `<cf_home>/runtime/<version>-<revision>` staging in Store builds; the MSIX package itself is already immutable per version.
- [ ] Verify WebView2 user-data persistence across a package upgrade during the live Windows test.
- [ ] Verify all six harnesses under ConPTY in the live MSIX spike before submission: `claude`, `codex`, `pi`, `devin`, `muse`, and `agy`.

## Microsoft Store Submission Checklist

1. **Create the app submission** in Partner Center after reserving the name.
2. **Upload the MSIX** on the Packages page and fix package-validation errors before continuing.
3. **Version:** confirm the package version is the intended `4.0.<commitCount>.0` and is higher than previous Store packages.
4. **Properties:** choose accurate category, subcategory, support details, and system requirements.
5. **Privacy policy:** enter the public privacy-policy URL:
   <https://github.com/ngvoicu/consensflow-4/blob/main/docs/PRIVACY.md>

   Microsoft Store Policy 10.5.1 expects a privacy policy for Desktop Bridge/Win32-style products. The policy must remain accurate if networking, update, or data-storage behavior changes.
6. **Age rating and content:** answer accurately. ConsensFlow can launch user-selected third-party tools, but it is not itself a generative-AI content service or game storefront.
7. **Store listing:** describe the real value proposition: local-first coordination of user-installed coding-agent terminals, real PTYs, SSH remote machines, and no telemetry. Do not imply that ConsensFlow includes licenses or accounts for third-party coding agents.
8. **Restricted capabilities:** complete the `runFullTrust` question in Submission options. Use the draft below as the starting point.
9. **Notes for certification:** explain that the base application can launch without accounts, while real agent sessions require user-installed third-party CLIs and the user's own credentials. Give concise test steps and do not provide secrets.
10. **Submit for certification** and keep the certification report. If the report questions full trust, privacy, update behavior, or service installation, answer with the exact behavior documented here rather than broad marketing text.
11. **After publication:** verify a clean install, first launch, Store update, board-folder compatibility, and that the app makes no direct feed requests in the Store build.

## Draft `runFullTrust` Justification

Adapt this text only if the implementation changes; keep it specific and factual:

> ConsensFlow 4 is a Win32 desktop application packaged as MSIX. Its core function is to host real terminal sessions for coding-agent command-line programs that the user has already installed and authenticated, including tools such as `claude`, `codex`, `pi`, `devin`, `muse`, and `agy`. To perform that function it must discover and start those user-installed executables in user-selected project directories, attach them to Windows ConPTY using the bundled Microsoft ConPTY/OpenConsole runtime, pass the user's ordinary per-launch environment, and allow those child programs to use their own normal user configuration and credential locations exactly as they do when started from a terminal. These operations require a medium-integrity full-trust desktop process and cannot run inside an AppContainer.
>
> ConsensFlow 4 runs as the invoking user and does not require administrator rights. The Microsoft Store build does not install a local Windows NT service and does not offer the optional local “Boot” service mode. If the user explicitly configures a Remote Machine, the app can install or control the ConsensFlow host on that user-selected remote machine over SSH, including the remote background mode chosen by the user; this does not install a local Windows service. The Store build does not self-update; Microsoft Store manages updates. Network activity is limited to the third-party coding-agent tools the user chooses to run, user-configured SSH remote machines, and distribution/update infrastructure described in the privacy policy.

If the live MSIX spike proves `unvirtualizedResources` is necessary, add one sentence explaining precisely which user-profile locations require unvirtualized access and why.

## Shared `~/.consensflow4` Board Folder

Store and GitHub installs intentionally use the same default per-user board folder:

- Windows: `%USERPROFILE%\.consensflow4\`
- macOS/Linux equivalent: `~/.consensflow4/`
- Override: `CONSENSFLOW4_HOME`

This means a user can move between MSIX, NSIS, and portable builds without losing the board, but it also means version discipline matters:

1. A newer build can write a newer board schema.
2. An older build opening that newer store must fail closed with `LedgerError::Newer` rather than corrupting or downgrading it.
3. If `LedgerError::Newer` appears, upgrade the older install or point it at a separate test home with `CONSENSFLOW4_HOME`. Do not delete the board unless an intentional reset is acceptable.
4. Before Store/NSIS downgrade tests or schema-migration tests, back up `%USERPROFILE%\.consensflow4`.
5. The MSIX spike must verify that a full-trust MSIX writes to the real shared user folder rather than an unexpected virtualized copy. If virtualization is observed, document it and adjust the packaging capability/implementation before submission.

The same caution applies to a running local host: if one installation starts `cf-host` and another installation connects to the same board/socket, version skew must be surfaced to the user rather than silently killing unrelated terminals.

## SignPath Foundation Application Checklist

SignPath Foundation is the planned zero-cost Authenticode signing path for direct GitHub `.exe` downloads. The public policy is [docs/CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md). Application/onboarding is pending; no current alpha Windows `.exe` is SignPath-signed.

### Repository Prerequisites

Before applying at <https://signpath.org/apply>, confirm:

- [ ] The repository is public: <https://github.com/ngvoicu/consensflow-4>.
- [ ] The root [MIT License](../LICENSE) exists and matches the declared `license = "MIT"` package metadata.
- [ ] The README links to this code signing policy and the privacy policy.
- [ ] The project is actively maintained and already has public releases in the form that should be signed.
- [ ] The software is open source under an OSI-approved license with no commercial dual-licensing.
- [ ] No maintainer-authored proprietary/closed-source project component is submitted for signing.
- [ ] [docs/PRIVACY.md](PRIVACY.md) accurately describes network behavior.
- [ ] [docs/CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) names build provenance, team roles, and approvers.
- [ ] Maintainer GitHub and SignPath accounts use multi-factor authentication.
- [ ] The release workflow is prepared so unsigned artifacts are uploaded as GitHub Actions artifacts before signing.
- [ ] The artifact configuration can enforce product name/version metadata and restrict which files may be signed.

### SignPath Setup Steps

1. Apply at <https://signpath.org/apply> for the ConsensFlow 4 open-source project.
2. Install/authorize the SignPath GitHub App for `ngvoicu/consensflow-4` when instructed.
3. Create or receive the SignPath organization and project.
4. Link the predefined GitHub.com trusted build system to the SignPath project.
5. Create a `test-signing` policy for non-production validation.
6. Create a `release-signing` policy with:
   - origin verification enabled;
   - repository URL `https://github.com/ngvoicu/consensflow-4`;
   - allowed release branch/tag rules matching the repository release process;
   - manual approval required for every release-signing request;
   - the maintainer/approver listed in [docs/CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md).
7. Configure artifact rules so only official ConsensFlow artifacts are signable, with enforced product/version metadata. The release workflow submits two artifact configurations: `binaries` (a zip holding `cf-desktop.exe`, `cf-host.exe` and `cf4.exe`, nothing else) and `installers` (a zip holding `ConsensFlow4-<version>-x64-portable.exe` and `ConsensFlow4-<version>-x64-setup.exe`). Microsoft's `conpty.dll`, `OpenConsole.exe` and `WebView2Loader.dll` are never submitted.
8. Create a SignPath API token whose user is authorized as a submitter for the relevant signing policies.
9. Run a non-publishing proof signing request first, inspect the signed output, and only then enable release use.

### Required GitHub Repository Secret and Variables

The workflow integration expects exactly these names:

| Kind | Name | Value |
|---|---|---|
| Secret | `SIGNPATH_API_TOKEN` | SignPath API token for the CI submitter identity. |
| Variable | `SIGNPATH_ORG_ID` | SignPath organization ID. |
| Variable | `SIGNPATH_PROJECT_SLUG` | SignPath project slug. |
| Variable (optional) | `SIGNPATH_SIGNING_POLICY` | Signing policy slug; default `release-signing`. |
| Variable (optional) | `SIGNPATH_BINARIES_ARTIFACT_CONFIG` | Artifact configuration slug for the inner binaries; default `binaries`. |
| Variable (optional) | `SIGNPATH_INSTALLERS_ARTIFACT_CONFIG` | Artifact configuration slug for the two NSIS installers; default `installers`. |

Example configuration after the values exist:

```sh
gh secret set SIGNPATH_API_TOKEN -R ngvoicu/consensflow-4
gh variable set SIGNPATH_ORG_ID -R ngvoicu/consensflow-4 --body 'SIGNPATH_ORG_ID_HERE'
gh variable set SIGNPATH_PROJECT_SLUG -R ngvoicu/consensflow-4 --body 'SIGNPATH_PROJECT_SLUG_HERE'
```

Do not commit real values to the repository. The signing workflow must remain optional/off-by-default until onboarding is complete: when the variables are unset, normal unsigned CI builds must stay green.

The `windows-sign` job in `.github/workflows/release.yml` runs only on tag pushes with both `SIGNPATH_ORG_ID` and `SIGNPATH_PROJECT_SLUG` set; it fails with an explicit error if `SIGNPATH_API_TOKEN` is then missing. Manual (`workflow_dispatch`) dry runs never sign.

### Release Integration Rules

The workflow hook (`windows-sign`, off by default) follows these rules:

- Upload unsigned inner binaries/installers as GitHub Actions artifacts before submission.
- Submit the exact artifact ID with `signpath/github-action-submit-signing-request` and `wait-for-completion: true`.
- Require explicit maintainer approval for release signing.
- Repack signed inner binaries into `setup.exe`, `portable.exe`, and `portable.zip` when the artifact configuration requires inner-binary signing before installer creation.
- Sign the final installers too when the approved artifact configuration covers them.
- Compute `.sha256` files, `SHA256SUMS.txt`, and signed update-feed hashes only after final signed bytes exist.
- Keep release notes truthful: if SignPath is unavailable or a signing request fails, either block the release or clearly label the Windows artifacts as unsigned.

## Paid Fallback: Azure Artifact Signing

If ConsensFlow 4 ever stops qualifying for SignPath Foundation free open-source signing, the practical Microsoft fallback is **Azure Artifact Signing**:

- Basic tier: approximately `$9.99/month` for 5,000 signatures, then per-signature overage; confirm current Microsoft pricing before use.
- Integrates with GitHub Actions through OIDC using `azure/login` and `azure/artifact-signing-action@v2`.
- Public Trust eligibility is restricted:
  - **individual developers:** United States or Canada only;
  - **organizations:** supported in the European Union (including Romania) and other listed regions.
- Billing starts when the Artifact Signing account is created, so do not create one merely as a backup experiment.

This is only a fallback. It is not required for Microsoft Store MSIX distribution because Microsoft signs accepted Store packages.

## Release-Day Preflight

Before publishing a Windows release or Store update:

- [ ] Confirm which artifacts are unsigned, Microsoft-signed, or SignPath-signed, and write that exact state in the release notes.
- [ ] Confirm `README.md`, [docs/CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md), and [docs/PRIVACY.md](PRIVACY.md) still match reality.
- [ ] Verify `SHA256SUMS.txt` covers the final bytes after signing/repacking.
- [ ] Verify an NSIS upgrade does not kill unrelated portable or Store `cf-desktop.exe` instances.
- [ ] Verify the Store MSIX makes zero direct update-feed requests.
- [ ] Verify `portable.exe` extraction, hash validation, first launch, and stale-folder pruning on a clean Windows machine.
- [ ] Verify opening the shared board with an older build fails with `LedgerError::Newer` when appropriate and never silently overwrites a newer schema.
- [ ] Verify the privacy-policy URL used in Partner Center still resolves publicly.
