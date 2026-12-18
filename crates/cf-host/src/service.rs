//! Per-OS background service lifecycle (`service install|uninstall|status --mode user|boot`)
//! and atomic `stage-activate` with health-check rollback (`RM-10`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cf_process::Program;
use cf_proto::{HostErrorCode, HostRequest, HostResponse};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::client::{ClientError, HostClient};
use crate::machines::MachineRunMode;
use crate::session::HostHelloInfo;

/// macOS LaunchAgent / LaunchDaemon bundle label.
pub const MACOS_SERVICE_LABEL: &str = "dev.ngvoicu.consensflow4.host";
/// Linux `systemd --user` unit name.
pub const LINUX_SERVICE_UNIT: &str = "consensflow4-host.service";
/// Windows Scheduled Task / Service name.
pub const WINDOWS_SERVICE_NAME: &str = "ConsensFlow4Host";

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("service I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("service command `{cmd}` failed: {detail}")]
    Command { cmd: String, detail: String },
    #[error("invalid release directory {path}: {why}")]
    InvalidRelease { path: PathBuf, why: String },
    #[error("existing host did not stop within {timeout:?}; active release pointer was not changed: {why}")]
    StopTimeout { timeout: Duration, why: String },
    #[error("new release failed activation within {timeout:?} and was rolled back to serving previous release: {why}")]
    RolledBack { timeout: Duration, why: String },
    #[error(
        "new release failed activation within {timeout:?}; previous release pointer was restored, \
         but previous host is not serving ({restore_why}): {why}"
    )]
    RollbackPointerOnly { timeout: Duration, why: String, restore_why: String },
    #[error("new release failed activation within {timeout:?} and rollback failed ({restore_why}): {why}")]
    RollbackFailed { timeout: Duration, why: String, restore_why: String },
    #[error("new release failed activation within {timeout:?} (no previous release to roll back to): {why}")]
    ActivationFailed { timeout: Duration, why: String },
    #[error("{0}")]
    Unsupported(&'static str),
}

/// Why a Microsoft Store (MSIX) install refuses the boot service (`UPD-25`).
pub const MSIX_BOOT_REFUSAL: &str = "Unattended boot service mode is not available for Microsoft Store (MSIX) \
     installations: a Windows service runs outside the package, where Windows does not let it start the package's \
     programs. Use the user background service (--mode user).";

/// Whether installing the service in `mode` is refused, and why: the boot service, from a process
/// that runs inside an MSIX package.
pub fn install_refusal(mode: MachineRunMode, packaged: bool) -> Option<&'static str> {
    (packaged && mode == MachineRunMode::Boot).then_some(MSIX_BOOT_REFUSAL)
}

/// Whether this process runs inside an MSIX package: `GetCurrentPackageFullName` answers
/// `ERROR_SUCCESS`, or `ERROR_INSUFFICIENT_BUFFER` for the empty buffer asked with here.
#[cfg(windows)]
pub fn running_in_msix_package() -> bool {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;

    let mut length = 0u32;
    // SAFETY: a zero length with no buffer only asks how long the name is.
    let status = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    status == ERROR_SUCCESS || status == ERROR_INSUFFICIENT_BUFFER
}

/// No other system has MSIX packages.
#[cfg(not(windows))]
pub fn running_in_msix_package() -> bool {
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub installed: bool,
    pub running: bool,
    pub mode: MachineRunMode,
    pub current_release: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationOutcome {
    pub active_release: PathBuf,
    pub previous_release: Option<PathBuf>,
    pub boot_id: String,
    pub host_version: String,
}

/// Renders a macOS `launchd` property list for either per-user LaunchAgent (`User`) or
/// opt-in boot LaunchDaemon (`Boot`, running as `username`) (`RM-10`).
pub fn render_macos_plist(
    cf_host_bin: &Path,
    cf4_bin: &Path,
    cf_home: &Path,
    mode: MachineRunMode,
    username: Option<&str>,
) -> String {
    let run_mode = match mode {
        MachineRunMode::User => "user",
        MachineRunMode::Boot => "boot",
    };
    let user_entry = match (mode, username) {
        (MachineRunMode::Boot, Some(user)) if !user.is_empty() => {
            format!("  <key>UserName</key>\n  <string>{}</string>\n", xml_escape(user))
        }
        _ => String::new(),
    };
    let log_dir = cf_home.join("logs");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{MACOS_SERVICE_LABEL}</string>
{user_entry}  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>--cf4</string>
    <string>{}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>CONSENSFLOW4_HOME</key>
    <string>{}</string>
    <key>CF4_RUN_MODE</key>
    <string>{run_mode}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml_escape(&cf_host_bin.to_string_lossy()),
        xml_escape(&cf4_bin.to_string_lossy()),
        xml_escape(&cf_home.to_string_lossy()),
        xml_escape(&log_dir.join("host-stdout.log").to_string_lossy()),
        xml_escape(&log_dir.join("host-stderr.log").to_string_lossy()),
    )
}

/// Renders a Linux `systemd --user` service unit (`RM-10`).
pub fn render_systemd_unit(cf_host_bin: &Path, cf4_bin: &Path, cf_home: &Path, mode: MachineRunMode) -> String {
    let run_mode = match mode {
        MachineRunMode::User => "user",
        MachineRunMode::Boot => "boot",
    };
    format!(
        "[Unit]\n\
         Description=ConsensFlow 4 Host\n\
         After=default.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart=\"{}\" --cf4 \"{}\"\n\
         Environment=\"CONSENSFLOW4_HOME={}\"\n\
         Environment=\"CF4_RUN_MODE={run_mode}\"\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        cf_host_bin.display(),
        cf4_bin.display(),
        cf_home.display(),
    )
}

/// Renders a Windows per-user Scheduled Task command line (`AtLogon`, zero admin required) (`RM-10`).
pub fn windows_schtasks_create_args(cf_host_bin: &Path, cf4_bin: &Path, cf_home: &Path) -> Vec<String> {
    let tr = format!("\"{}\" --home \"{}\" --cf4 \"{}\"", cf_host_bin.display(), cf_home.display(), cf4_bin.display());
    vec![
        "/Create".into(),
        "/F".into(),
        "/SC".into(),
        "ONLOGON".into(),
        "/TN".into(),
        WINDOWS_SERVICE_NAME.into(),
        "/TR".into(),
        tr,
    ]
}

fn xml_escape(input: &str) -> String {
    input.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// Resolves the `current` release pointer inside `cf_home` (symlink on Unix; `current.txt` on Windows).
pub fn read_current_release(cf_home: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let link = cf_home.join("current");
        std::fs::read_link(&link).ok().map(|target| if target.is_absolute() { target } else { cf_home.join(target) })
    }
    #[cfg(windows)]
    {
        let marker = cf_home.join("current.txt");
        std::fs::read_to_string(&marker).ok().map(|s| PathBuf::from(s.trim())).filter(|p| !p.as_os_str().is_empty())
    }
}

/// Atomically switches `cf_home/current` to `release_dir`.
pub fn set_current_release(cf_home: &Path, release_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(cf_home)?;
    // If caller passed `<cf_home>/current` itself, resolve its underlying target first so we
    // never delete `current` before re-linking it.
    let target_dir = if release_dir == cf_home.join("current") {
        read_current_release(cf_home).unwrap_or_else(|| release_dir.to_path_buf())
    } else {
        release_dir.to_path_buf()
    };
    let release_dir = target_dir.as_path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let tmp = cf_home.join(format!("current.{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        symlink(release_dir, &tmp)?;
        let link = cf_home.join("current");
        std::fs::rename(&tmp, &link)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let tmp = cf_home.join(format!("current.{}.tmp", std::process::id()));
        std::fs::write(&tmp, format!("{}\n", release_dir.display()))?;
        std::fs::rename(&tmp, cf_home.join("current.txt"))?;
        // Maintain a `current` directory junction (works without admin rights on Windows) so
        // `<cf_home>\current\cf4.exe` and `<cf_home>\current\cf-host.exe` resolve directly.
        let current_link = cf_home.join("current");
        let _ = Program::new("cmd.exe")
            .args([
                "/d",
                "/c",
                "if",
                "exist",
                &current_link.to_string_lossy(),
                "rmdir",
                &current_link.to_string_lossy(),
            ])
            .output();
        let mk = Program::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J", &current_link.to_string_lossy(), &release_dir.to_string_lossy()])
            .output()?;
        if !mk.success() {
            return Err(io::Error::other(format!("mklink /J failed: {}", String::from_utf8_lossy(&mk.stderr).trim())));
        }
        Ok(())
    }
}

/// Path to the active `cf-host` and `cf4` binaries inside `release_dir`.
pub fn release_binaries(release_dir: &Path) -> (PathBuf, PathBuf) {
    let ext = std::env::consts::EXE_SUFFIX;
    (release_dir.join(format!("cf-host{ext}")), release_dir.join(format!("cf4{ext}")))
}

/// Installs the background service for the current OS in `User` (default) or `Boot` mode (`RM-10`).
/// When `register_os_service` is `false`, updates the `current` pointer and starts a detached host
/// directly without registering a machine/user OS service (used by isolated test runs).
pub fn install_service_with_options(
    cf_home: &Path,
    release_dir: &Path,
    mode: MachineRunMode,
    env: &cf_base::env::Env,
    register_os_service: bool,
) -> Result<ServiceStatus, ServiceError> {
    if let Some(why) = install_refusal(mode, running_in_msix_package()) {
        return Err(ServiceError::Unsupported(why));
    }
    let (cf_host_bin, cf4_bin) = release_binaries(release_dir);
    let _ = &cf4_bin;
    if !cf_host_bin.is_file() {
        return Err(ServiceError::InvalidRelease {
            path: release_dir.to_path_buf(),
            why: format!("{} is missing", cf_host_bin.display()),
        });
    }
    set_current_release(cf_home, release_dir)?;
    let _ = std::fs::create_dir_all(cf_home.join("logs"));
    let socket = cf_home.join("host.sock");

    if !register_os_service {
        let active_dir = cf_home.join("current");
        let (active_host, active_cf4) = release_binaries(&active_dir);
        if let Some(child) = spawn_detached_host(&active_host, &active_cf4, cf_home, &socket)? {
            std::mem::forget(child);
        }
        return Ok(ServiceStatus {
            installed: true,
            running: true,
            mode,
            current_release: read_current_release(cf_home).map(|p| p.display().to_string()),
            detail: "detached host started (OS service registration skipped)".to_owned(),
        });
    }

    #[cfg(target_os = "macos")]
    {
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        let plist_path = match mode {
            MachineRunMode::User => home.join("Library/LaunchAgents").join(format!("{MACOS_SERVICE_LABEL}.plist")),
            MachineRunMode::Boot => {
                PathBuf::from("/Library/LaunchDaemons").join(format!("{MACOS_SERVICE_LABEL}.plist"))
            }
        };
        if let Some(parent) = plist_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let active_dir = cf_home.join("current");
        let (active_host, active_cf4) = release_binaries(&active_dir);
        let plist = render_macos_plist(&active_host, &active_cf4, cf_home, mode, env.text("USER"));
        std::fs::write(&plist_path, plist)?;
        let domain = match mode {
            MachineRunMode::User => format!("gui/{}", rustix::process::geteuid().as_raw()),
            MachineRunMode::Boot => "system".to_owned(),
        };
        let _ = Program::new("launchctl").args(["bootout", &domain, &plist_path.to_string_lossy()]).output();
        let done = Program::new("launchctl").args(["bootstrap", &domain, &plist_path.to_string_lossy()]).output()?;
        if !done.success() {
            return Err(ServiceError::Command {
                cmd: "launchctl bootstrap".into(),
                detail: String::from_utf8_lossy(&done.stderr).trim().to_owned(),
            });
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        let unit_dir = home.join(".config/systemd/user");
        std::fs::create_dir_all(&unit_dir)?;
        let unit_path = unit_dir.join(LINUX_SERVICE_UNIT);
        let active_dir = cf_home.join("current");
        let (active_host, active_cf4) = release_binaries(&active_dir);
        std::fs::write(&unit_path, render_systemd_unit(&active_host, &active_cf4, cf_home, mode))?;
        let _ = Program::new("systemctl").args(["--user", "daemon-reload"]).output();
        let done = Program::new("systemctl").args(["--user", "enable", "--now", LINUX_SERVICE_UNIT]).output();
        let systemd_ok = done.as_ref().is_ok_and(|out| out.success());
        if !systemd_ok {
            // Headless Linux / container SSH sessions often lack a `systemd --user` D-Bus socket:
            // keep the unit file written and launch a detached host directly so Install A still succeeds.
            if let Some(child) = spawn_detached_host(&active_host, &active_cf4, cf_home, &socket)? {
                std::mem::forget(child);
            }
        }
        if systemd_ok && mode == MachineRunMode::Boot {
            if let Some(user) = env.text("USER") {
                let linger = Program::new("loginctl").args(["enable-linger", user]).output()?;
                if !linger.success() {
                    return Err(ServiceError::Command {
                        cmd: "loginctl enable-linger".into(),
                        detail: String::from_utf8_lossy(&linger.stderr).trim().to_owned(),
                    });
                }
            }
        }
    }

    #[cfg(windows)]
    {
        let _ = env;
        let active_dir = cf_home.join("current");
        let (active_host, active_cf4) = release_binaries(&active_dir);
        match mode {
            MachineRunMode::User => {
                let args = windows_schtasks_create_args(&active_host, &active_cf4, cf_home);
                let done = Program::new("schtasks").args(args).output()?;
                if !done.success() {
                    return Err(ServiceError::Command {
                        cmd: "schtasks /Create".into(),
                        detail: String::from_utf8_lossy(&done.stderr).trim().to_owned(),
                    });
                }
                let ran = Program::new("schtasks").args(["/Run", "/TN", WINDOWS_SERVICE_NAME]).output();
                if !ran.is_ok_and(|out| out.success()) {
                    if let Some(child) = spawn_detached_host(&active_host, &active_cf4, cf_home, &socket)? {
                        std::mem::forget(child);
                    }
                }
            }
            MachineRunMode::Boot => {
                let binpath = format!(
                    "binPath= \"\\\"{}\\\" --home \\\"{}\\\" --cf4 \\\"{}\\\"\"",
                    active_host.display(),
                    cf_home.display(),
                    active_cf4.display()
                );
                let _ = Program::new("sc.exe").args(["stop", WINDOWS_SERVICE_NAME]).output();
                let _ = Program::new("sc.exe").args(["delete", WINDOWS_SERVICE_NAME]).output();
                let done = Program::new("sc.exe")
                    .args(["create", WINDOWS_SERVICE_NAME, &binpath, "start=", "auto"])
                    .output()?;
                if !done.success() {
                    return Err(ServiceError::Command {
                        cmd: "sc.exe create".into(),
                        detail: String::from_utf8_lossy(&done.stderr).trim().to_owned(),
                    });
                }
                let _ = Program::new("sc.exe").args(["start", WINDOWS_SERVICE_NAME]).output();
            }
        }
    }

    Ok(service_status(cf_home, mode, env))
}

/// Uninstalls the per-OS service cleanly (`RM-10`).
pub fn uninstall_service(cf_home: &Path, mode: MachineRunMode, env: &cf_base::env::Env) -> Result<(), ServiceError> {
    #[cfg(target_os = "macos")]
    {
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        let plist_path = match mode {
            MachineRunMode::User => home.join("Library/LaunchAgents").join(format!("{MACOS_SERVICE_LABEL}.plist")),
            MachineRunMode::Boot => {
                PathBuf::from("/Library/LaunchDaemons").join(format!("{MACOS_SERVICE_LABEL}.plist"))
            }
        };
        let domain = match mode {
            MachineRunMode::User => format!("gui/{}", rustix::process::geteuid().as_raw()),
            MachineRunMode::Boot => "system".to_owned(),
        };
        let _ = Program::new("launchctl").args(["bootout", &domain, &plist_path.to_string_lossy()]).output();
        let _ = std::fs::remove_file(&plist_path);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = mode;
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        let unit_path = home.join(".config/systemd/user").join(LINUX_SERVICE_UNIT);
        let _ = Program::new("systemctl").args(["--user", "disable", "--now", LINUX_SERVICE_UNIT]).output();
        let _ = std::fs::remove_file(&unit_path);
        let _ = Program::new("systemctl").args(["--user", "daemon-reload"]).output();
    }

    #[cfg(windows)]
    {
        let _ = (cf_home, env);
        match mode {
            MachineRunMode::User => {
                let _ = Program::new("schtasks").args(["/Delete", "/F", "/TN", WINDOWS_SERVICE_NAME]).output();
            }
            MachineRunMode::Boot => {
                let _ = Program::new("sc.exe").args(["stop", WINDOWS_SERVICE_NAME]).output();
                let _ = Program::new("sc.exe").args(["delete", WINDOWS_SERVICE_NAME]).output();
            }
        }
    }

    Ok(())
}

/// Whether a host is listening on `socket`, without speaking to it and without a Tokio runtime
/// (so it is safe both from the CLI and from inside async code).
///
/// On Windows the host listens on the named pipe [`crate::wire::pipe_name`] stands for, never on
/// a file at `socket`: the probe waits up to 100 ms for a free instance of that pipe
/// (`WaitNamedPipeW`), which fails at once when no host created it. On Unix it connects to the
/// socket, so a stale socket file left by a host that died reads as not running.
pub fn probe_host_running(socket: &Path) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

        let wide: Vec<u16> = crate::wire::pipe_name(socket).encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe { WaitNamedPipeW(wide.as_ptr(), 100) != 0 }
    }
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        socket.exists()
    }
}

/// Checks installed/running status of the host service (`RM-10`).
pub fn service_status(cf_home: &Path, mode: MachineRunMode, env: &cf_base::env::Env) -> ServiceStatus {
    let current_release = read_current_release(cf_home).map(|p| p.display().to_string());
    let socket = cf_home.join("host.sock");
    let running = probe_host_running(&socket);

    #[cfg(target_os = "macos")]
    let installed = {
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        let plist_path = match mode {
            MachineRunMode::User => home.join("Library/LaunchAgents").join(format!("{MACOS_SERVICE_LABEL}.plist")),
            MachineRunMode::Boot => {
                PathBuf::from("/Library/LaunchDaemons").join(format!("{MACOS_SERVICE_LABEL}.plist"))
            }
        };
        plist_path.is_file()
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let installed = {
        let home = env.user_home().unwrap_or_else(|| cf_home.to_path_buf());
        home.join(".config/systemd/user").join(LINUX_SERVICE_UNIT).is_file()
    };

    #[cfg(windows)]
    let installed = {
        let _ = env;
        match mode {
            MachineRunMode::User => Program::new("schtasks")
                .args(["/Query", "/TN", WINDOWS_SERVICE_NAME])
                .output()
                .is_ok_and(|out| out.success()),
            MachineRunMode::Boot => {
                Program::new("sc.exe").args(["query", WINDOWS_SERVICE_NAME]).output().is_ok_and(|out| out.success())
            }
        }
    };

    let detail = match (installed, running) {
        (true, true) => "service installed and host socket active".to_owned(),
        (true, false) => "service installed; host is not running".to_owned(),
        (false, true) => "host running without registered background service".to_owned(),
        (false, false) => "not installed".to_owned(),
    };
    ServiceStatus { installed, running, mode, current_release, detail }
}

/// Verifies that an activated host's `Hello` matches `expected_version` and rotated its
/// `boot_id` whenever a previous boot ID was known.
pub fn verify_activation_hello(
    info: &HostHelloInfo,
    expected_version: &str,
    previous_boot_id: Option<&str>,
) -> Result<(), String> {
    if info.host_version != expected_version {
        return Err(format!(
            "activated host reported version {:?}, expected {:?}",
            info.host_version, expected_version
        ));
    }
    if info.boot_id.trim().is_empty() {
        return Err("activated host reported empty boot_id".to_owned());
    }
    if let Some(prev) = previous_boot_id.filter(|id| !id.is_empty()) {
        if info.boot_id == prev {
            return Err(format!("host boot_id did not rotate after stage-activate (still {prev:?})"));
        }
    }
    Ok(())
}

/// Atomically switches `cf_home/current` to `from_dir`, starts the new `cf-host`, verifies
/// `Hello` matches `expected_version` (and rotated `boot_id` when a prior host was running)
/// within `health_timeout`, and automatically rolls back to the previous release on any
/// post-stop failure (`RM-10`/`RM-12`/`RM-15`).
pub async fn stage_activate(
    cf_home: &Path,
    from_dir: &Path,
    expected_version: &str,
    health_timeout: Duration,
) -> Result<ActivationOutcome, ServiceError> {
    let expected_version = expected_version.trim();
    if expected_version.is_empty() {
        return Err(ServiceError::InvalidRelease {
            path: from_dir.to_path_buf(),
            why: "expected version must not be empty".to_owned(),
        });
    }
    let (new_host, new_cf4) = release_binaries(from_dir);
    if !new_host.is_file() {
        return Err(ServiceError::InvalidRelease {
            path: from_dir.to_path_buf(),
            why: format!("{} is missing", new_host.display()),
        });
    }
    if !new_cf4.is_file() {
        return Err(ServiceError::InvalidRelease {
            path: from_dir.to_path_buf(),
            why: format!("{} is missing", new_cf4.display()),
        });
    }
    let previous = read_current_release(cf_home);
    let socket = cf_home.join("host.sock");

    // Politely stop any currently running host first. Abort before mutating the active
    // release pointer if the old host refuses to stop within `health_timeout`.
    let prior_boot_id = match stop_host_if_running(&socket, health_timeout).await {
        Ok(boot_id) => boot_id,
        Err(why) => return Err(ServiceError::StopTimeout { timeout: health_timeout, why }),
    };

    // Every step after stopping the old host must trigger recovery on error.
    if let Err(err) = set_current_release(cf_home, from_dir) {
        return Err(recover_after_stop(
            cf_home,
            &socket,
            previous.as_deref(),
            None,
            health_timeout,
            format!("failed to update active release pointer to {}: {err}", from_dir.display()),
        )
        .await);
    }

    let mut candidate = match spawn_detached_host(&new_host, &new_cf4, cf_home, &socket) {
        Ok(child) => child,
        Err(err) => {
            return Err(recover_after_stop(
                cf_home,
                &socket,
                previous.as_deref(),
                None,
                health_timeout,
                format!("failed to start candidate host {}: {err}", new_host.display()),
            )
            .await);
        }
    };

    match wait_for_hello(&socket, expected_version, prior_boot_id.as_deref(), &mut candidate, health_timeout).await {
        Ok(info) => {
            // Detach handle cleanly: candidate is now the live host.
            if let Some(child) = candidate {
                std::mem::forget(child);
            }
            Ok(ActivationOutcome {
                active_release: from_dir.to_path_buf(),
                previous_release: previous,
                boot_id: info.boot_id,
                host_version: info.host_version,
            })
        }
        Err(why) => {
            Err(recover_after_stop(cf_home, &socket, previous.as_deref(), candidate, health_timeout, why).await)
        }
    }
}

async fn recover_after_stop(
    cf_home: &Path,
    socket: &Path,
    previous: Option<&Path>,
    mut candidate: Option<std::process::Child>,
    timeout: Duration,
    why: String,
) -> ServiceError {
    if let Some(child) = candidate.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }

    // Restore `current` before stopping any stray candidate so an external OS supervisor
    // cannot respawn the failed candidate during rollback.
    let ptr_restore = previous.map(|prev| {
        if let Err(ptr_err) = set_current_release(cf_home, prev) {
            if !current_release_points_to(cf_home, prev) {
                return Err(format!("failed to restore active release pointer to {}: {ptr_err}", prev.display()));
            }
        }
        Ok(())
    });

    let stray_stop = stop_host_if_running(socket, timeout).await;

    let Some(prev) = previous else {
        let detail = match stray_stop {
            Ok(_) => why,
            Err(stop_err) => format!("{why}; failed to stop candidate host ({stop_err})"),
        };
        return ServiceError::ActivationFailed { timeout, why: detail };
    };

    if let Some(Err(restore_why)) = ptr_restore {
        return ServiceError::RollbackFailed { timeout, why, restore_why };
    }

    if let Err(stop_err) = stray_stop {
        return ServiceError::RollbackPointerOnly {
            timeout,
            why,
            restore_why: format!("failed to stop candidate host before restarting previous release: {stop_err}"),
        };
    }

    let (prev_host, prev_cf4) = release_binaries(prev);
    if !prev_host.is_file() {
        return ServiceError::RollbackPointerOnly {
            timeout,
            why,
            restore_why: format!("previous host binary {} is missing", prev_host.display()),
        };
    }

    let mut prev_child = match spawn_detached_host(&prev_host, &prev_cf4, cf_home, socket) {
        Ok(child) => child,
        Err(err) => {
            return ServiceError::RollbackPointerOnly {
                timeout,
                why,
                restore_why: format!("failed to start previous host {}: {err}", prev_host.display()),
            };
        }
    };

    match wait_for_previous_host_serving(socket, &mut prev_child, timeout).await {
        Ok(()) => {
            if let Some(child) = prev_child {
                std::mem::forget(child);
            }
            ServiceError::RolledBack { timeout, why }
        }
        Err(restore_why) => {
            if let Some(child) = prev_child.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            ServiceError::RollbackPointerOnly { timeout, why, restore_why }
        }
    }
}

fn current_release_points_to(cf_home: &Path, expected: &Path) -> bool {
    if read_current_release(cf_home).as_deref() != Some(expected) {
        return false;
    }
    #[cfg(windows)]
    {
        cf_home.join("current").exists()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

async fn stop_host_if_running(socket: &Path, timeout: Duration) -> Result<Option<String>, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut prior_boot_id = None;
    let mut shutdown_sent = false;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            if !probe_host_running(socket) {
                return Ok(prior_boot_id);
            }
            return Err(format!("existing host on {} is still serving after {timeout:?}", socket.display()));
        }

        let probe_wait = remaining.min(Duration::from_secs(2));
        match tokio::time::timeout(probe_wait, HostClient::connect_any(socket, "stage-activate-stop")).await {
            Ok(Err(ClientError::Io(_))) => return Ok(prior_boot_id),
            Ok(Ok((client, hello))) => {
                if prior_boot_id.is_none() {
                    prior_boot_id =
                        HostHelloInfo::from_response(&hello).map(|info| info.boot_id).filter(|id| !id.is_empty());
                }
                if !shutdown_sent {
                    shutdown_sent = true;
                    let req_wait =
                        deadline.saturating_duration_since(tokio::time::Instant::now()).min(Duration::from_secs(2));
                    if !req_wait.is_zero() {
                        let _ = client.request_timeout(HostRequest::Shutdown, req_wait).await;
                    }
                    let close_wait =
                        deadline.saturating_duration_since(tokio::time::Instant::now()).min(Duration::from_secs(2));
                    if !close_wait.is_zero() {
                        let _ = tokio::time::timeout(close_wait, client.closed()).await;
                    }
                }
                drop(client);
            }
            Ok(Err(_)) | Err(_) => {}
        }

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            if !probe_host_running(socket) {
                return Ok(prior_boot_id);
            }
            return Err(format!("existing host on {} is still serving after {timeout:?}", socket.display()));
        }
        tokio::time::sleep(Duration::from_millis(50).min(remaining)).await;
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "detached background host must outlive SSH/service installer with closed stdio"
)]
fn spawn_detached_host(
    host_bin: &Path,
    cf4_bin: &Path,
    cf_home: &Path,
    socket: &Path,
) -> Result<Option<std::process::Child>, ServiceError> {
    let stderr_path = crate::log::host_stderr_path(cf_home);
    let stderr_stdio = crate::log::open_private_log(&stderr_path)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    let mut cmd = std::process::Command::new(host_bin);
    cmd.arg("--home")
        .arg(cf_home)
        .arg("--socket")
        .arg(socket)
        .env("CONSENSFLOW4_HOME", cf_home)
        .env("CF4_SKIP_LOGIN_ENV", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr_stdio);
    if cf4_bin.is_file() {
        cmd.arg("--cf4").arg(cf4_bin);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
        cmd.spawn().map(Some).map_err(ServiceError::Io)
    }
    #[cfg(windows)]
    {
        // Prefer WMI `Win32_Process::Create`: on Windows OpenSSH, direct `CreateProcess`
        // inherits sshd's pipe handles (causing the SSH command to hang until the host exits)
        // and can remain bound to sshd's Job Object. WMI spawns cleanly via WmiPrvSE with zero
        // inherited handles and outside any SSH Job Object.
        if spawn_windows_wmi_host(host_bin, cf4_bin, cf_home, socket).is_ok() {
            return Ok(None);
        }
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW);
        cmd.spawn().map(Some).map_err(ServiceError::Io)
    }
}

#[cfg(windows)]
fn spawn_windows_wmi_host(host_bin: &Path, cf4_bin: &Path, cf_home: &Path, socket: &Path) -> Result<(), ServiceError> {
    let mut line =
        format!("\"{}\" --home \"{}\" --socket \"{}\"", host_bin.display(), cf_home.display(), socket.display());
    if cf4_bin.is_file() {
        line.push_str(&format!(" --cf4 \"{}\"", cf4_bin.display()));
    }
    let ps_cmd = format!(
        "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{ CommandLine = '{}' }}; \
         if ($r.ReturnValue -ne 0) {{ Write-Error ('WMI ReturnValue ' + $r.ReturnValue); exit 1 }}",
        line.replace('\'', "''")
    );
    let out =
        Program::new("powershell").args(["-NoProfile", "-Command", &ps_cmd]).output().map_err(ServiceError::Io)?;
    if !out.success() {
        return Err(ServiceError::Command {
            cmd: "Win32_Process::Create".into(),
            detail: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        });
    }
    Ok(())
}

async fn wait_for_hello(
    socket: &Path,
    expected_version: &str,
    prior_boot_id: Option<&str>,
    candidate: &mut Option<std::process::Child>,
    timeout: Duration,
) -> Result<HostHelloInfo, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_probe_err = "timed out waiting for host Hello".to_owned();
    let mut child_exit = None;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(match child_exit {
                Some(status) => format!("candidate host exited ({status}); {last_probe_err}"),
                None => last_probe_err,
            });
        }
        let probe_wait = remaining.min(Duration::from_secs(2));
        match tokio::time::timeout(probe_wait, HostClient::connect(socket, "stage-activate-probe")).await {
            Ok(Ok((client, hello))) => {
                drop(client);
                match HostHelloInfo::from_response(&hello) {
                    Some(info) => match verify_activation_hello(&info, expected_version, prior_boot_id) {
                        Ok(()) => return Ok(info),
                        Err(why) => last_probe_err = why,
                    },
                    None => last_probe_err = format!("unexpected hello reply: {hello:?}"),
                }
            }
            Ok(Err(err)) => {
                last_probe_err = err.to_string();
            }
            Err(_) => {
                last_probe_err = "timed out waiting for host Hello".to_owned();
            }
        }
        if child_exit.is_none() {
            if let Some(child) = candidate.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    child_exit = Some(status);
                }
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(match child_exit {
                Some(status) => format!("candidate host exited ({status}); {last_probe_err}"),
                None => last_probe_err,
            });
        }
        tokio::time::sleep(Duration::from_millis(50).min(remaining)).await;
    }
}

fn previous_host_reply_is_serving(reply: &HostResponse) -> bool {
    match reply {
        HostResponse::Hello { .. } => true,
        HostResponse::Error { code, .. } => code == HostErrorCode::ProtocolMismatch.as_str(),
        _ => false,
    }
}

async fn wait_for_previous_host_serving(
    socket: &Path,
    prev_child: &mut Option<std::process::Child>,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_probe_err = "timed out waiting for previous host to answer".to_owned();
    let mut child_exit = None;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(match child_exit {
                Some(status) => format!("previous host exited ({status}); {last_probe_err}"),
                None => last_probe_err,
            });
        }
        let probe_wait = remaining.min(Duration::from_secs(2));
        match tokio::time::timeout(probe_wait, HostClient::connect_any(socket, "stage-activate-rollback-probe")).await {
            Ok(Ok((client, reply))) => {
                drop(client);
                if previous_host_reply_is_serving(&reply) {
                    return Ok(());
                }
                last_probe_err = format!("unexpected rollback probe reply: {reply:?}");
            }
            Ok(Err(err)) => {
                last_probe_err = err.to_string();
            }
            Err(_) => {
                last_probe_err = "timed out waiting for previous host to answer".to_owned();
            }
        }
        if child_exit.is_none() {
            if let Some(child) = prev_child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    child_exit = Some(status);
                }
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(match child_exit {
                Some(status) => format!("previous host exited ({status}); {last_probe_err}"),
                None => last_probe_err,
            });
        }
        tokio::time::sleep(Duration::from_millis(50).min(remaining)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_install_refuses_the_boot_service_and_only_it() {
        assert_eq!(install_refusal(MachineRunMode::Boot, true), Some(MSIX_BOOT_REFUSAL));
        assert_eq!(install_refusal(MachineRunMode::User, true), None);
        assert_eq!(install_refusal(MachineRunMode::Boot, false), None);
        assert_eq!(install_refusal(MachineRunMode::User, false), None);
        assert!(MSIX_BOOT_REFUSAL
            .starts_with("Unattended boot service mode is not available for Microsoft Store (MSIX) installations"));
        let said = ServiceError::Unsupported(MSIX_BOOT_REFUSAL).to_string();
        assert_eq!(said, MSIX_BOOT_REFUSAL);
        // A test runs outside any package.
        assert!(!running_in_msix_package());
    }

    #[test]
    fn a_process_outside_a_package_installs_the_boot_service_as_before() {
        let tmp = tempfile::tempdir().unwrap();
        // Refused for its missing release, not for its mode: the MSIX check passes it on.
        let env = cf_base::env::Env::from_process();
        let refused =
            install_service_with_options(tmp.path(), &tmp.path().join("none"), MachineRunMode::Boot, &env, false)
                .unwrap_err();
        assert!(matches!(refused, ServiceError::InvalidRelease { .. }), "{refused}");
    }

    #[test]
    fn service_templates_render_cleanly_for_macos_linux_and_windows() {
        let host = Path::new("/home/alice/.consensflow4/current/cf-host");
        let cf4 = Path::new("/home/alice/.consensflow4/current/cf4");
        let home = Path::new("/home/alice/.consensflow4");

        let plist_user = render_macos_plist(host, cf4, home, MachineRunMode::User, Some("alice"));
        assert!(plist_user.contains(MACOS_SERVICE_LABEL));
        assert!(plist_user.contains("<string>user</string>"));
        assert!(!plist_user.contains("<key>UserName</key>"));

        let plist_boot = render_macos_plist(host, cf4, home, MachineRunMode::Boot, Some("alice"));
        assert!(plist_boot.contains("<key>UserName</key>"));
        assert!(plist_boot.contains("<string>alice</string>"));
        assert!(plist_boot.contains("<string>boot</string>"));

        let unit = render_systemd_unit(host, cf4, home, MachineRunMode::User);
        assert!(unit.contains("ExecStart=\"/home/alice/.consensflow4/current/cf-host\""));
        assert!(unit.contains("CF4_RUN_MODE=user"));

        let sch = windows_schtasks_create_args(
            Path::new(r"C:\cf\cf-host.exe"),
            Path::new(r"C:\cf\cf4.exe"),
            Path::new(r"C:\cf\home"),
        );
        assert!(sch.contains(&"ONLOGON".to_owned()));
        assert!(sch.contains(&WINDOWS_SERVICE_NAME.to_owned()));
    }

    #[cfg(unix)]
    fn sh_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "'\\''"))
    }

    #[cfg(unix)]
    fn write_exec(path: &Path, content: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn write_dummy_cf4(release_dir: &Path) {
        write_exec(&release_dir.join("cf4"), "#!/bin/sh\nexit 0\n");
    }

    #[cfg(unix)]
    fn write_mock_host(release_dir: &Path, version: &str, boot: &str, mode: &str, pidfile: &Path) {
        let exe = std::env::current_exe().unwrap();
        let script = format!(
            "#!/bin/sh\n\
             SOCK=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --socket) SOCK=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             CF4_MOCK_HOST_SOCKET=\"$SOCK\" \\\n\
             CF4_MOCK_HOST_VERSION={} \\\n\
             CF4_MOCK_HOST_BOOT={} \\\n\
             CF4_MOCK_HOST_MODE={} \\\n\
             CF4_MOCK_HOST_PIDFILE={} \\\n\
               exec {} --exact 'service::tests::mock_host_entrypoint' --ignored --test-threads=1\n",
            sh_quote(version),
            sh_quote(boot),
            sh_quote(mode),
            sh_quote(&pidfile.to_string_lossy()),
            sh_quote(&exe.to_string_lossy()),
        );
        write_exec(&release_dir.join("cf-host"), &script);
        write_dummy_cf4(release_dir);
    }

    #[cfg(unix)]
    struct MockHostGuard {
        pidfile: PathBuf,
    }

    #[cfg(unix)]
    impl MockHostGuard {
        fn new(dir: &Path) -> Self {
            Self { pidfile: dir.join("mock-pids.txt") }
        }

        fn pidfile(&self) -> &Path {
            &self.pidfile
        }
    }

    #[cfg(unix)]
    impl Drop for MockHostGuard {
        fn drop(&mut self) {
            let Ok(text) = std::fs::read_to_string(&self.pidfile) else {
                return;
            };
            let self_pid = std::process::id();
            for line in text.lines() {
                let Ok(raw) = line.trim().parse::<i32>() else {
                    continue;
                };
                if raw > 0 && raw as u32 != self_pid {
                    if let Some(pid) = rustix::process::Pid::from_raw(raw) {
                        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    async fn start_mock_host(release_dir: &Path, cf_home: &Path, socket: &Path) -> Option<HostHelloInfo> {
        let (host_bin, cf4_bin) = release_binaries(release_dir);
        let child = spawn_detached_host(&host_bin, &cf4_bin, cf_home, socket).unwrap();
        if let Some(c) = child {
            std::mem::forget(c);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok((client, reply)) = HostClient::connect_any(socket, "test-start-mock").await {
                let info = HostHelloInfo::from_response(&reply);
                drop(client);
                return info;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("mock host in {} failed to bind {}", release_dir.display(), socket.display());
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "helper subprocess invoked by stage_activate regression tests"]
    fn mock_host_entrypoint() {
        use std::io::Write as _;

        use cf_proto::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

        use crate::server::WireFrame;

        let env = cf_base::env::Env::from_process();
        let Some(socket_path) = env.path("CF4_MOCK_HOST_SOCKET") else {
            return;
        };
        let version = env.text("CF4_MOCK_HOST_VERSION").unwrap_or("4.0.0-mock").to_owned();
        let boot_raw = env.text("CF4_MOCK_HOST_BOOT").unwrap_or("auto");
        let boot_id = if boot_raw == "auto" { uuid::Uuid::new_v4().to_string() } else { boot_raw.to_owned() };
        let mode = env.text("CF4_MOCK_HOST_MODE").unwrap_or("hello").to_owned();
        if let Some(pidfile) = env.path("CF4_MOCK_HOST_PIDFILE") {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(pidfile) {
                let _ = writeln!(f, "{}", std::process::id());
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            if let Some(parent) = socket_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::remove_file(&socket_path);
            let listener = tokio::net::UnixListener::bind(&socket_path).unwrap();
            let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
            let safety = tokio::time::sleep(Duration::from_secs(30));
            tokio::pin!(safety);

            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.wait_for(|stopped| *stopped) => break,
                    _ = &mut safety => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let version = version.clone();
                        let boot_id = boot_id.clone();
                        let mode = mode.clone();
                        let stop_tx = stop_tx.clone();
                        tokio::spawn(async move {
                            let (read, mut write) = tokio::io::split(stream);
                            let mut lines = BufReader::new(read).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                let Ok(WireFrame::Request { id, req }) = serde_json::from_str::<WireFrame>(&line) else {
                                    continue;
                                };
                                let (res, should_stop) = match req {
                                    HostRequest::Hello { .. } if mode == "old-protocol" => (
                                        HostResponse::Error {
                                            code: HostErrorCode::ProtocolMismatch.as_str().to_owned(),
                                            message: format!(
                                                "expected protocol {}, got {}",
                                                PROTOCOL_VERSION - 1,
                                                PROTOCOL_VERSION
                                            ),
                                        },
                                        false,
                                    ),
                                    HostRequest::Hello { .. } => (
                                        HostResponse::Hello {
                                            protocol_version: PROTOCOL_VERSION,
                                            min_protocol: MIN_PROTOCOL_VERSION,
                                            max_protocol: PROTOCOL_VERSION,
                                            host_id: "mock-host".to_owned(),
                                            boot_id: boot_id.clone(),
                                            host_version: version.clone(),
                                            host_pid: std::process::id(),
                                            os: std::env::consts::OS.to_owned(),
                                            arch: std::env::consts::ARCH.to_owned(),
                                            hostname: "mock".to_owned(),
                                            home_dir: String::new(),
                                            path_sep: "/".to_owned(),
                                            capabilities: Vec::new(),
                                            max_frame_bytes: 1_048_576,
                                        },
                                        false,
                                    ),
                                    HostRequest::Shutdown if mode == "ignore-shutdown" => (HostResponse::Ok, false),
                                    HostRequest::Shutdown => (HostResponse::Ok, true),
                                    _ => (HostResponse::Ok, false),
                                };
                                let mut out = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                                out.push('\n');
                                if write.write_all(out.as_bytes()).await.is_err() {
                                    return;
                                }
                                let _ = write.flush().await;
                                if should_stop {
                                    let _ = write.shutdown().await;
                                    let _ = stop_tx.send(true);
                                    return;
                                }
                            }
                        });
                    }
                }
            }
            drop(listener);
            let _ = std::fs::remove_file(&socket_path);
        });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_reports_pointer_only_when_previous_host_exits_without_serving() {
        let tmp = tempfile::tempdir().unwrap();
        let cf_home = tmp.path().join("h");
        let prev_dir = cf_home.join("r/good");
        let bad_dir = cf_home.join("r/bad");
        std::fs::create_dir_all(&prev_dir).unwrap();
        std::fs::create_dir_all(&bad_dir).unwrap();

        // Point current to `good` release first (placeholder binary that exits without serving).
        write_exec(&prev_dir.join("cf-host"), "#!/bin/sh\nexit 0\n");
        write_dummy_cf4(&prev_dir);
        set_current_release(&cf_home, &prev_dir).unwrap();

        // Broken candidate exits immediately without binding host.sock.
        write_exec(&bad_dir.join("cf-host"), "#!/bin/sh\nexit 1\n");
        write_dummy_cf4(&bad_dir);

        let err = stage_activate(&cf_home, &bad_dir, "4.0.0-bad", Duration::from_millis(400)).await.unwrap_err();
        assert!(
            matches!(err, ServiceError::RollbackPointerOnly { .. }),
            "dead previous host must report RollbackPointerOnly, not healthy RolledBack: {err:?}"
        );
        assert_eq!(
            read_current_release(&cf_home).as_deref(),
            Some(prev_dir.as_path()),
            "current pointer must roll back to previous release"
        );
        assert!(!probe_host_running(&cf_home.join("host.sock")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_rejects_missing_cf4_without_stopping_running_host() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/prev");
        let bad_dir = cf_home.join("r/missing-cf4");

        write_mock_host(&prev_dir, "4.0.0-prev", "boot-prev-fixed", "hello", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let running = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

        // Staged release has cf-host but is missing cf4.
        write_exec(&bad_dir.join("cf-host"), "#!/bin/sh\nexit 0\n");

        let err = stage_activate(&cf_home, &bad_dir, "4.0.0-new", Duration::from_millis(500)).await.unwrap_err();
        assert!(matches!(err, ServiceError::InvalidRelease { .. }), "{err:?}");
        assert!(err.to_string().contains("cf4"), "{err}");
        assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));

        // Existing host must still be serving untouched with the exact same boot_id.
        let (_client, reply) = HostClient::connect(&socket, "verify-still-up").await.unwrap();
        let still = HostHelloInfo::from_response(&reply).unwrap();
        assert_eq!(still.boot_id, running.boot_id);
        assert_eq!(still.host_version, "4.0.0-prev");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_aborts_on_stop_timeout_without_mutating_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/prev");
        let new_dir = cf_home.join("r/new");

        write_mock_host(&prev_dir, "4.0.0-prev", "boot-stubborn", "ignore-shutdown", guard.pidfile());
        write_mock_host(&new_dir, "4.0.0-new", "auto", "hello", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let running = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("stubborn hello");

        let err = stage_activate(&cf_home, &new_dir, "4.0.0-new", Duration::from_millis(300)).await.unwrap_err();
        assert!(matches!(err, ServiceError::StopTimeout { .. }), "{err:?}");
        assert_eq!(
            read_current_release(&cf_home).as_deref(),
            Some(prev_dir.as_path()),
            "pointer must NOT mutate when old host fails to stop"
        );
        let (_client, reply) = HostClient::connect(&socket, "verify-stubborn").await.unwrap();
        let still = HostHelloInfo::from_response(&reply).unwrap();
        assert_eq!(still.boot_id, running.boot_id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_rejects_wrong_version_fresh_boot_with_and_without_prior_boot_id() {
        // Case 1: NO prior host running (prior_boot_id = None), candidate boots fresh with wrong version.
        {
            let tmp = tempfile::tempdir().unwrap();
            let guard = MockHostGuard::new(tmp.path());
            let cf_home = tmp.path().join("h");
            let socket = cf_home.join("host.sock");
            let bad_dir = cf_home.join("r/wrong-ver");
            write_mock_host(&bad_dir, "4.0.0-wrong", "auto", "hello", guard.pidfile());

            let err =
                stage_activate(&cf_home, &bad_dir, "4.0.0-expected", Duration::from_millis(500)).await.unwrap_err();
            assert!(matches!(err, ServiceError::ActivationFailed { .. }), "{err:?}");
            assert!(err.to_string().contains("4.0.0-wrong") && err.to_string().contains("4.0.0-expected"), "{err}");
            assert!(!probe_host_running(&socket), "wrong-version candidate must be stopped after rejection");
        }

        // Case 2: Prior serving host running (prior_boot_id = Some), candidate boots fresh with a NEW boot_id
        // but WRONG version -> must reject and roll back to serving previous host.
        {
            let tmp = tempfile::tempdir().unwrap();
            let guard = MockHostGuard::new(tmp.path());
            let cf_home = tmp.path().join("h");
            let socket = cf_home.join("host.sock");
            let prev_dir = cf_home.join("r/prev");
            let bad_dir = cf_home.join("r/wrong-ver");
            write_mock_host(&prev_dir, "4.0.0-prev", "auto", "hello", guard.pidfile());
            write_mock_host(&bad_dir, "4.0.0-prev", "auto", "hello", guard.pidfile());
            set_current_release(&cf_home, &prev_dir).unwrap();
            let before = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

            let err =
                stage_activate(&cf_home, &bad_dir, "4.0.0-expected", Duration::from_millis(600)).await.unwrap_err();
            assert!(matches!(err, ServiceError::RolledBack { .. }), "{err:?}");
            assert!(err.to_string().contains("4.0.0-prev") && err.to_string().contains("4.0.0-expected"), "{err}");
            assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));

            let (_client, reply) = HostClient::connect(&socket, "verify-rollback").await.unwrap();
            let restored = HostHelloInfo::from_response(&reply).unwrap();
            assert_eq!(restored.host_version, "4.0.0-prev");
            assert_ne!(restored.boot_id, before.boot_id, "previous host was cleanly restarted");
        }

        // Case 3: Prior serving host had fixed boot_id; candidate reports matching version but SAME boot_id -> rejected.
        {
            let tmp = tempfile::tempdir().unwrap();
            let guard = MockHostGuard::new(tmp.path());
            let cf_home = tmp.path().join("h");
            let socket = cf_home.join("host.sock");
            let prev_dir = cf_home.join("r/prev");
            let sticky_dir = cf_home.join("r/sticky");
            write_mock_host(&prev_dir, "4.0.0-prev", "boot-sticky", "hello", guard.pidfile());
            write_mock_host(&sticky_dir, "4.0.0-expected", "boot-sticky", "hello", guard.pidfile());
            set_current_release(&cf_home, &prev_dir).unwrap();
            let _ = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

            let err =
                stage_activate(&cf_home, &sticky_dir, "4.0.0-expected", Duration::from_millis(600)).await.unwrap_err();
            assert!(matches!(err, ServiceError::RolledBack { .. }), "{err:?}");
            assert!(err.to_string().contains("did not rotate"), "{err}");
            assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_recovers_serving_previous_host_on_failed_spawn() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/prev");
        let bad_dir = cf_home.join("r/bad-spawn");

        write_mock_host(&prev_dir, "4.0.0-prev", "auto", "hello", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let before = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

        // Nonexistent shebang interpreter guarantees execve ENOENT (even as root).
        write_exec(&bad_dir.join("cf-host"), "#!/nonexistent/cf4-missing-interpreter\n");
        write_dummy_cf4(&bad_dir);

        let err = stage_activate(&cf_home, &bad_dir, "4.0.0-new", Duration::from_millis(600)).await.unwrap_err();
        assert!(matches!(err, ServiceError::RolledBack { .. }), "{err:?}");
        assert!(err.to_string().contains("failed to start candidate host"), "{err}");
        assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));

        let (_client, reply) = HostClient::connect(&socket, "verify-spawn-recovery").await.unwrap();
        let restored = HostHelloInfo::from_response(&reply).unwrap();
        assert_eq!(restored.host_version, "4.0.0-prev");
        assert_ne!(restored.boot_id, before.boot_id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_recovers_serving_previous_host_on_pointer_update_error() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/prev");
        let new_dir = cf_home.join("r/new");

        write_mock_host(&prev_dir, "4.0.0-prev", "auto", "hello", guard.pidfile());
        write_mock_host(&new_dir, "4.0.0-new", "auto", "hello", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let before = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

        // Block `set_current_release`'s temporary symlink path with a directory (fails even as root).
        let tmp_blocker = cf_home.join(format!("current.{}.tmp", std::process::id()));
        std::fs::create_dir_all(tmp_blocker.join("keep")).unwrap();

        let err = stage_activate(&cf_home, &new_dir, "4.0.0-new", Duration::from_millis(600)).await.unwrap_err();
        assert!(matches!(err, ServiceError::RolledBack { .. }), "{err:?}");
        assert!(err.to_string().contains("failed to update active release pointer"), "{err}");
        assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));

        let (_client, reply) = HostClient::connect(&socket, "verify-ptr-recovery").await.unwrap();
        let restored = HostHelloInfo::from_response(&reply).unwrap();
        assert_eq!(restored.host_version, "4.0.0-prev");
        assert_ne!(restored.boot_id, before.boot_id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_rolls_back_to_serving_older_protocol_previous_host() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/old-proto");
        let bad_dir = cf_home.join("r/bad");

        write_mock_host(&prev_dir, "4.0.0-old", "auto", "old-protocol", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let _ = start_mock_host(&prev_dir, &cf_home, &socket).await;

        write_exec(&bad_dir.join("cf-host"), "#!/bin/sh\nexit 1\n");
        write_dummy_cf4(&bad_dir);

        let err = stage_activate(&cf_home, &bad_dir, "4.0.0-new", Duration::from_millis(600)).await.unwrap_err();
        assert!(
            matches!(err, ServiceError::RolledBack { .. }),
            "older-protocol previous host serving via connect_any must confirm RolledBack: {err:?}"
        );
        assert_eq!(read_current_release(&cf_home).as_deref(), Some(prev_dir.as_path()));

        let (_client, reply) = HostClient::connect_any(&socket, "verify-old-proto").await.unwrap();
        assert!(
            matches!(reply, HostResponse::Error { ref code, .. } if code == HostErrorCode::ProtocolMismatch.as_str()),
            "{reply:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_reports_rollback_failed_when_pointer_restore_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let cf_home = tmp.path().join("h");
        let prev_dir = cf_home.join("r/prev");
        let bad_dir = cf_home.join("r/bad-corrupt-link");

        write_exec(&prev_dir.join("cf-host"), "#!/bin/sh\nexit 0\n");
        write_dummy_cf4(&prev_dir);
        set_current_release(&cf_home, &prev_dir).unwrap();

        // Candidate replaces `current` with a non-empty directory so rename() on rollback fails with EISDIR/ENOTEMPTY.
        let corrupt = format!(
            "#!/bin/sh\nrm -f {0} && mkdir -p {0}/blocker\nexit 1\n",
            sh_quote(&cf_home.join("current").to_string_lossy())
        );
        write_exec(&bad_dir.join("cf-host"), &corrupt);
        write_dummy_cf4(&bad_dir);

        let err = stage_activate(&cf_home, &bad_dir, "4.0.0-bad", Duration::from_millis(400)).await.unwrap_err();
        assert!(
            matches!(err, ServiceError::RollbackFailed { .. }),
            "pointer restore failure must report RollbackFailed: {err:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stage_activate_succeeds_with_matching_version_and_rotated_boot_id() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = MockHostGuard::new(tmp.path());
        let cf_home = tmp.path().join("h");
        let socket = cf_home.join("host.sock");
        let prev_dir = cf_home.join("r/prev");
        let new_dir = cf_home.join("r/new");

        write_mock_host(&prev_dir, "4.0.0-prev", "auto", "hello", guard.pidfile());
        write_mock_host(&new_dir, "4.0.0-new", "auto", "hello", guard.pidfile());
        set_current_release(&cf_home, &prev_dir).unwrap();
        let before = start_mock_host(&prev_dir, &cf_home, &socket).await.expect("prev hello");

        let outcome = stage_activate(&cf_home, &new_dir, "4.0.0-new", Duration::from_secs(2)).await.unwrap();
        assert_eq!(outcome.active_release, new_dir);
        assert_eq!(outcome.previous_release.as_deref(), Some(prev_dir.as_path()));
        assert_eq!(outcome.host_version, "4.0.0-new");
        assert_ne!(outcome.boot_id, before.boot_id);
        assert_eq!(read_current_release(&cf_home).as_deref(), Some(new_dir.as_path()));

        let (_client, reply) = HostClient::connect(&socket, "verify-activated").await.unwrap();
        let live = HostHelloInfo::from_response(&reply).unwrap();
        assert_eq!(live.host_version, "4.0.0-new");
        assert_eq!(live.boot_id, outcome.boot_id);
    }

    #[test]
    fn probe_host_running_is_false_when_nothing_listens() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("host.sock");
        assert!(!probe_host_running(&socket));
        // A file left at the socket path (a host that died) is not a running host.
        std::fs::write(&socket, b"").unwrap();
        assert!(!probe_host_running(&socket));
    }

    #[cfg(unix)]
    #[test]
    fn probe_host_running_is_true_while_a_listener_is_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("host.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(probe_host_running(&socket));
        drop(listener);
        let _ = std::fs::remove_file(&socket);
        assert!(!probe_host_running(&socket));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn probe_host_running_is_true_while_the_named_pipe_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("host.sock");
        let server = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(crate::wire::pipe_name(&socket))
            .unwrap();
        assert!(probe_host_running(&socket));
        drop(server);
        assert!(!probe_host_running(&socket));
    }

    #[test]
    fn service_status_reports_not_running_without_a_host() {
        let tmp = tempfile::tempdir().unwrap();
        let env = cf_base::env::Env::from_pairs([("HOME", tmp.path().to_string_lossy().into_owned())]);
        std::fs::write(tmp.path().join("host.sock"), b"").unwrap();
        let status = service_status(tmp.path(), MachineRunMode::User, &env);
        assert!(!status.running, "{status:?}");
    }
}
