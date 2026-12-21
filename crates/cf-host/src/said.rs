//! The board's copy of what is said in a Chief's or a Counsel's conversations (the owner,
//! 2026-12-03): what the person typed into its terminal and what it replied, from its harness's
//! own record, kept in the store so that the next Chief, and the person, read it when the
//! record is gone. Copied at each turn's end, after a Switch, when the host starts, and before a
//! history is told. The readers are each harness's own (`cf_harness::record`): the person's
//! words, the agent's, the summaries the harness wrote, the agent's tool calls (never what a
//! tool gave back) and its reasoning where its harness wrote it readably. The board's pointer
//! line is left out here, and of the reasoning a harness kept unreadable only the first is kept,
//! so that the history can say it once. What was said is kept as it was said (`BFR-09`); a line
//! an earlier build kept masked is healed where its record still says it
//! (`cf_ledger::Ledger::said_copy`). Where nothing, or not all, of a record can be copied, why is
//! kept with it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use cf_harness::record::{Entry, RecordPlace, Who};
use cf_harness::Harness;
use cf_ledger::{Ledger, LedgerError, Member, SaidCopy, SaidLine, Sayer};
use sha2::{Digest, Sha256};

use crate::history::Unread;

/// The most of a record a copy reads: its end. Past it, the record's front is not copied.
pub(crate) const COPY_MOST: u64 = 64 * 1024 * 1024;

/// Member and project IDs can both be reused. A fresh pass is issued on each hire,
/// even on rejoining the same project. Never log or persist this identity.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Owner([u8; 32]);

impl Owner {
    pub fn of(member: &Member) -> Self {
        Self(Sha256::digest(member.pass.as_bytes()).into())
    }

    pub fn member(self, ledger: &Ledger, id: i64) -> Result<Option<Member>, LedgerError> {
        Ok(ledger.member(id)?.filter(|m| !m.left && self == Self::of(m)))
    }

    /// Leaving the team keeps the original row. Only cleanup of a finished
    /// launch can use it, and only until the member is hired again.
    pub fn can_clean_launch(self, ledger: &Ledger, id: i64) -> bool {
        matches!(ledger.member(id), Ok(Some(m)) if self == Self::of(&m))
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Conversation {
    pub member_id: i64,
    pub harness: String,
    pub name: String,
    pub task_id: Option<i64>,
    pub owner: Owner,
}

impl Conversation {
    pub fn new(member: &Member, harness: String, name: String, task_id: Option<i64>) -> Self {
        Self { member_id: member.id, harness, name, task_id, owner: Owner::of(member) }
    }
}

type Lifetime = (Conversation, Option<u64>);

/// Only readers own pending work (including a retry still in the queue). The registry
/// never takes a capture lock, even when called from a ledger transaction.
#[derive(Default)]
pub(crate) struct Copies(Mutex<HashMap<Lifetime, Weak<Pending>>>);

impl Copies {
    pub fn register(&self, of: Conversation, began: Option<u64>, active: bool) -> Arc<Pending> {
        self.register_with(of, began, active, None)
    }

    /// The first export can name a new conversation. Publish its snapshot before
    /// the change becomes visible to History, without locking an existing reader.
    pub fn register_with(
        &self,
        of: Conversation,
        began: Option<u64>,
        active: bool,
        first: Option<&Arc<Snapshot>>,
    ) -> Arc<Pending> {
        let mut copies = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (of, began);
        if let Some(copy) = copies.get(&key).and_then(Weak::upgrade) {
            if !active || copy.retired.get().is_none() {
                return copy;
            }
        }
        // Reclaim dead keys before growing, including those of members since removed.
        if copies.len() == copies.capacity() {
            copies.retain(|_, copy| copy.strong_count() != 0);
        }
        let copy = Arc::new(Pending {
            of: key.0.clone(),
            began_at_ms: began,
            retired: OnceLock::new(),
            captured: Mutex::new(first.map_or_else(Weak::new, Arc::downgrade)),
        });
        copies.insert(key, Arc::downgrade(&copy));
        copy
    }

    pub fn retire(&self, member: &Member, earlier: cf_ledger::EarlierConversation) {
        let Some(name) = earlier.name.clone() else { return };
        let of = Conversation::new(member, earlier.harness.clone(), name, None);
        let copies = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(copy) = copies.get(&(of, earlier.began_at_ms)).and_then(Weak::upgrade) {
            let _ = copy.retired.set(earlier);
        }
    }
}

pub(crate) struct Pending {
    pub of: Conversation,
    pub began_at_ms: Option<u64>,
    retired: OnceLock<cf_ledger::EarlierConversation>,
    captured: Mutex<Weak<Snapshot>>,
}

pub(crate) struct Snapshot {
    record: Result<(String, bool), Unread>,
    at_ms: u64,
    require_name: bool,
}

pub(crate) struct Parsed {
    at_ms: u64,
    lines: Option<Vec<SaidLine>>,
    cut: bool,
    missing: Option<String>,
}

impl Snapshot {
    pub fn export(record: (String, bool), at_ms: u64) -> Arc<Self> {
        Arc::new(Self { record: Ok(record), at_ms, require_name: true })
    }

    pub fn name(&self, harness: &dyn Harness) -> Option<String> {
        harness.record_names(&self.record.as_ref().ok()?.0).ok().flatten()
    }

    /// A shared export belonging to a different session leaves this copy untouched.
    pub(crate) fn parse(&self, harness: Option<&dyn Harness>, name: &str) -> Option<Parsed> {
        let missing = |why| Some(Parsed { at_ms: self.at_ms, lines: None, cut: false, missing: Some(why) });
        let (text, cut) = match &self.record {
            Ok(record) => record,
            Err(Unread::Why(why)) => return missing(why.clone()),
            Err(Unread::OfAnother(_)) => return None,
        };
        let harness = harness?;
        match harness.record_names(text) {
            Ok(Some(found)) if found != name => return None,
            Ok(None) | Err(_) if self.require_name => return None,
            Err(why) => return missing(why),
            _ => {}
        }
        let missing = cut.then(|| {
            format!(
                "its record is larger than {most} MiB: only its last {most} MiB was read, so what was said before \
             that may not all be kept",
                most = COPY_MOST / (1024 * 1024)
            )
        });
        Some(Parsed { at_ms: self.at_ms, lines: Some(kept_lines(&harness.record_entries(text))), cut: *cut, missing })
    }
}

impl Parsed {
    pub fn save(&self, ledger: &Ledger, of: &Conversation) -> Result<(), LedgerError> {
        let copy = SaidCopy {
            member_id: of.member_id,
            harness: &of.harness,
            conversation: &of.name,
            lines: self.lines.as_deref(),
            from_start: !self.cut,
            missing: self.missing.as_deref(),
        };
        ledger.said_copy(&copy, self.at_ms)?;
        Ok(())
    }
}

impl Pending {
    /// Resolve paths before entering here. Serialize just the byte captures for this
    /// lifetime. If a parser is still busy, help it finish its immutable snapshot first.
    /// Either reader may publish it, once. No lock is held during parsing, and at most
    /// one outstanding snapshot is registered, even if a parser never returns.
    pub fn capture(
        &self,
        ledger: &Ledger,
        harness: Option<&dyn Harness>,
        read: impl FnOnce() -> Option<Arc<Snapshot>>,
    ) -> Result<Option<Arc<Snapshot>>, LedgerError> {
        loop {
            let mut slot = self.captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(previous) = slot.upgrade() {
                drop(slot);
                self.finish(ledger, harness, &previous)?;
                continue;
            }
            if self.of.owner.member(ledger, self.of.member_id)?.is_none() {
                return Ok(None);
            }
            let Some(snapshot) = read() else { return Ok(None) };
            *slot = Arc::downgrade(&snapshot);
            return Ok(Some(snapshot));
        }
    }

    /// The private capture lock may precede the ledger, never the other way around.
    pub fn finish(
        &self,
        ledger: &Ledger,
        harness: Option<&dyn Harness>,
        snapshot: &Arc<Snapshot>,
    ) -> Result<(), LedgerError> {
        let of = &self.of;
        let parsed = snapshot.parse(harness, &of.name);
        let mut slot = self.captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !slot.ptr_eq(&Arc::downgrade(snapshot)) {
            return Ok(());
        }
        let Some(parsed) = parsed else {
            *slot = Weak::new();
            return Ok(());
        };
        ledger.atomic(|| -> Result<(), LedgerError> {
            let member = of.member_id;
            if of.owner.member(ledger, member)?.is_none() || ledger.imported_elsewhere(member, &of.harness, &of.name)? {
                return Ok(());
            }
            if of.task_id.is_none() {
                let retired = self.retired.get();
                if matches!(ledger.conversation_of(member, None)?, Some((on, name)) if on == of.harness && name == of.name)
                    && (retired.is_some() || ledger.conversation_began(member, None)? != self.began_at_ms)
                {
                    return Ok(());
                }
                if let Some(earlier) = retired {
                    if parsed.lines.as_ref().is_some_and(|l| !l.is_empty()) && !ledger.has_said(member, &of.harness, &of.name)? {
                        ledger.earlier_conversation_add(member, earlier)?;
                    }
                }
            }
            parsed.save(ledger, of)
        })?;
        *slot = Weak::new();
        Ok(())
    }
}

pub(crate) fn copy(
    ledger: &Ledger,
    harness: Option<&dyn Harness>,
    place: &RecordPlace<'_>,
    pending: &Pending,
    now_ms: u64,
) -> Result<(), LedgerError> {
    let of = &pending.of;
    let session = ledger.session_boundary(of.member_id, &of.harness, &of.name)?;
    // Includes ordinary archived sessions, even when a pending reader predates the claim.
    if ledger.imported_elsewhere(of.member_id, &of.harness, &of.name)? {
        return Ok(());
    }
    let path = match (harness, &session) {
        (Some(harness), None) => Some(crate::history::record_location(harness, place, &of.name)),
        _ => None,
    };
    let snapshot = pending.capture(ledger, harness, || {
        let record = match (harness, session, path) {
            (Some(harness), Some(session), _) => {
                crate::board::external_sessions::imported_record(&session, harness, place)
            }
            (_, _, Some(path)) => path.and_then(|path| crate::history::record_bytes(&path, place, COPY_MOST)),
            _ => Err(Unread::Why(format!("this host runs no harness named {}", of.harness))),
        };
        Some(Arc::new(Snapshot { record, at_ms: now_ms, require_name: false }))
    })?;
    if let Some(snapshot) = snapshot {
        pending.finish(ledger, harness, &snapshot)?;
    }
    Ok(())
}

/// A record's entries as they are kept: the board's pointer, typed into the prompt, left out (it
/// is not the person's words), and of the reasoning its harness kept unreadable only the first.
fn kept_lines(entries: &[Entry]) -> Vec<SaidLine> {
    let mut unreadable_kept = false;
    entries
        .iter()
        .filter(|entry| !(entry.who == Who::Person && cf_engine::text::is_pointer(entry.text.trim())))
        .filter(|entry| {
            let unreadable = entry.who == Who::Reasoning && entry.text.trim().is_empty();
            !(unreadable && std::mem::replace(&mut unreadable_kept, true))
        })
        .map(|entry| SaidLine {
            id: 0,
            who: match entry.who {
                Who::Person => Sayer::Person,
                Who::Agent => Sayer::Agent,
                Who::Summary => Sayer::Summary,
                Who::Tool => Sayer::Tool,
                Who::Reasoning => Sayer::Reasoning,
            },
            text: entry.text.trim().to_owned(),
            at_ms: entry.at_ms,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(who: Who, text: &str) -> Entry {
        Entry { who, text: text.to_owned(), at_ms: Some(1) }
    }

    fn kept(text: &str) -> String {
        kept_lines(&[entry(Who::Person, text)]).remove(0).text
    }

    /// What was said is kept as it was said (`BFR-09`): what a decision names (a full commit, a
    /// UUID, a version, a model's name, a path) and a key alike.
    #[test]
    fn what_was_said_is_kept_as_it_was_said() {
        for said in [
            "We decided: call the package quill, and ship it in 3 parts.",
            "Revert 4cc46a0 and keep 1b1f36a; the fix is in crates/cf-host/src/board.rs:2380.",
            "Keep commit 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6, not 749471d.",
            "Its conversation is 019a7c2e-4b1d-7f3a-9c8e-2d5f6a1b3c4e.",
            "Use claude-sonnet-5-5-20261115-preview at https://example.org/docs.",
            "The key is sk-live-abcdefghijklmnop1234.",
            "curl -H 'Authorization: Bearer abcdefgh12345678'",
        ] {
            assert_eq!(kept(said), said);
        }
        assert_eq!(kept("  Decide the name.  "), "Decide the name.");
    }

    #[test]
    fn the_boards_pointer_is_not_kept_as_the_persons_words_and_each_entry_keeps_who_said_it() {
        let lines = kept_lines(&[
            entry(Who::Person, cf_engine::text::POINTER),
            entry(Who::Person, cf_engine::text::POINTER_MCP),
            entry(Who::Person, "  Decide the name.  "),
            entry(Who::Agent, "quill"),
            entry(Who::Summary, "The person asked for a name."),
        ]);
        let kept: Vec<(Sayer, &str)> = lines.iter().map(|line| (line.who, line.text.as_str())).collect();
        assert_eq!(
            kept,
            [
                (Sayer::Person, "Decide the name."),
                (Sayer::Agent, "quill"),
                (Sayer::Summary, "The person asked for a name.")
            ]
        );
    }
    /// The agent's tool calls and reasoning are kept as such; of the reasoning its harness kept
    /// unreadable (no words), only the first, which the history says once.
    #[test]
    fn tool_calls_and_reasoning_are_kept_and_unreadable_reasoning_once() {
        let lines = kept_lines(&[
            entry(Who::Person, "Read the notes."),
            entry(Who::Reasoning, ""),
            entry(Who::Tool, "Read file_path: notes.txt"),
            entry(Who::Reasoning, "  "),
            entry(Who::Reasoning, "Then edit them."),
            entry(Who::Tool, "Bash command: export TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"),
            entry(Who::Reasoning, ""),
            entry(Who::Agent, "Done."),
        ]);
        let kept: Vec<(Sayer, &str)> = lines.iter().map(|line| (line.who, line.text.as_str())).collect();
        assert_eq!(
            kept,
            [
                (Sayer::Person, "Read the notes."),
                (Sayer::Reasoning, ""),
                (Sayer::Tool, "Read file_path: notes.txt"),
                (Sayer::Reasoning, "Then edit them."),
                (Sayer::Tool, "Bash command: export TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"),
                (Sayer::Agent, "Done."),
            ]
        );
    }
}
