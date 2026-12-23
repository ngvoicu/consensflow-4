//! Live cross-OS remote SSH verification test (`RM-16`).
//!
//! Marked `#[ignore]` so offline `cargo test` / `scripts/check.sh` never touches remote hosts.
//! Run explicitly against any SSH target (Linux Docker container, `zeewin2`, or reverse
//! Windows -> Linux tunnel):
//!
//! ```sh
//! CF4_LIVE_SSH_TARGET=cf4-linux-proof \
//! CF4_LIVE_RELEASES_DIR=/tmp/cf4-linux-proof/releases \
//!   cargo test -p cf-host --test remote_live_proof -- --ignored --nocapture
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use cf_host::bootstrap::{bootstrap_remote, RemoteShell, SshRunOptions};
use cf_host::machines::{MachineProfile, MachineRunMode};
use cf_host::proxy::LocalCliProxy;
use cf_host::release::ReleaseSource;
use cf_host::session::{HelloOptions, HostSession};
use cf_host::ssh::SshConfig;
use cf_proto::{BoardCall, BoardReply, HostEvent, HostRequest, HostResponse, PROTOCOL_VERSION};

#[tokio::test]
#[ignore = "live cross-OS SSH proof (RM-16); set CF4_LIVE_SSH_TARGET to run"]
async fn rm16_live_install_a_fs_login_and_mid_run_ssh_drop() {
    let env = cf_base::env::Env::from_process();
    let target = env.text("CF4_LIVE_SSH_TARGET").expect("set CF4_LIVE_SSH_TARGET").to_owned();
    let skip_install = env.text("CF4_LIVE_SKIP_INSTALL") == Some("1");
    let remote_home = env.text("CF4_LIVE_REMOTE_HOME").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let register_service = env.text("CF4_LIVE_NO_REGISTER") != Some("1");
    let login_harness = env.text("CF4_LIVE_LOGIN_HARNESS").map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let stop_at_end = env.text("CF4_LIVE_STOP_HOST_AT_END") == Some("1");
    let ssh_config_env: Vec<(String, String)> = env
        .text("CF4_SSH_CONFIG")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![("CF4_SSH_CONFIG".to_owned(), s.to_owned())])
        .unwrap_or_default();

    let (relay_cmd, remote_os_hint) = if skip_install {
        let remote_os = env.text("CF4_LIVE_REMOTE_OS").unwrap_or("linux").to_owned();
        let remote_shell = env.text("CF4_LIVE_REMOTE_SHELL").map(str::to_owned);
        let profile = MachineProfile {
            id: "live-proof".into(),
            label: target.clone(),
            ssh_target: target.clone(),
            remote_home: remote_home.clone(),
            remote_cf4: None,
            remote_shell,
            run_mode: MachineRunMode::User,
            last_host_id: None,
            last_os: Some(remote_os.clone()),
            last_arch: None,
            last_seen_ms: None,
        };
        (profile.relay_command(), remote_os)
    } else {
        let releases_dir =
            PathBuf::from(env.text("CF4_LIVE_RELEASES_DIR").expect("set CF4_LIVE_RELEASES_DIR when running Install A"));
        let pub_b64 = std::fs::read_to_string(releases_dir.join("public.key")).expect("read public.key");
        let pub_raw = base64::engine::general_purpose::STANDARD.decode(pub_b64.trim()).expect("decode public.key");
        let version = env!("CARGO_PKG_VERSION");
        let source = ReleaseSource::LocalDir(releases_dir);
        let ssh_opts = SshRunOptions {
            extra_env: &ssh_config_env,
            batch_mode: true,
            remote_home: remote_home.as_deref(),
            register_service,
        };
        let pub_keys = [pub_raw.clone()];
        let report =
            bootstrap_remote(&target, MachineRunMode::User, &source, version, Some(&pub_keys), ssh_opts, |step| {
                eprintln!("[RM-16 Install A] {step:?}");
            })
            .await
            .expect("bootstrap_remote Install A failed");
        eprintln!(
            "[RM-16 PASS 1] Install A succeeded on {} ({}/{}, shell={:?}): host_id={} boot_id={} version={}",
            target,
            report.probe.os,
            report.probe.arch,
            report.probe.shell,
            report.host_id,
            report.boot_id,
            report.host_version
        );
        let profile = MachineProfile {
            id: "live-proof".into(),
            label: target.clone(),
            ssh_target: target.clone(),
            remote_home: remote_home.clone(),
            remote_cf4: None,
            remote_shell: Some(match report.probe.shell {
                RemoteShell::PosixSh => "posix".to_owned(),
                RemoteShell::PowerShell => "powershell".to_owned(),
                RemoteShell::CmdExe => "cmd".to_owned(),
            }),
            run_mode: MachineRunMode::User,
            last_host_id: Some(report.host_id),
            last_os: Some(report.probe.os.clone()),
            last_arch: Some(report.probe.arch),
            last_seen_ms: None,
        };
        (profile.relay_command(), report.probe.os)
    };

    let mut cfg = SshConfig::for_relay(&target, &relay_cmd);
    cfg.extra_env = ssh_config_env.clone();
    let (session, info) = HostSession::connect_ssh(&cfg, HelloOptions::remote_desktop("rm16-live"))
        .await
        .expect("connect_ssh to remote host");
    assert_eq!(info.protocol_version, PROTOCOL_VERSION);
    assert!(!info.host_id.is_empty());
    assert!(!info.boot_id.is_empty());
    assert!(!info.home_dir.is_empty());
    assert_eq!(info.os, remote_os_hint);
    eprintln!(
        "[RM-16 PASS 2] Hello negotiated: os={} arch={} home={} path_sep={} proto={}",
        info.os, info.arch, info.home_dir, info.path_sep, info.protocol_version
    );

    // Step 2: Remote folder browsing RPCs (FsRoots, FsList("~"), FsCheck("~")).
    let HostResponse::FsRoots { home, roots, .. } = session.request(HostRequest::FsRoots).await.expect("FsRoots")
    else {
        panic!("expected FsRoots");
    };
    assert_eq!(home, info.home_dir);
    assert!(!roots.is_empty(), "expected at least one filesystem root on remote host");
    let HostResponse::FsList { path: expanded, entries, error, .. } =
        session.request(HostRequest::FsList { path: "~".into(), cursor: None, limit: Some(50) }).await.expect("FsList")
    else {
        panic!("expected FsList");
    };
    assert!(error.is_none(), "FsList(~) returned error: {error:?}");
    assert_eq!(expanded, info.home_dir, "tilde must expand to remote home_dir, not local home");
    let HostResponse::FsCheck { exists, is_dir, readable, .. } =
        session.request(HostRequest::FsCheck { path: "~".into() }).await.expect("FsCheck")
    else {
        panic!("expected FsCheck");
    };
    assert!(exists && is_dir && readable);
    eprintln!(
        "[RM-16 PASS 3] Remote folder picker RPCs verified: roots={} expanded(~)={} entries={}",
        roots.len(),
        expanded,
        entries.len()
    );

    // Step 3: Optional private in-app harness login PTY check (excluded from board ledger/history).
    if let Some(harness) = login_harness {
        let HostResponse::Board { reply, .. } = session
            .request(HostRequest::Board {
                member: None,
                project: None,
                call: BoardCall::ProjectList,
                session: None,
                op_id: None,
            })
            .await
            .expect("BoardCall::ProjectList before login")
        else {
            panic!("expected HostResponse::Board");
        };
        let BoardReply::Projects { projects: projects_before } = *reply else {
            panic!("expected BoardReply::Projects");
        };
        let HostResponse::PaneSpawned { pane_id: login_pane } = session
            .request(HostRequest::LoginPaneSpawn { harness: harness.clone(), cols: 80, rows: 24 })
            .await
            .expect("LoginPaneSpawn")
        else {
            panic!("expected PaneSpawned for LoginPaneSpawn");
        };
        let _ = session
            .request(HostRequest::PaneAttach { pane_id: login_pane.clone(), since_seq: None })
            .await
            .expect("attach login pane");
        let _ = session.request(HostRequest::PaneKill { pane_id: login_pane.clone() }).await.expect("kill login pane");
        let HostResponse::Board { reply, .. } = session
            .request(HostRequest::Board {
                member: None,
                project: None,
                call: BoardCall::ProjectList,
                session: None,
                op_id: None,
            })
            .await
            .expect("BoardCall::ProjectList after login")
        else {
            panic!("expected HostResponse::Board");
        };
        let BoardReply::Projects { projects: projects_after } = *reply else {
            panic!("expected BoardReply::Projects");
        };
        assert_eq!(projects_before.len(), projects_after.len(), "login PTY must never mutate board projects");
        eprintln!(
            "[RM-16 PASS 4] Private LoginPaneSpawn ({harness}) spawned, attached, killed cleanly with zero board footprint"
        );
    }

    // Step 4: LocalCliProxy multiplexing check on this client machine.
    let proxy_tmp = tempfile::tempdir().expect("proxy tempdir");
    let proxy_sock = proxy_tmp.path().join("proxy.sock");
    let shared = Arc::new(session);
    let proxy = LocalCliProxy::new(&proxy_sock, Arc::clone(&shared));
    let proxy_stop = proxy.shutdown_handle();
    let proxy_task = tokio::spawn(async move {
        let _ = proxy.run().await;
    });
    for _ in 0..50 {
        if cf_host::wire::connect(&proxy_sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (cli_sess, cli_info) = HostSession::connect_local(&proxy_sock, HelloOptions::remote_cli("rm16-proxy-check"))
        .await
        .expect("connect through LocalCliProxy");
    assert_eq!(cli_info.host_id, info.host_id);
    assert!(matches!(cli_sess.request(HostRequest::Ping).await.expect("proxy ping"), HostResponse::Pong));
    cli_sess.close();
    let _ = proxy_stop.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), proxy_task).await;
    eprintln!("[RM-16 PASS 5] LocalCliProxy multiplexed client Ping & Hello verified");

    // Step 5: Spawn live remote shell pane, wait for TICK_1, abruptly drop SSH mid-run, stay
    // disconnected 1.5s, reconnect with incremental since_seq, and verify zero lost ticks through LIVE_PROOF_DONE.
    let (program, args) = if info.os == "windows" {
        (
            "powershell.exe".to_owned(),
            vec![
                "-NoProfile".to_owned(),
                "-Command".to_owned(),
                "1..6 | ForEach-Object { Write-Output ('TICK_' + $_); Start-Sleep -Seconds 1 }; Write-Output 'LIVE_PROOF_DONE'; Start-Sleep -Seconds 1".to_owned(),
            ],
        )
    } else {
        (
            "/bin/sh".to_owned(),
            vec![
                "-c".to_owned(),
                "for i in 1 2 3 4 5 6; do echo TICK_$i; sleep 1; done; echo LIVE_PROOF_DONE; sleep 1".to_owned(),
            ],
        )
    };
    let HostResponse::PaneSpawned { pane_id } = shared
        .request(HostRequest::PaneSpawn {
            program,
            args,
            cwd: info.home_dir.clone(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
        })
        .await
        .expect("PaneSpawn")
    else {
        panic!("expected PaneSpawned");
    };

    let mut events = shared.subscribe();
    let HostResponse::PaneAttached { replay_base64, replay_end_seq, .. } = shared
        .request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None })
        .await
        .expect("PaneAttach initial")
    else {
        panic!("expected PaneAttached");
    };
    let mut collected = base64::engine::general_purpose::STANDARD.decode(&replay_base64).unwrap_or_default();
    let mut shown_up_to = replay_end_seq;

    let tick1_deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while !String::from_utf8_lossy(&collected).contains("TICK_1") && tokio::time::Instant::now() < tick1_deadline {
        if let Ok(Ok(HostEvent::PaneOutput { pane_id: id, data_base64, seq, .. })) =
            tokio::time::timeout(Duration::from_millis(250), events.recv()).await
        {
            if id == pane_id {
                collected.extend(base64::engine::general_purpose::STANDARD.decode(&data_base64).unwrap_or_default());
                shown_up_to = seq;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&collected).contains("TICK_1"),
        "never saw TICK_1 before SSH drop: {:?}",
        String::from_utf8_lossy(&collected)
    );
    eprintln!("[RM-16] Saw TICK_1 at seq={shown_up_to}; abruptly tearing down persistent SSH transport mid-run...");

    // Abruptly terminate persistent SSH transport while remote pane keeps printing TICK_2..TICK_6!
    shared.close();
    drop(events);
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // Reconnect fresh persistent SSH transport and resume incrementally via `since_seq`.
    let mut cfg = SshConfig::for_relay(&target, &relay_cmd);
    cfg.extra_env = ssh_config_env;
    let (reconnected, info2) = HostSession::connect_ssh(&cfg, HelloOptions::remote_desktop("rm16-reconnect"))
        .await
        .expect("reconnect after mid-run SSH drop");
    assert_eq!(info2.host_id, info.host_id, "host_id must match after reconnect");
    assert_eq!(info2.boot_id, info.boot_id, "remote cf-host must stay alive across SSH drop (same boot_id)");

    let mut events2 = reconnected.subscribe();
    let HostResponse::PaneAttached { replay_base64: delta_b64, replay_end_seq: delta_end, .. } = reconnected
        .request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: Some(shown_up_to) })
        .await
        .expect("incremental PaneAttach after reconnect")
    else {
        panic!("expected PaneAttached on incremental resume");
    };
    assert!(delta_end >= shown_up_to, "incremental resume seq must not regress ({delta_end} < {shown_up_to})");
    collected.extend(base64::engine::general_purpose::STANDARD.decode(&delta_b64).unwrap_or_default());

    let done_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !String::from_utf8_lossy(&collected).contains("LIVE_PROOF_DONE")
        && tokio::time::Instant::now() < done_deadline
    {
        if let Ok(Ok(HostEvent::PaneOutput { pane_id: id, data_base64, .. })) =
            tokio::time::timeout(Duration::from_millis(250), events2.recv()).await
        {
            if id == pane_id {
                collected.extend(base64::engine::general_purpose::STANDARD.decode(&data_base64).unwrap_or_default());
            }
        }
    }
    let full_text = String::from_utf8_lossy(&collected);
    for tick in ["TICK_1", "TICK_2", "TICK_3", "TICK_4", "TICK_5", "TICK_6", "LIVE_PROOF_DONE"] {
        assert!(full_text.contains(tick), "missing {tick} across mid-run SSH drop/resume:\n{full_text}");
    }
    eprintln!(
        "[RM-16 PASS 6] Mid-run SSH drop + detached survival + incremental since_seq ({shown_up_to} -> {delta_end}) verified: TICK_1..TICK_6 + LIVE_PROOF_DONE all intact!"
    );

    if stop_at_end {
        let _ = reconnected.request(HostRequest::Shutdown).await;
        eprintln!("[RM-16] Sent clean HostRequest::Shutdown to remote host");
    }
    reconnected.close();
}
