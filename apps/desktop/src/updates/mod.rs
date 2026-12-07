//! The window's own updates: how it was installed, and so whether it looks for an update and
//! may install one itself; the person's channel; and the [`manager::UpdateManager`] that checks the signed
//! feed, downloads a verified file, and hands it to the installer.
//!
//! What the window's commands (`UPD-12`, in `main.rs`) need and is tested without a window lives
//! here: the [`UpdatesState`] they share, the release page of a version, the channels a person
//! may choose, and the macOS Local Network settings pane.

use std::path::PathBuf;

use cf_base::env::Env;
use cf_host::desktop_feed::{release_tag_url, Channel};

pub mod floor;
pub mod install_kind;
#[cfg(target_os = "macos")]
#[allow(dead_code, reason = "wired into updates_install by UPD-14")]
pub mod macos_install;
pub mod manager;
pub mod prefs;
#[cfg(feature = "test-door")]
pub mod test_override;

use manager::{InstallTicket, SwapMarker, UpdateManager, UpdatePhase, UpdateSnapshot, UpdaterConfig};

/// The event every changed [`UpdateSnapshot`] is emitted as.
pub const CHANGED_EVENT: &str = "updates://changed";
/// The event the "Check for Updates…" menu item emits: the pages open their Updates dialog.
pub const OPEN_DIALOG_EVENT: &str = "updates://open-dialog";
/// The menu item's id.
pub const CHECK_MENU_ID: &str = "check_for_updates";
/// What `updates_install` says until the platform installers are wired into it (`UPD-14` with
/// `macos_install` on macOS, `UPD-16b` on Windows).
pub const INSTALL_NOT_WIRED: &str = "in-app install not yet wired on this platform";

/// The Local Network privacy pane, on macOS 15 to 26.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested on every system"))]
const LOCAL_NETWORK_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
/// The Privacy & Security pane: where macOS 27 and later (and anything unknown) are sent.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested on every system"))]
const SECURITY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security";

/// The window's updater, or why it has none. Managed as Tauri state.
pub struct UpdatesState {
    manager: Result<UpdateManager, String>,
}

impl UpdatesState {
    /// The updater of the running window, reading the `test-door` fixture from `env` in
    /// `test-door` builds only. A window with no home folder, a refused fixture, or no TLS has
    /// no updater; it says why on every command.
    pub fn start(env: &Env, cf_home: Option<PathBuf>) -> Self {
        let manager = config_for(env, cf_home).and_then(UpdateManager::with_https);
        Self { manager }
    }

    pub fn manager(&self) -> Result<&UpdateManager, String> {
        self.manager.as_ref().map_err(|why| format!("Updates are unavailable: {why}"))
    }
}

/// The running window's updater configuration.
fn config_for(env: &Env, cf_home: Option<PathBuf>) -> Result<UpdaterConfig, String> {
    let cf_home = cf_home.ok_or_else(|| "no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned())?;
    let install_kind = install_kind::detect_install_kind(env);
    let config = UpdaterConfig::new(cf_home, env!("CARGO_PKG_VERSION"), install_kind);
    #[cfg(feature = "test-door")]
    let config = test_override::with_fixture(env, config)?;
    Ok(config)
}

/// A channel a person may choose: `alpha` or `stable` (never `canary`).
pub fn parse_selectable_channel(raw: &str) -> Result<Channel, String> {
    match raw {
        "alpha" => Ok(Channel::Alpha),
        "stable" => Ok(Channel::Stable),
        other => Err(format!("Unknown update channel {other:?}: choose alpha or stable.")),
    }
}

/// The version on offer in `phase`, if any.
fn offered_version(phase: &UpdatePhase) -> Option<&str> {
    match phase {
        UpdatePhase::Available { version, .. }
        | UpdatePhase::Downloading { version, .. }
        | UpdatePhase::Ready { version, .. }
        | UpdatePhase::Installing { version, .. }
        | UpdatePhase::Swapped { version, .. } => Some(version),
        UpdatePhase::Idle { up_to_date_version } => up_to_date_version.as_deref(),
        UpdatePhase::Checking | UpdatePhase::Error { .. } => None,
    }
}

/// The release page of `requested`, or of the version `snapshot` offers. Built only from a
/// canonical version, never from a URL the pages or the feed gave.
pub fn release_page_url(requested: Option<&str>, snapshot: &UpdateSnapshot) -> Result<String, String> {
    let version = match requested {
        Some(version) => version,
        None => offered_version(&snapshot.phase).ok_or_else(|| "No release is on offer to open.".to_owned())?,
    };
    release_tag_url(version).map_err(|_| format!("{version:?} is not a release version."))
}

/// Which settings pane to open for Local Network access on a Mac of `macos_major`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested on every system"))]
pub fn local_network_settings_url(macos_major: Option<u32>) -> &'static str {
    match macos_major {
        Some(15..=26) => LOCAL_NETWORK_PANE,
        _ => SECURITY_PANE,
    }
}

/// The installer until each platform's is wired (`UPD-13` on macOS, `UPD-16b` on Windows): it
/// replaces nothing and fails, so the verified file stays `Ready` with `install_error`.
pub fn platform_install_stub(_ticket: &InstallTicket, _marker: &SwapMarker) -> Result<(), String> {
    Err(INSTALL_NOT_WIRED.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::install_kind::InstallKind;
    use super::*;

    fn snapshot(phase: UpdatePhase) -> UpdateSnapshot {
        UpdateSnapshot {
            install_kind: InstallKind::DevOrCandidate { reason: "test".to_owned() },
            current_version: "4.0.0-alpha.6".to_owned(),
            channel: Channel::Alpha,
            preference_problem: None,
            polling_enabled: false,
            in_app_supported: false,
            local_network_notice: None,
            last_checked_ms: None,
            backoff_until_ms: None,
            swapped: false,
            phase,
        }
    }

    #[test]
    fn only_alpha_and_stable_may_be_chosen() {
        assert_eq!(parse_selectable_channel("alpha").unwrap(), Channel::Alpha);
        assert_eq!(parse_selectable_channel("stable").unwrap(), Channel::Stable);
        for bad in ["canary", "Alpha", " stable", "", "beta"] {
            assert!(parse_selectable_channel(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_release_page_is_built_from_a_canonical_version_only() {
        let idle = snapshot(UpdatePhase::Idle { up_to_date_version: None });
        assert_eq!(
            release_page_url(Some("4.0.0-alpha.7"), &idle).unwrap(),
            "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7"
        );
        for bad in [
            "v4.0.0",
            "4.0",
            "04.0.0",
            "4.0.0 ",
            "4.0.0+build.1",
            "4.0.0/../../evil",
            "4.0.0?x=1",
            "4.0.0#frag",
            "4.0.0\n",
            "https://evil.example.com",
            "4.0.0-alpha.7/../../../../evil.example.com",
            "",
        ] {
            assert!(release_page_url(Some(bad), &idle).is_err(), "expected refusal for {bad:?}");
        }
        assert!(release_page_url(None, &idle).is_err(), "nothing on offer");
        assert!(release_page_url(None, &snapshot(UpdatePhase::Checking)).is_err());
    }

    #[test]
    fn with_no_version_given_the_offered_one_is_opened() {
        let available = snapshot(UpdatePhase::Available {
            version: "4.0.0-alpha.9".to_owned(),
            pub_date: String::new(),
            notes: String::new(),
            page_url: "https://evil.example.com/not-used".to_owned(),
            target_size: None,
            in_app: true,
            manual_reason: None,
            os_too_old: None,
            host_compatibility: manager::HostCompatibilityView::Unknown,
        });
        assert_eq!(
            release_page_url(None, &available).unwrap(),
            "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.9"
        );
    }

    #[test]
    fn the_local_network_pane_depends_on_the_macos_version() {
        assert_eq!(local_network_settings_url(Some(15)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(26)), LOCAL_NETWORK_PANE);
        assert_eq!(local_network_settings_url(Some(27)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(Some(14)), SECURITY_PANE);
        assert_eq!(local_network_settings_url(None), SECURITY_PANE);
    }

    /// The `CF4_TEST_UPDATER_*` names appear only in the `test-door` fixture module, and in
    /// `install_kind.rs` under `cfg(feature = "test-door")` (or `test`).
    #[test]
    fn the_test_updater_variables_are_read_only_in_test_door_builds() {
        let sources = [
            ("main.rs", include_str!("../main.rs")),
            ("machines.rs", include_str!("../machines.rs")),
            ("link.rs", include_str!("../link.rs")),
            ("test_door.rs", include_str!("../test_door.rs")),
            ("updates/manager.rs", include_str!("manager.rs")),
            ("updates/prefs.rs", include_str!("prefs.rs")),
            ("updates/floor.rs", include_str!("floor.rs")),
        ];
        for (name, text) in sources {
            assert!(!text.contains("CF4_TEST_UPDATER"), "{name} names a CF4_TEST_UPDATER_* variable");
        }
        let this = include_str!("mod.rs");
        let code = this.split("#[cfg(test)]").next().unwrap();
        assert!(!code.contains("CF4_TEST_UPDATER"));
        assert!(code.contains("#[cfg(feature = \"test-door\")]\npub mod test_override;"));
        assert!(code
            .contains("#[cfg(feature = \"test-door\")]\n    let config = test_override::with_fixture(env, config)?;"));

        let kind = include_str!("install_kind.rs");
        let kind_code = kind.split("#[cfg(test)]\n#[allow").next().unwrap();
        assert!(kind_code.contains(
            "#[cfg(any(test, feature = \"test-door\"))]\npub const TEST_UPDATER_URL_VAR: &str = \"CF4_TEST_UPDATER_URL\";"
        ));
        assert_eq!(kind_code.matches("TEST_UPDATER_URL_VAR).is_some()").count(), 1);
        assert!(kind_code.contains(
            "#[cfg(feature = \"test-door\")]\n    let test_updater_url_set = env.text(TEST_UPDATER_URL_VAR).is_some();\n    #[cfg(not(feature = \"test-door\"))]\n    let test_updater_url_set = false;"
        ));
    }
}
