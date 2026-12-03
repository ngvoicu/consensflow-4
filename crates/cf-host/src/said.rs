//! The board's copy of what is said in a Chief's or a lead's conversations (the owner,
//! 2026-12-03): what the person typed into its terminal and what it replied, from its harness's
//! own record, kept in the store so that the next Chief or lead, and the person, read it when the
//! record is gone. Copied at each turn's end, after a Switch, when the host starts, and before a
//! history is told. The readers are each harness's own (`cf_harness::record`): the person's
//! words, the agent's, and the summaries the harness wrote; no tool output, no thinking, none of
//! the board's own lines. What looks like a credential's value is masked before it is kept, so it
//! is never stored. Where nothing, or not all, of a record can be copied, why is kept with it.

use cf_harness::record::{Entry, RecordPlace, Who};
use cf_harness::Harness;
use cf_ledger::{Ledger, LedgerError, SaidCopy, SaidLine, Sayer};

/// The most of a record a copy reads: its end. Past it, the record's front is not copied.
pub(crate) const COPY_MOST: u64 = 64 * 1024 * 1024;

/// One conversation of a coordinator's, by its harness and the harness's own name for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conversation {
    pub member_id: i64,
    pub harness: String,
    pub name: String,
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
        None => Err(format!("this host runs no harness named {}", of.harness)),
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
        Err(why) => ledger.said_copy(&SaidCopy { missing: Some(&why), ..base }, now_ms),
    }
}

/// A record's entries as they are kept: the board's pointer, typed into the prompt, left out (it
/// is not the person's words), and what looks like a credential's value masked.
fn kept_lines(entries: &[Entry]) -> Vec<SaidLine> {
    entries
        .iter()
        .filter(|entry| !(entry.who == Who::Person && entry.text.trim() == cf_engine::text::POINTER))
        .map(|entry| SaidLine {
            who: match entry.who {
                Who::Person => Sayer::Person,
                Who::Agent => Sayer::Agent,
                Who::Summary => Sayer::Summary,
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
        for said in [
            "We decided: call the package quill, and ship it in 3 parts.",
            "Revert 4cc46a0 and keep 1b1f36a; the fix is in crates/cf-host/src/board.rs:2380.",
            "Use Postgres 16.4 at https://example.org/docs, not SQLite.",
            "Run it on claude-sonnet-5-5 at high, and gpt-6.2-sol for review.",
            "The token expired; ask again tomorrow.",
        ] {
            assert_eq!(kept(said), said);
        }
    }

    #[test]
    fn the_boards_pointer_is_not_kept_as_the_persons_words_and_each_entry_keeps_who_said_it() {
        let lines = kept_lines(&[
            entry(Who::Person, cf_engine::text::POINTER),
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
}
