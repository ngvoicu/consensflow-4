//! Startup notice registry. Rules depend only on a snapshot of local facts and notice history.

use serde::{Deserialize, Serialize};

use super::probe::Platform;
use super::NoticeContext;
use crate::updates::local_network::{
    local_network_settings_url, FIRST_LOCAL_NETWORK_MACOS, LOCAL_NETWORK_PANE, MANUAL_PATH,
};

pub(super) const LOCAL_NETWORK: &str = "macos-local-network";
pub(super) const RIPGREP: &str = "ripgrep-recommended";

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum NoticeSurface {
    Banner,
    #[allow(dead_code, reason = "supported by the dialog, no modal rule yet")]
    Modal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum NoticeCadence {
    OncePerVersion,
    OnceEver,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum NoticeTone {
    Notice,
    #[allow(dead_code, reason = "reserved for informational notices in the shared contract")]
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeActionKind {
    InstallRipgrep,
    CopyCommand,
    OpenOfficialLink,
    OpenLocalNetworkSettings,
    Recheck,
    Dismiss,
    DismissForever,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct NoticeAction {
    kind: NoticeActionKind,
    label: &'static str,
    primary: bool,
}

impl NoticeActionKind {
    fn button(self, label: &'static str, primary: bool) -> NoticeAction {
        NoticeAction { kind: self, label, primary }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StartupNotice {
    id: &'static str,
    surface: NoticeSurface,
    cadence: NoticeCadence,
    tone: NoticeTone,
    title: &'static str,
    detail: String,
    command_hint: Option<&'static str>,
    busy: bool,
    status_text: Option<&'static str>,
    error: Option<String>,
    actions: Vec<NoticeAction>,
}

impl StartupNotice {
    pub fn allows(&self, id: &str, action: NoticeActionKind) -> bool {
        self.id == id && !self.busy && self.actions.iter().any(|button| button.kind == action)
    }
}

struct Rule {
    id: &'static str,
    surface: NoticeSurface,
    cadence: NoticeCadence,
    tone: NoticeTone,
    title: &'static str,
    render: fn(&Rule, &NoticeContext) -> Option<StartupNotice>,
}

const RULES: &[Rule] = &[
    Rule {
        id: LOCAL_NETWORK,
        surface: NoticeSurface::Banner,
        cadence: NoticeCadence::OncePerVersion,
        tone: NoticeTone::Notice,
        title: "Local Network access after this update",
        render: local_network,
    },
    Rule {
        id: RIPGREP,
        surface: NoticeSurface::Banner,
        cadence: NoticeCadence::OncePerVersion,
        tone: NoticeTone::Notice,
        title: "Install ripgrep for faster searches",
        render: ripgrep,
    },
];

impl Rule {
    fn evaluate(&self, ctx: &NoticeContext) -> Option<StartupNotice> {
        if ctx.history.dismissed(self.id, ctx.version, self.cadence == NoticeCadence::OnceEver) {
            return None;
        }
        (self.render)(self, ctx)
    }

    fn notice(&self, detail: String, actions: Vec<NoticeAction>) -> StartupNotice {
        StartupNotice {
            id: self.id,
            surface: self.surface,
            cadence: self.cadence,
            tone: self.tone,
            title: self.title,
            detail,
            command_hint: None,
            busy: false,
            status_text: None,
            error: None,
            actions,
        }
    }
}

pub(super) fn evaluate_notices(ctx: &NoticeContext) -> Vec<StartupNotice> {
    RULES.iter().filter_map(|rule| rule.evaluate(ctx)).collect()
}

fn local_network(rule: &Rule, ctx: &NoticeContext) -> Option<StartupNotice> {
    use NoticeActionKind::*;
    let Platform::Mac(Some(major)) = ctx.platform else { return None };
    if !ctx.earlier_run || major < FIRST_LOCAL_NETWORK_MACOS {
        return None;
    }
    let where_to = if local_network_settings_url(Some(major)) == LOCAL_NETWORK_PANE {
        format!("turn ConsensFlow 4 on in {MANUAL_PATH}")
    } else {
        format!("open Privacy & Security, choose Local Network, and turn ConsensFlow 4 on ({MANUAL_PATH})")
    };
    Some(rule.notice(
        format!(
            "ConsensFlow 4 was updated to {}. macOS may ask again, or quietly refuse, before \
             ConsensFlow 4 reaches machines on your local network, such as an SSH host on your LAN. If a \
             connection to one fails, {where_to}.",
            ctx.version
        ),
        vec![OpenLocalNetworkSettings.button("Open System Settings", true), Dismiss.button("Dismiss", false)],
    ))
}

fn ripgrep(rule: &Rule, ctx: &NoticeContext) -> Option<StartupNotice> {
    use NoticeActionKind::*;
    if ctx.tools.rg {
        return None;
    }
    let mut actions = if ctx.tools.installer.is_some() && ctx.error.is_none() {
        vec![InstallRipgrep.button("Install", true), CopyCommand.button("Copy command", false)]
    } else {
        vec![
            CopyCommand.button("Copy command", true),
            OpenOfficialLink.button("Download", false),
            Recheck.button("Recheck", false),
        ]
    };
    actions.extend([Dismiss.button("Dismiss", false), DismissForever.button("Don't remind", false)]);
    let mut notice =
        rule.notice("Ripgrep (rg) is missing on this machine. You can install it now or later.".into(), actions);
    notice.command_hint = Some(ctx.platform.command_hint());
    notice.busy = ctx.operation.is_some();
    notice.status_text = match ctx.operation {
        Some(InstallRipgrep) => Some("Installing ripgrep…"),
        Some(_) => Some("Checking for ripgrep…"),
        None => None,
    };
    notice.error = ctx.error.clone();
    Some(notice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_base::env::Env;
    use NoticeActionKind::*;

    fn actions(notice: &StartupNotice) -> Vec<NoticeActionKind> {
        notice.actions.iter().map(|action| action.kind).collect()
    }

    #[test]
    fn local_network_requires_a_previous_run_on_a_supported_mac_and_returns_after_an_upgrade() {
        for platform in [Platform::Mac(None), Platform::Mac(Some(14)), Platform::Windows, Platform::Linux] {
            let mut ctx = NoticeContext::load(&Env::default(), true, platform);
            ctx.tools.rg = true;
            assert!(evaluate_notices(&ctx).is_empty());
        }
        for major in [15, 20, 26, 27, 30] {
            let mut ctx = NoticeContext::load(&Env::default(), false, Platform::Mac(Some(major)));
            ctx.tools.rg = true;
            assert!(evaluate_notices(&ctx).is_empty());
            ctx.earlier_run = true;
            let notices = evaluate_notices(&ctx);
            assert_eq!(notices.len(), 1);
            let notice = &notices[0];
            assert_eq!(notice.id, LOCAL_NETWORK);
            assert_eq!(actions(notice), [OpenLocalNetworkSettings, Dismiss]);
            assert!(notice.actions[0].primary);
            assert!(notice.detail.contains(ctx.version));
            assert!(notice.detail.contains(MANUAL_PATH));
            assert!(notice.detail.contains("SSH"));
            assert_eq!(notice.detail.contains("choose Local Network"), major >= 27);
            ctx.history.mark(LOCAL_NETWORK, ctx.version, false);
            assert!(evaluate_notices(&ctx).is_empty());
            ctx.version = "next";
            assert_eq!(evaluate_notices(&ctx)[0].id, LOCAL_NETWORK);
        }
    }

    #[test]
    fn manual_and_automatic_options_follow_the_platform_and_detected_programs() {
        for (platform, hint) in [
            (Platform::Mac(None), "brew install ripgrep"),
            (Platform::Windows, "winget install BurntSushi.ripgrep.MSVC"),
            (Platform::Linux, "sudo apt install ripgrep"),
        ] {
            let mut ctx = NoticeContext::load(&Env::default(), false, platform);
            let fallback = &evaluate_notices(&ctx)[0];
            assert_eq!(fallback.command_hint, Some(hint));
            assert_eq!(actions(fallback), [CopyCommand, OpenOfficialLink, Recheck, Dismiss, DismissForever]);
            if platform != Platform::Linux {
                ctx.tools.installer = Some("installer".into());
                let automatic = &evaluate_notices(&ctx)[0];
                assert_eq!(automatic.command_hint, Some(hint));
                assert_eq!(actions(automatic), [InstallRipgrep, CopyCommand, Dismiss, DismissForever]);
            }
            ctx.tools.rg = true;
            assert!(evaluate_notices(&ctx).is_empty());
        }
    }

    #[test]
    fn a_modal_once_ever_rule_uses_the_same_history_and_wire_contract() {
        let rule = Rule {
            surface: NoticeSurface::Modal,
            tone: NoticeTone::Info,
            cadence: NoticeCadence::OnceEver,
            ..RULES[1]
        };
        let mut ctx = NoticeContext::load(&Env::default(), false, Platform::Linux);
        let wire = serde_json::to_value(rule.evaluate(&ctx).unwrap()).unwrap();
        assert_eq!(wire["surface"], "modal");
        assert_eq!(wire["tone"], "info");
        assert_eq!(wire["cadence"], "onceEver");
        ctx.history.mark(RIPGREP, "previous", false);
        assert!(rule.evaluate(&ctx).is_none());
        assert_eq!(evaluate_notices(&ctx).len(), 1);
        ctx.history.mark(RIPGREP, "previous", true);
        assert!(evaluate_notices(&ctx).is_empty());
    }

    #[test]
    fn snapshot_preserves_camel_case_and_explicit_nulls() {
        let mut ctx = NoticeContext::load(&Env::default(), false, Platform::Mac(None));
        ctx.tools.installer = Some("brew".into());
        let snapshot = serde_json::to_value(ctx.snapshot()).unwrap();
        assert_eq!(
            snapshot,
            serde_json::json!({"revision": 0, "notices": [{
                "id": "ripgrep-recommended", "surface": "banner", "tone": "notice", "cadence": "oncePerVersion",
                "title": "Install ripgrep for faster searches",
                "detail": "Ripgrep (rg) is missing on this machine. You can install it now or later.",
                "commandHint": "brew install ripgrep", "busy": false, "error": null, "statusText": null,
                "actions": [
                    {"kind":"installRipgrep","label":"Install","primary":true},
                    {"kind":"copyCommand","label":"Copy command","primary":false},
                    {"kind":"dismiss","label":"Dismiss","primary":false},
                    {"kind":"dismissForever","label":"Don't remind","primary":false}
                ]
            }]})
        );
    }
}
