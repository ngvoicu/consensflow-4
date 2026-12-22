//! Startup notices run even when the updater is unavailable. The UI can request only an
//! action currently offered by the registry. Program paths and URLs stay in Rust.

mod probe;
mod rules;
mod store;

use std::io::Write;
use std::sync::{Mutex, MutexGuard, PoisonError};

use cf_base::env::Env;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::updates::local_network::open_local_network_settings;
use probe::{Platform, Tools};
use rules::{evaluate_notices, NoticeActionKind, StartupNotice};
use store::History;

const CHANGED_EVENT: &str = "notices://changed";
const RELEASES: &str = "https://github.com/BurntSushi/ripgrep/releases";

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticesSnapshot {
    revision: u64,
    notices: Vec<StartupNotice>,
}

struct NoticeContext {
    // Assigned under the state mutex. IPC replies and events can arrive in either order.
    revision: u64,
    version: &'static str,
    platform: Platform,
    earlier_run: bool,
    history: History,
    tools: Tools,
    operation: Option<NoticeActionKind>,
    error: Option<String>,
}

impl NoticeContext {
    fn load(env: &Env, earlier_run: bool, platform: Platform) -> Self {
        let version = env!("CARGO_PKG_VERSION");
        Self {
            revision: 0,
            version,
            platform,
            earlier_run,
            history: env.cf_home().map(|home| History::load(&home, version)).unwrap_or_default(),
            tools: probe::detect(env, platform),
            operation: None,
            error: None,
        }
    }

    fn snapshot(&self) -> NoticesSnapshot {
        NoticesSnapshot { revision: self.revision, notices: evaluate_notices(self) }
    }

    fn check(&self, id: &str, action: NoticeActionKind) -> Result<(), String> {
        if evaluate_notices(self).iter().any(|notice| notice.allows(id, action)) {
            Ok(())
        } else {
            Err("This notice action is unavailable or already in progress.".into())
        }
    }

    fn begin(&mut self, id: &str, action: NoticeActionKind) -> Result<(), String> {
        self.check(id, action)?;
        self.operation = Some(action);
        self.error = None;
        self.revision += 1;
        Ok(())
    }

    fn finish(&mut self, result: Result<Tools, String>) -> NoticesSnapshot {
        let installing = self.operation.take() == Some(NoticeActionKind::InstallRipgrep);
        match result {
            Ok(tools) => {
                if installing && !tools.rg {
                    self.error = Some("Installation finished, but ripgrep was not found. Try Recheck.".into());
                }
                self.tools = tools;
            }
            Err(error) => self.error = Some(error),
        }
        self.revision += 1;
        self.snapshot()
    }
}

pub struct NoticesState {
    env: Env,
    earlier_run: bool,
    context: Mutex<Option<NoticeContext>>,
}

impl NoticesState {
    pub fn new(env: Env, earlier_run: bool) -> Self {
        Self { env, earlier_run, context: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<NoticeContext>> {
        self.context.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load(&self, platform: Platform) -> NoticesSnapshot {
        let mut context = NoticeContext::load(&self.env, self.earlier_run, platform);
        let mut state = self.lock();
        context.revision = state.as_ref().map_or(0, |previous| previous.revision) + 1;
        state.insert(context).snapshot()
    }

    fn snapshot(&self) -> NoticesSnapshot {
        self.lock().as_ref().map(NoticeContext::snapshot).unwrap_or_default()
    }

    fn with_context<T>(&self, f: impl FnOnce(&mut NoticeContext) -> Result<T, String>) -> Result<T, String> {
        f(self.lock().as_mut().ok_or("Startup notices are still loading.")?)
    }

    fn dismiss(
        &self,
        id: &str,
        action: NoticeActionKind,
        open_settings: impl FnOnce(Option<u32>) -> Result<(), String>,
    ) -> Result<NoticesSnapshot, String> {
        if action == NoticeActionKind::OpenLocalNetworkSettings {
            let major = self.with_context(|ctx| {
                ctx.check(id, action)?;
                match ctx.platform {
                    Platform::Mac(major) => Ok(major),
                    _ => Err("Local Network requires macOS.".into()),
                }
            })?;
            open_settings(major)?;
        }
        // Keep the session dismissal even if the history on disk is unreadable. Serialize
        // read-modify-write with other dismissals, without holding the lock across Settings.
        self.with_context(|ctx| {
            ctx.check(id, action)?;
            let forever = action == NoticeActionKind::DismissForever;
            ctx.history.mark(id, ctx.version, forever);
            ctx.revision += 1;
            self.env
                .cf_home()
                .ok_or_else(|| "No home folder is known.".to_owned())
                .and_then(|home| History::save_dismissal(&home, id, ctx.version, forever))
                .map_err(|why| format!("Dismissed for this session only. {why}"))?;
            Ok(ctx.snapshot())
        })
    }
}

fn emit(app: &AppHandle, snapshot: &NoticesSnapshot) {
    if let Err(why) = app.emit(CHANGED_EVENT, snapshot) {
        let _ = writeln!(std::io::stderr(), "consensflow4: {CHANGED_EVENT}: {why}");
    }
}

/// Until the worker publishes its first snapshot, a page reading state sees no banners.
pub fn start(app: &tauri::App) {
    let app = app.handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<NoticesState>();
        emit(&app, &state.load(Platform::current()));
    });
}

#[tauri::command]
pub async fn notices_snapshot(state: tauri::State<'_, NoticesState>) -> Result<NoticesSnapshot, String> {
    Ok(state.snapshot())
}

#[tauri::command]
pub async fn notices_dismiss(app: AppHandle, id: String, forever: bool) -> Result<NoticesSnapshot, String> {
    let action = if forever { NoticeActionKind::DismissForever } else { NoticeActionKind::Dismiss };
    notices_run_action(app, id, action).await
}

#[tauri::command]
pub async fn notices_run_action(
    app: AppHandle,
    id: String,
    action: NoticeActionKind,
) -> Result<NoticesSnapshot, String> {
    use NoticeActionKind::*;
    let state = app.state::<NoticesState>();
    match action {
        CopyCommand => Ok(state.snapshot()),
        OpenOfficialLink => {
            state.with_context(|ctx| ctx.check(&id, action))?;
            crate::link::open_link(RELEASES.into()).await?;
            Ok(state.snapshot())
        }
        InstallRipgrep | Recheck => {
            // Reserve the operation under the same lock as the action check. Never hold it
            // while probing paths, running the package manager or sending events.
            let (platform, installer, busy) = state.with_context(|ctx| {
                ctx.begin(&id, action)?;
                Ok((ctx.platform, ctx.tools.installer.clone(), ctx.snapshot()))
            })?;
            emit(&app, &busy);
            let env = state.env.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                if action == InstallRipgrep {
                    probe::install(&env, platform, installer.as_deref().ok_or("No package manager found.")?)?;
                }
                Ok(probe::detect(&env, platform))
            })
            .await
            .unwrap_or_else(|_| Err("The ripgrep check could not finish.".into()));
            let snapshot = state.with_context(|ctx| Ok(ctx.finish(result)))?;
            emit(&app, &snapshot);
            Ok(snapshot)
        }
        Dismiss | DismissForever | OpenLocalNetworkSettings => tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<NoticesState>();
            let result = state.dismiss(&id, action, open_local_network_settings);
            match &result {
                Ok(snapshot) => emit(&app, snapshot),
                Err(_) => emit(&app, &state.snapshot()),
            }
            result
        })
        .await
        .map_err(|why| format!("Could not dismiss this notice: {why}"))?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::{LOCAL_NETWORK, RIPGREP};
    use std::path::PathBuf;
    use NoticeActionKind::*;

    pub(super) struct Home(pub PathBuf);

    impl Home {
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!("cf4-notices-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn until_the_first_probe_no_banners_or_actions_are_available() {
        let state = NoticesState::new(Env::default(), true);
        assert!(state.snapshot().notices.is_empty());
        assert!(state.with_context(|ctx| ctx.begin(RIPGREP, InstallRipgrep)).is_err());
    }

    #[test]
    fn revisions_order_snapshots_even_when_a_dismissal_overlaps_a_recheck() {
        let home = Home::new();
        let state = NoticesState::new(Env::from_pairs([("CONSENSFLOW4_HOME", &home.0)]), true);
        let initial = state.snapshot();
        let loaded = state.load(Platform::Mac(Some(27)));
        let busy = state
            .with_context(|ctx| {
                ctx.begin(RIPGREP, Recheck)?;
                Ok(ctx.snapshot())
            })
            .unwrap();
        assert!(state.with_context(|ctx| ctx.begin(RIPGREP, Recheck)).is_err());
        assert_eq!(state.snapshot().revision, busy.revision);
        let dismissed = state.dismiss(LOCAL_NETWORK, Dismiss, |_| unreachable!()).unwrap();
        let finished = state.with_context(|ctx| Ok(ctx.finish(Ok(Tools::default())))).unwrap();
        let last = state.dismiss(RIPGREP, DismissForever, |_| unreachable!()).unwrap();
        for (revision, snapshot) in [initial, loaded, busy, dismissed, finished, last].iter().enumerate() {
            assert_eq!(snapshot.revision, revision as u64);
            assert_eq!(serde_json::to_value(snapshot).unwrap()["revision"], revision);
        }
        assert_eq!(state.snapshot().revision, 5);
        assert!(state.snapshot().notices.is_empty());
    }

    #[test]
    fn install_is_exclusive_and_success_does_not_dismiss_forever() {
        let mut ctx = NoticeContext::load(&Env::default(), false, Platform::Mac(Some(15)));
        ctx.tools.installer = Some("/opt/homebrew/bin/brew".into());
        ctx.begin(RIPGREP, InstallRipgrep).unwrap();
        let busy = serde_json::to_value(ctx.snapshot()).unwrap();
        assert_eq!(busy["notices"][0]["busy"], true);
        assert_eq!(busy["notices"][0]["statusText"], "Installing ripgrep…");
        for action in [InstallRipgrep, Recheck, Dismiss, DismissForever] {
            assert!(ctx.check(RIPGREP, action).is_err());
        }
        let done = ctx.finish(Ok(Tools { rg: true, installer: None }));
        assert!(done.notices.is_empty());
        ctx.tools.rg = false;
        assert!(ctx.check(RIPGREP, Dismiss).is_ok());
    }

    #[test]
    fn failed_install_and_missing_after_success_both_offer_manual_recovery() {
        for result in [Err("Timed out".to_string()), Ok(Tools::default())] {
            let mut ctx = NoticeContext::load(&Env::default(), false, Platform::Windows);
            ctx.tools.installer = Some("winget.exe".into());
            ctx.begin(RIPGREP, InstallRipgrep).unwrap();
            let done = serde_json::to_value(ctx.finish(result)).unwrap();
            assert_eq!(done["notices"][0]["busy"], false);
            assert!(done["notices"][0]["error"].is_string());
            assert!(ctx.check(RIPGREP, OpenOfficialLink).is_ok());
            assert!(ctx.check(RIPGREP, InstallRipgrep).is_err());
            ctx.begin(RIPGREP, Recheck).unwrap();
            assert!(ctx.error.is_none());
            assert!(ctx.finish(Ok(Tools { rg: true, installer: None })).notices.is_empty());
        }
    }

    #[test]
    fn actions_cannot_be_used_on_another_notice_or_after_dismissal() {
        let mut ctx = NoticeContext::load(&Env::default(), true, Platform::Mac(Some(27)));
        assert!(ctx.check(LOCAL_NETWORK, OpenLocalNetworkSettings).is_ok());
        assert!(ctx.check(LOCAL_NETWORK, DismissForever).is_err());
        assert!(ctx.check(LOCAL_NETWORK, OpenOfficialLink).is_err());
        assert!(ctx.check(RIPGREP, OpenLocalNetworkSettings).is_err());
        assert!(ctx.check("unknown", Dismiss).is_err());
        ctx.history.mark(LOCAL_NETWORK, ctx.version, false);
        assert!(ctx.check(LOCAL_NETWORK, OpenLocalNetworkSettings).is_err());
        assert!(serde_json::from_str::<NoticeActionKind>(r#""runCommand""#).is_err());
        assert!(serde_json::from_str::<NoticeActionKind>(r#"{"installRipgrep":"script"}"#).is_err());
    }

    #[test]
    fn only_a_successful_settings_open_marks_local_network_seen_for_the_current_version() {
        let home = Home::new();
        let env = Env::from_pairs([("CONSENSFLOW4_HOME", &home.0)]);
        let state = NoticesState::new(env, true);
        let platform = Platform::Mac(Some(27));
        state.load(platform);
        let result = state.dismiss(LOCAL_NETWORK, OpenLocalNetworkSettings, |_| Err("failed".into()));
        assert!(result.is_err());
        assert_eq!(state.snapshot().revision, 1);
        assert_eq!(state.snapshot().notices.len(), 2);
        assert!(!home.0.join("app/notices.json").exists());
        state
            .dismiss(LOCAL_NETWORK, OpenLocalNetworkSettings, |major| {
                assert_eq!(major, Some(27));
                Ok(())
            })
            .unwrap();
        assert_eq!(state.snapshot().notices.len(), 1);
        let mut later = NoticeContext::load(&state.env, true, platform);
        assert!(later.check(LOCAL_NETWORK, Dismiss).is_err());
        later.version = "next";
        assert!(later.check(LOCAL_NETWORK, Dismiss).is_ok());
    }

    #[test]
    fn a_damaged_file_allows_session_dismissal_but_reports_the_failed_save() {
        let home = Home::new();
        let env = Env::from_pairs([("CONSENSFLOW4_HOME", &home.0)]);
        let state = NoticesState::new(env, false);
        state.load(Platform::Linux);
        std::fs::create_dir(home.0.join("app")).unwrap();
        let path = home.0.join("app/notices.json");
        std::fs::write(&path, "broken").unwrap();
        let error = state.dismiss(RIPGREP, DismissForever, |_| unreachable!()).unwrap_err();
        assert!(error.contains("session only"));
        assert_eq!(state.snapshot().revision, 2);
        assert!(state.snapshot().notices.is_empty());
        assert_eq!(std::fs::read(path).unwrap(), b"broken");
    }

    #[test]
    fn portable_relocation_and_installed_windows_builds_use_the_same_home_without_an_updater() {
        let home = Home::new();
        let mut env = Env::from_pairs([("CONSENSFLOW4_HOME", &home.0)]);
        env.set("CF4_PORTABLE_EXE", "old/portable.exe");
        let ctx = NoticeContext::load(&env, false, Platform::Windows);
        assert!(ctx.check(RIPGREP, Dismiss).is_ok());
        History::save_dismissal(&home.0, RIPGREP, ctx.version, false).unwrap();
        env.set("CF4_PORTABLE_EXE", "new/portable.exe");
        assert!(NoticeContext::load(&env, false, Platform::Windows).snapshot().notices.is_empty());

        // MSIX, NSIS and portable.zip all start without a portable launcher variable.
        let installed = Env::from_pairs([("CONSENSFLOW4_HOME", &home.0)]);
        let mut later = NoticeContext::load(&installed, false, Platform::Windows);
        assert!(later.snapshot().notices.is_empty());
        later.version = "next";
        assert!(later.check(RIPGREP, DismissForever).is_ok());
        History::save_dismissal(&home.0, RIPGREP, later.version, true).unwrap();
        assert!(NoticeContext::load(&env, false, Platform::Windows).snapshot().notices.is_empty());
    }
}
