# Privacy Policy

- **Product:** ConsensFlow 4
- **Publisher:** Gabriel Voicu (`@ngvoicu`)
- **Effective date:** 2026-12-30
- **Contact:** [GitHub Issues](https://github.com/ngvoicu/consensflow-4/issues)

This privacy policy covers official ConsensFlow 4 desktop, host daemon (`cf-host`), and command-line (`cf4`) builds distributed through the project's GitHub Releases page or the Microsoft Store.

## Summary

ConsensFlow 4 is a local-first coordination board and terminal host for coding-agent command-line programs that the user already installed and configured. It is designed around these rules:

- **Zero app telemetry:** ConsensFlow-authored code does not collect analytics, tracking, advertising identifiers, usage metrics, or crash uploads and sends none of them to the maintainer. Operating-system/runtime-vendor diagnostics are disclosed separately below.
- **No ConsensFlow account or cloud service:** the maintainer does not operate a backend that receives project data, prompts, terminal output, credentials, or machine identifiers.
- **Local storage:** ConsensFlow 4 stores its board, host, and application configuration locally, by default under `~/.consensflow4/` (`%USERPROFILE%\.consensflow4\` on Windows). Small window-layout preferences are stored separately in the embedded webview storage managed by the operating system.
- **User-directed networking only:** network use is limited to the coding-agent tools the user chooses to run, SSH machines the user configures, and explicitly requested or optional release/update checks described below. Microsoft Store builds do not perform application update-feed checks.

Except for the user-directed operations and platform-vendor runtime diagnostics described in this policy, ConsensFlow-authored code will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

## Information Stored Locally

Depending on how the application is used, the local ConsensFlow home folder can contain:

- **Project and board data:** project names and filesystem paths, tasks, messages, worker/member state, project settings, and the SQLite board database.
- **Session and launch data:** coding-agent launch directories, command lines, working directories, conversation/session identifiers, logs, and terminal output needed to operate or resume sessions.
- **Machine configuration:** user-provided machine labels, SSH target strings, remote home paths, run modes, remote host metadata, and local host runtime files.
- **Update and release metadata:** update preferences, downloaded or staged release files, signatures, hashes, and runtime copies.
- **Browser data:** if you turn on ConsensFlow's own browser use, the CF4 browser (your installed Google Chrome, with a profile of its own) keeps its cookies, saved logins, and history under `~/.consensflow4/browser/host-profile`. It never uses your personal Chrome profile. Downloads and the browser runtime are stored next to it.
- **Diagnostic logs:** local host/window error logs needed for troubleshooting.

Separately, the embedded webview stores local window-layout choices using `cf4.layout.*` keys in browser `localStorage`, non-Store builds keep a per-session dismissed-update banner marker (`cf4.updates.dismissedVersion`) in `sessionStorage`, and the operating system webview runtime manages ordinary webview cache/profile data.

These records can include personal or sensitive information because users control what they type, paste, open, or ask coding agents to process. Examples can include account names, hostnames, project paths, source code, prompts, model responses, or secrets accidentally typed into a terminal. ConsensFlow 4 does not upload this information to the maintainer.

The same kind of board, session, machine, release, and diagnostic data can be created under `.consensflow4` on a remote machine when the user explicitly installs or connects to a remote ConsensFlow host there.

### The CF4 browser

The CF4 browser of a computer is shared by all projects of its ConsensFlow host. Agents get only the tabs they opened, with the logins you made in that browser, and never your own tabs. To let them in, you switch on remote debugging in that browser yourself, and answer Chrome's question each time it starts, and again when you choose Connect. Only then does Chrome open a debugging port, and it accepts connections from this computer alone. Other programs that run as your user could still read the browser's profile or see its window.

ConsensFlow's own computer use leaves the windows of the CF4 browser out of what desktop agents can see. Two cases are not covered: the CF4 browser of another ConsensFlow home folder on the same computer, and a Chrome that restarted itself, for example after an update.

**Stop** closes the CF4 browser and keeps its logins. **Clear** also deletes its profile with everything in it.

Embedded-webview storage is separate from the board folder because the platform webview controls it. On Windows it is normally `%LOCALAPPDATA%\dev.ngvoicu.consensflow4\EBWebView` for direct GitHub installs (`setup.exe` / portable), or `%LOCALAPPDATA%\Packages\<PackageFamilyName>\LocalCache\Local\dev.ngvoicu.consensflow4\EBWebView` for Microsoft Store MSIX installs (preserved across Store updates and removed automatically on uninstall); on macOS it is the app-specific WKWebView website-data store managed by the operating system. It stores layout preferences and webview cache/profile data locally; it is not a telemetry channel.

## How Information Is Used

Locally stored information is used only to provide the application's functions: rendering the coordination board, launching and resuming coding-agent terminals, managing user-configured remote machines, verifying or installing requested releases/updates, preserving user interface layout, and troubleshooting local failures. ConsensFlow 4 does not use local project or terminal data for advertising, profiling, sale, or maintainer-operated model training. Third-party coding-agent vendors may have their own model-training or data-use terms for traffic those tools send.

## Information ConsensFlow 4 Does Not Collect

ConsensFlow 4 does not collect or transmit to the maintainer:

- telemetry, analytics, feature-usage events, or behavioral profiles;
- crash reports or crash dumps;
- source code, project files, prompts, model conversations, terminal output, or task/board contents;
- passwords, SSH private keys, coding-agent credentials, cookies, or authentication tokens;
- advertising identifiers or cross-application tracking identifiers.

ConsensFlow 4 also does not read or copy coding-agent credential/configuration folders as part of its own operation. The coding-agent programs themselves may read their own configuration because the user chose to install, log into, and run those programs.

## Network Activity

ConsensFlow 4 has no maintainer-operated network service and opens no inbound TCP server port for remote access. Local desktop-to-host communication uses a Unix domain socket or Windows named pipe. Network activity falls into the following categories:

| Feature | Network peer | What can be transmitted | User control |
|---|---|---|---|
| Third-party coding-agent CLIs | Services selected by the installed tools and their vendors | Whatever prompts, files, context, account credentials, or model traffic those tools send under the user's own configuration. ConsensFlow 4 does not operate or proxy those services. | The user chooses which CLIs to install, authenticate, configure, launch, and stop. Their vendors' privacy policies apply. |
| SSH Remote Machines | SSH hosts explicitly entered by the user | SSH authentication and encrypted traffic needed to probe, install, update, control, and relay a ConsensFlow host on that machine. Project or terminal data can be processed on the remote machine when the user runs work there. | Remote machines are added, selected, updated, or removed only by the user. SSH keys, agents, passwords, and server policies are controlled by the user and the remote system. |
| Signed release downloads | GitHub Releases (`github.com`) | When the user explicitly installs or updates a remote host, the desktop can download the signed host archive and manifest before verifying and uploading it over SSH. The request includes a product/version user agent and ordinary IP/TLS connection metadata necessarily processed by GitHub/CDN infrastructure. | The download happens only as part of the requested install/update operation. Archives are verified locally with the pinned Ed25519 release key and SHA-256 manifest. |
| Application update checks | GitHub-hosted signed feeds or release assets (`raw.githubusercontent.com` / `github.com`) | Non-Store desktop builds can use read-only HTTPS requests to check signed update metadata and, when accepted, download an update. These requests do not include board contents, project files, account identifiers, or tracking identifiers, but ordinary IP/TLS connection metadata is necessarily visible to the hosting provider. | Microsoft Store MSIX builds make zero application update-feed requests because Microsoft Store manages updates. Non-Store update behavior is configured directly in the application's Updates dialog (`README.md`). |
| Store or GitHub app distribution | Microsoft Store or GitHub, depending on where the user downloads the app | Downloading, installing, and updating the application package is handled by the selected distribution platform under its own privacy policy. | The user chooses the distribution channel. ConsensFlow 4 adds no extra telemetry channel to either one. |

No category above sends information to the maintainer. Third-party network operators can necessarily observe the connection metadata required to provide their service (for example IP address, timestamp, TLS endpoint, and requested URL). Their use of that data is governed by their own privacy policies.

## Platform Runtime Components

ConsensFlow-authored code contains no telemetry or crash-upload client. Platform components can nevertheless have their own operating-system-level diagnostic behavior:

- On Windows, the embedded Microsoft Edge WebView2 runtime is Microsoft software. Microsoft documents that WebView2 can collect required or optional runtime diagnostic and crash data, governed by the Windows diagnostic-data settings. See [Data and privacy in WebView2](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/data-privacy). That data is sent to Microsoft under the user's operating-system settings, not to the ConsensFlow maintainer.
- On macOS, WKWebView and operating-system crash/diagnostic services are Apple platform components governed by the user's macOS privacy and analytics settings.
- The third-party coding-agent CLIs are independent programs installed and configured by the user. Their network use and privacy behavior are governed by their own vendors' policies, not by this policy.

ConsensFlow 4 does not control, receive, inspect, or forward platform-vendor diagnostic data.

## Sharing and Disclosure

Because ConsensFlow 4 does not collect application telemetry or upload user data to the maintainer, there is no ConsensFlow user-data store to sell, share, mine, or disclose.

Information associated with use can leave the machine through these recipient categories:

- coding-agent vendors or services, when the user runs those tools (the traffic is transmitted by the tools, not proxied by ConsensFlow 4);
- SSH remote machines explicitly configured by the user;
- GitHub release/update infrastructure, for the user-initiated or optional operations described above;
- Microsoft Store or GitHub distribution infrastructure, when the user downloads, installs, or updates the application;
- operating-system or embedded-runtime vendors, which can process platform diagnostic data as described in the previous section.

The maintainer is not a recipient in any of those categories.

If a user posts to the public [GitHub Issues](https://github.com/ngvoicu/consensflow-4/issues) tracker, the posted text and attachments are processed by GitHub and are publicly visible. Do not include passwords, private keys, tokens, confidential source code, or other secrets in issues or logs attached to issues.

## Retention, Access, Correction, and Deletion

Local data is retained until the user deletes or overwrites it; there is no independent retention by the maintainer. Because the maintainer does not have a copy of the local board or configuration, access and deletion are under the user's direct control:

- On macOS/Linux, inspect or delete `~/.consensflow4/`.
- On Windows, inspect or delete `%USERPROFILE%\.consensflow4\`.
- If `CONSENSFLOW4_HOME` or a candidate build folder was configured, inspect or delete that folder instead.
- On a remote machine, inspect or delete the remote `.consensflow4` folder using that machine's normal user permissions.
- To reset webview layout preferences and cache, remove the app-specific embedded-webview storage: `%LOCALAPPDATA%\dev.ngvoicu.consensflow4\EBWebView` on unpackaged Windows installs, `%LOCALAPPDATA%\Packages\<PackageFamilyName>\LocalCache\Local\dev.ngvoicu.consensflow4\EBWebView` on Microsoft Store MSIX installs (also cleared automatically on uninstall), or the app-specific WKWebView website-data store on macOS. This does not remove board or task data in `.consensflow4`.

Uninstalling the application may not remove the board folder because it is user data rather than program code. Delete it manually only when the stored board, sessions, machine profiles, and logs are no longer needed. Closing or uninstalling the local app does not delete data stored on remote machines.

Users can correct locally stored machine labels and settings through the application interface or by editing/removing the relevant local configuration while the application is stopped. Because the maintainer does not receive this data, no remote access request is needed.

## Security

ConsensFlow 4 relies on the operating system's user-account and filesystem permissions to protect local data. Release archives use HTTPS transport, Ed25519 manifest signatures, and SHA-256 integrity checks where applicable. SSH connections are protected by the SSH protocol and the user's own SSH authentication configuration.

No security mechanism is absolute. Users should protect accounts with strong authentication, keep operating systems and coding-agent tools up to date, avoid typing secrets into terminals, and use full-disk encryption where appropriate.

## Changes to This Policy

This policy is maintained in the public ConsensFlow 4 repository. The effective date is updated when material changes are made. The Microsoft Store listing points at the current version of this document.

## Contact

Questions about this privacy policy can be filed at [https://github.com/ngvoicu/consensflow-4/issues](https://github.com/ngvoicu/consensflow-4/issues). The issue tracker is public; do not include secrets or confidential information.
