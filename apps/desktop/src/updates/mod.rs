//! The window's own updates: how it was installed, and so whether it looks for an update and
//! may install one itself; the person's channel; and the [`manager::UpdateManager`] that checks the signed
//! feed, downloads a verified file, and hands it to the installer.
//!
//! What the window's commands (`UPD-12`, in `main.rs`) need and is tested without a window lives
//! here: the [`UpdatesState`] they share, the release page of a version, and the channels a
//! person may choose. The Mac installer, its relaunch and the Local Network notice have modules
//! of their own.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use cf_base::env::Env;
use cf_host::desktop_feed::{release_tag_url, Channel};

pub mod floor;
pub mod handoff;
pub mod install_kind;
pub mod local_network;
#[cfg(target_os = "macos")]
pub mod macos_install;
#[cfg(target_os = "macos")]
pub mod macos_relaunch;
pub mod manager;
pub mod prefs;
#[cfg(feature = "test-door")]
pub mod test_override;
pub mod win_install;
pub mod win_lifecycle;

use manager::{InstallTicket, SwapMarker, UpdateManager, UpdatePhase, UpdateSnapshot, UpdaterConfig};

/// The event every changed [`UpdateSnapshot`] is emitted as.
pub const CHANGED_EVENT: &str = "updates://changed";
/// The event the "Check for Updates…" menu item emits: the pages open their Updates dialog.
pub const OPEN_DIALOG_EVENT: &str = "updates://open-dialog";
/// The menu item's id.
pub const CHECK_MENU_ID: &str = "check_for_updates";
/// What `updates_install` says where no in-app installer exists (neither macOS nor Windows).
#[cfg_attr(
    any(target_os = "macos", windows),
    allow(dead_code, reason = "macOS installs with macos_install (UPD-14), Windows with win_install (UPD-16b)")
)]
pub const INSTALL_NOT_WIRED: &str = "in-app install not yet wired on this platform";

/// The window's updater, or why it has none. Managed as Tauri state.
pub struct UpdatesState {
    manager: Result<UpdateManager, String>,
    /// What resuming the projects paused for an update said, until the pages take it.
    resume_notice: Mutex<Option<handoff::ResumeNotice>>,
    /// Projects paused for an update are being resumed: never twice at once.
    resuming: AtomicBool,
    /// The local host is being stopped for an install: the window starts no host meanwhile.
    handing_off: AtomicBool,
}

impl UpdatesState {
    /// The updater of the running window, reading the `test-door` fixture from `env` in
    /// `test-door` builds only. A window with no home folder, a refused fixture, or no TLS has
    /// no updater; it says why on every command. `earlier_run` is
    /// [`local_network::detect_earlier_run`], read before the host could create its board: with
    /// it, the macOS Local Network notice is shown once for this version.
    pub fn start(env: &Env, cf_home: Option<PathBuf>, earlier_run: bool) -> Self {
        let manager = config_for(env, cf_home).and_then(UpdateManager::with_https);
        if let Ok(manager) = &manager {
            let current = manager.snapshot().current_version;
            let seen = manager.local_network_notice_seen_version();
            manager.set_local_network_notice(local_network::local_network_notice_for(
                floor::current_macos_major(),
                earlier_run,
                &current,
                seen.as_deref(),
            ));
        }
        Self::with_manager(manager)
    }

    fn with_manager(manager: Result<UpdateManager, String>) -> Self {
        Self {
            manager,
            resume_notice: Mutex::new(None),
            resuming: AtomicBool::new(false),
            handing_off: AtomicBool::new(false),
        }
    }

    pub fn manager(&self) -> Result<&UpdateManager, String> {
        self.manager.as_ref().map_err(|why| format!("Updates are unavailable: {why}"))
    }

    /// Claims the resume of projects paused for an update; `false` when one is under way.
    pub fn begin_resume(&self) -> bool {
        self.resuming.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// Ends the resume [`Self::begin_resume`] claimed, keeping what it said for the pages.
    pub fn finish_resume(&self, notice: Option<handoff::ResumeNotice>) {
        if let Some(notice) = notice {
            *self.resume_notice.lock().unwrap_or_else(PoisonError::into_inner) = Some(notice);
        }
        self.resuming.store(false, Ordering::SeqCst);
    }

    /// What resuming said, once: taking it leaves nothing.
    pub fn take_resume_notice(&self) -> Option<handoff::ResumeNotice> {
        self.resume_notice.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Claims the hand-over of the local host to an install; `false` when one is under way.
    pub fn begin_handoff(&self) -> bool {
        self.handing_off.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// The install did not happen: the window may start the local host again.
    pub fn end_handoff(&self) {
        self.handing_off.store(false, Ordering::SeqCst);
    }

    pub fn is_handing_off(&self) -> bool {
        self.handing_off.load(Ordering::SeqCst)
    }
}

/// Whether the `Ready` update can be installed by this window, said before the local host is
/// stopped for it: nothing is stopped for an install that cannot start.
pub fn check_installable(manager: &UpdateManager) -> Result<(), String> {
    let snapshot = manager.snapshot();
    if snapshot.swapped {
        return Err("The update is already installed: restart ConsensFlow 4 to use it.".to_owned());
    }
    if !matches!(snapshot.phase, UpdatePhase::Ready { .. }) {
        return Err("No verified update is ready to install: download it first.".to_owned());
    }
    #[cfg(target_os = "macos")]
    let installable = matches!(manager.config().install_kind, install_kind::InstallKind::MacAppWritable { .. });
    #[cfg(windows)]
    let installable = matches!(manager.config().install_kind, install_kind::InstallKind::WinNsisInstalled { .. });
    #[cfg(not(any(target_os = "macos", windows)))]
    let installable = false;
    if !installable {
        #[cfg(any(target_os = "macos", windows))]
        return Err(
            "This copy of ConsensFlow 4 cannot replace itself: install the update from its release page.".to_owned()
        );
        #[cfg(not(any(target_os = "macos", windows)))]
        return Err(INSTALL_NOT_WIRED.to_owned());
    }
    Ok(())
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
        UpdatePhase::Checking | UpdatePhase::NoReleaseYet | UpdatePhase::Error { .. } => None,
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

/// Installs the `Ready` update over the running Mac app (`UPD-13`) and arms its relaunch
/// (`UPD-14`). The swap marks the manager `Swapped` the moment it happens; after that nothing
/// is offered as a retry. Blocking: run it off the async runtime's threads.
///
/// `env` is the window's: `CONSENSFLOW4_HOME` and `CF4_SOCKET` (when the window was started with
/// them) are handed on to the relaunched app.
#[cfg(target_os = "macos")]
pub fn install_mac_update(manager: &UpdateManager, env: &Env) -> Result<UpdateSnapshot, String> {
    use cf_host::desktop_feed::FeedTargetKind;
    use install_kind::InstallKind;

    let config = manager.config();
    let InstallKind::MacAppWritable { bundle_path } = &config.install_kind else {
        return Err(
            "This copy of ConsensFlow 4 cannot replace itself: install the update from its release page.".to_owned()
        );
    };
    let installed_bundle = bundle_path.clone();
    let cf_home = config.cf_home.clone();
    let installed_version = config.current_version.clone();
    let relaunch_home = env.path("CONSENSFLOW4_HOME");
    let relaunch_socket = env.path("CF4_SOCKET");
    #[cfg(feature = "test-door")]
    let direct_smoke_relaunch = test_override::direct_relaunch_requested(env);
    #[cfg(not(feature = "test-door"))]
    let direct_smoke_relaunch = false;

    manager.install_with(true, move |ticket, marker| {
        if ticket.kind != FeedTargetKind::MacosAppTarGz {
            return Err("The verified update is not a macOS app archive.".to_owned());
        }
        let request = macos_install::MacInstallRequest {
            archive_path: ticket.file_path.clone(),
            installed_bundle,
            expected_version: ticket.version.clone(),
            installed_version,
            cf_home,
            // Ad-hoc `test-door` smoke builds carry no notarization to check.
            verify_stapler: cfg!(not(feature = "test-door")),
            archive_root_name: None,
        };
        let outcome = macos_install::install_macos_bundle(&request, || marker.mark())?;
        macos_relaunch::arm_relaunch(macos_relaunch::RelaunchTarget {
            bundle_path: outcome.bundle_path,
            executable_name: outcome.executable_name,
            old_pid: std::process::id(),
            cf_home: relaunch_home,
            cf_socket: relaunch_socket,
            direct_smoke_relaunch,
        })
    })
}

/// Whether the Windows setup is passed `/KEEP_HOST`: only when the update speaks the running
/// host's protocol and the person did not ask for the host to be restarted. An incompatible
/// host must be restarted on the new version; with no host known (`Unknown`) nothing is kept,
/// so a host whose protocol nobody checked never outlives the update.
#[cfg_attr(not(windows), allow(dead_code, reason = "only the Windows setup keeps or restarts the host"))]
pub fn keep_host_for(host_compatibility: manager::HostCompatibilityView, restart_host: bool) -> bool {
    matches!(host_compatibility, manager::HostCompatibilityView::Compatible { .. }) && !restart_host
}

/// Starts the verified NSIS setup over the installed Windows app (`UPD-16b`), detached, with
/// `/S`, `/KEEP_HOST` when [`keep_host_for`] says so, `/RELAUNCH`, and `/D=<install folder>`.
/// The manager is marked `Swapped` the moment the setup has started; the caller then quits so
/// the setup can replace `cf-desktop.exe` and start it again. Blocking: run it off the async
/// runtime's threads.
#[cfg(windows)]
pub fn install_windows_update(manager: &UpdateManager, restart_host: bool) -> Result<UpdateSnapshot, String> {
    use cf_host::desktop_feed::FeedTargetKind;
    use install_kind::InstallKind;

    let InstallKind::WinNsisInstalled { install_dir } = &manager.config().install_kind else {
        return Err(
            "This copy of ConsensFlow 4 cannot replace itself: install the update from its release page.".to_owned()
        );
    };
    let install_dir = install_dir.clone();
    let host_compatibility = match manager.snapshot().phase {
        UpdatePhase::Ready { host_compatibility, .. } => host_compatibility,
        _ => manager::HostCompatibilityView::Unknown,
    };
    let keep_host = keep_host_for(host_compatibility, restart_host);

    manager.install_with(true, move |ticket, marker| {
        if ticket.kind != FeedTargetKind::WindowsNsisSetup {
            return Err("The verified update is not a Windows setup program.".to_owned());
        }
        let request = win_install::WinInstallRequest {
            installer_path: ticket.file_path.clone(),
            install_dir,
            keep_host,
            relaunch: true,
        };
        win_install::launch_nsis_installer(&request, || marker.mark())
    })
}

/// The installer where there is none (neither macOS nor Windows): it replaces nothing and
/// fails, so the verified file stays `Ready` with `install_error`.
#[cfg_attr(
    any(target_os = "macos", windows),
    allow(dead_code, reason = "macOS installs with macos_install (UPD-14), Windows with win_install (UPD-16b)")
)]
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
            auto_poll: false,
            in_app_supported: false,
            local_network_notice: None,
            last_checked_ms: None,
            backoff_until_ms: None,
            swapped: false,
            phase,
        }
    }

    #[test]
    fn the_host_is_kept_only_when_compatible_and_not_asked_to_restart() {
        use manager::HostCompatibilityView as H;
        let compatible = H::Compatible { negotiated: 2 };
        let incompatible = H::RequiresHostRestart { running_min: 1, running_max: 1, update_min: 2, update_max: 2 };
        assert!(keep_host_for(compatible, false));
        assert!(!keep_host_for(compatible, true));
        assert!(!keep_host_for(incompatible, false));
        assert!(!keep_host_for(incompatible, true));
        assert!(!keep_host_for(H::Unknown, false));
        assert!(!keep_host_for(H::Unknown, true));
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
            ("updates/handoff.rs", include_str!("handoff.rs")),
        ];
        for (name, text) in sources {
            assert!(!text.contains("CF4_TEST_UPDATER"), "{name} names a CF4_TEST_UPDATER_* variable");
        }
        let this = include_str!("mod.rs").replace("\r\n", "\n");
        let code = this.split("#[cfg(test)]").next().unwrap();
        assert!(!code.contains("CF4_TEST_UPDATER"));
        assert!(code.contains("#[cfg(feature = \"test-door\")]\npub mod test_override;"));
        assert!(code
            .contains("#[cfg(feature = \"test-door\")]\n    let config = test_override::with_fixture(env, config)?;"));

        let kind = include_str!("install_kind.rs").replace("\r\n", "\n");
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
