//! Per-host capability settings (`Browser Use` / `Computer Use`) and 6-harness verification
//! surface (`BCU-07` — Stream A seam).
//!
//! `server.rs` delegates `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, and
//! `HostCapabilitiesVerify` directly here so Stream A owns all local config/surface probing and
//! harness capability planning without editing `server.rs`.

use std::sync::Arc;

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_proto::{
    CapabilityKind, CapabilityMode, HarnessCapabilityRow, HarnessCapabilityState, HarnessEffectiveIntegration,
    HostCapabilitiesSettings, HostCapabilitiesView, HostErrorCode, HostRequest, HostResponse,
};

use crate::board::BoardRuntime;
use crate::server::HostIdentity;

/// Detects whether this host currently lacks an interactive graphical desktop session
/// (e.g., headless Linux with no `DISPLAY`/`WAYLAND_DISPLAY`, Windows Session 0 services, or
/// unattended macOS boot daemon).
pub(crate) fn is_headless(os: &str, env: &Env) -> bool {
    match os {
        "linux" => {
            let has_display = env.text("DISPLAY").is_some_and(|v| !v.trim().is_empty());
            let has_wayland = env.text("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty());
            !(has_display || has_wayland)
        }
        "windows" => {
            if env.text("CF4_RUN_MODE") == Some("boot") {
                return true;
            }
            // Conservative when session hints are absent (e.g. headless SSH or Windows services):
            // treat as interactive only when `SESSIONNAME` explicitly names a Console or RDP session.
            match env.text("SESSIONNAME").map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) => {
                    let lower = name.to_ascii_lowercase();
                    !(lower == "console" || lower.starts_with("rdp-"))
                }
                None => true,
            }
        }
        "macos" => {
            env.text("CF4_RUN_MODE") == Some("boot")
                && env.text("DISPLAY").is_none()
                && env.text("TERM_PROGRAM").is_none()
        }
        _ => true,
    }
}

/// Whether CF4-managed persistent authenticated browser sign-in is in scope for this platform
/// (`m-4556`: local desktop, remote desktop, and headless Linux via interactive remote viewer;
/// conservative on headless Windows/macOS when no interactive desktop session is present).
pub(crate) fn auth_browser_supported(os: &str, headless: bool) -> bool {
    match os {
        "linux" => true,
        "macos" | "windows" => !headless,
        _ => false,
    }
}

/// Builds the fixed 12-row (`6 harnesses × 2 capabilities`) [`HostCapabilitiesView`] from persisted
/// settings and local host metadata. Stream A (`BCU-07`) plugs real read-only config/surface probes
/// into this builder without changing wire types or `server.rs`.
pub(crate) fn build_view(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
    verified_at_ms: Option<u64>,
) -> HostCapabilitiesView {
    let host_platform = format!("{}/{}", identity.os, identity.arch);
    let headless = is_headless(&identity.os, env);
    let machine_label = format!("{} ({host_platform})", identity.hostname);

    let mut rows = Vec::with_capacity(12);
    for meta in cf_harness::all_meta() {
        let installed = crate::found::program(env, meta.program).is_some();
        for capability in CapabilityKind::ALL {
            let chosen = match capability {
                CapabilityKind::BrowserUse => settings.browser_use,
                CapabilityKind::ComputerUse => settings.computer_use,
            };
            let (effective_integration, state, reason, remediation) = if !installed {
                (
                    HarnessEffectiveIntegration::None,
                    HarnessCapabilityState::Unsupported,
                    "harnessNotInstalled".to_owned(),
                    Some(format!("Install {} on this host to enable this harness.", meta.display_name)),
                )
            } else {
                // While Foundation verification/adapter wiring is stubbed, never falsely claim
                // `ConsensFlow` is already effective; report `Native` when native is chosen or
                // `None` when ConsensFlow is chosen pending Stream A (`BCU-07`/`08`) probing.
                let effective = match chosen {
                    CapabilityMode::Native => HarnessEffectiveIntegration::Native,
                    CapabilityMode::ConsensFlow => HarnessEffectiveIntegration::None,
                };
                let reason =
                    if verified_at_ms.is_some() { "probePending".to_owned() } else { "notVerifiedYet".to_owned() };
                (effective, HarnessCapabilityState::Unverified, reason, None)
            };
            rows.push(HarnessCapabilityRow {
                harness: meta.id.to_owned(),
                capability,
                chosen,
                effective_integration,
                machine_label: machine_label.clone(),
                state,
                reason,
                remediation,
                needs_relaunch: false,
                detected_conflicts: Vec::new(),
            });
        }
    }

    HostCapabilitiesView {
        settings,
        rows,
        verified_at_ms,
        host_platform,
        is_headless: headless,
        auth_browser_supported: auth_browser_supported(&identity.os, headless),
    }
}

/// Handles owner-only `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, and
/// `HostCapabilitiesVerify` requests delegated from `server.rs`.
pub(crate) fn handle_request(
    req: HostRequest,
    board: Option<&Arc<BoardRuntime>>,
    identity: &HostIdentity,
    env: &Env,
) -> HostResponse {
    match req {
        HostRequest::HostCapabilitiesGet => {
            let settings = match board {
                Some(board) => match board.host_capabilities_get() {
                    Ok(settings) => settings,
                    Err(err) => {
                        return HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: err.to_string(),
                        };
                    }
                },
                None => HostCapabilitiesSettings::default(),
            };
            HostResponse::HostCapabilities { view: build_view(settings, identity, env, None) }
        }
        HostRequest::HostCapabilitiesSet { browser_use, computer_use } => {
            let Some(board) = board else {
                return HostResponse::Error {
                    code: HostErrorCode::NoBoard.as_str().to_owned(),
                    message: "this host runs no board store for host capability settings".to_owned(),
                };
            };
            let settings = match board.host_capabilities_set(browser_use, computer_use) {
                Ok(settings) => settings,
                Err(err) => {
                    return HostResponse::Error {
                        code: HostErrorCode::BoardFailed.as_str().to_owned(),
                        message: err.to_string(),
                    };
                }
            };
            HostResponse::HostCapabilities { view: build_view(settings, identity, env, None) }
        }
        HostRequest::HostCapabilitiesVerify => {
            let settings = match board {
                Some(board) => match board.host_capabilities_get() {
                    Ok(settings) => settings,
                    Err(err) => {
                        return HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: err.to_string(),
                        };
                    }
                },
                None => HostCapabilitiesSettings::default(),
            };
            let now_ms = SystemClock.now_ms();
            HostResponse::HostCapabilities { view: build_view(settings, identity, env, Some(now_ms)) }
        }
        _ => HostResponse::Error {
            code: HostErrorCode::InvalidFrame.as_str().to_owned(),
            message: "unexpected request routed to host capabilities handler".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_detection_and_twelve_row_fixed_order() {
        let linux_headless = Env::from_pairs([("HOME", "/tmp/h")]);
        assert!(is_headless("linux", &linux_headless));
        assert!(auth_browser_supported("linux", true));
        let linux_x11 = Env::from_pairs([("DISPLAY", ":0")]);
        assert!(!is_headless("linux", &linux_x11));

        // Conservative Windows detection: absent or Services session -> headless + no auth browser.
        let win_empty = Env::from_pairs([("USERPROFILE", r"C:\Users\dev")]);
        assert!(is_headless("windows", &win_empty));
        assert!(!auth_browser_supported("windows", true));
        let win_session0 = Env::from_pairs([("SESSIONNAME", "Services")]);
        assert!(is_headless("windows", &win_session0));
        let win_console = Env::from_pairs([("SESSIONNAME", "Console")]);
        assert!(!is_headless("windows", &win_console));
        assert!(auth_browser_supported("windows", false));
        let win_rdp = Env::from_pairs([("SESSIONNAME", "RDP-Tcp#2")]);
        assert!(!is_headless("windows", &win_rdp));

        let mac_gui = Env::from_pairs([("TERM_PROGRAM", "iTerm.app")]);
        assert!(!is_headless("macos", &mac_gui));
        assert!(auth_browser_supported("macos", false));
        assert!(!auth_browser_supported("macos", true));

        let identity = HostIdentity {
            host_id: "h-1".into(),
            boot_id: "b-1".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            hostname: "studio".into(),
            home_dir: "/Users/test".into(),
            path_sep: "/".into(),
            capabilities: Vec::new(),
            max_frame_bytes: cf_proto::MAX_FRAME_BYTES as u64,
        };
        let view = build_view(HostCapabilitiesSettings::default(), &identity, &linux_headless, None);
        assert_eq!(view.rows.len(), 12);
        assert_eq!(view.host_platform, "macos/aarch64");
        assert!(view.auth_browser_supported);
        let harnesses: Vec<&str> = view.rows.iter().step_by(2).map(|r| r.harness.as_str()).collect();
        assert_eq!(harnesses, ["claude", "codex", "pi", "devin", "muse", "agy"]);
        for pair in view.rows.chunks_exact(2) {
            assert_eq!(pair[0].capability, CapabilityKind::BrowserUse);
            assert_eq!(pair[1].capability, CapabilityKind::ComputerUse);
        }

        // Installed harness on Foundation stub reports Native for chosen=Native and None (never
        // prematurely ConsensFlow) for chosen=ConsensFlow.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let bin_dir = tempfile::tempdir().unwrap();
            let fake_claude = bin_dir.path().join("claude");
            std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            let env_with_claude = Env::from_pairs([("PATH", bin_dir.path().to_string_lossy().as_ref())]);
            let stub_view = build_view(
                HostCapabilitiesSettings {
                    browser_use: CapabilityMode::ConsensFlow,
                    computer_use: CapabilityMode::Native,
                    revision: 1,
                },
                &identity,
                &env_with_claude,
                None,
            );
            let claude_browser = &stub_view.rows[0];
            let claude_computer = &stub_view.rows[1];
            assert_eq!(claude_browser.harness, "claude");
            assert_eq!(claude_browser.state, HarnessCapabilityState::Unverified);
            assert_eq!(claude_browser.effective_integration, HarnessEffectiveIntegration::None);
            assert_eq!(claude_computer.state, HarnessCapabilityState::Unverified);
            assert_eq!(claude_computer.effective_integration, HarnessEffectiveIntegration::Native);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owner_only_requests_advertised_and_capabilities_round_trip_over_ipc() {
        use std::time::Duration;

        use cf_proto::{
            BrowserViewerInputEvent, BROWSER_USE_CAPABILITY, HOST_CAPABILITIES_CAPABILITY, NATIVE_SPECS_CAPABILITY,
        };

        use crate::client::HostClient;
        use crate::server::{persons_alone, HostServer};
        use crate::BoardConfig;

        for req in [
            HostRequest::HostCapabilitiesGet,
            HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::ConsensFlow), computer_use: None },
            HostRequest::HostCapabilitiesVerify,
            HostRequest::BrowserAuthStatus { project_slug: "demo".into() },
            HostRequest::BrowserAuthOpen { project_slug: "demo".into(), url: None },
            HostRequest::BrowserAuthResume { project_slug: "demo".into() },
            HostRequest::BrowserAuthStop { project_slug: "demo".into() },
            HostRequest::BrowserAuthClear { project_slug: "demo".into() },
            HostRequest::BrowserViewerStart { project_slug: "demo".into(), cols: None, rows: None },
            HostRequest::BrowserViewerInput {
                viewer_id: "v-1".into(),
                event: BrowserViewerInputEvent::MouseMove { x: 1, y: 2 },
            },
            HostRequest::BrowserViewerStop { viewer_id: "v-1".into() },
        ] {
            assert!(persons_alone(&req), "must be person-only: {req:?}");
        }

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let cfg = BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let server = Arc::new(HostServer::new(&sock).with_board(cfg));
        let shutdown = server.shutdown_handle();
        let task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (client, hello) = HostClient::connect(&sock, "desktop").await.unwrap();
        let HostResponse::Hello { capabilities, .. } = hello else { panic!("expected Hello") };
        for cap in [HOST_CAPABILITIES_CAPABILITY, BROWSER_USE_CAPABILITY, NATIVE_SPECS_CAPABILITY] {
            assert!(capabilities.iter().any(|c| c == cap), "missing capability {cap}: {capabilities:?}");
        }

        // Get defaults -> Set -> Verify.
        let HostResponse::HostCapabilities { view } = client.request(HostRequest::HostCapabilitiesGet).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings, HostCapabilitiesSettings::default());
        assert_eq!(view.rows.len(), 12);
        assert_eq!(view.verified_at_ms, None);

        let HostResponse::HostCapabilities { view } = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::ConsensFlow),
                computer_use: None,
            })
            .await
            .unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings.browser_use, CapabilityMode::ConsensFlow);
        assert_eq!(view.settings.computer_use, CapabilityMode::Native);
        assert_eq!(view.settings.revision, 1);

        let HostResponse::HostCapabilities { view } =
            client.request(HostRequest::HostCapabilitiesVerify).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert!(view.verified_at_ms.is_some());
        assert_eq!(view.rows.len(), 12);

        // Browser auth/viewer stubs return clean typed HostResponse::Error.
        let auth = client.request(HostRequest::BrowserAuthStatus { project_slug: "demo".into() }).await.unwrap();
        assert!(matches!(auth, HostResponse::Error { ref code, .. } if code == "browser-unavailable"), "{auth:?}");

        // Malformed stored host_capabilities mode returns fixed no-echo HostResponse::Error.
        {
            let conn = rusqlite::Connection::open(tmp.path().join("board.sqlite3")).unwrap();
            conn.execute(
                "UPDATE app_settings SET value = ?1 WHERE key = 'host_capabilities'",
                [r#"{"v":1,"browserUse":"SECRET_MODE_CANARY","computerUse":"native","revision":1}"#],
            )
            .unwrap();
        }
        let malformed_res = client
            .request(HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::Native), computer_use: None })
            .await
            .unwrap();
        match malformed_res {
            HostResponse::Error { message, .. } => {
                assert!(!message.contains("SECRET_MODE_CANARY"), "HostCapabilitiesSet echoed secret mode: {message}");
                assert!(message.contains("browserUse"), "{message}");
            }
            other => panic!("expected HostResponse::Error on malformed mode, got {other:?}"),
        }

        let _ = shutdown.send(true);
        let _ = task.await;
    }
}
