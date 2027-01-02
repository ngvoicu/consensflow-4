//! What the stages of a call ask of its kind, beside its policy ([`BoardCall::policy`]).

use super::*;

/// An Inbox or an Ask: carried out only for the very terminal it came from, looked at again inside
/// its commit.
pub(super) fn is_guarded(call: &BoardCall) -> bool {
    matches!(call, BoardCall::Inbox | BoardCall::Ask { .. })
}

/// The reads that show a task's `checks` to whom may see them.
pub(super) fn is_explicit_task_read(call: &BoardCall) -> bool {
    matches!(call, BoardCall::Show { .. } | BoardCall::TaskShow { .. })
}

/// Whether the person's call lets terminals of the project that failed to start be tried again
/// (`ARCH-09`).
#[derive(Clone, Copy)]
pub(super) enum Rearms {
    Never,
    Now,
    /// An approval refused (of a draft revised since it was read, or one already sent) sends
    /// nothing: its project's failed starts are rearmed only once it is saved (`T-669`).
    OnceSaved,
}

impl Rearms {
    pub(super) fn of(call: &BoardCall) -> Self {
        match call {
            BoardCall::MessageApprove { .. } => Self::OnceSaved,
            // Start and Switch do it themselves, once the stop guard has passed.
            BoardCall::MemberStart { .. }
            | BoardCall::MemberSwitch { .. }
            | BoardCall::MemberSwitchNow { .. }
            // Archiving, restoring, or maintaining project memory starts nothing: none of
            // them rearms failed terminal starts or wakes terminals/delivery.
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore
            | BoardCall::MemorySave { .. }
            | BoardCall::MemoryWithdraw { .. }
            // Reading what waits for the person is no act on the team either.
            | BoardCall::Inbox
            // A hook only reports on its own running terminal.
            | BoardCall::PromptOpen
            // A thread's rules change what its members read, not what runs.
            | BoardCall::ThreadRulesSet { .. }
            // A rule set is no thread's: none reads or runs anything new for it.
            | BoardCall::RuleSetsList
            | BoardCall::RuleSetSave { .. }
            | BoardCall::RuleSetDelete { .. }
            // A dismissal changes only the person's read receipt.
            | BoardCall::QuestionDismiss { .. } => Self::Never,
            call if is_recovery(call) || call.is_read_only() => Self::Never,
            _ => Self::Now,
        }
    }
}

/// How the change of a call is announced to those that show its project.
#[derive(Clone, Copy)]
pub(super) enum Announces {
    Never,
    Now,
    /// In the list of projects too.
    InTheList,
    /// The new unread count, a draft's new text, or a thread's new rules, only once its receipt is saved.
    OnceSaved,
}

impl Announces {
    pub(super) fn of(call: &BoardCall) -> Self {
        match call {
            BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::ProjectAutoQuotaRecovery { .. }
            | BoardCall::ProjectRemove { .. }
            | BoardCall::ProjectResume
            | BoardCall::ProjectClose
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore => Self::InTheList,
            // A Counsel's draft revised changes only its own text and revision (`T-606`).
            BoardCall::QuestionDismiss { .. } | BoardCall::MessageRevise { .. } | BoardCall::ThreadRulesSet { .. } => {
                Self::OnceSaved
            }
            // Only the terminal whose hook was heard is announced, in `note_turn_by_hook`.
            BoardCall::PromptOpen
            | BoardCall::MemorySave { .. }
            | BoardCall::MemoryWithdraw { .. }
            | BoardCall::RuleSetsList
            | BoardCall::RuleSetSave { .. }
            | BoardCall::RuleSetDelete { .. } => Self::Never,
            call if is_guarded(call) || is_recovery(call) => Self::OnceSaved,
            call if call.is_read_only() => Self::Never,
            _ => Self::Now,
        }
    }
}

/// The calls on the project's memory: none of them takes note of the session it names.
pub(super) fn is_memory_call(call: &BoardCall) -> bool {
    matches!(call, BoardCall::MemorySearch { .. } | BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. })
}

/// The person's explicit recovery of a member or a project held for its account.
fn is_recovery(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::MemberRetry { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::ProjectRetryQuota
    )
}

/// What the stages ask of a call by its kind, read before it is carried out and gone.
pub(super) struct CallKind {
    /// It changes nothing ([`BoardCall::is_read_only`]).
    pub(super) looks: bool,
    pub(super) guarded: bool,
    pub(super) explicit_task_read: bool,
    /// `MemorySave` and `MemoryWithdraw` NEVER wake terminals or the delivery loop.
    pub(super) mutates_memory: bool,
    /// It gives a task, or puts one in line.
    pub(super) gives_a_task: bool,
    /// The Chief, Counsel or Coordinator it hires, whose terminal starts once it is committed.
    pub(super) standing_hire: Option<String>,
    pub(super) rearms: Rearms,
    pub(super) announces: Announces,
}

impl CallKind {
    pub(super) fn of(call: &BoardCall) -> Self {
        Self {
            looks: call.is_read_only(),
            guarded: is_guarded(call),
            explicit_task_read: is_explicit_task_read(call),
            mutates_memory: matches!(call, BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. }),
            gives_a_task: matches!(
                call,
                BoardCall::TaskNew { assignee: Some(_), tier: None, .. }
                    | BoardCall::TaskNew { assignee: None, tier: Some(_), .. }
                    | BoardCall::TaskNew { assignee: None, tier: None, role: Some(_), .. }
                    | BoardCall::TaskNew { after: Some(_), .. }
            ),
            standing_hire: match call {
                BoardCall::MemberAdd { name, role, .. } if role.outlives_tasks() => Some(name.clone()),
                _ => None,
            },
            rearms: Rearms::of(call),
            announces: Announces::of(call),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_prompt_neither_rearms_terminals_nor_announces_a_project_change() {
        let kind = CallKind::of(&BoardCall::PromptOpen);
        assert!(kind.looks);
        assert!(matches!(kind.rearms, Rearms::Never));
        assert!(matches!(kind.announces, Announces::Never));
    }

    /// Every other call that changes something rearms and announces, a new one too: those on the rule
    /// sets are named among the ones that do neither (`M-302`).
    #[test]
    fn the_calls_on_the_rule_sets_rearm_and_announce_nothing() {
        let calls = [
            BoardCall::RuleSetsList,
            BoardCall::RuleSetSave {
                id: None,
                expected_revision: None,
                name: "House".to_owned(),
                rules: cf_proto::GlobalRules::default(),
            },
            BoardCall::RuleSetDelete { id: "a1".to_owned(), expected_revision: "r1".to_owned() },
        ];
        for call in calls {
            assert!(matches!(Rearms::of(&call), Rearms::Never), "{call:?}");
            assert!(matches!(Announces::of(&call), Announces::Never), "{call:?}");
        }
    }
}
