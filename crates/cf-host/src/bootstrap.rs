//! Shell-agnostic SSH remote probe, `SSH_ASKPASS` interactive prompt plumbing, and Install A
//! 4-stage bootstrapper (`RM-11`).
//!
//! Works across macOS (`zsh`/`sh`), Linux (`bash`/`sh`), and Windows (`PowerShell`/`cmd.exe`)
//! remote SSH shells using strictly fixed, zero-injection commands (never passing
//! `StrictHostKeyChecking=no`).

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use cf_process::Program;
use cf_proto::board::HarnessView;
use cf_proto::{BoardCall, BoardReply, HostRequest, HostResponse};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::machines::MachineRunMode;
use crate::release::{fetch_verified_bundle_any_key, target_name_for, ReleaseError, ReleaseSource};
use crate::session::{HelloOptions, HostSession, SessionError};
use crate::ssh::{classify_ssh_stderr, validate_ssh_target, SshConfig, SshError};

/// Shell flavor detected on the remote SSH target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoteShell {
    PosixSh,
    PowerShell,
    CmdExe,
}

/// Snapshot of a remote machine's OS, CPU arch, shell, and existing ConsensFlow installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteProbe {
    pub os: String,
    pub arch: String,
    pub target: Option<String>,
    pub shell: RemoteShell,
    pub remote_home: String,
    pub installed_releases: Vec<String>,
    pub current_release: Option<String>,
}

/// Four distinct Install A readiness stages surfaced to the UI (`RM-11`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "camelCase")]
pub enum BootstrapProgress {
    Probed { probe: RemoteProbe },
    Installed { version: String, target: String, release_dir: String },
    Running { mode: MachineRunMode, detail: String },
    BoardReady { host_id: String, boot_id: String, host_version: String, projects_count: usize },
    HarnessesReady { harnesses: Vec<HarnessView> },
}

/// Result returned when all 4 bootstrap stages succeed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapReport {
    pub probe: RemoteProbe,
    pub installed_version: String,
    pub host_id: String,
    pub boot_id: String,
    pub host_version: String,
    pub projects_count: usize,
    pub harnesses: Vec<HarnessView>,
}

#[derive(Debug, Error)]
pub enum BootstrapError {
    #[error("{0}")]
    Ssh(#[from] SshError),
    #[error("{0}")]
    Release(#[from] ReleaseError),
    #[error("{0}")]
    Session(#[from] SessionError),
    #[error("remote probe output could not be parsed: {0}")]
    ProbeParse(String),
    #[error("remote command failed: {0}")]
    RemoteCommand(String),
}

/// Fixed POSIX probe command (zero user interpolation).
const POSIX_PROBE_CMD: &str = concat!(
    "printf 'CF4_PROBE_V1\\nSHELL=posix\\nOS=%s\\nARCH=%s\\nHOME=%s\\n' ",
    "\"$(uname -s 2>/dev/null)\" \"$(uname -m 2>/dev/null)\" \"$HOME\"; ",
    "ls -1 \"$HOME/.consensflow4/releases\" 2>/dev/null | sed 's/^/REL=/'; ",
    "readlink \"$HOME/.consensflow4/current\" 2>/dev/null | sed 's/^/CUR=/'"
);

/// Fixed Windows PowerShell probe command (zero user interpolation).
const POWERSHELL_PROBE_CMD: &str = concat!(
    "Write-Output 'CF4_PROBE_V1'; Write-Output 'SHELL=powershell'; ",
    "Write-Output ('OS=' + [Environment]::OSVersion.VersionString); ",
    "Write-Output ('ARCH=' + $env:PROCESSOR_ARCHITECTURE); ",
    "Write-Output ('HOME=' + $env:USERPROFILE); ",
    "$r = Join-Path $env:USERPROFILE '.consensflow4\\releases'; ",
    "if (Test-Path $r) { Get-ChildItem -Name $r | ForEach-Object { Write-Output ('REL=' + $_) } }; ",
    "$c = Join-Path $env:USERPROFILE '.consensflow4\\current.txt'; ",
    "if (Test-Path $c) { Write-Output ('CUR=' + (Get-Content -First 1 $c)) }"
);

/// Fixed Windows `cmd.exe` probe fallback (zero user interpolation).
const WINDOWS_PROBE_CMD: &str = concat!(
    "echo CF4_PROBE_V1 & echo SHELL=cmd & echo OS=%OS% & ",
    "echo ARCH=%PROCESSOR_ARCHITECTURE% & echo HOME=%USERPROFILE% & ",
    "if exist \"%USERPROFILE%\\.consensflow4\\current.txt\" ",
    "(for /f \"usebackq delims=\" %i in (\"%USERPROFILE%\\.consensflow4\\current.txt\") do echo CUR=%i)"
);

/// Encodes a PowerShell script as UTF-16LE base64 for `powershell -NoProfile -EncodedCommand`,
/// which runs identically under both PowerShell and `cmd.exe` Windows OpenSSH shells with zero
/// shell-quoting issues.
pub fn powershell_encoded_command(script: &str) -> String {
    let mut utf16_bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&utf16_bytes);
    format!("powershell -NoProfile -EncodedCommand {encoded}")
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn sh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Parses output from either the POSIX or Windows remote probe into a normalized [`RemoteProbe`].
pub fn parse_probe_output(stdout: &str) -> Result<RemoteProbe, BootstrapError> {
    let mut saw_marker = false;
    let mut shell = RemoteShell::PosixSh;
    let mut os = String::new();
    let mut arch = String::new();
    let mut remote_home = String::new();
    let mut installed_releases = Vec::new();
    let mut current_release = None;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line == "CF4_PROBE_V1" {
            saw_marker = true;
            continue;
        }
        if !saw_marker {
            continue;
        }
        if let Some(val) = line.strip_prefix("SHELL=") {
            shell = match val.trim().to_ascii_lowercase().as_str() {
                "powershell" => RemoteShell::PowerShell,
                "cmd" => RemoteShell::CmdExe,
                _ => RemoteShell::PosixSh,
            };
        } else if let Some(val) = line.strip_prefix("OS=") {
            let v = val.trim().to_ascii_lowercase();
            os = if v.contains("darwin") {
                "macos".to_owned()
            } else if v.contains("linux") {
                "linux".to_owned()
            } else if v.contains("windows") {
                "windows".to_owned()
            } else {
                v
            };
        } else if let Some(val) = line.strip_prefix("ARCH=") {
            let v = val.trim().to_ascii_lowercase();
            arch = match v.as_str() {
                "arm64" | "aarch64" => "aarch64".to_owned(),
                "amd64" | "x86_64" | "x64" => "x86_64".to_owned(),
                other => other.to_owned(),
            };
        } else if let Some(val) = line.strip_prefix("HOME=") {
            remote_home = val.trim().to_owned();
        } else if let Some(val) = line.strip_prefix("REL=") {
            let v = val.trim();
            if !v.is_empty() {
                installed_releases.push(v.to_owned());
            }
        } else if let Some(val) = line.strip_prefix("CUR=") {
            let v = val.trim();
            if !v.is_empty() {
                current_release = Some(v.to_owned());
            }
        }
    }

    if !saw_marker || os.is_empty() || arch.is_empty() {
        return Err(BootstrapError::ProbeParse(stdout.trim().to_owned()));
    }
    let target = target_name_for(&os, &arch).map(str::to_owned);
    Ok(RemoteProbe { os, arch, target, shell, remote_home, installed_releases, current_release })
}

/// Shared SSH invocation options for remote probe, staging, bootstrap, and updates.
#[derive(Debug, Clone, Copy)]
pub struct SshRunOptions<'a> {
    pub extra_env: &'a [(String, String)],
    pub batch_mode: bool,
    /// Optional isolated remote ConsensFlow home directory (defaults to `~/.consensflow4`).
    pub remote_home: Option<&'a str>,
    /// Whether `cf-host service install` registers an OS service (`true` by default; `false` for isolated test runs).
    pub register_service: bool,
}

impl Default for SshRunOptions<'static> {
    fn default() -> Self {
        Self { extra_env: &[], batch_mode: true, remote_home: None, register_service: true }
    }
}

/// Runs one fixed SSH command synchronously via `cf-process`, optionally piping `stdin_bytes`.
pub fn run_ssh_command(
    ssh_target: &str,
    remote_cmd: &str,
    stdin_bytes: Option<&[u8]>,
    extra_env: &[(String, String)],
    batch_mode: bool,
) -> Result<String, BootstrapError> {
    validate_ssh_target(ssh_target)?;
    let mut cfg = SshConfig::for_relay(ssh_target, remote_cmd);
    cfg.batch_mode = batch_mode;
    cfg.extra_env = extra_env.to_vec();
    let args = cfg.build_args()?;
    let program = cfg.resolve_program();
    let mut proc = Program::new(&program).args(args);
    for (k, v) in &cfg.extra_env {
        proc = proc.env(k, v);
    }

    let (ok, stdout, stderr) = if let Some(data) = stdin_bytes {
        let mut child = proc
            .spawn_piped_all()
            .map_err(|e| SshError::SpawnFailed { program: program.display().to_string(), detail: e.to_string() })?;
        // Write stdin on a dedicated thread so `wait_with_output()` drains stdout/stderr
        // concurrently and large payloads never deadlock on full OS pipe buffers.
        let writer = child.stdin.take().map(|mut stdin| {
            let owned = data.to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&owned);
            })
        });
        let out = child.wait_with_output().map_err(|e| SshError::NetworkError { detail: e.to_string() })?;
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        (out.status.success(), out.stdout, out.stderr)
    } else {
        let done = proc
            .output()
            .map_err(|e| SshError::SpawnFailed { program: program.display().to_string(), detail: e.to_string() })?;
        (done.success(), done.stdout, done.stderr)
    };

    if !ok {
        let stderr_str = String::from_utf8_lossy(&stderr);
        let classified = classify_ssh_stderr(&stderr_str);
        if classified.is_terminal() {
            return Err(BootstrapError::Ssh(classified));
        }
        return Err(BootstrapError::RemoteCommand(stderr_str.trim().to_owned()));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// Probes remote OS, CPU arch, shell type, and existing ConsensFlow releases (`RM-11`).
pub fn probe_remote(
    ssh_target: &str,
    extra_env: &[(String, String)],
    batch_mode: bool,
) -> Result<RemoteProbe, BootstrapError> {
    validate_ssh_target(ssh_target)?;
    // Try POSIX `sh`, then Windows PowerShell, then Windows `cmd.exe` in order.
    for cmd in [POSIX_PROBE_CMD, POWERSHELL_PROBE_CMD] {
        match run_ssh_command(ssh_target, cmd, None, extra_env, batch_mode) {
            Ok(out) => {
                if let Ok(probe) = parse_probe_output(&out) {
                    return Ok(probe);
                }
            }
            Err(BootstrapError::Ssh(err)) if err.is_terminal() => return Err(BootstrapError::Ssh(err)),
            Err(_) => {}
        }
    }
    let out = run_ssh_command(ssh_target, WINDOWS_PROBE_CMD, None, extra_env, batch_mode)?;
    parse_probe_output(&out)
}

/// Formats an absolute remote path for OpenSSH `sftp` `put` (converting Windows `C:\...` to `/C:/...`).
fn sftp_remote_path(path: &str, is_windows: bool) -> String {
    if !is_windows {
        return path.to_owned();
    }
    let slashed = path.replace('\\', "/");
    let bytes = slashed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("/{slashed}")
    } else {
        slashed
    }
}

/// Uploads `bytes` to `remote_dest` over hardened OpenSSH `sftp -b -` (`RM-11`).
fn upload_via_sftp(
    ssh_target: &str,
    bytes: &[u8],
    remote_dest: &str,
    is_windows: bool,
    extra_env: &[(String, String)],
    batch_mode: bool,
) -> Result<(), BootstrapError> {
    validate_ssh_target(ssh_target)?;
    let tmp_name = format!("cf4-upload-{}-{}.bin", std::process::id(), uuid::Uuid::new_v4());
    let local_tmp = std::env::temp_dir().join(tmp_name);
    struct TmpFileGuard(std::path::PathBuf);
    impl Drop for TmpFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    std::fs::write(&local_tmp, bytes).map_err(|e| BootstrapError::RemoteCommand(format!("temp file error: {e}")))?;
    let _guard = TmpFileGuard(local_tmp.clone());

    let local_str = local_tmp.to_string_lossy().replace('\\', "/").replace('"', "\\\"");
    let remote_str = sftp_remote_path(remote_dest, is_windows).replace('"', "\\\"");
    let batch_cmd = format!("put \"{local_str}\" \"{remote_str}\"\n");

    let mut args = vec![
        "-b".to_owned(),
        "-".to_owned(),
        "-o".to_owned(),
        "ForwardAgent=no".to_owned(),
        "-o".to_owned(),
        "ForwardX11=no".to_owned(),
        "-o".to_owned(),
        "ClearAllForwardings=yes".to_owned(),
        "-o".to_owned(),
        "PermitLocalCommand=no".to_owned(),
        "-o".to_owned(),
        "Tunnel=no".to_owned(),
        "-o".to_owned(),
        "ConnectTimeout=15".to_owned(),
    ];
    if batch_mode {
        args.push("-o".to_owned());
        args.push("BatchMode=yes".to_owned());
    }
    if let Some((_, cfg)) = extra_env.iter().find(|(k, _)| k == "CF4_SSH_CONFIG") {
        let trimmed = cfg.trim();
        if !trimmed.is_empty() {
            args.push("-F".to_owned());
            args.push(trimmed.to_owned());
        }
    }
    args.push("--".to_owned());
    args.push(ssh_target.to_owned());

    let mut proc = Program::new("sftp").args(args);
    for (k, v) in extra_env {
        proc = proc.env(k, v);
    }
    let mut child =
        proc.spawn_piped_all().map_err(|e| SshError::SpawnFailed { program: "sftp".into(), detail: e.to_string() })?;
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(batch_cmd.as_bytes());
        })
    });
    let out = child.wait_with_output().map_err(|e| SshError::NetworkError { detail: e.to_string() })?;
    if let Some(handle) = writer {
        let _ = handle.join();
    }
    if !out.status.success() {
        let stderr_str = String::from_utf8_lossy(&out.stderr);
        let classified = classify_ssh_stderr(&stderr_str);
        if classified.is_terminal() {
            return Err(BootstrapError::Ssh(classified));
        }
        return Err(BootstrapError::RemoteCommand(format!("sftp upload failed: {}", stderr_str.trim())));
    }
    Ok(())
}

/// Stages a locally verified release archive into `~/.consensflow4/releases/<version>/` on the
/// remote host via `sftp` (Windows) or stdin-pipe/sftp (Unix), verifying remote SHA-256 before
/// unpacking (`RM-11`/`RM-12`).
pub async fn stage_release_over_ssh(
    ssh_target: &str,
    probe: &RemoteProbe,
    source: &ReleaseSource,
    version: &str,
    public_keys_raw: Option<&[Vec<u8>]>,
    ssh_opts: SshRunOptions<'_>,
) -> Result<String, BootstrapError> {
    let target = probe
        .target
        .as_deref()
        .ok_or_else(|| ReleaseError::UnsupportedTarget { os: probe.os.clone(), arch: probe.arch.clone() })?;
    // Strictly validate version string so it contains only safe filename characters.
    if !version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) || version.is_empty() {
        return Err(BootstrapError::RemoteCommand(format!("invalid release version string {version:?}")));
    }
    let bundle = fetch_verified_bundle_any_key(source, version, target, public_keys_raw).await?;
    let expected_sha = bundle.manifest.archive_sha256.to_ascii_lowercase();

    let custom_home = ssh_opts.remote_home.map(str::trim).filter(|s| !s.is_empty());
    if probe.os == "windows" {
        let home_expr = match custom_home {
            Some(h) => ps_single_quote(h),
            None => "Join-Path $env:USERPROFILE '.consensflow4'".to_owned(),
        };
        let mkdir_script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $h = {home_expr}\n\
             $d = Join-Path $h 'releases\\{version}'\n\
             New-Item -ItemType Directory -Force -Path $d | Out-Null\n\
             Write-Output $d\n"
        );
        let mkdir_cmd = powershell_encoded_command(&mkdir_script);
        let target_owned = ssh_target.to_owned();
        let env_owned = ssh_opts.extra_env.to_vec();
        let batch_mode = ssh_opts.batch_mode;
        let resolved_dir = tokio::task::spawn_blocking(move || {
            run_ssh_command(&target_owned, &mkdir_cmd, None, &env_owned, batch_mode)
        })
        .await
        .map_err(|e| BootstrapError::RemoteCommand(format!("mkdir join error: {e}")))??;
        let resolved_dir = resolved_dir.trim().to_owned();
        if resolved_dir.is_empty() {
            return Err(BootstrapError::RemoteCommand("remote release directory path was empty".to_owned()));
        }
        let remote_zip = format!(r"{resolved_dir}\bundle.zip");

        let target_owned = ssh_target.to_owned();
        let env_owned = ssh_opts.extra_env.to_vec();
        let archive_bytes = bundle.archive_bytes;
        let remote_zip_clone = remote_zip.clone();
        tokio::task::spawn_blocking(move || {
            upload_via_sftp(&target_owned, &archive_bytes, &remote_zip_clone, true, &env_owned, batch_mode)
        })
        .await
        .map_err(|e| BootstrapError::RemoteCommand(format!("sftp join error: {e}")))??;

        let unpack_script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $d = {}\n\
             $z = {}\n\
             $sha = (Get-FileHash -Algorithm SHA256 $z).Hash.ToLower()\n\
             if ($sha -ne '{expected_sha}') {{ Remove-Item -Force $z; throw ('SHA256 mismatch: ' + $sha) }}\n\
             Expand-Archive -Force -Path $z -DestinationPath $d\n\
             Remove-Item -Force $z\n\
             Write-Output $d\n",
            ps_single_quote(&resolved_dir),
            ps_single_quote(&remote_zip),
        );
        let unpack_cmd = powershell_encoded_command(&unpack_script);
        let target_owned = ssh_target.to_owned();
        let env_owned = ssh_opts.extra_env.to_vec();
        let _ = tokio::task::spawn_blocking(move || {
            run_ssh_command(&target_owned, &unpack_cmd, None, &env_owned, batch_mode)
        })
        .await
        .map_err(|e| BootstrapError::RemoteCommand(format!("unpack join error: {e}")))??;
        Ok(resolved_dir)
    } else {
        let home_expr = match custom_home {
            Some(h) => sh_single_quote(h),
            None => "\"$HOME/.consensflow4\"".to_owned(),
        };
        let fallback_dir = match custom_home {
            Some(h) => format!("{h}/releases/{version}"),
            None => format!("$HOME/.consensflow4/releases/{version}"),
        };
        let sh = format!(
            "set -eu; h={home_expr}; d=\"$h/releases/{version}\"; mkdir -p \"$d\"; \
             cat > \"$d/bundle.tar.gz\"; \
             if command -v shasum >/dev/null 2>&1; then got=$(shasum -a 256 \"$d/bundle.tar.gz\" | awk '{{print $1}}'); \
             else got=$(sha256sum \"$d/bundle.tar.gz\" | awk '{{print $1}}'); fi; \
             [ \"$got\" = \"{expected_sha}\" ] || {{ rm -f \"$d/bundle.tar.gz\"; echo \"sha256 mismatch: $got\" >&2; exit 1; }}; \
             tar -xzf \"$d/bundle.tar.gz\" -C \"$d\"; rm -f \"$d/bundle.tar.gz\"; printf '%s\\n' \"$d\""
        );
        let target_owned = ssh_target.to_owned();
        let env_owned = ssh_opts.extra_env.to_vec();
        let batch_mode = ssh_opts.batch_mode;
        let archive_bytes = bundle.archive_bytes;
        let out = tokio::task::spawn_blocking(move || {
            run_ssh_command(&target_owned, &sh, Some(&archive_bytes), &env_owned, batch_mode)
        })
        .await
        .map_err(|e| BootstrapError::RemoteCommand(format!("unix stage join error: {e}")))??;
        let trimmed = out.trim();
        Ok(if trimmed.is_empty() { fallback_dir } else { trimmed.to_owned() })
    }
}

/// Full 4-stage Install A remote machine bootstrapper (`RM-11`):
/// 1. `Installed`: probe + verify & upload archive into `~/.consensflow4/releases/<version>/`
/// 2. `Running`: register per-OS background service (`user` or `boot`) & activate host
/// 3. `BoardReady`: open persistent SSH `HostSession`, verify `Hello` + `ProjectList`
/// 4. `HarnessesReady`: query `BoardCall::Harnesses` for content-free per-harness readiness
pub async fn bootstrap_remote(
    ssh_target: &str,
    mode: MachineRunMode,
    source: &ReleaseSource,
    version: &str,
    public_keys_raw: Option<&[Vec<u8>]>,
    ssh_opts: SshRunOptions<'_>,
    mut on_progress: impl FnMut(BootstrapProgress),
) -> Result<BootstrapReport, BootstrapError> {
    let probe = {
        let t = ssh_target.to_owned();
        let e = ssh_opts.extra_env.to_vec();
        let b = ssh_opts.batch_mode;
        tokio::task::spawn_blocking(move || probe_remote(&t, &e, b))
            .await
            .map_err(|err| BootstrapError::RemoteCommand(format!("probe join error: {err}")))??
    };
    on_progress(BootstrapProgress::Probed { probe: probe.clone() });

    let release_dir = stage_release_over_ssh(ssh_target, &probe, source, version, public_keys_raw, ssh_opts).await?;
    on_progress(BootstrapProgress::Installed {
        version: version.to_owned(),
        target: probe.target.clone().unwrap_or_default(),
        release_dir: release_dir.clone(),
    });

    let mode_flag = match mode {
        MachineRunMode::User => "user",
        MachineRunMode::Boot => "boot",
    };
    let custom_home = ssh_opts.remote_home.map(str::trim).filter(|s| !s.is_empty());
    let no_reg_flag = if ssh_opts.register_service { "" } else { " --no-register" };
    let install_cmd = if probe.os == "windows" {
        let home_expr = match custom_home {
            Some(h) => ps_single_quote(h),
            None => "Join-Path $env:USERPROFILE '.consensflow4'".to_owned(),
        };
        let extra_arg = if ssh_opts.register_service { "" } else { ", '--no-register'" };
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             $h = {home_expr}\n\
             $d = Join-Path $h 'releases\\{version}'\n\
             $bin = Join-Path $d 'cf-host.exe'\n\
             & $bin @('service', 'install', '--mode', '{mode_flag}', '--from', $d, '--home', $h{extra_arg})\n\
             if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n"
        );
        powershell_encoded_command(&script)
    } else {
        let home_expr = match custom_home {
            Some(h) => sh_single_quote(h),
            None => "\"$HOME/.consensflow4\"".to_owned(),
        };
        format!(
            "h={home_expr}; \"$h/releases/{version}/cf-host\" service install --mode {mode_flag} --from \"$h/releases/{version}\" --home \"$h\"{no_reg_flag}"
        )
    };
    let run_detail = {
        let t = ssh_target.to_owned();
        let e = ssh_opts.extra_env.to_vec();
        let b = ssh_opts.batch_mode;
        tokio::task::spawn_blocking(move || run_ssh_command(&t, &install_cmd, None, &e, b))
            .await
            .map_err(|err| BootstrapError::RemoteCommand(format!("install join error: {err}")))??
    };
    on_progress(BootstrapProgress::Running { mode, detail: run_detail.trim().to_owned() });

    let relay_cmd = match (probe.os.as_str(), probe.shell, custom_home) {
        ("windows", RemoteShell::CmdExe, Some(h)) => format!(r#""{h}\current\cf4.exe" --socket "{h}\host.sock" relay"#),
        ("windows", RemoteShell::CmdExe, None) => r#""%USERPROFILE%\.consensflow4\current\cf4.exe" relay"#.to_owned(),
        ("windows", _, Some(h)) => format!(
            r#"& '{}\current\cf4.exe' --socket '{}\host.sock' relay"#,
            h.replace('\'', "''"),
            h.replace('\'', "''")
        ),
        ("windows", _, None) => r#"& "$env:USERPROFILE\.consensflow4\current\cf4.exe" relay"#.to_owned(),
        (_, _, Some(h)) => format!(
            "{} --socket {} relay",
            sh_single_quote(&format!("{h}/current/cf4")),
            sh_single_quote(&format!("{h}/host.sock"))
        ),
        (_, _, None) => r#""$HOME/.consensflow4/current/cf4" relay"#.to_owned(),
    };
    let mut ssh_cfg = SshConfig::for_relay(ssh_target, relay_cmd);
    ssh_cfg.batch_mode = ssh_opts.batch_mode;
    ssh_cfg.extra_env = ssh_opts.extra_env.to_vec();
    // Newly started remote host may take a moment to bind its local socket/named pipe.
    let (session, info) = {
        let mut last_err = None;
        let mut connected = None;
        for attempt in 0..16 {
            match HostSession::connect_ssh(&ssh_cfg, HelloOptions::remote_desktop("bootstrap")).await {
                Ok(pair) => {
                    connected = Some(pair);
                    break;
                }
                Err(err) => {
                    if err.is_terminal() || attempt == 15 {
                        last_err = Some(err);
                        break;
                    }
                    last_err = Some(err);
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
        }
        match connected {
            Some(pair) => pair,
            None => return Err(BootstrapError::Session(last_err.unwrap_or(SessionError::Closed))),
        }
    };

    let projects_count = match session
        .request(HostRequest::Board {
            member: None,
            project: None,
            call: BoardCall::ProjectList,
            session: None,
            op_id: None,
        })
        .await?
    {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Projects { projects } => projects.len(),
            _ => 0,
        },
        _ => 0,
    };
    on_progress(BootstrapProgress::BoardReady {
        host_id: info.host_id.clone(),
        boot_id: info.boot_id.clone(),
        host_version: info.host_version.clone(),
        projects_count,
    });

    let harnesses = match session
        .request(HostRequest::Board {
            member: None,
            project: None,
            call: BoardCall::Harnesses,
            session: None,
            op_id: None,
        })
        .await?
    {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Harnesses { harnesses } => harnesses,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    on_progress(BootstrapProgress::HarnessesReady { harnesses: harnesses.clone() });

    Ok(BootstrapReport {
        probe,
        installed_version: version.to_owned(),
        host_id: info.host_id,
        boot_id: info.boot_id,
        host_version: info.host_version,
        projects_count,
        harnesses,
    })
}

/// Writes an ephemeral cross-platform `SSH_ASKPASS` helper script into `dir` that returns a
/// one-shot pre-approved user reply (e.g. `"yes"` for a confirmed host-key fingerprint or a
/// user-entered key passphrase) without ever using `StrictHostKeyChecking=no` (`RM-11`).
/// The caller MUST delete the temp directory immediately after the SSH call returns.
pub fn write_one_shot_askpass_script(dir: &Path, reply: &str) -> Result<Vec<(String, String)>, std::io::Error> {
    std::fs::create_dir_all(dir)?;
    let reply_file = dir.join("reply.txt");
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    {
        let mut f = opts.open(&reply_file)?;
        f.write_all(reply.as_bytes())?;
        f.write_all(b"\n")?;
    }
    #[cfg(unix)]
    let script = {
        use std::os::unix::fs::PermissionsExt as _;
        let p = dir.join("askpass.sh");
        std::fs::write(&p, format!("#!/bin/sh\ncat '{}'\n", reply_file.display().to_string().replace('\'', "'\\''")))?;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700))?;
        p
    };
    #[cfg(windows)]
    let script = {
        let p = dir.join("askpass.cmd");
        std::fs::write(&p, format!("@echo off\r\ntype \"{}\"\r\n", reply_file.display()))?;
        p
    };
    Ok(vec![
        ("SSH_ASKPASS".to_owned(), script.to_string_lossy().into_owned()),
        ("SSH_ASKPASS_REQUIRE".to_owned(), "force".to_owned()),
        ("DISPLAY".to_owned(), "consensflow4:0".to_owned()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_parser_handles_macos_linux_and_windows_shells() {
        let mac = "CF4_PROBE_V1\nSHELL=posix\nOS=Darwin\nARCH=arm64\nHOME=/Users/gab\nREL=4.0.0-alpha.1\nCUR=/Users/gab/.consensflow4/releases/4.0.0-alpha.1\n";
        let p = parse_probe_output(mac).unwrap();
        assert_eq!(p.os, "macos");
        assert_eq!(p.arch, "aarch64");
        assert_eq!(p.target.as_deref(), Some("darwin-arm64"));
        assert_eq!(p.shell, RemoteShell::PosixSh);
        assert_eq!(p.installed_releases, vec!["4.0.0-alpha.1"]);

        let win = "CF4_PROBE_V1\r\nSHELL=cmd\r\nOS=Windows_NT\r\nARCH=AMD64\r\nHOME=C:\\Users\\gab\r\nCUR=C:\\Users\\gab\\.consensflow4\\releases\\4.0.0-alpha.1\r\n";
        let pw = parse_probe_output(win).unwrap();
        assert_eq!(pw.os, "windows");
        assert_eq!(pw.arch, "x86_64");
        assert_eq!(pw.target.as_deref(), Some("windows-x64"));
        assert_eq!(pw.shell, RemoteShell::CmdExe);
        assert_eq!(pw.remote_home, r"C:\Users\gab");

        let linux = "Welcome banner\nCF4_PROBE_V1\nSHELL=posix\nOS=Linux\nARCH=x86_64\nHOME=/home/dev\n";
        let pl = parse_probe_output(linux).unwrap();
        assert_eq!(pl.os, "linux");
        assert_eq!(pl.target.as_deref(), Some("linux-x64"));
        assert!(pl.installed_releases.is_empty());

        let win_ps = "CF4_PROBE_V1\r\nSHELL=powershell\r\nOS=Windows_NT\r\nARCH=AMD64\r\nHOME=C:\\Users\\AGV\r\nREL=4.0.0-alpha.1\r\nCUR=C:\\Users\\AGV\\.consensflow4\\releases\\4.0.0-alpha.1\r\n";
        let pps = parse_probe_output(win_ps).unwrap();
        assert_eq!(pps.os, "windows");
        assert_eq!(pps.shell, RemoteShell::PowerShell);
        assert_eq!(pps.installed_releases, vec!["4.0.0-alpha.1"]);
    }

    #[test]
    fn powershell_encoded_command_round_trips_utf16le() {
        let cmd = powershell_encoded_command("Write-Output 'hi'");
        let encoded = cmd.strip_prefix("powershell -NoProfile -EncodedCommand ").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        assert_eq!(bytes.len() % 2, 0);
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "Write-Output 'hi'");
    }
}
