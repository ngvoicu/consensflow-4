//! The macOS Local Network notice (`UPD-14`): once per version, after the window has been
//! updated on macOS 15 or later, it says that macOS may ask again before ConsensFlow 4 reaches
//! machines on the local network (an SSH host on the LAN), and where that is turned on.
//!
//! [`local_network_notice_for`] decides, purely, from the Mac's major version, whether this
//! home folder was used before ([`detect_earlier_run`], read before the host can create its
//! board), the running version and the version the notice was last seen for.

use std::path::Path;

use super::manager::LocalNetworkNotice;

/// The Local Network privacy pane, on macOS 15 to 26.
pub const LOCAL_NETWORK_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
/// The Privacy & Security pane: where macOS 27 and later (and anything unknown) are sent.
pub const SECURITY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security";
/// Where the switch is, said in words, for when no pane opens straight to it.
pub const MANUAL_PATH: &str = "System Settings → Privacy & Security → Local Network";

/// The first macOS with Local Network privacy for apps.
const FIRST_LOCAL_NETWORK_MACOS: u32 = 15;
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

/// The notice to show, if any: only on macOS 15 or later, only when this home folder was used
/// before (a first install is not an upgrade), and only until it has been seen for
/// `current_version`.
pub fn local_network_notice_for(
    macos_major: Option<u32>,
    earlier_run: bool,
    current_version: &str,
    seen_version: Option<&str>,
) -> Option<LocalNetworkNotice> {
    let major = macos_major.filter(|major| *major >= FIRST_LOCAL_NETWORK_MACOS)?;
    if !earlier_run || seen_version == Some(current_version) {
        return None;
    }
    let settings_url = local_network_settings_url(Some(major));
    let where_to = if settings_url == LOCAL_NETWORK_PANE {
        format!("turn ConsensFlow 4 on in {MANUAL_PATH}")
    } else {
        format!("open Privacy & Security, choose Local Network, and turn ConsensFlow 4 on ({MANUAL_PATH})")
    };
    Some(LocalNetworkNotice {
        version: current_version.to_owned(),
        title: "Local Network access after this update".to_owned(),
        body: format!(
            "ConsensFlow 4 was updated to {current_version}. macOS may ask again, or quietly refuse, before \
             ConsensFlow 4 reaches machines on your local network, such as an SSH host on your LAN. If a \
             connection to one fails, {where_to}."
        ),
        settings_url: settings_url.to_owned(),
        manual_path: MANUAL_PATH.to_owned(),
    })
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

    const V: &str = "4.0.0-alpha.7";

    #[test]
    fn the_pane_depends_on_the_macos_version() {
        assert_eq!(local_network_settings_url(Some(15)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(26)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(27)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(Some(14)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(None), SECURITY_PANE);
    }

    #[test]
    fn no_notice_before_macos_15_or_when_unknown() {
        assert_eq!(local_network_notice_for(Some(14), true, V, None), None);
        assert_eq!(local_network_notice_for(Some(11), true, V, None), None);
        assert_eq!(local_network_notice_for(None, true, V, None), None);
    }

    #[test]
    fn no_notice_on_a_first_install() {
        assert_eq!(local_network_notice_for(Some(15), false, V, None), None);
        assert_eq!(local_network_notice_for(Some(27), false, V, Some("4.0.0-alpha.6")), None);
    }

    #[test]
    fn macos_15_to_26_open_the_local_network_list() {
        for major in [15, 20, 26] {
            let notice = local_network_notice_for(Some(major), true, V, None).expect("a notice");
            assert!(notice.settings_url.ends_with("?Privacy_LocalNetwork"), "{major}");
            assert_eq!(notice.settings_url, LOCAL_NETWORK_PANE);
            assert_eq!(notice.version, V);
            assert_eq!(notice.manual_path, MANUAL_PATH);
            assert!(notice.body.contains(MANUAL_PATH));
            assert!(notice.body.contains("SSH"));
        }
    }

    #[test]
    fn macos_27_and_later_open_privacy_and_security_and_say_the_way() {
        for major in [27, 30] {
            let notice = local_network_notice_for(Some(major), true, V, None).expect("a notice");
            assert_eq!(notice.settings_url, "x-apple.systempreferences:com.apple.preference.security");
            assert!(!notice.settings_url.contains("Privacy_LocalNetwork"));
            assert_eq!(notice.manual_path, "System Settings → Privacy & Security → Local Network");
            assert!(notice.body.contains("choose Local Network"));
        }
    }

    #[test]
    fn the_notice_is_shown_once_per_version() {
        assert_eq!(local_network_notice_for(Some(15), true, V, Some(V)), None);
        assert!(local_network_notice_for(Some(15), true, V, Some("4.0.0-alpha.6")).is_some());
        assert!(local_network_notice_for(Some(27), true, V, Some("4.0.0-alpha.6")).is_some());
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
