//! Multi-machine registry, Windows runtime staging, and SSH bootstrap/update helpers (`RM-13`).

use std::io::Write as _;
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
/// Otherwise (and always in release builds without `test-door`) every pinned official key in
/// `DEFAULT_TRUSTED_KEYS` (`k1` active + `k2` offline backup, `REL-05`/`REL-15`).
pub fn release_public_keys(env: &Env) -> Result<Option<Vec<Vec<u8>>>, String> {
    if allow_test_release_overrides() {
        if let Some(raw) = env.text("CF4_RELEASE_PUBLIC_KEY") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return decode_public_key_bytes(trimmed.as_bytes())
                    .map(|k| Some(vec![k]))
                    .map_err(|e| format!("invalid CF4_RELEASE_PUBLIC_KEY: {e}"));
            }
        }
        if env.path("CF4_HOST_RELEASES_DIR").is_some_and(|p| !p.as_os_str().is_empty()) {
            return Ok(None);
        }
    }
    cf_host::release::decode_trusted_keys(cf_host::release::DEFAULT_TRUSTED_KEYS)
        .map(Some)
        .map_err(|e| format!("invalid embedded release public keys: {e}"))
}

/// Records the latest `Hello` metadata for a saved remote machine in `machines.json`. A saved
/// host identity is pinned: a `Hello` from another host records nothing, so the next connection
/// refuses it until the person reviews the machine (`BCU-09`).
pub fn record_machine_seen(cf_home: &Path, machine_id: &str, hello: &HostHelloInfo) {
    let Ok(mut reg) = MachineRegistry::load(cf_home) else {
        return;
    };
    let Some(profile) = reg.find_mut(machine_id) else {
        return;
    };
    match profile.last_host_id.as_deref().filter(|pinned| !pinned.is_empty()) {
        Some(pinned) if pinned != hello.host_id => return,
        Some(_) => {}
        None if hello.host_id.is_empty() => {}
        None => profile.last_host_id = Some(hello.host_id.clone()),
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

/// Names of all required files staged next to the host: the host itself first, then every
/// sibling payload it needs at run time.
///
/// The slot hash covers this list in order. Keep scripts/live/test-updater-windows.sh in sync.
fn runtime_file_names(host_file_name: &str) -> Vec<String> {
    vec![
        host_file_name.to_owned(),
        format!("cf4{}", std::env::consts::EXE_SUFFIX),
        "agent-desktop.exe".to_owned(),
        "agent-desktop.manifest.json".to_owned(),
        "THIRD_PARTY_NOTICES.md".to_owned(),
        "conpty.dll".to_owned(),
        "OpenConsole.exe".to_owned(),
        "OpenConsole-LICENSE.txt".to_owned(),
    ]
}

/// Verified source-side metadata for one required file in the staged runtime payload.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RuntimePayloadEntry {
    name: String,
    len: u64,
    sha256: String,
}

/// Sentinel written into a runtime slot only once every required payload file in it was copied.
const RUNTIME_COMPLETE: &str = ".complete";
/// Prefix of a slot being filled; renamed onto the slot when complete.
const RUNTIME_STAGING_PREFIX: &str = ".staging-";
/// Suffix of a slot being removed.
const RUNTIME_PRUNING_SUFFIX: &str = ".pruning";
/// A `.staging-*` folder older than this is a leftover from a crashed launch.
const RUNTIME_STALE_STAGING: std::time::Duration = std::time::Duration::from_secs(10 * 60);

static RUNTIME_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

fn collect_runtime_payload(program: &Path) -> Result<(PathBuf, String, Vec<RuntimePayloadEntry>), String> {
    let src_dir = program.parent().ok_or_else(|| format!("the host program {} has no folder", program.display()))?;
    let host_file_name = program
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("the host program {} has no file name", program.display()))?
        .to_owned();
    let names = runtime_file_names(&host_file_name);
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        let src = src_dir.join(&name);
        let meta = std::fs::metadata(&src)
            .map_err(|why| format!("could not read required runtime file {}: {why}", src.display()))?;
        if !meta.is_file() {
            return Err(format!("required runtime file {} is not a regular file", src.display()));
        }
        let sha256 = cf_host::release::sha256_file(&src)
            .map_err(|why| format!("could not hash required runtime file {}: {why}", src.display()))?;
        entries.push(RuntimePayloadEntry { name, len: meta.len(), sha256 });
    }
    Ok((src_dir.to_path_buf(), host_file_name, entries))
}

fn format_runtime_slot_name(version: &str, payload: &[RuntimePayloadEntry]) -> Result<String, String> {
    use std::fmt::Write as _;

    let mut manifest = String::new();
    for entry in payload {
        let _ = writeln!(&mut manifest, "{}\0{}\0{}", entry.name, entry.len, entry.sha256);
    }
    let digest = cf_host::release::sha256_hex(manifest.as_bytes());
    let rev = digest.get(..12).ok_or_else(|| "short SHA-256 of runtime payload".to_owned())?;
    let mut clean: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let trimmed = clean.trim_start_matches('.').to_owned();
    clean = if trimmed.is_empty() { "unknown".to_owned() } else { trimmed };
    Ok(format!("{clean}-{rev}"))
}

/// The runtime slot for `program` and all required sibling runtime payload files at `version`:
/// `<sanitized-version>-<first 12 hex of the combined payload SHA-256>`, so that any change to
/// the host or any required sibling file produces a fresh slot and never mixes builds.
#[cfg(test)]
pub fn runtime_slot_name(version: &str, program: &Path) -> Result<String, String> {
    let (_src_dir, _host_file_name, payload) = collect_runtime_payload(program)?;
    format_runtime_slot_name(version, &payload)
}

/// Copies the local `cf-host` and all required sibling runtime files into
/// `<runtime_root>/<version>-<rev>/`, so that an installer overwriting the install folder on
/// Windows never meets a running `cf-host.exe`, and one launch never mixes binaries of two builds
/// (`RM-13`, `UPD-15`).
///
/// The slot is filled in a sibling `.staging-*` folder, marked with `.complete`, and renamed into
/// place; an existing slot is reused only when `.complete` and every required payload file match
/// expected presence, byte length, and SHA-256 integrity. Damaged or tampered slots are replaced
/// cleanly. Every missing-file or copy error is returned.
pub fn stage_versioned_runtime_copy(program: &Path, runtime_root: &Path, version: &str) -> Result<PathBuf, String> {
    let (src_dir, file_name, payload) = collect_runtime_payload(program)?;
    let slot = format_runtime_slot_name(version, &payload)?;
    let slot_dir = runtime_root.join(&slot);
    let staged_host = slot_dir.join(&file_name);
    if slot_is_usable(&slot_dir, &payload) {
        return Ok(staged_host);
    }
    std::fs::create_dir_all(runtime_root)
        .map_err(|why| format!("could not create {}: {why}", runtime_root.display()))?;
    let seq = RUNTIME_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = runtime_root.join(format!("{RUNTIME_STAGING_PREFIX}{slot}-{}-{seq}", std::process::id()));
    let filled = fill_runtime_slot(&src_dir, &temp, &payload);
    if let Err(why) = filled {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(why);
    }
    if let Ok(existing_meta) = std::fs::symlink_metadata(&slot_dir) {
        if !slot_is_usable(&slot_dir, &payload) {
            // An incomplete, truncated, missing-file, or tampered slot: move aside and remove it
            // so the freshly staged directory can take its place cleanly.
            let doomed = runtime_root.join(format!("{slot}-{}-{seq}{RUNTIME_PRUNING_SUFFIX}", std::process::id()));
            if std::fs::rename(&slot_dir, &doomed).is_ok() {
                if existing_meta.file_type().is_dir() {
                    let _ = std::fs::remove_dir_all(&doomed);
                } else {
                    let _ = std::fs::remove_file(&doomed);
                }
            } else if existing_meta.file_type().is_dir() {
                let _ = std::fs::remove_dir_all(&slot_dir);
            } else {
                let _ = std::fs::remove_file(&slot_dir);
            }
        }
    }
    match std::fs::rename(&temp, &slot_dir) {
        Ok(()) => Ok(staged_host),
        Err(why) => {
            let _ = std::fs::remove_dir_all(&temp);
            if slot_is_usable(&slot_dir, &payload) {
                // Another launch completed the same slot first.
                Ok(staged_host)
            } else {
                Err(format!("could not move the staged host into {}: {why}", slot_dir.display()))
            }
        }
    }
}

fn slot_is_usable(slot_dir: &Path, payload: &[RuntimePayloadEntry]) -> bool {
    if !std::fs::symlink_metadata(slot_dir).is_ok_and(|meta| meta.file_type().is_dir()) {
        return false;
    }
    if !std::fs::symlink_metadata(slot_dir.join(RUNTIME_COMPLETE)).is_ok_and(|meta| meta.file_type().is_file()) {
        return false;
    }
    payload.iter().all(|entry| {
        let staged = slot_dir.join(&entry.name);
        let Ok(meta) = std::fs::symlink_metadata(&staged) else {
            return false;
        };
        if !meta.file_type().is_file() || meta.len() != entry.len {
            return false;
        }
        cf_host::release::sha256_file(&staged).ok().as_deref() == Some(entry.sha256.as_str())
    })
}

fn fill_runtime_slot(src_dir: &Path, temp: &Path, payload: &[RuntimePayloadEntry]) -> Result<(), String> {
    std::fs::create_dir(temp).map_err(|why| format!("could not create {}: {why}", temp.display()))?;
    for entry in payload {
        let src = src_dir.join(&entry.name);
        let dst = temp.join(&entry.name);
        std::fs::copy(&src, &dst)
            .map_err(|why| format!("could not copy {} to {}: {why}", src.display(), dst.display()))?;
    }
    let sentinel = temp.join(RUNTIME_COMPLETE);
    std::fs::write(&sentinel, b"").map_err(|why| format!("could not write {}: {why}", sentinel.display()))?;
    Ok(())
}

/// Removes completed runtime slots other than `keep_slot`, earlier `.pruning` folders, and
/// `.staging-*` leftovers older than ten minutes. A slot still in use (a running older
/// `cf-host.exe` holds it on Windows) fails the rename and is left for a later launch. Folders
/// that are none of these are never touched. Returns how many folders were removed.
pub fn prune_old_runtime_dirs(runtime_root: &Path, keep_slot: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(runtime_root) else {
        return 0;
    };
    let mut pruned = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if name == keep_slot {
            continue;
        }
        if name.ends_with(RUNTIME_PRUNING_SUFFIX) {
            if std::fs::remove_dir_all(&path).is_ok() {
                pruned += 1;
            }
            continue;
        }
        let removable = if name.starts_with(RUNTIME_STAGING_PREFIX) {
            entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= RUNTIME_STALE_STAGING)
        } else {
            path.join(RUNTIME_COMPLETE).is_file()
        };
        if !removable {
            continue;
        }
        let doomed = runtime_root.join(format!("{name}{RUNTIME_PRUNING_SUFFIX}"));
        if std::fs::rename(&path, &doomed).is_ok() && std::fs::remove_dir_all(&doomed).is_ok() {
            pruned += 1;
        }
    }
    pruned
}

/// The program to start the local host from. On Windows (including Microsoft Store MSIX, so
/// `AppxManifest.xml` stays at a single `<Application>` for WACK #77 while unpackaged external
/// harness CLIs invoke `cf4.exe` outside `WindowsApps`) it is a versioned copy under
/// `<cf_home>/runtime/`, and older copies are pruned; elsewhere it is `program` itself.
pub fn local_host_launch_path(program: &Path, cf_home: Option<&Path>) -> Result<PathBuf, String> {
    if !cfg!(windows) {
        return Ok(program.to_path_buf());
    }
    let Some(home) = cf_home else {
        return Ok(program.to_path_buf());
    };
    stage_for_launch(program, &home.join("runtime"), env!("CARGO_PKG_VERSION"))
}

fn stage_for_launch(program: &Path, runtime_root: &Path, version: &str) -> Result<PathBuf, String> {
    let staged = stage_versioned_runtime_copy(program, runtime_root, version)?;
    if let Some(slot) = staged.parent().and_then(|dir| dir.file_name()).and_then(|name| name.to_str()) {
        let pruned = prune_old_runtime_dirs(runtime_root, slot);
        if pruned > 0 {
            let _ = writeln!(
                std::io::stderr(),
                "consensflow4: pruned {pruned} old host runtime folder(s) in {}",
                runtime_root.display()
            );
        }
    }
    Ok(staged)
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
    let pub_keys = release_public_keys(&env)?;
    let version = env!("CARGO_PKG_VERSION");
    let custom_home = args.remote_home.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let ssh_opts = SshRunOptions {
        extra_env: &askpass.env_vars,
        batch_mode: askpass.batch_mode,
        remote_home: custom_home,
        register_service: args.register_service,
    };
    let report =
        bootstrap_remote(&args.ssh_target, args.run_mode, &source, version, pub_keys.as_deref(), ssh_opts, on_progress)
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
    let pub_keys = release_public_keys(env)?;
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
            pub_keys.as_deref(),
            ssh_opts,
        )
        .await
        .map_err(|e| e.to_string())?;
        finalize_remote_activation(cf_home, &profile.id, &info, version, previous_boot_id.as_deref())
    } else {
        let staged_dir =
            stage_release_over_ssh(&profile.ssh_target, &probe, &source, version, pub_keys.as_deref(), ssh_opts)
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

/// Verifies the reconnected remote host matches `expected_version` (and rotated `boot_id` when
/// `previous_boot_id` was known) before recording the machine as seen and reporting success.
fn finalize_remote_activation(
    cf_home: &Path,
    machine_id: &str,
    info: &HostHelloInfo,
    expected_version: &str,
    previous_boot_id: Option<&str>,
) -> Result<UpdateHostOutcome, String> {
    cf_host::service::verify_activation_hello(info, expected_version, previous_boot_id)?;
    record_machine_seen(cf_home, machine_id, info);
    Ok(UpdateHostOutcome {
        machine_id: machine_id.to_owned(),
        staged_dir: None,
        activated_version: Some(info.host_version.clone()),
        boot_id: Some(info.boot_id.clone()),
    })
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
        let pinned = cf_host::release::decode_trusted_keys(cf_host::release::DEFAULT_TRUSTED_KEYS).unwrap();
        assert_eq!(pinned.len(), 2);
        let plain = Env::from_pairs(Vec::<(String, String)>::new());
        assert_eq!(release_public_keys(&plain).unwrap(), Some(pinned));
        assert!(matches!(release_source(&plain), ReleaseSource::HttpsBaseUrl(u) if u == DEFAULT_RELEASES_BASE_URL));
        let dev = Env::from_pairs([("CF4_HOST_RELEASES_DIR", "/tmp/cf4-dev-releases")]);
        assert_eq!(release_public_keys(&dev).unwrap(), None);
        assert!(matches!(release_source(&dev), ReleaseSource::LocalDir(_)));
        let custom = [7u8; 32];
        // base64 of 32 bytes of 0x07
        let keyed = Env::from_pairs([("CF4_RELEASE_PUBLIC_KEY", "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=")]);
        assert_eq!(release_public_keys(&keyed).unwrap(), Some(vec![custom.to_vec()]));
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let dir = std::env::temp_dir().join(format!(
                "cf4-runtime-test-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake_install(root: &Path, host_bytes: &[u8]) -> PathBuf {
        let install = root.join("install");
        std::fs::create_dir_all(&install).unwrap();
        let host = install.join(format!("cf-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&host, host_bytes).unwrap();
        std::fs::write(install.join(format!("cf4{}", std::env::consts::EXE_SUFFIX)), b"cf4-bin").unwrap();
        std::fs::write(install.join("agent-desktop.exe"), b"ad-bin").unwrap();
        std::fs::write(install.join("agent-desktop.manifest.json"), b"ad-manifest").unwrap();
        std::fs::write(install.join("THIRD_PARTY_NOTICES.md"), b"notices").unwrap();
        std::fs::write(install.join("conpty.dll"), b"dll").unwrap();
        std::fs::write(install.join("OpenConsole.exe"), b"oc").unwrap();
        std::fs::write(install.join("OpenConsole-LICENSE.txt"), b"lic").unwrap();
        host
    }

    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn runtime_slot_name_is_sanitized_version_and_twelve_hex_of_the_program() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let name = runtime_slot_name("4.0.0-alpha.6+build/7", &host).unwrap();
        let (version, rev) = name.rsplit_once('-').unwrap();
        assert_eq!(version, "4.0.0-alpha.6_build_7");
        assert_eq!(rev.len(), 12);
        assert!(rev.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(runtime_slot_name("..", &host).unwrap(), format!("unknown-{rev}"));
        assert!(runtime_slot_name("4.0.0", &tmp.path().join("missing")).is_err());
    }

    #[test]
    fn stage_versioned_runtime_copy_fills_a_complete_slot_and_reuses_it() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");

        let staged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        let slot = staged.parent().unwrap().to_path_buf();
        let slot_name = runtime_slot_name("4.0.0", &host).unwrap();
        assert_eq!(slot, runtime.join(&slot_name));
        assert_eq!(staged, slot.join(format!("cf-host{}", std::env::consts::EXE_SUFFIX)));
        assert_eq!(std::fs::read(&staged).unwrap(), b"host-bin");
        let mut expected = vec![
            ".complete".to_owned(),
            "OpenConsole-LICENSE.txt".to_owned(),
            "OpenConsole.exe".to_owned(),
            format!("cf-host{}", std::env::consts::EXE_SUFFIX),
            format!("cf4{}", std::env::consts::EXE_SUFFIX),
            "agent-desktop.exe".to_owned(),
            "agent-desktop.manifest.json".to_owned(),
            "THIRD_PARTY_NOTICES.md".to_owned(),
            "conpty.dll".to_owned(),
        ];
        expected.sort();
        assert_eq!(dir_names(&slot), expected);
        assert_eq!(dir_names(&runtime), vec![slot_name.clone()], "no staging folder left behind");

        // Second call: the slot is used as it is, not rebuilt.
        std::fs::write(slot.join("marker"), b"kept").unwrap();
        let again = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_eq!(again, staged);
        assert!(slot.join("marker").is_file(), "a complete slot is not rewritten");

        // A rebuild of the same version gets its own slot.
        std::fs::write(&host, b"host-bin-rebuilt").unwrap();
        let rebuilt = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_ne!(rebuilt.parent().unwrap(), slot);
        assert_eq!(std::fs::read(&rebuilt).unwrap(), b"host-bin-rebuilt");
        assert_eq!(std::fs::read(&staged).unwrap(), b"host-bin", "the older slot is untouched");
    }

    #[test]
    fn stage_versioned_runtime_copy_replaces_a_slot_without_its_sentinel() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        let slot = runtime.join(runtime_slot_name("4.0.0", &host).unwrap());
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("conpty.dll"), b"old-dll").unwrap();

        let staged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert!(slot.join(".complete").is_file());
        assert_eq!(std::fs::read(slot.join("conpty.dll")).unwrap(), b"dll");
        assert_eq!(std::fs::read(&staged).unwrap(), b"host-bin");
    }

    #[test]
    fn runtime_slot_name_changes_when_any_secondary_payload_file_changes() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        let initial_slot = runtime_slot_name("4.0.0", &host).unwrap();
        let first = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();

        // Replacing cf4 with different bytes of the exact same length must change the slot ID
        // and stage into a fresh slot without mutating the earlier slot.
        let cf4_name = format!("cf4{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(host.with_file_name(&cf4_name), b"cf4-NEW").unwrap();
        let cf4_slot = runtime_slot_name("4.0.0", &host).unwrap();
        assert_ne!(cf4_slot, initial_slot, "changing cf4 must produce a distinct slot ID");
        let second = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_ne!(second.parent().unwrap(), first.parent().unwrap());
        assert_eq!(std::fs::read(first.with_file_name(&cf4_name)).unwrap(), b"cf4-bin");
        assert_eq!(std::fs::read(second.with_file_name(&cf4_name)).unwrap(), b"cf4-NEW");

        let mut previous = cf4_slot;
        for file in [
            "agent-desktop.exe",
            "agent-desktop.manifest.json",
            "THIRD_PARTY_NOTICES.md",
            "conpty.dll",
            "OpenConsole.exe",
            "OpenConsole-LICENSE.txt",
        ] {
            let path = host.with_file_name(file);
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[0] ^= 1;
            std::fs::write(path, bytes).unwrap();
            let slot = runtime_slot_name("4.0.0", &host).unwrap();
            assert_ne!(slot, previous, "changing {file} must produce a distinct slot ID");
            previous = slot;
        }
    }

    #[test]
    fn format_runtime_slot_name_matches_windows_updater_e2e_slot_sha12_vector() {
        let entry = |name: &str, bytes: &[u8]| RuntimePayloadEntry {
            name: name.to_owned(),
            len: bytes.len() as u64,
            sha256: cf_host::release::sha256_hex(bytes),
        };
        let base = vec![
            entry("cf-host.exe", b"host-bin"),
            entry("cf4.exe", b"cf4-bin"),
            entry("agent-desktop.exe", b"ad-bin"),
            entry("agent-desktop.manifest.json", b"ad-manifest"),
            entry("THIRD_PARTY_NOTICES.md", b"notices"),
            entry("conpty.dll", b"dll"),
            entry("OpenConsole.exe", b"oc"),
            entry("OpenConsole-LICENSE.txt", b"lic"),
        ];
        assert_eq!(format_runtime_slot_name("4.0.0", &base).unwrap(), "4.0.0-9bca7bf67194");

        let mut overlaid = base;
        overlaid[0] = entry("cf-host.exe", b"host-binoverlay\n");
        assert_eq!(format_runtime_slot_name("4.0.0", &overlaid).unwrap(), "4.0.0-5c2948d6812d");
    }

    #[test]
    fn stage_versioned_runtime_copy_fails_closed_when_required_secondary_file_is_missing() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        let cf4_name = format!("cf4{}", std::env::consts::EXE_SUFFIX);
        std::fs::remove_file(host.with_file_name(&cf4_name)).unwrap();

        let slot_err = runtime_slot_name("4.0.0", &host).unwrap_err();
        assert!(slot_err.contains(&cf4_name), "{slot_err}");
        let stage_err = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap_err();
        assert!(stage_err.contains(&cf4_name), "{stage_err}");
        assert!(!runtime.exists(), "missing required payload must not create a runtime slot");
    }

    #[test]
    fn stage_versioned_runtime_copy_restages_when_secondary_staged_file_is_deleted_truncated_or_tampered() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        let cf4_name = format!("cf4{}", std::env::consts::EXE_SUFFIX);

        let staged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        let slot = staged.parent().unwrap().to_path_buf();
        let slot_name = slot.file_name().unwrap().to_string_lossy().into_owned();
        assert!(slot.join(".complete").is_file());

        // 1. Delete secondary staged file (`cf4`) while `.complete` stays intact.
        std::fs::write(slot.join("stale-marker"), b"old").unwrap();
        std::fs::remove_file(slot.join(&cf4_name)).unwrap();
        let restaged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_eq!(restaged, staged);
        assert_eq!(std::fs::read(slot.join(&cf4_name)).unwrap(), b"cf4-bin");
        assert!(!slot.join("stale-marker").exists(), "damaged slot must be replaced cleanly");
        assert_eq!(dir_names(&runtime), vec![slot_name.clone()], "no staging or pruning leftovers");

        // 2. Truncate secondary staged file (`conpty.dll`) while `.complete` stays intact.
        std::fs::write(slot.join("conpty.dll"), b"d").unwrap();
        let restaged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_eq!(restaged, staged);
        assert_eq!(std::fs::read(slot.join("conpty.dll")).unwrap(), b"dll");
        assert_eq!(dir_names(&runtime), vec![slot_name.clone()]);

        // 3. Same-length byte tampering of secondary staged file (`cf4`) while `.complete` stays intact.
        std::fs::write(slot.join(&cf4_name), b"BAD-BIN").unwrap();
        assert_eq!(std::fs::metadata(slot.join(&cf4_name)).unwrap().len(), b"cf4-bin".len() as u64);
        let restaged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_eq!(restaged, staged);
        assert_eq!(std::fs::read(slot.join(&cf4_name)).unwrap(), b"cf4-bin");
        assert_eq!(dir_names(&runtime), vec![slot_name.clone()]);

        // 4. Same-length byte tampering of `OpenConsole-LICENSE.txt` while `.complete` stays intact.
        std::fs::write(slot.join("OpenConsole-LICENSE.txt"), b"XXX").unwrap();
        let restaged = stage_versioned_runtime_copy(&host, &runtime, "4.0.0").unwrap();
        assert_eq!(restaged, staged);
        assert_eq!(std::fs::read(slot.join("OpenConsole-LICENSE.txt")).unwrap(), b"lic");
        assert_eq!(dir_names(&runtime), vec![slot_name]);
    }

    #[cfg(unix)]
    #[test]
    fn stage_versioned_runtime_copy_returns_the_error_and_leaves_no_staging_folder() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = stage_versioned_runtime_copy(&host, &runtime, "4.0.0");
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        let why = result.unwrap_err();
        assert!(why.contains("could not create"), "{why}");
        assert!(dir_names(&runtime).is_empty(), "{:?}", dir_names(&runtime));

        // An unreadable sibling fails the copy, and the half-filled staging folder is removed.
        std::fs::set_permissions(host.with_file_name("conpty.dll"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = stage_versioned_runtime_copy(&host, &runtime, "4.0.0");
        std::fs::set_permissions(host.with_file_name("conpty.dll"), std::fs::Permissions::from_mode(0o644)).unwrap();
        if let Err(why) = result {
            assert!(why.contains("conpty.dll"), "{why}");
            assert!(dir_names(&runtime).is_empty(), "{:?}", dir_names(&runtime));
        } // (running as root reads the file anyway)
    }

    #[test]
    fn prune_old_runtime_dirs_removes_only_completed_old_slots_and_leftovers() {
        let tmp = TempRoot::new();
        let runtime = tmp.path().join("runtime");
        for (name, complete) in [
            ("4.0.0-aaaaaaaaaaaa", true),
            ("4.0.1-bbbbbbbbbbbb", true),
            ("4.0.2-cccccccccccc", true),
            ("my-own-folder", false),
            ("old.pruning", false),
            (".staging-4.0.3-dddddddddddd-1-1", false),
        ] {
            std::fs::create_dir_all(runtime.join(name)).unwrap();
            std::fs::write(runtime.join(name).join("file"), b"x").unwrap();
            if complete {
                std::fs::write(runtime.join(name).join(".complete"), b"").unwrap();
            }
        }
        std::fs::write(runtime.join("cf-host.exe"), b"legacy flat file").unwrap();

        let pruned = prune_old_runtime_dirs(&runtime, "4.0.2-cccccccccccc");
        assert_eq!(pruned, 3);
        assert_eq!(
            dir_names(&runtime),
            vec![".staging-4.0.3-dddddddddddd-1-1", "4.0.2-cccccccccccc", "cf-host.exe", "my-own-folder"],
            "a fresh staging folder, the kept slot, files and foreign folders stay"
        );
        assert_eq!(prune_old_runtime_dirs(&tmp.path().join("missing"), "x"), 0);
    }

    #[test]
    fn stage_for_launch_stages_then_prunes_older_slots() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let runtime = tmp.path().join("runtime");
        let old = stage_versioned_runtime_copy(&host, &runtime, "3.9.0").unwrap();
        let staged = stage_for_launch(&host, &runtime, "4.0.0").unwrap();
        assert!(staged.is_file());
        assert!(!old.exists(), "the older slot is pruned");
        assert_eq!(dir_names(&runtime), vec![runtime_slot_name("4.0.0", &host).unwrap()]);
    }

    #[test]
    fn local_host_launch_path_leaves_homeless_and_non_windows_launches_alone() {
        let tmp = TempRoot::new();
        let host = fake_install(tmp.path(), b"host-bin");
        let home = tmp.path().join("home");
        assert_eq!(local_host_launch_path(&host, None).unwrap(), host);
        assert!(!home.join("runtime").exists());
        if !cfg!(windows) {
            assert_eq!(local_host_launch_path(&host, Some(&home)).unwrap(), host);
            assert!(!home.join("runtime").exists());
        }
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

    #[test]
    fn finalize_remote_activation_rejects_wrong_version_and_unrotated_boot_id() {
        let tmp = TempRoot::new();
        let cf_home = tmp.path();
        let profile = register_existing_machine(cf_home, "devbox", "dev@box", MachineRunMode::User, None, None)
            .expect("register machine");
        let make_hello = |version: &str, boot_id: &str| HostHelloInfo {
            protocol_version: PROTOCOL_VERSION,
            min_protocol: MIN_PROTOCOL_VERSION,
            max_protocol: PROTOCOL_VERSION,
            host_id: "host-1".into(),
            boot_id: boot_id.into(),
            host_version: version.into(),
            host_pid: 99,
            os: "linux".into(),
            arch: "x86_64".into(),
            hostname: "devbox".into(),
            home_dir: "/home/dev".into(),
            path_sep: "/".into(),
            capabilities: Vec::new(),
            max_frame_bytes: 1_048_576,
        };

        // Wrong-version fresh boot without prior boot ID must fail and never record seen.
        let wrong_no_prior = finalize_remote_activation(
            cf_home,
            &profile.id,
            &make_hello("4.0.0-alpha.38", "boot-fresh"),
            "4.0.0-alpha.39",
            None,
        )
        .unwrap_err();
        assert!(
            wrong_no_prior.contains("4.0.0-alpha.38") && wrong_no_prior.contains("4.0.0-alpha.39"),
            "{wrong_no_prior}"
        );
        assert!(MachineRegistry::load(cf_home).unwrap().find(&profile.id).unwrap().last_seen_ms.is_none());

        // Wrong-version fresh boot WITH rotated boot ID must also fail.
        let wrong_with_prior = finalize_remote_activation(
            cf_home,
            &profile.id,
            &make_hello("4.0.0-alpha.38", "boot-2"),
            "4.0.0-alpha.39",
            Some("boot-1"),
        )
        .unwrap_err();
        assert!(wrong_with_prior.contains("4.0.0-alpha.38"), "{wrong_with_prior}");
        assert!(MachineRegistry::load(cf_home).unwrap().find(&profile.id).unwrap().last_seen_ms.is_none());

        // Matching version with unrotated boot ID must fail.
        let unrotated = finalize_remote_activation(
            cf_home,
            &profile.id,
            &make_hello("4.0.0-alpha.39", "boot-1"),
            "4.0.0-alpha.39",
            Some("boot-1"),
        )
        .unwrap_err();
        assert!(unrotated.contains("did not rotate"), "{unrotated}");
        assert!(MachineRegistry::load(cf_home).unwrap().find(&profile.id).unwrap().last_seen_ms.is_none());

        // Matching version with rotated boot ID succeeds and records machine seen.
        let ok = finalize_remote_activation(
            cf_home,
            &profile.id,
            &make_hello("4.0.0-alpha.39", "boot-2"),
            "4.0.0-alpha.39",
            Some("boot-1"),
        )
        .unwrap();
        assert_eq!(ok.activated_version.as_deref(), Some("4.0.0-alpha.39"));
        assert_eq!(ok.boot_id.as_deref(), Some("boot-2"));
        assert!(MachineRegistry::load(cf_home).unwrap().find(&profile.id).unwrap().last_seen_ms.is_some());
    }
}
