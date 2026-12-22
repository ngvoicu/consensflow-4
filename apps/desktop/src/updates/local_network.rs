//! The macOS privacy panes and the earlier-run markers used by startup notices.

use std::path::Path;

/// The Local Network privacy pane, on macOS 15 to 26.
pub const LOCAL_NETWORK_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
/// The Privacy & Security pane: where macOS 27 and later (and anything unknown) are sent.
pub const SECURITY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security";
/// Where the switch is, said in words, for when no pane opens straight to it.
pub const MANUAL_PATH: &str = "System Settings → Privacy & Security → Local Network";

/// The first macOS with Local Network privacy for apps.
pub const FIRST_LOCAL_NETWORK_MACOS: u32 = 15;
/// The last macOS whose `Privacy_LocalNetwork` anchor is known to open the right list.
const LAST_ANCHORED_MACOS: u32 = 26;

/// What a home folder holds once ConsensFlow 4 has run in it: the board, saved machines, or
/// update preferences.
const EARLIER_RUN_MARKERS: [&str; 3] = ["board.sqlite3", "machines.json", "app/updates.json"];

/// Which settings pane to open for Local Network access on a Mac of `macos_major`.
pub fn local_network_settings_url(macos_major: Option<u32>) -> &'static str {
    match macos_major {
        Some(major) if (FIRST_LOCAL_NETWORK_MACOS..=LAST_ANCHORED_MACOS).contains(&major) => LOCAL_NETWORK_PANE,
        _ => SECURITY_PANE,
    }
}

/// Whether ConsensFlow 4 has run with `cf_home` before. Read it before anything (the host
/// first of all) can create the board in it.
pub fn detect_earlier_run(cf_home: &Path) -> bool {
    EARLIER_RUN_MARKERS.iter().any(|marker| std::fs::symlink_metadata(cf_home.join(marker)).is_ok())
}

/// Opens a fixed macOS System Settings URL with `/usr/bin/open`, holding none of this process's
/// descriptors. A failure names `manual_path` so the user can still navigate by hand.
#[cfg(target_os = "macos")]
#[allow(clippy::disallowed_methods, reason = "a fixed system settings address opened through macOS open, no shell")]
fn open_macos_settings_url(url: &str, manual_path: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let mut command = Command::new("/usr/bin/open");
    command.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cf_process::hold_only_the_streams(&mut command);
    let status = cf_process::while_starting(|| command.spawn())
        .and_then(|mut child| child.wait())
        .map_err(|why| format!("System Settings could not be opened ({why}). Open {manual_path} by hand."))?;
    if status.success() {
        Ok(())
    } else {
        let code = status.code().map_or_else(|| "a signal".to_owned(), |code| format!("exit {code}"));
        Err(format!("System Settings could not be opened ({code}). Open {manual_path} by hand."))
    }
}

/// Opens the pane where Local Network access is granted.
#[cfg(target_os = "macos")]
pub fn open_local_network_settings(macos_major: Option<u32>) -> Result<(), String> {
    open_macos_settings_url(local_network_settings_url(macos_major), MANUAL_PATH)
}

/// Local Network settings are macOS's only.
#[cfg(not(target_os = "macos"))]
pub fn open_local_network_settings(_macos_major: Option<u32>) -> Result<(), String> {
    Err("Local Network settings exist only on macOS.".to_owned())
}

/// Registers ConsensFlow 4 with macOS desktop-control TCC (`kAXTrustedCheckOptionPrompt: true`)
/// and opens the matching System Settings pane (Privacy & Security on macOS 27+, Accessibility on
/// macOS 26 and earlier). Triggered strictly on explicit user click.
#[cfg(target_os = "macos")]
pub fn open_desktop_control_settings() -> Result<(), String> {
    let version = cf_host::desktop::preflight::current_macos_version();
    let _ = cf_host::desktop::preflight::request_macos_control_permission_prompt();
    let url = cf_host::desktop::preflight::macos_control_permission_settings_url(version);
    let manual_path = match version {
        Some((major, minor)) if major > 27 || (major == 27 && minor >= 3) => {
            "System Settings → Privacy & Security → System & App Protection Override"
        }
        Some((27, _)) => "System Settings → Privacy & Security → Device Control and Data Access",
        Some(_) => "System Settings → Privacy & Security → Accessibility",
        None => "System Settings → Privacy & Security",
    };
    open_macos_settings_url(url, manual_path)
}

/// Desktop control privacy settings exist only on macOS.
#[cfg(not(target_os = "macos"))]
pub fn open_desktop_control_settings() -> Result<(), String> {
    Err("macOS Privacy & Security settings exist only on macOS.".to_owned())
}

/// Registers ConsensFlow 4 with macOS Screen Recording TCC (`CGRequestScreenCaptureAccess`) and
/// opens Screen & System Audio Recording in System Settings. Triggered strictly on user click.
#[cfg(target_os = "macos")]
pub fn open_screen_recording_settings() -> Result<(), String> {
    let _ = cf_host::desktop::preflight::request_macos_screen_recording_prompt();
    open_macos_settings_url(
        cf_host::desktop::preflight::MACOS_SCREEN_RECORDING_PANE_URL,
        "System Settings → Privacy & Security → Screen & System Audio Recording",
    )
}

/// Screen Recording privacy settings exist only on macOS.
#[cfg(not(target_os = "macos"))]
pub fn open_screen_recording_settings() -> Result<(), String> {
    Err("macOS Screen Recording settings exist only on macOS.".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_pane_depends_on_the_macos_version() {
        assert_eq!(local_network_settings_url(Some(15)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(26)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(27)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(Some(14)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(None), SECURITY_PANE);
    }

    #[test]
    fn an_earlier_run_is_read_from_the_home_folder() {
        let home = std::env::temp_dir().join(format!("cf4-earlier-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(!detect_earlier_run(&home), "no folder at all");
        std::fs::create_dir_all(home.join("app")).unwrap();
        assert!(!detect_earlier_run(&home), "an empty folder");
        for marker in EARLIER_RUN_MARKERS {
            std::fs::write(home.join(marker), b"").unwrap();
            assert!(detect_earlier_run(&home), "{marker}");
            std::fs::remove_file(home.join(marker)).unwrap();
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}
