//! Shared inspection authorization, compact preview formatting, task-list filtering,
//! and explicit user-initiated copy-to-Counsel delivery (`ITCS-01`).
//!
//! Designed as the single engine-level source of truth for project log access,
//! sibling-Counsel isolation, by-ID message authorization, and future `team-inspection`
//! reuse across CLI, MCP, and desktop channels.

use cf_ledger::{Member, Message, NewMessage, Party, Project};
use cf_proto::board::message_label;
use cf_proto::{BoardTaskFilter, MemberRole, MessageKind, TaskState};

use super::messages::BATCH_BODY_LIMIT;
use super::{refused, Board, BoardError, Caller};

/// Default character budget for compact log message previews (`ITCS-01`).
pub const COMPACT_PREVIEW_CHARS: usize = 120;

/// Maximum byte size of a formatted copy sent via [`Board::counsel_copy`].
pub const COUNSEL_COPY_MAX_BYTES: usize = BATCH_BODY_LIMIT;

/// Collapses runs of whitespace and newlines to single spaces, trims outer whitespace,
/// and truncates cleanly to at most `max_chars` Unicode scalar values (appending `"…"`
/// when truncated). Returns `(preview, truncated)`.
pub fn compact_preview(body: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    let mut count = 0usize;
    let mut need_space = false;
    let mut truncated = false;

    for word in body.split_whitespace() {
        if need_space {
            if count == max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count == max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
            count += 1;
        }
        if truncated {
            break;
        }
        need_space = true;
    }

    if !truncated {
        return (out, false);
    }
    if max_chars == 0 {
        return (String::new(), true);
    }

    // Reserve one character for the ellipsis so total length stays within `max_chars`.
    out.pop();
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out.push('…');
    (out, true)
}

/// Single audience predicate for provider/harness diagnostics (`m-4431`).
///
/// Returns `true` for the user (`None` / `Party::Person`) and for `MemberRole::Counsel`, and
/// `false` for every operational role. Both host reply callers and notice recipients map through
/// this one predicate; exhaustive matching ensures any future `MemberRole` must be classified.
pub const fn reads_diagnostics(role: Option<MemberRole>) -> bool {
    match role {
        None | Some(MemberRole::Counsel) => true,
        Some(
            MemberRole::Chief
            | MemberRole::Lead
            | MemberRole::Worker
            | MemberRole::Frontend
            | MemberRole::Architect
            | MemberRole::Advisor
            | MemberRole::Reviewer
            | MemberRole::Tester
            | MemberRole::Designer,
        ) => false,
    }
}

/// Whether a task in `state` matches a [`BoardTaskFilter`] requested via `BoardCall::Show`.
pub const fn task_matches_filter(state: TaskState, filter: BoardTaskFilter) -> bool {
    match filter {
        BoardTaskFilter::Active => match state {
            TaskState::Backlog
            | TaskState::Lined
            | TaskState::Queued
            | TaskState::Working
            | TaskState::Waiting
            | TaskState::Done
            | TaskState::Reopened => true,
            TaskState::Finished | TaskState::Checked | TaskState::Cancelled => false,
        },
        BoardTaskFilter::Waiting => match state {
            TaskState::Backlog | TaskState::Lined | TaskState::Queued | TaskState::Waiting | TaskState::Done => true,
            TaskState::Working
            | TaskState::Reopened
            | TaskState::Finished
            | TaskState::Checked
            | TaskState::Cancelled => false,
        },
    }
}

fn party_in(party: Party, member_ids: &[i64]) -> bool {
    matches!(party, Party::Member(id) if member_ids.contains(&id))
}

impl Board {
    /// Whether `caller` may read the project-wide message log (`Person`, or an active Counsel
    /// belonging to `project`).
    pub fn can_read_project_log(caller: &Caller, project: &Project) -> bool {
        match caller {
            Caller::Person => true,
            Caller::Member(m) => m.role.is_counsel() && !m.left && m.project_id == project.id,
        }
    }

    /// Member IDs of all other Counsels ever recorded in `project_id` (active, stopped,
    /// renamed, or removed/former via `all_members_in_project`) when `caller` is a Counsel.
    /// Empty for the person and for non-Counsel members.
    pub fn sibling_counsel_ids(&self, caller: &Caller, project_id: i64) -> Result<Vec<i64>, BoardError> {
        let Caller::Member(c) = caller else {
            return Ok(Vec::new());
        };
        if !c.role.is_counsel() {
            return Ok(Vec::new());
        }
        Ok(self
            .ledger
            .all_members_in_project(project_id)?
            .into_iter()
            .filter(|m| m.role.is_counsel() && m.id != c.id)
            .map(|m| m.id)
            .collect())
    }

    /// Authorizes `caller` to inspect `target`'s history within `project`.
    ///
    /// - Rejects removed or cross-project member callers with `NotAllowed`.
    /// - Non-Counsel members may only inspect their own history (`Refused` for anyone else).
    /// - Rejects cross-project targets with `NotFound`.
    /// - Counsel may inspect self or any non-Counsel in `project`, and is refused sibling Counsels
    ///   (including former/removed Counsels).
    /// - `Caller::Person` may inspect any member in `project`.
    pub fn can_inspect_member_history(
        &self,
        caller: &Caller,
        project: &Project,
        target: &Member,
    ) -> Result<(), BoardError> {
        if let Caller::Member(m) = caller {
            if m.left || m.project_id != project.id {
                return Err(BoardError::NotAllowed("this team member may not read history in this project".to_owned()));
            }
            if !m.role.is_counsel() && target.id != m.id {
                return refused("a team member reads only its own history");
            }
        }
        if target.project_id != project.id {
            return Err(BoardError::NotFound(format!("no team member is named {}", target.name)));
        }
        if let Caller::Member(c) = caller {
            if c.role.is_counsel() && target.id != c.id && target.role.is_counsel() {
                return refused("Counsel does not read another Counsel");
            }
        }
        Ok(())
    }

    /// Filters `messages` to those visible when `caller` inspects `target`'s history in `project`.
    ///
    /// Verifies [`Board::can_inspect_member_history`] first, then retains only messages in
    /// `project.id` involving `target` (`from` or `to`), excluding sibling Counsels, and — for
    /// non-Counsel operational member callers (`!m.role.is_counsel()`) — hiding incoming
    /// withheld or unread messages (`to == target && from != target && (withheld.is_some() ||
    /// read_at_ms.is_none())`) to match [`Board::authorize_message_by_id`] 1:1 while preserving
    /// full `Person` and `Counsel` visibility.
    pub fn visible_history_messages(
        &self,
        caller: &Caller,
        project: &Project,
        target: &Member,
        messages: Vec<Message>,
    ) -> Result<Vec<Message>, BoardError> {
        self.can_inspect_member_history(caller, project, target)?;
        let other_counsels = self.sibling_counsel_ids(caller, project.id)?;
        let target_party = Party::Member(target.id);
        let must_have_read = matches!(caller, Caller::Member(m) if !m.role.is_counsel());
        Ok(messages
            .into_iter()
            .filter(|msg| {
                if msg.project_id != project.id {
                    return false;
                }
                if msg.from != target_party && msg.to != target_party {
                    return false;
                }
                if Self::hidden_from_counsel(caller, msg, &other_counsels) {
                    return false;
                }
                if must_have_read
                    && msg.to == target_party
                    && msg.from != target_party
                    && (msg.withheld.is_some() || msg.read_at_ms.is_none())
                {
                    return false;
                }
                true
            })
            .collect())
    }

    /// Single source of truth for hiding sibling-Counsel traffic and unscoped legacy
    /// `Board -> Person` alerts from a Counsel caller (`T-1512`).
    ///
    /// Always `false` for `Caller::Person` and non-Counsel members. For a Counsel caller:
    /// - Hides any message to or from a sibling Counsel (`other_counsels`).
    /// - Hides any message whose `subject_member_id` names a sibling Counsel (active, renamed,
    ///   or former/removed).
    /// - Fails closed on legacy pre-45 unscoped `Board -> Person` alerts
    ///   (`subject_member_id.is_none()`) whose subject cannot be proven safe.
    pub(crate) fn hidden_from_counsel(caller: &Caller, msg: &Message, other_counsels: &[i64]) -> bool {
        let Caller::Member(c) = caller else {
            return false;
        };
        if !c.role.is_counsel() {
            return false;
        }
        if party_in(msg.from, other_counsels) || party_in(msg.to, other_counsels) {
            return true;
        }
        if msg.subject_member_id.is_some_and(|sid| other_counsels.contains(&sid)) {
            return true;
        }
        msg.from == Party::Board && msg.to == Party::Person && msg.subject_member_id.is_none()
    }

    /// Whether `msg` is visible to `caller` in `project`'s message log given `other_counsels`
    /// (from [`Board::sibling_counsel_ids`]).
    pub fn is_message_visible_in_log(
        caller: &Caller,
        project: &Project,
        msg: &Message,
        other_counsels: &[i64],
    ) -> bool {
        msg.project_id == project.id
            && Self::can_read_project_log(caller, project)
            && !Self::hidden_from_counsel(caller, msg, other_counsels)
    }

    /// Authorizes and fetches a single board message by `id` (preserving deleted-task metadata
    /// via `ledger.history_message`).
    ///
    /// Caller permission is always verified **before** reading the message row:
    /// - When `scoped_member` is `Some(target)`: calls [`Board::can_inspect_member_history`],
    ///   then enforces per-member visibility (sender, or non-withheld recipient — already read
    ///   for non-Counsel member callers) and excludes sibling Counsels.
    /// - When `scoped_member` is `None`: requires [`Board::can_read_project_log`] (`NotAllowed`
    ///   otherwise), then enforces [`Board::is_message_visible_in_log`] so absent, cross-project,
    ///   and sibling-Counsel messages/drafts all return indistinguishable `NotFound`.
    pub fn authorize_message_by_id(
        &self,
        caller: &Caller,
        project: &Project,
        scoped_member: Option<&Member>,
        id: i64,
        who: &str,
    ) -> Result<Message, BoardError> {
        match scoped_member {
            Some(target) => self.can_inspect_member_history(caller, project, target)?,
            None => {
                if !Self::can_read_project_log(caller, project) {
                    return Err(BoardError::NotAllowed(
                        "only the user or Counsel may read every message of the project".to_owned(),
                    ));
                }
            }
        }
        let label = message_label(id);
        let missing = || BoardError::NotFound(format!("{label} is not in {who}'s history"));
        let msg = self.ledger.history_message(id)?.filter(|m| m.project_id == project.id).ok_or_else(missing)?;
        let other_counsels = self.sibling_counsel_ids(caller, project.id)?;
        if let Some(member) = scoped_member {
            let party = Party::Member(member.id);
            if msg.from != party {
                let must_have_read = matches!(caller, Caller::Member(m) if !m.role.is_counsel());
                if msg.to != party || msg.withheld.is_some() || (must_have_read && msg.read_at_ms.is_none()) {
                    return Err(missing());
                }
            }
            if Self::hidden_from_counsel(caller, &msg, &other_counsels) {
                return Err(missing());
            }
        } else if !Self::is_message_visible_in_log(caller, project, &msg, &other_counsels) {
            return Err(missing());
        }
        Ok(msg)
    }

    /// Sends an explicit user-initiated attributed copy of a snippet or conversation to an
    /// active Counsel seat in `project`.
    ///
    /// Strictly `Caller::Person` only: any `Caller::Member(_)` is rejected with `NotAllowed`
    /// before any member lookup. Default Counsel-to-Counsel isolation remains intact because
    /// the resulting message is a normal `Person -> Counsel` note (hidden from sibling Counsels).
    pub fn counsel_copy(
        &self,
        caller: &Caller,
        project: &Project,
        to: &str,
        body: &str,
        source: Option<&str>,
    ) -> Result<Message, BoardError> {
        if caller != &Caller::Person {
            return Err(BoardError::NotAllowed("only the user may send a copy to Counsel".to_owned()));
        }
        let trimmed_body = body.trim();
        if trimmed_body.is_empty() {
            return refused("a copy to Counsel cannot be empty");
        }
        let formatted =
            match source.map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty()) {
                Some(src) => format!("[Copy shared by the user — {src}]\n\n{trimmed_body}"),
                None => format!("[Copy shared by the user]\n\n{trimmed_body}"),
            };
        if formatted.len() > COUNSEL_COPY_MAX_BYTES {
            return refused(format!(
                "a copy to Counsel exceeds the {} MiB limit",
                COUNSEL_COPY_MAX_BYTES / (1024 * 1024)
            ));
        }
        self.ledger.atomic(|| {
            let target = self
                .ledger
                .member_by_name(project.id, to)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {to}")))?;
            if !target.role.is_counsel() {
                return refused(format!(
                    "@{} is not a Counsel: copies may only be sent to a Counsel seat",
                    target.name
                ));
            }
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Member(target.id),
                    from: Party::Person,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &formatted,
                    reply_to: None,
                    subject_member_id: None,
                },
                self.now(),
            )
        })
    }
}
