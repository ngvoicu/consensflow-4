//! Multi-machine registry, Windows runtime staging, and SSH bootstrap/update helpers (`RM-13`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_host::bootstrap::{
    bootstrap_remote, powershell_encoded_command, probe_remote, run_ssh_command, stage_release_over_ssh,
    write_one_shot_askpass_script, BootstrapProgress, BootstrapReport, RemoteProbe, RemoteShell, SshRunOptions,
};
use cf_host::machines::{slug_for_machine, MachineProfile, MachineRegistry, MachineRunMode};
use cf_host::release::{decode_public_key_bytes, ReleaseSource, DEFAULT_RELEASES_BASE_URL};
use cf_host::session::{HelloOptions, HostHelloInfo, HostSession};
use cf_host::updater::stage_and_activate_remote;
use cf_proto::{HostRequest, HostResponse, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
use serde::Serialize;

static ASKPASS_SEQ: AtomicU64 = AtomicU64::new(1);

/// Snapshot of local & saved remote machines returned to the UI (`RM-13`, `RM-14`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachinesState {
    pub active_machine_id: String,
    pub connection_gen: u64,
    pub app_version: String,
    pub min_protocol: u32,
    pub max_protocol: u32,
    pub machines: Vec<MachineProfile>,
}

/// Reachability status of the local machine's `cf-host` without spawning it (`RM-13`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHostStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub version: Option<String>,
}

/// Returned after a 4-stage Install A remote bootstrap succeeds (`RM-11`, `RM-13`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallMachineOutcome {
    pub profile: MachineProfile,
    pub report: BootstrapReport,
}

/// Returned after staging or activating a remote host update (`RM-12`, `RM-13`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateHostOutcome {
    pub machine_id: String,
    pub staged_dir: Option<String>,
    pub activated_version: Option<String>,
    pub boot_id: Option<String>,
}

/// RAII cleanup guard for ephemeral `SSH_ASKPASS` temp directories.
pub struct AskpassGuard {
    dir: PathBuf,
}

impl Drop for AskpassGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Prepared ephemeral SSH prompt env vars + RAII temp-dir cleanup guard.
pub struct PreparedAskpass {
    pub env_vars: Vec<(String, String)>,
    pub _guard: Option<AskpassGuard>,
    pub batch_mode: bool,
}

/// Prepares optional one-shot `SSH_ASKPASS` environment variables deleted on drop.
/// Never passes `StrictHostKeyChecking=no` (`RM-11`).
pub fn prepare_askpass(reply: Option<&str>) -> Result<PreparedAskpass, String> {
    let Some(text) = reply.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(PreparedAskpass { env_vars: Vec::new(), _guard: None, batch_mode: true });
    };
    let seq = ASKPASS_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("cf4-askpass-{}-{seq}", std::process::id()));
    let env_vars =
        write_one_shot_askpass_script(&dir, text).map_err(|e| format!("could not create SSH prompt helper: {e}"))?;
    Ok(PreparedAskpass { env_vars, _guard: Some(AskpassGuard { dir }), batch_mode: false })
}

/// Builds a `MachinesState` snapshot from disk.
pub fn snapshot_machines(cf_home: Option<&Path>, active_machine_id: &str, connection_gen: u64) -> MachinesState {
    let machines =
        cf_home.and_then(|home| MachineRegistry::load(home).ok()).map(|reg| reg.machines).unwrap_or_default();
    MachinesState {
        active_machine_id: active_machine_id.to_owned(),
        connection_gen,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        min_protocol: MIN_PROTOCOL_VERSION,
        max_protocol: PROTOCOL_VERSION,
        machines,
    }
}

/// Whether ambient env overrides of the release trust (`CF4_RELEASE_PUBLIC_KEY`,
/// `CF4_HOST_RELEASES_DIR`) are honored. Only debug, test and `test-door` builds take them; a
/// shipped release build always trusts the pinned keys and the official release feed.
pub(crate) fn allow_test_release_overrides() -> bool {
    cfg!(any(debug_assertions, test, feature = "test-door"))
}

/// Resolves where host release bundles come from: `CF4_HOST_RELEASES_DIR` when test overrides
/// are allowed (see [`allow_test_release_overrides`]), otherwise the official GitHub Releases feed.
pub fn release_source(env: &Env) -> ReleaseSource {
    if allow_test_release_overrides() {
        ReleaseSource::from_env(env)
    } else {
        ReleaseSource::HttpsBaseUrl(DEFAULT_RELEASES_BASE_URL.to_owned())
    }
}

/// Resolves the Ed25519 release verifying public key. When test overrides are allowed:
/// 1. Explicit `CF4_RELEASE_PUBLIC_KEY` env override if set.
/// 2. `None` when `CF4_HOST_RELEASES_DIR` points at a local dev directory (which carries its own `public.key`).
///
/// Otherwise (and always in release builds without `test-door`) the pinned official key
/// (`DEFAULT_RELEASE_PUBLIC_KEY_B64`).
pub fn release_public_key(env: &Env) -> Result<Option<Vec<u8>>, String> {
    if allow_test_release_overrides() {
        if let Some(raw) = env.text("CF4_RELEASE_PUBLIC_KEY") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return decode_public_key_bytes(trimmed.as_bytes())
                    .map(Some)
                    .map_err(|e| format!("invalid CF4_RELEASE_PUBLIC_KEY: {e}"));
            }
        }
        if env.path("CF4_HOST_RELEASES_DIR").is_some_and(|p| !p.as_os_str().is_empty()) {
            return Ok(None);
        }
    }
    decode_public_key_bytes(cf_host::release::DEFAULT_RELEASE_PUBLIC_KEY_B64.as_bytes())
        .map(Some)
        .map_err(|e| format!("invalid embedded release public key: {e}"))
}

/// Records the latest `Hello` metadata for a saved remote machine in `machines.json`.
pub fn record_machine_seen(cf_home: &Path, machine_id: &str, hello: &HostHelloInfo) {
    let Ok(mut reg) = MachineRegistry::load(cf_home) else {
        return;
    };
    let Some(profile) = reg.find_mut(machine_id) else {
        return;
    };
    if !hello.host_id.is_empty() {
        profile.last_host_id = Some(hello.host_id.clone());
    }
    if !hello.os.is_empty() {
        profile.last_os = Some(hello.os.clone());
    }
    if !hello.arch.is_empty() {
        profile.last_arch = Some(hello.arch.clone());
    }
    profile.last_seen_ms = Some(i64::try_from(SystemClock.now_ms()).unwrap_or(i64::MAX));
    let _ = reg.save(cf_home);
}

/// Copies the local `cf-host` binary (and sibling runtime binaries/ConPTY DLLs) into
/// `<cf_home>/runtime/` so installer overwrites on Windows never conflict with a running
/// `cf-host.exe` (`RM-13`).
pub fn stage_runtime_copy(program: &Path, runtime_dir: &Path) -> PathBuf {
    let Some(src_dir) = program.parent() else {
        return program.to_path_buf();
    };
    let Some(file_name) = program.file_name() else {
        return program.to_path_buf();
    };
    if std::fs::create_dir_all(runtime_dir).is_err() {
        return program.to_path_buf();
    }
    let staged_host = runtime_dir.join(file_name);
    let siblings = [
        file_name.to_string_lossy().into_owned(),
        format!("cf4{}", std::env::consts::EXE_SUFFIX),
        "conpty.dll".to_owned(),
        "OpenConsole.exe".to_owned(),
        "OpenConsole-LICENSE.txt".to_owned(),
    ];
    for name in &siblings {
        let src = src_dir.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = runtime_dir.join(name);
        let unchanged = match (std::fs::metadata(&src), std::fs::metadata(&dst)) {
            (Ok(s), Ok(d)) => s.len() == d.len() && s.modified().ok() == d.modified().ok(),
            _ => false,
        };
        if !unchanged {
            // If `dst` is currently locked by a running host, keep using the existing staged copy.
            let _ = std::fs::copy(&src, &dst);
        }
    }
    if staged_host.is_file() {
        staged_host
    } else {
        program.to_path_buf()
    }
}

/// Stages local `cf-host` outside the installer overwrite zone on Windows; returns `program` as-is elsewhere.
pub fn local_host_launch_path(program: &Path, cf_home: Option<&Path>) -> PathBuf {
    if !cfg!(windows) {
        return program.to_path_buf();
    }
    let Some(home) = cf_home else {
        return program.to_path_buf();
    };
    stage_runtime_copy(program, &home.join("runtime"))
}

/// Checks whether the local host answers on `socket` without auto-spawning it.
pub async fn check_local_host_status(socket: &Path) -> LocalHostStatus {
    match HostSession::connect_local_any(socket, HelloOptions::local("window-status")).await {
        Ok((_session, HostResponse::Hello { host_pid, host_version, .. })) => {
            LocalHostStatus { running: true, pid: Some(host_pid), version: Some(host_version) }
        }
        Ok((_session, _)) => LocalHostStatus { running: true, pid: None, version: None },
        Err(_) => LocalHostStatus { running: false, pid: None, version: None },
    }
}

/// Cleanly asks the local host on `socket` to shut down (for tray/menu/settings "Stop host").
pub async fn stop_local_host(socket: &Path) -> Result<bool, String> {
    let Ok((session, _)) = HostSession::connect_local_any(socket, HelloOptions::local("window-stop")).await else {
        return Ok(false);
    };
    match session.request(HostRequest::Shutdown).await {
        Ok(HostResponse::Ok) | Err(_) => Ok(true),
        Ok(HostResponse::Error { message, .. }) => Err(message),
        Ok(other) => Err(format!("unexpected shutdown response: {other:?}")),
    }
}

/// Probes a remote SSH target for OS, CPU arch, shell, and installed releases.
pub async fn probe_remote_target(ssh_target: String, askpass_reply: Option<String>) -> Result<RemoteProbe, String> {
    tokio::task::spawn_blocking(move || {
        let askpass = prepare_askpass(askpass_reply.as_deref())?;
        probe_remote(&ssh_target, &askpass.env_vars, askpass.batch_mode).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("probe task failed: {e}"))?
}

fn shell_label(shell: RemoteShell) -> String {
    match shell {
        RemoteShell::PosixSh => "posix".to_owned(),
        RemoteShell::PowerShell => "powershell".to_owned(),
        RemoteShell::CmdExe => "cmd".to_owned(),
    }
}

/// Optional parameters for `install_and_save_machine`.
pub struct InstallMachineArgs {
    pub label: String,
    pub ssh_target: String,
    pub run_mode: MachineRunMode,
    pub askpass_reply: Option<String>,
    pub remote_home: Option<String>,
    pub register_service: bool,
}

/// Runs the 4-stage Install A remote bootstrapper and persists the resulting profile in `machines.json`.
pub async fn install_and_save_machine(
    cf_home: PathBuf,
    env: Env,
    args: InstallMachineArgs,
    on_progress: impl FnMut(BootstrapProgress),
) -> Result<InstallMachineOutcome, String> {
    let askpass = prepare_askpass(args.askpass_reply.as_deref())?;
    let source = release_source(&env);
    let pub_key = release_public_key(&env)?;
    let version = env!("CARGO_PKG_VERSION");
    let custom_home = args.remote_home.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ssh_opts = SshRunOptions {
        extra_env: &askpass.env_vars,
        batch_mode: askpass.batch_mode,
        remote_home: custom_home,
        register_service: args.register_service,
    };
    let report =
        bootstrap_remote(&args.ssh_target, args.run_mode, &source, version, pub_key.as_deref(), ssh_opts, on_progress)
            .await
            .map_err(|e| e.to_string())?;

    let display_label =
        if args.label.trim().is_empty() { args.ssh_target.trim().to_owned() } else { args.label.trim().to_owned() };
    let mut reg = MachineRegistry::load(&cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let base_id = slug_for_machine(&display_label);
    let id = unique_machine_id(&reg, &base_id, &args.ssh_target);
    let profile = MachineProfile {
        id,
        label: display_label,
        ssh_target: args.ssh_target.trim().to_owned(),
        remote_home: custom_home.map(str::to_owned),
        remote_cf4: None,
        remote_shell: Some(shell_label(report.probe.shell)),
        run_mode: args.run_mode,
        last_host_id: Some(report.host_id.clone()),
        last_os: Some(report.probe.os.clone()),
        last_arch: Some(report.probe.arch.clone()),
        last_seen_ms: Some(i64::try_from(SystemClock.now_ms()).unwrap_or(i64::MAX)),
    };
    reg.upsert(profile.clone()).map_err(|e| format!("invalid machine profile: {e}"))?;
    reg.save(&cf_home).map_err(|e| format!("could not save machines.json: {e}"))?;
    Ok(InstallMachineOutcome { profile, report })
}

/// Registers an already-installed remote SSH machine in `machines.json`.
pub fn register_existing_machine(
    cf_home: &Path,
    label: &str,
    ssh_target: &str,
    run_mode: MachineRunMode,
    remote_cf4: Option<String>,
    probe: Option<RemoteProbe>,
) -> Result<MachineProfile, String> {
    let display_label = if label.trim().is_empty() { ssh_target.trim().to_owned() } else { label.trim().to_owned() };
    let mut reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let base_id = slug_for_machine(&display_label);
    let id = unique_machine_id(&reg, &base_id, ssh_target);
    let profile = MachineProfile {
        id,
        label: display_label,
        ssh_target: ssh_target.trim().to_owned(),
        remote_home: None,
        remote_cf4: remote_cf4.and_then(|s| (!s.trim().is_empty()).then(|| s.trim().to_owned())),
        remote_shell: probe.as_ref().map(|p| shell_label(p.shell)),
        run_mode,
        last_host_id: None,
        last_os: probe.as_ref().map(|p| p.os.clone()),
        last_arch: probe.as_ref().map(|p| p.arch.clone()),
        last_seen_ms: None,
    };
    reg.upsert(profile.clone()).map_err(|e| format!("invalid machine profile: {e}"))?;
    reg.save(cf_home).map_err(|e| format!("could not save machines.json: {e}"))?;
    Ok(profile)
}

/// Stages or stages+activates a signed host release on a saved remote machine (`RM-12`).
pub async fn update_saved_machine(
    cf_home: &Path,
    env: &Env,
    machine_id: &str,
    activate_now: bool,
    previous_boot_id: Option<String>,
    askpass_reply: Option<String>,
) -> Result<UpdateHostOutcome, String> {
    let reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let profile = reg.find(machine_id).ok_or_else(|| format!("unknown machine '{machine_id}'"))?.clone();
    let askpass = prepare_askpass(askpass_reply.as_deref())?;
    let probe = {
        let target = profile.ssh_target.clone();
        let env_clone = askpass.env_vars.clone();
        let batch_mode = askpass.batch_mode;
        tokio::task::spawn_blocking(move || probe_remote(&target, &env_clone, batch_mode))
            .await
            .map_err(|e| format!("probe task failed: {e}"))?
            .map_err(|e| e.to_string())?
    };
    let source = release_source(env);
    let pub_key = release_public_key(env)?;
    let version = env!("CARGO_PKG_VERSION");
    let ssh_opts = SshRunOptions {
        extra_env: &askpass.env_vars,
        batch_mode: askpass.batch_mode,
        remote_home: profile.remote_home.as_deref(),
        register_service: true,
    };
    if activate_now {
        let info = stage_and_activate_remote(
            &profile.ssh_target,
            &probe,
            &source,
            version,
            previous_boot_id.as_deref(),
            pub_key.as_deref(),
            ssh_opts,
        )
        .await
        .map_err(|e| e.to_string())?;
        record_machine_seen(cf_home, &profile.id, &info);
        Ok(UpdateHostOutcome {
            machine_id: profile.id,
            staged_dir: None,
            activated_version: Some(info.host_version),
            boot_id: Some(info.boot_id),
        })
    } else {
        let staged_dir =
            stage_release_over_ssh(&profile.ssh_target, &probe, &source, version, pub_key.as_deref(), ssh_opts)
                .await
                .map_err(|e| e.to_string())?;
        Ok(UpdateHostOutcome {
            machine_id: profile.id,
            staged_dir: Some(staged_dir),
            activated_version: None,
            boot_id: None,
        })
    }
}

/// Switches a saved remote machine between `User` and `Boot` background service modes (`RM-10`, `RM-14`).
pub async fn change_machine_run_mode(
    cf_home: &Path,
    machine_id: &str,
    run_mode: MachineRunMode,
    askpass_reply: Option<String>,
) -> Result<MachineProfile, String> {
    let mut reg = MachineRegistry::load(cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let profile = reg.find(machine_id).ok_or_else(|| format!("unknown machine '{machine_id}'"))?.clone();
    let mode_flag = match run_mode {
        MachineRunMode::User => "user",
        MachineRunMode::Boot => "boot",
    };
    let cmd = if profile.last_os.as_deref() == Some("windows") {
        let home_expr = match profile.remote_home.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(h) => format!("'{}'", h.replace('\'', "''")),
            None => "Join-Path $env:USERPROFILE '.consensflow4'".to_owned(),
        };
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $h = {home_expr}\n\
             & (Join-Path $h 'current\\cf-host.exe') @('service', 'install', '--mode', '{mode_flag}', '--home', $h)\n\
             if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n"
        );
        powershell_encoded_command(&script)
    } else {
        match profile.remote_home.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(h) => {
                let q = h.replace('\'', "'\\''");
                format!("'{q}/current/cf-host' service install --mode {mode_flag} --home '{q}'")
            }
            None => format!(r#""$HOME/.consensflow4/current/cf-host" service install --mode {mode_flag}"#),
        }
    };
    let target = profile.ssh_target.clone();
    tokio::task::spawn_blocking(move || {
        let askpass = prepare_askpass(askpass_reply.as_deref())?;
        run_ssh_command(&target, &cmd, None, &askpass.env_vars, askpass.batch_mode).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("service task failed: {e}"))??;

    if let Some(entry) = reg.find_mut(&profile.id) {
        entry.run_mode = run_mode;
        let updated = entry.clone();
        reg.save(cf_home).map_err(|e| format!("could not save machines.json: {e}"))?;
        Ok(updated)
    } else {
        Err(format!("machine '{}' disappeared while updating", profile.id))
    }
}

fn unique_machine_id(reg: &MachineRegistry, base: &str, ssh_target: &str) -> String {
    if let Some(existing) = reg.machines.iter().find(|m| m.ssh_target == ssh_target.trim()) {
        return existing.id.clone();
    }
    if reg.find(base).is_none() {
        return base.to_owned();
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if reg.find(&candidate).is_none() {
            return candidate;
        }
    }
    format!("{base}-{}", SystemClock.now_ms())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn release_trust_overrides_follow_build_gate() {
        assert!(allow_test_release_overrides(), "test builds take test overrides");
        let pinned = decode_public_key_bytes(cf_host::release::DEFAULT_RELEASE_PUBLIC_KEY_B64.as_bytes()).unwrap();
        let plain = Env::from_pairs(Vec::<(String, String)>::new());
        assert_eq!(release_public_key(&plain).unwrap(), Some(pinned));
        assert!(matches!(release_source(&plain), ReleaseSource::HttpsBaseUrl(u) if u == DEFAULT_RELEASES_BASE_URL));
        let dev = Env::from_pairs([("CF4_HOST_RELEASES_DIR", "/tmp/cf4-dev-releases")]);
        assert_eq!(release_public_key(&dev).unwrap(), None);
        assert!(matches!(release_source(&dev), ReleaseSource::LocalDir(_)));
        let custom = [7u8; 32];
        // base64 of 32 bytes of 0x07
        let keyed = Env::from_pairs([("CF4_RELEASE_PUBLIC_KEY", "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=")]);
        assert_eq!(release_public_key(&keyed).unwrap(), Some(custom.to_vec()));
    }

    #[test]
    fn stage_runtime_copy_duplicates_host_and_siblings_outside_install_dir() {
        let root = std::env::temp_dir().join(format!("cf4-stage-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("install");
        let runtime = root.join("runtime");
        std::fs::create_dir_all(&install).unwrap();
        let host = install.join(format!("cf-host{}", std::env::consts::EXE_SUFFIX));
        let cf4 = install.join(format!("cf4{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&host, b"host-bin").unwrap();
        std::fs::write(&cf4, b"cf4-bin").unwrap();
        std::fs::write(install.join("conpty.dll"), b"dll").unwrap();

        let staged = stage_runtime_copy(&host, &runtime);
        assert_eq!(staged, runtime.join(format!("cf-host{}", std::env::consts::EXE_SUFFIX)));
        assert_eq!(std::fs::read(&staged).unwrap(), b"host-bin");
        assert_eq!(std::fs::read(runtime.join(format!("cf4{}", std::env::consts::EXE_SUFFIX))).unwrap(), b"cf4-bin");
        assert_eq!(std::fs::read(runtime.join("conpty.dll")).unwrap(), b"dll");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn askpass_guard_cleans_up_temp_directory_immediately_on_drop() {
        let dir_path = {
            let askpass = prepare_askpass(Some("yes")).unwrap();
            assert!(!askpass.batch_mode);
            assert!(askpass.env_vars.iter().any(|(k, _)| k == "SSH_ASKPASS"));
            let guard = askpass._guard.expect("guard");
            assert!(guard.dir.is_dir());
            guard.dir.clone()
        };
        assert!(!dir_path.exists());
    }
}
