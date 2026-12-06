//! The board's copy of what is said in a Chief's or a lead's conversations (the owner,
//! 2026-12-03): what the person typed into its terminal and what it replied, from its harness's
//! own record, kept in the store so that the next Chief or lead, and the person, read it when the
//! record is gone. Copied at each turn's end, after a Switch, when the host starts, and before a
//! history is told. The readers are each harness's own (`cf_harness::record`): the person's
//! words, the agent's, the summaries the harness wrote, the agent's tool calls (never what a
//! tool gave back) and its reasoning where its harness wrote it readably. The board's pointer
//! line is left out here, and of the reasoning a harness kept unreadable only the first is kept,
//! so that the history can say it once. What looks like a credential's value
//! is masked before it is kept, so it is never stored (`cf_harness::models::masked`, which keeps a
//! long name of word and number pieces). Where nothing, or not all, of a record can be copied,
//! why is kept with it.

use cf_harness::record::{Entry, RecordPlace, Who};
use cf_harness::Harness;
use cf_ledger::{Ledger, LedgerError, SaidCopy, SaidLine, Sayer};

/// The most of a record a copy reads: its end. Past it, the record's front is not copied.
pub(crate) const COPY_MOST: u64 = 64 * 1024 * 1024;

/// One conversation of a member's (coordinator or task-taking worker), by its harness, name,
/// and optional task id (used to locate per-task launch directories for Devin exports, `A2-16`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conversation {
    pub member_id: i64,
    pub harness: String,
    pub name: String,
    pub task_id: Option<i64>,
}

/// Copies what the record of `of` says into the store; where it cannot be read, keeps why.
/// Says how many lines were added or grew.
pub(crate) fn copy(
    ledger: &Ledger,
    harness: Option<&dyn Harness>,
    place: &RecordPlace<'_>,
    of: &Conversation,
    now_ms: u64,
) -> Result<usize, LedgerError> {
    let read = match harness {
        None => Err(crate::history::Unread::Why(format!("this host runs no harness named {}", of.harness))),
        Some(harness) => crate::history::record_text(harness, place, &of.name, COPY_MOST)
            .map(|(text, cut)| (harness.record_entries(&text), cut)),
    };
    let base = SaidCopy {
        member_id: of.member_id,
        harness: &of.harness,
        conversation: &of.name,
        lines: None,
        from_start: true,
        missing: None,
    };
    match read {
        Ok((entries, cut)) => {
            let lines = kept_lines(&entries);
            let missing = cut.then(|| {
                format!(
                    "its record is larger than {most} MiB: only its last {most} MiB was read, so what was said before \
                     that may not all be kept",
                    most = COPY_MOST / (1024 * 1024)
                )
            });
            ledger.said_copy(
                &SaidCopy { lines: Some(&lines), from_start: !cut, missing: missing.as_deref(), ..base },
                now_ms,
            )
        }
        // The one file its harness keeps, whichever conversation it is in, has moved on to
        // another: what was copied of this one, as each of its turns ended, stands as it is, and
        // nothing of it is said to be missing.
        Err(crate::history::Unread::OfAnother(_)) => Ok(0),
        Err(crate::history::Unread::Why(why)) => ledger.said_copy(&SaidCopy { missing: Some(&why), ..base }, now_ms),
    }
}

/// A record's entries as they are kept: the board's pointer, typed into the prompt, left out (it
/// is not the person's words), of the reasoning its harness kept unreadable only the first, and
/// what looks like a credential's value masked.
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
            text: cf_harness::models::masked(entry.text.trim()),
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

    #[test]
    fn what_looks_like_a_credential_is_masked_before_it_is_kept() {
        for (said, masked) in [
            ("The key is sk-live-abcdefghijklmnop1234.", "The key is [masked]."),
            ("DB_PASSWORD=correct-horse-battery", "DB_PASSWORD=[masked]"),
            ("curl -H 'Authorization: Bearer abcdefgh12345678'", "curl -H 'Authorization: Bearer [masked]'"),
            ("clone https://me:hunter2hunter2@example.org/repo", "clone https://[masked]@example.org/repo"),
            ("token: ghp_abcdefghijklmnopqrstuvwxyz0123456789", "token: [masked]"),
        ] {
            assert_eq!(kept(said), masked, "{said}");
        }
    }

    /// What a decision names stays as it was said: words, numbers, a short commit, a path, a
    /// version, a plain address on the web, a model's name.
    #[test]
    fn what_a_decision_names_is_kept_as_it_was_said() {
        let mut changed = Vec::new();
        for said in [
            "We decided: call the package quill, and ship it in 3 parts.",
            "Revert 4cc46a0 and keep 1b1f36a; the fix is in crates/cf-host/src/board.rs:2380.",
            "Use Postgres 16.4 at https://example.org/docs, not SQLite.",
            "Run it on claude-sonnet-5-5 at high, and gpt-6.2-sol for review.",
            "The token expired; ask again tomorrow.",
            "The plan is in owner-2026-12-03-candidate.txt.",
            "Use claude-sonnet-5-5-20261115-preview for the review.",
            "Rename build_candidate_2026_12_03_package_step to package.",
        ] {
            changed.extend((kept(said) != said).then(|| kept(said)));
        }
        assert!(changed.is_empty(), "{changed:#?}");
    }

    /// A full commit id and a UUID are long runs of hex, as a key drawn at random may be: they are
    /// masked, and are not kept. (A short commit id is kept.)
    #[test]
    fn a_full_commit_id_and_a_uuid_are_masked_as_a_key_would_be() {
        for (said, masked) in [
            (
                "Keep commit 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6, not 749471d.",
                "Keep commit [masked], not 749471d.",
            ),
            ("Its conversation is 019a7c2e-4b1d-7f3a-9c8e-2d5f6a1b3c4e.", "Its conversation is [masked]."),
        ] {
            assert_eq!(kept(said), masked);
        }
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
                (Sayer::Tool, "Bash command: export TOKEN=[masked]"),
                (Sayer::Agent, "Done."),
            ]
        );
    }
}
