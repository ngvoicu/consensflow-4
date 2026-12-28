//! What the session of a member's terminal is to hold of its role and its user's rules, and what it
//! is confirmed to hold.
//!
//! What it is to hold is worked out anew each time it is asked for ([`BoardRuntime::brief_of`]).
//! What it holds ([`LivePane::acked`]) moves only as it is given: in the harness's own instructions
//! as its terminal is launched, with an Inbox read, by the member's `role_read`, or by a hook that
//! says it handed it on ([`BoardCall::TeamNews`]). While the two differ, the next of these ways gives
//! what is missing ([`Brief::owed`]); so nothing has to say that a brief changed.

use cf_harness::LaunchFile;
use cf_ledger::AckedRevisions;

use super::*;

/// How a member's role brief is built for a launch or a live pane.
#[derive(Debug, Clone, Copy)]
pub(super) struct BriefOptions {
    pub(super) blind_task: bool,
    pub(super) role: MemberRole,
    pub(super) channel: text::Channel,
    pub(super) browser_enabled: bool,
    pub(super) computer_enabled: bool,
}

/// A role brief, its rules apart.
pub(super) struct Brief {
    role: String,
    /// The user's rules, as the section the brief ends with: empty where none apply, none where they
    /// could not be read.
    rules: Option<String>,
}

/// What a session is still to be given of its [`Brief`].
pub(super) enum Owed {
    /// All of it: the session is not known to hold its role as it is now.
    Whole(String),
    /// The rules alone, which changed since the session was given its role.
    Rules(String),
}

impl Brief {
    pub(super) fn whole(&self) -> String {
        text::with_rules_section(self.role.clone(), self.rules.as_deref().unwrap_or_default())
    }

    /// What a session given this brief holds.
    pub(super) fn revisions(&self) -> AckedRevisions {
        AckedRevisions {
            role: Some(fnv1a_64(self.role.as_bytes())),
            rules: self.rules.as_ref().map(|rules| fnv1a_64(rules.as_bytes())),
        }
    }

    pub(super) fn rules(&self) -> Option<&str> {
        self.rules.as_deref()
    }

    /// What `live`'s session is still to be given. Rules that cannot be read now are owed only once
    /// they can be.
    pub(super) fn owed(&self, live: &LivePane) -> Option<Owed> {
        let now = self.revisions();
        if live.acked.role != now.role {
            return Some(Owed::Whole(self.given_to(live)));
        }
        let rules = self.rules.as_deref().filter(|_| live.acked.rules != now.rules)?;
        Some(Owed::Rules(text::rules_now_body(rules)))
    }

    /// The whole brief as `live`'s session is given it. Where that may hold another, the brief is
    /// said first to replace it; never where the rules could not be read, or rules that still stand
    /// would be taken for removed.
    pub(super) fn given_to(&self, live: &LivePane) -> String {
        if self.rules.is_some() && live.may_hold_another_brief(self.revisions()) {
            format!("{}\n\n{}", text::BRIEF_REPLACES_EARLIER, self.whole())
        } else {
            self.whole()
        }
    }
}

/// What the session of a terminal just launched is confirmed to hold, where the launch's own
/// instructions carry `carried` and the conversation it takes up, if it does, was given `was`.
pub(super) fn held_at_start(
    harness: &dyn Harness,
    carried: AckedRevisions,
    was: Option<AckedRevisions>,
) -> AckedRevisions {
    match was {
        Some(was) if harness.keeps_first_role_when_taken_up() => was,
        // The launch's role takes the place of the conversation's. Rules it was given later than its
        // role still stand in it.
        Some(was) => AckedRevisions { rules: carried.rules.map(|rules| was.rules.unwrap_or(rules)), ..carried },
        None => carried,
    }
}

impl LivePane {
    /// Whether its session may hold a role brief other than the one of `now`: one it was given, its
    /// launch's, or, in a conversation begun before this terminal, one nothing is known of.
    fn may_hold_another_brief(&self, now: AckedRevisions) -> bool {
        let another = |held: AckedRevisions| held.role.is_some() && held != now;
        let from_before = self.acked.role.is_none() && (self.carried.role.is_some() || self.took_up.is_some());
        another(self.acked) || another(self.carried) || from_before
    }

    /// The session it is in from now, or just compacted, holds nothing it was told but what its
    /// harness brings into it. It is told the team as it stands before its next turn, or with its next
    /// read (`BCC-05`).
    pub(super) fn begin_untold(&mut self) {
        self.team_told = None;
        self.offered = None;
        self.acked = self.carried;
    }

    /// Whether it is still to be asked to read its role: its launch gave it none, nothing did since,
    /// and nobody typed to it.
    pub(super) fn wants_role_boot(&self) -> bool {
        self.telling.role_boot_due() && self.acked.role.is_none() && !self.had_person_input
    }
}

impl BoardRuntime {
    /// `member`'s role brief as `opts` say, with the rules of its own thread as they are now.
    pub(super) fn brief(&self, member: &Member, opts: BriefOptions) -> Brief {
        Brief { role: role_text(member, opts), rules: self.rules_section(member, opts.role) }
    }

    /// The role brief `member`'s terminal `key` is to hold now, in that terminal's channel (one not up
    /// reads as its harness would). A task's keeps the rules it was started with to its end. Never
    /// with `slots()` held.
    pub(super) fn brief_of(&self, member: &Member, key: PaneKey) -> Brief {
        let running = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| (live.supports_mcp, live.rules_of_its_task.clone()));
        let (supports_mcp, rules) = running.unwrap_or_else(|| (self.harness_supports_mcp(&member.harness), None));
        let opts = BriefOptions {
            role: self.role_in(member, Some(key)),
            channel: channel_of(supports_mcp),
            browser_enabled: self.pane_browser_enabled(key),
            computer_enabled: self.pane_computer_enabled(key),
            blind_task: self.key_is_blind_task(key.task),
        };
        Brief { role: role_text(member, opts), rules: rules.or_else(|| self.rules_section(member, opts.role)) }
    }

    /// The rules of `member`'s thread for `role`, as its brief ends with them. None where they cannot
    /// be read: a member is never kept from starting for that.
    fn rules_section(&self, member: &Member, role: MemberRole) -> Option<String> {
        let rules = self.board.ledger().project_rules(member.project_id);
        let rules = rules.inspect_err(|why| warn_err("thread_rules", Err::<(), _>(why))).ok()?;
        let role = text::BriefRole::of(member, role);
        let (all, own) = role.rules(&rules);
        Some(text::user_rules_section(role, all, own))
    }

    /// The brief of a member in `role`, whole, for a terminal with no browser or desktop of the board's.
    #[cfg(test)]
    pub(super) fn role_brief_for(&self, member: &Member, role: MemberRole, channel: text::Channel) -> String {
        let opts = BriefOptions { role, channel, browser_enabled: false, computer_enabled: false, blind_task: false };
        self.brief(member, opts).whole()
    }

    /// The running standing members of `project` whose rules a save `changed`, by name, where their
    /// session is not known to hold them: each is given them with its next turn or inbox read, and
    /// none is woken for it. The file its launch wrote its role in is added to `role_files`, as it is
    /// to be once the save is committed ([`write_role_files`]).
    pub(super) fn owed_new_rules(
        &self,
        project: &Project,
        changed: impl Fn(text::BriefRole) -> bool,
        role_files: &mut Vec<LaunchFile>,
    ) -> Result<Vec<String>, BoardError> {
        let members = self.board.ledger().members(project.id)?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let reached = |m: &&Member| m.standing() && !m.stopped && changed(text::BriefRole::of(m, m.role));
        let mut owed = Vec::new();
        for member in members.iter().filter(reached) {
            let key = PaneKey::own(member.id);
            let brief = self.brief_of(member, key);
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else { continue };
            let harness = self.harnesses.get(live.started_on.0.as_str());
            role_files.extend(harness.map(|harness| harness.role_file(&live.launch_dir, &cwd, &brief.whole())));
            if brief.owed(live).is_some() {
                owed.push(member.name.clone());
            }
        }
        Ok(owed)
    }

    /// Writes down, with the conversation `key`'s terminal is in, what its session is confirmed to
    /// hold, for a start on it again ([`held_at_start`]). One not written down yet takes it along as it
    /// is ([`NewConversation`]); one its harness's record has still to name ([`HookSession`]) is given
    /// it once it does. Never with `slots()` held.
    pub(super) fn acked_kept(&self, key: PaneKey) {
        let kept = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| {
                let named_by_its_record = live.named_by_its_record.is_some() && !live.hook_session.not_in_record;
                (live.session_slot.is_some() || named_by_its_record) && live.to_keep.is_none()
            })
            .map(|live| live.acked);
        if let Some(acked) = kept {
            warn_err("conversation_acked_set", self.board.ledger().conversation_acked_set(key.member, key.task, acked));
        }
    }
}

/// The role brief of `member` as `opts` say, without its user's rules.
fn role_text(member: &Member, opts: BriefOptions) -> String {
    text::task_role_brief(
        &member.name,
        text::BriefRole::of(member, opts.role),
        opts.channel,
        opts.browser_enabled,
        opts.computer_enabled,
        opts.blind_task,
    )
}

/// Writes each role file a launch wrote again as it is now, for a harness that reads it again. A
/// harness that writes none for a launch gets none.
pub(super) fn write_role_files(files: &[LaunchFile]) {
    for file in files.iter().filter(|file| file.path.is_file()) {
        warn_err("rewrite_role_file", crate::launch_files::write_file(&file.path, &file.contents));
    }
}
