//! Staged zero-interruption remote host updates (`RM-12`).
//!
//! When a connected remote host runs an older compatible version, stages the new verified release
//! into `~/.consensflow4/releases/<new>/` while agents continue working, then activates it once
//! idle (zero active turns) or immediately when explicitly confirmed by the user. When protocol
//! ranges do not overlap, keeps remote agents untouched and surfaces exact `installed / running /
//! wanted` versions so the user can choose to stage & update explicitly.

use std::time::Duration;

use cf_proto::{negotiate_protocol, HostRequest, HostResponse, UpdateBlocker, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};

use crate::bootstrap::{
    powershell_encoded_command, run_ssh_command, stage_release_over_ssh, BootstrapError, RemoteProbe, RemoteShell,
    SshRunOptions,
};
use crate::release::ReleaseSource;
use crate::session::{HelloOptions, HostHelloInfo, HostSession};
use crate::ssh::SshConfig;

/// Assessed update state for a connected or probed remote host (`RM-12`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdatePlan {
    UpToDate {
        version: String,
    },
    /// Protocol ranges overlap: the UI keeps working normally while the new release is staged.
    CompatibleUpdate {
        running_version: String,
        wanted_version: String,
        active_turns: usize,
        ready_to_activate_now: bool,
    },
    /// Protocol ranges do NOT overlap: agents remain untouched until user explicitly confirms update.
    Incompatible {
        installed_version: Option<String>,
        running_version: String,
        wanted_version: String,
        running_min_protocol: u32,
        running_max_protocol: u32,
        wanted_min_protocol: u32,
        wanted_max_protocol: u32,
    },
}

/// Evaluates whether a remote host is up-to-date, eligible for a compatible staged update,
/// or protocol-incompatible (`RM-12`).
pub fn assess_update(
    hello: &HostHelloInfo,
    wanted_version: &str,
    client_min: u32,
    client_max: u32,
    active_turns: usize,
) -> UpdatePlan {
    let compatible = negotiate_protocol(client_min, client_max, hello.min_protocol, hello.max_protocol).is_some();
    if !compatible {
        return UpdatePlan::Incompatible {
            installed_version: Some(hello.host_version.clone()),
            running_version: hello.host_version.clone(),
            wanted_version: wanted_version.to_owned(),
            running_min_protocol: hello.min_protocol,
            running_max_protocol: hello.max_protocol,
            wanted_min_protocol: client_min,
            wanted_max_protocol: client_max,
        };
    }
    if hello.host_version == wanted_version {
        return UpdatePlan::UpToDate { version: hello.host_version.clone() };
    }
    UpdatePlan::CompatibleUpdate {
        running_version: hello.host_version.clone(),
        wanted_version: wanted_version.to_owned(),
        active_turns,
        ready_to_activate_now: active_turns == 0,
    }
}

/// The capability a host advertises in `Hello` when it answers `HostRequest::UpdateReadiness`.
pub const UPDATE_READINESS_CAPABILITY: &str = "update-readiness";

/// How long the local host is given to say what a restart would cut.
const READINESS_TIMEOUT: Duration = Duration::from_secs(10);

/// What the local host says a restart of it would cut now (`UPD-17`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUpdateReadiness {
    /// The host advertises `"update-readiness"`; a host from before (`v4.0.0-alpha.6`) does not,
    /// and is not asked.
    pub supported: bool,
    /// Why the host's answer is not known, when it was asked and did not give one.
    pub error: Option<String>,
    /// `blockers.len()`: every terminal not at rest.
    pub active_turns: usize,
    pub blockers: Vec<UpdateBlocker>,
    pub open_projects: Vec<String>,
}

impl LocalUpdateReadiness {
    /// Whether the counts are the host's own answer: only then may zero mean "nothing to cut".
    pub fn known(&self) -> bool {
        self.supported && self.error.is_none()
    }
}

/// Assesses an update of the local host (`UPD-17`): asks it what a restart would cut when it
/// advertises `"update-readiness"`, and plans with that. A host that cannot say (from before
/// the capability, or whose answer failed) is never taken to be ready to activate now; the
/// plan is otherwise as [`assess_update`] makes it.
pub async fn assess_local_host_update(
    session: &HostSession,
    hello: &HostHelloInfo,
    wanted_version: &str,
    client_min: u32,
    client_max: u32,
) -> (UpdatePlan, LocalUpdateReadiness) {
    let mut readiness = LocalUpdateReadiness {
        supported: hello.capabilities.iter().any(|c| c == UPDATE_READINESS_CAPABILITY),
        ..LocalUpdateReadiness::default()
    };
    if readiness.supported {
        match session.request_timeout(HostRequest::UpdateReadiness, READINESS_TIMEOUT).await {
            Ok(HostResponse::UpdateReadiness { active_turns, blockers, open_projects }) => {
                readiness.active_turns = usize::try_from(active_turns).unwrap_or(usize::MAX).max(blockers.len());
                readiness.blockers = blockers;
                readiness.open_projects = open_projects;
            }
            Ok(HostResponse::Error { code, message }) => readiness.error = Some(format!("{code}: {message}")),
            Ok(other) => readiness.error = Some(format!("unexpected answer {other:?}")),
            Err(e) => readiness.error = Some(e.to_string()),
        }
    }
    let mut plan = assess_update(hello, wanted_version, client_min, client_max, readiness.active_turns);
    if let UpdatePlan::CompatibleUpdate { ready_to_activate_now, .. } = &mut plan {
        *ready_to_activate_now &= readiness.known();
    }
    (plan, readiness)
}

/// Builds the remote shell command for `cf-host stage-activate` with `--expect-version`.
fn stage_activate_remote_command(probe_os: &str, version: &str, custom_home: Option<&str>) -> String {
    if probe_os == "windows" {
        let home_expr = match custom_home {
            Some(h) => format!("'{}'", h.replace('\'', "''")),
            None => "Join-Path $env:USERPROFILE '.consensflow4'".to_owned(),
        };
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $h = {home_expr}\n\
             $d = Join-Path $h 'releases\\{version}'\n\
             & (Join-Path $d 'cf-host.exe') @('stage-activate', '--from', $d, '--home', $h, '--timeout-secs', '5', '--expect-version', '{version}')\n\
             if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n"
        );
        powershell_encoded_command(&script)
    } else {
        let home_expr = match custom_home {
            Some(h) => format!("'{}'", h.replace('\'', "'\\''")),
            None => "\"$HOME/.consensflow4\"".to_owned(),
        };
        format!(
            "h={home_expr}; \"$h/releases/{version}/cf-host\" stage-activate --from \"$h/releases/{version}\" --home \"$h\" --timeout-secs 5 --expect-version '{version}'"
        )
    }
}

/// Verifies that the reconnected remote host after `stage-activate` is running
/// `expected_version` and rotated its `boot_id` whenever `previous_boot_id` was known (`RM-12`).
pub fn verify_remote_activation(
    info: &HostHelloInfo,
    expected_version: &str,
    previous_boot_id: Option<&str>,
) -> Result<(), BootstrapError> {
    crate::service::verify_activation_hello(info, expected_version, previous_boot_id)
        .map_err(BootstrapError::RemoteCommand)
}

/// Activates a previously staged release on `ssh_target` via `cf-host stage-activate --from ...`,
/// reconnects over SSH, and verifies the new `boot_id` and `host_version` (`RM-12`).
pub async fn activate_staged_remote_release(
    ssh_target: &str,
    probe: &RemoteProbe,
    version: &str,
    previous_boot_id: Option<&str>,
    ssh_opts: SshRunOptions<'_>,
) -> Result<HostHelloInfo, BootstrapError> {
    if !version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) || version.is_empty() {
        return Err(BootstrapError::RemoteCommand(format!("invalid release version {version:?}")));
    }
    let custom_home = ssh_opts.remote_home.map(str::trim).filter(|s| !s.is_empty());
    let cmd = stage_activate_remote_command(&probe.os, version, custom_home);
    let _ = run_ssh_command(ssh_target, &cmd, None, ssh_opts.extra_env, ssh_opts.batch_mode)?;

    let relay_cmd = match (probe.os.as_str(), probe.shell, custom_home) {
        ("windows", RemoteShell::CmdExe, Some(h)) => format!(r#""{h}\current\cf4.exe" --socket "{h}\host.sock" relay"#),
        ("windows", RemoteShell::CmdExe, None) => r#""%USERPROFILE%\.consensflow4\current\cf4.exe" relay"#.to_owned(),
        ("windows", _, Some(h)) => format!(
            r#"& '{}\current\cf4.exe' --socket '{}\host.sock' relay"#,
            h.replace('\'', "''"),
            h.replace('\'', "''")
        ),
        ("windows", _, None) => r#"& "$env:USERPROFILE\.consensflow4\current\cf4.exe" relay"#.to_owned(),
        (_, _, Some(h)) => {
            let q = h.replace('\'', "'\\''");
            format!("'{q}/current/cf4' --socket '{q}/host.sock' relay")
        }
        (_, _, None) => r#""$HOME/.consensflow4/current/cf4" relay"#.to_owned(),
    };
    let mut ssh_cfg = SshConfig::for_relay(ssh_target, relay_cmd);
    ssh_cfg.batch_mode = ssh_opts.batch_mode;
    ssh_cfg.extra_env = ssh_opts.extra_env.to_vec();
    let (_session, info) = HostSession::connect_ssh(&ssh_cfg, HelloOptions::remote_desktop("updater")).await?;
    verify_remote_activation(&info, version, previous_boot_id)?;
    Ok(info)
}

/// Convenience helper: stages a verified release and immediately activates it (for idle
/// auto-activation or explicit user-confirmed update, `RM-12`).
pub async fn stage_and_activate_remote(
    ssh_target: &str,
    probe: &RemoteProbe,
    source: &ReleaseSource,
    version: &str,
    previous_boot_id: Option<&str>,
    public_keys_raw: Option<&[Vec<u8>]>,
    ssh_opts: SshRunOptions<'_>,
) -> Result<HostHelloInfo, BootstrapError> {
    let _ = stage_release_over_ssh(ssh_target, probe, source, version, public_keys_raw, ssh_opts).await?;
    activate_staged_remote_release(ssh_target, probe, version, previous_boot_id, ssh_opts).await
}

/// Default wanted protocol window of this client build.
pub const CLIENT_PROTOCOL_RANGE: (u32, u32) = (MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hello(version: &str, min_p: u32, max_p: u32) -> HostHelloInfo {
        HostHelloInfo {
            protocol_version: max_p,
            min_protocol: min_p,
            max_protocol: max_p,
            host_id: "h1".into(),
            boot_id: "b1".into(),
            host_version: version.into(),
            host_pid: 42,
            os: "linux".into(),
            arch: "x86_64".into(),
            hostname: "devbox".into(),
            home_dir: "/home/dev".into(),
            path_sep: "/".into(),
            capabilities: vec![],
            max_frame_bytes: 1_048_576,
        }
    }

    /// A host on the other end of an in-memory stream that answers `Hello` with `hello` and
    /// `UpdateReadiness` with `readiness`, and counts the readiness questions it was asked.
    async fn fake_host(
        hello: HostHelloInfo,
        readiness: HostResponse,
    ) -> (HostSession, HostHelloInfo, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

        use crate::server::WireFrame;

        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let counter = std::sync::Arc::clone(&asked);
        tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(theirs);
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(WireFrame::Request { id, req }) = serde_json::from_str::<WireFrame>(&line) else {
                    continue;
                };
                let res = match req {
                    HostRequest::Hello { .. } => hello.to_response(),
                    HostRequest::UpdateReadiness => {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        readiness.clone()
                    }
                    _ => HostResponse::Ok,
                };
                let mut out = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                out.push('\n');
                if write.write_all(out.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let (session, info) = HostSession::from_stream(ours, HelloOptions::local("updater-test")).await.unwrap();
        (session, info, asked)
    }

    fn blocker(member: &str, reason: &str) -> UpdateBlocker {
        UpdateBlocker {
            project_slug: "demo".into(),
            project_name: "Demo".into(),
            member: member.into(),
            task: Some("T-1".into()),
            reason: reason.into(),
        }
    }

    #[tokio::test]
    async fn local_assessment_asks_a_capable_host_and_plans_with_its_blockers() {
        let mut hello = sample_hello("4.0.0-alpha.6", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        hello.capabilities = vec!["range-negotiation".into(), UPDATE_READINESS_CAPABILITY.into()];
        let busy = HostResponse::UpdateReadiness {
            active_turns: 1,
            blockers: vec![blocker("w1", "turn in progress")],
            open_projects: vec!["demo".into()],
        };
        let (session, info, asked) = fake_host(hello, busy).await;
        let (min, max) = CLIENT_PROTOCOL_RANGE;
        let (plan, ready) = assess_local_host_update(&session, &info, "4.0.0-alpha.7", min, max).await;
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(ready.supported && ready.known(), "{ready:?}");
        assert_eq!(ready.active_turns, 1);
        assert_eq!(ready.blockers, vec![blocker("w1", "turn in progress")]);
        assert_eq!(ready.open_projects, vec!["demo".to_owned()]);
        assert!(
            matches!(plan, UpdatePlan::CompatibleUpdate { active_turns: 1, ready_to_activate_now: false, .. }),
            "{plan:?}"
        );

        // The same host idle: ready now.
        let mut hello = sample_hello("4.0.0-alpha.6", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        hello.capabilities = vec![UPDATE_READINESS_CAPABILITY.into()];
        let idle = HostResponse::UpdateReadiness { active_turns: 0, blockers: Vec::new(), open_projects: Vec::new() };
        let (session, info, _) = fake_host(hello, idle).await;
        let (plan, ready) = assess_local_host_update(&session, &info, "4.0.0-alpha.7", min, max).await;
        assert!(ready.known() && ready.active_turns == 0, "{ready:?}");
        assert!(matches!(plan, UpdatePlan::CompatibleUpdate { ready_to_activate_now: true, .. }), "{plan:?}");
    }

    #[tokio::test]
    async fn local_assessment_of_an_alpha_6_host_without_the_capability_never_asks_and_is_not_ready() {
        let hello = sample_hello("4.0.0-alpha.6", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        assert!(!hello.capabilities.iter().any(|c| c == UPDATE_READINESS_CAPABILITY));
        // Were it asked, it would say it is idle: it must not be asked, nor taken to be idle.
        let idle = HostResponse::UpdateReadiness { active_turns: 0, blockers: Vec::new(), open_projects: Vec::new() };
        let (session, info, asked) = fake_host(hello, idle).await;
        let (min, max) = CLIENT_PROTOCOL_RANGE;
        let (plan, ready) = assess_local_host_update(&session, &info, "4.0.0-alpha.7", min, max).await;
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!ready.supported && !ready.known() && ready.error.is_none(), "{ready:?}");
        assert_eq!(
            plan,
            UpdatePlan::CompatibleUpdate {
                running_version: "4.0.0-alpha.6".into(),
                wanted_version: "4.0.0-alpha.7".into(),
                active_turns: 0,
                ready_to_activate_now: false,
            }
        );

        // A capable host whose answer fails is not taken to be idle either.
        let mut hello = sample_hello("4.0.0-alpha.7", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        hello.capabilities = vec![UPDATE_READINESS_CAPABILITY.into()];
        let failed = HostResponse::Error { code: "board-failed".into(), message: "store gone".into() };
        let (session, info, _) = fake_host(hello, failed).await;
        let (plan, ready) = assess_local_host_update(&session, &info, "4.0.0-alpha.8", min, max).await;
        assert!(ready.supported && !ready.known(), "{ready:?}");
        assert_eq!(ready.error.as_deref(), Some("board-failed: store gone"));
        assert!(matches!(plan, UpdatePlan::CompatibleUpdate { ready_to_activate_now: false, .. }), "{plan:?}");
    }

    #[test]
    fn assess_update_distinguishes_up_to_date_compatible_staged_and_incompatible() {
        let up = assess_update(&sample_hello("4.0.0-alpha.2", 15, 16), "4.0.0-alpha.2", 15, 16, 0);
        assert!(matches!(up, UpdatePlan::UpToDate { .. }));

        // Compatible older version while 2 agents are active: stage now, defer activation.
        let busy = assess_update(&sample_hello("4.0.0-alpha.1", 15, 15), "4.0.0-alpha.2", 15, 16, 2);
        assert_eq!(
            busy,
            UpdatePlan::CompatibleUpdate {
                running_version: "4.0.0-alpha.1".into(),
                wanted_version: "4.0.0-alpha.2".into(),
                active_turns: 2,
                ready_to_activate_now: false,
            }
        );

        // Compatible older version when idle: ready to activate automatically.
        let idle = assess_update(&sample_hello("4.0.0-alpha.1", 15, 15), "4.0.0-alpha.2", 15, 16, 0);
        assert!(matches!(idle, UpdatePlan::CompatibleUpdate { ready_to_activate_now: true, .. }));

        // Incompatible protocol ranges: reports exact running & wanted versions without stopping agents.
        let incompat = assess_update(&sample_hello("4.0.0-alpha.0", 13, 14), "4.0.0-alpha.2", 15, 16, 1);
        assert!(matches!(incompat, UpdatePlan::Incompatible { running_max_protocol: 14, wanted_min_protocol: 15, .. }));
    }

    #[test]
    fn verify_remote_activation_enforces_expected_version_and_boot_rotation() {
        // Fresh boot running the wrong version must fail with no prior boot ID.
        let mut wrong = sample_hello("4.0.0-alpha.38", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        wrong.boot_id = "boot-fresh".into();
        let err = verify_remote_activation(&wrong, "4.0.0-alpha.39", None).unwrap_err();
        assert!(err.to_string().contains("4.0.0-alpha.38") && err.to_string().contains("4.0.0-alpha.39"), "{err}");

        // Fresh boot running the wrong version must also fail when boot ID rotated.
        let err = verify_remote_activation(&wrong, "4.0.0-alpha.39", Some("boot-old")).unwrap_err();
        assert!(err.to_string().contains("4.0.0-alpha.38"), "{err}");

        // Matching version without boot rotation must fail when prior boot ID was known.
        let mut unrotated = sample_hello("4.0.0-alpha.39", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        unrotated.boot_id = "boot-old".into();
        let err = verify_remote_activation(&unrotated, "4.0.0-alpha.39", Some("boot-old")).unwrap_err();
        assert!(err.to_string().contains("did not rotate"), "{err}");

        // Matching version with no prior boot ID succeeds.
        assert!(verify_remote_activation(&unrotated, "4.0.0-alpha.39", None).is_ok());

        // Matching version with rotated boot ID succeeds.
        let mut rotated = sample_hello("4.0.0-alpha.39", MIN_PROTOCOL_VERSION, PROTOCOL_VERSION);
        rotated.boot_id = "boot-new".into();
        assert!(verify_remote_activation(&rotated, "4.0.0-alpha.39", Some("boot-old")).is_ok());

        // Remote stage-activate commands pass `--expect-version` on both Unix and Windows.
        let posix_cmd = stage_activate_remote_command("linux", "4.0.0-alpha.39", None);
        assert!(posix_cmd.contains("--expect-version '4.0.0-alpha.39'"), "{posix_cmd}");
        let win_cmd = stage_activate_remote_command("windows", "4.0.0-alpha.39", Some(r"C:\cf"));
        assert!(win_cmd.starts_with("powershell -NoProfile -EncodedCommand "), "{win_cmd}");
    }
}
