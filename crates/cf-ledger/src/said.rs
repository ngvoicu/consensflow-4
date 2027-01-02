//! Conversations, earlier conversations, active turns, and linear-time `said_copy` transcript
//! snapshots (`ARCH-25`).

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use rusqlite::{params, Connection, Row};

use crate::schema::{from_ms, ms, Raw, NO_TASK};
use crate::{
    AckedRevisions, ActiveConversation, EarlierConversation, Launched, Ledger, LedgerError, SaidConversation, SaidCopy,
    SaidLine, Sayer,
};

/// Keeps a line of a conversation as copied.
fn said_add(
    conn: &Connection,
    copy: &SaidCopy<'_>,
    place: Option<usize>,
    line: &SaidLine,
    now_ms: u64,
) -> Result<(), LedgerError> {
    conn.prepare_cached(
        "INSERT INTO said (member_id, harness, conversation, place, who, text, at_ms, copied_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        copy.member_id,
        copy.harness,
        copy.conversation,
        place.and_then(|place| i64::try_from(place).ok()),
        line.who.code(),
        line.text,
        line.at_ms.map(ms),
        ms(now_ms)
    ])?;
    Ok(())
}

fn said_apart_from(conn: &Connection, copy: &SaidCopy<'_>, place: usize) -> Result<(), LedgerError> {
    conn.prepare_cached(
        "UPDATE said SET place = NULL WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3 AND place >= ?4",
    )?
    .execute(params![
        copy.member_id,
        copy.harness,
        copy.conversation,
        i64::try_from(place).unwrap_or(i64::MAX)
    ])?;
    Ok(())
}

/// What builds before `BFR-09` kept in place of what looked like a credential's value.
const MASKED: &str = "[masked]";

/// Whether `kept`, a line an earlier build kept with values masked, is `text` with values
/// masked: each [`MASKED`] in it (one at least) stands for some of `text`, and the rest of it is
/// `text` as it is, in order.
fn masked_from(kept: &str, text: &str) -> bool {
    let pieces: Vec<&str> = kept.split(MASKED).collect();
    let [first, middle @ .., last] = pieces.as_slice() else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(*first).and_then(|rest| rest.strip_suffix(*last)) else {
        return false;
    };
    middle.iter().all(|piece| rest.find(piece).map(|at| rest = &rest[at + piece.len()..]).is_some())
}

struct SaidRow {
    id: i64,
    place: Option<i64>,
    who: String,
    text: String,
    at_ms: Option<i64>,
}

type LineKey = (String, String, Option<i64>);

/// Who said a line, and when.
type SaidBy = (String, Option<i64>);

/// The model and the effort a conversation ran on.
type RanOn = (Option<String>, Option<String>);

/// Sets a row apart from the record's order: by its words, and, kept masked, by who and when.
fn set_apart(
    apart: &mut HashMap<LineKey, BinaryHeap<Reverse<i64>>>,
    apart_masked: &mut HashMap<SaidBy, Vec<(i64, String)>>,
    row: &SaidRow,
) {
    apart.entry((row.who.clone(), row.text.clone(), row.at_ms)).or_default().push(Reverse(row.id));
    if row.text.contains(MASKED) {
        apart_masked.entry((row.who.clone(), row.at_ms)).or_default().push((row.id, row.text.clone()));
    }
}

/// Takes row `id`, reused as it was, from those kept masked.
fn take_masked(apart_masked: &mut HashMap<SaidBy, Vec<(i64, String)>>, by: &SaidBy, id: i64) {
    if let Some(rows) = apart_masked.get_mut(by) {
        rows.retain(|(kept, _)| *kept != id);
    }
}

/// Takes the first row set apart (the smallest id) that `by` said kept masked of `text`, and
/// says what it kept.
fn heal_masked(
    apart_masked: &mut HashMap<SaidBy, Vec<(i64, String)>>,
    by: &SaidBy,
    text: &str,
) -> Option<(i64, String)> {
    let rows = apart_masked.get_mut(by)?;
    let at = rows
        .iter()
        .enumerate()
        .filter(|(_, (_, kept))| masked_from(kept, text))
        .min_by_key(|(_, (id, _))| *id)
        .map(|(at, _)| at)?;
    Some(rows.swap_remove(at))
}

const ACTIVE: &str = "SELECT task_id, harness, name, began_at_ms, launched_model, launched_effort, launched_at_ms
    FROM conversations";

fn active_row(row: &Row<'_>) -> Raw<ActiveConversation> {
    let task: i64 = row.get(0)?;
    let (model, effort) = (row.get(4)?, row.get(5)?);
    Ok(Ok(ActiveConversation {
        task_id: (task != NO_TASK).then_some(task),
        harness: row.get(1)?,
        name: row.get(2)?,
        began_at_ms: row.get::<_, Option<i64>>(3)?.map(from_ms),
        launched: row.get::<_, Option<i64>>(6)?.map(|at| Launched { model, effort, at_ms: from_ms(at) }),
    }))
}

/// Keeps active conversations, ended at `?1` and cut or not (`?2`), as earlier ones: each with what
/// its last terminal was started on, or, where that is not known, what its member runs on there.
const ARCHIVE: &str = "INSERT INTO earlier_conversations
    (member_id, harness, name, model, effort, began_at_ms, ended_at_ms, cut, task_id)
    SELECT c.member_id, c.harness, c.name,
        CASE WHEN c.launched_at_ms IS NOT NULL THEN c.launched_model
             WHEN c.harness = m.harness THEN COALESCE(m.model_name, m.model) END,
        CASE WHEN c.launched_at_ms IS NOT NULL THEN c.launched_effort
             WHEN c.harness = m.harness THEN m.effort END,
        c.began_at_ms, ?1, ?2, NULLIF(c.task_id, 0)
    FROM conversations c JOIN members m ON m.id = c.member_id";

/// The conversation member `?1`'s task `?2` ended in, where that was on harness `?3`.
const ENDED_IN: &str = "(SELECT * FROM earlier_conversations
                          WHERE member_id = ?1 AND task_id = ?2 AND name IS NOT NULL
                          ORDER BY id DESC LIMIT 1)
    WHERE harness = ?3";

impl Ledger {
    /// Writes down what a harness calls the conversation a member is in: the member's own
    /// (`task` is `None`) or the one it has for a task it holds. `now_ms`: when it began, kept
    /// while it goes on under the same name, as is what it was given ([`Self::conversation_acked`]).
    pub fn conversation_set(
        &self,
        member_id: i64,
        task: Option<i64>,
        harness: &str,
        name: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.atomic(|| {
            if self.imported_elsewhere(member_id, harness, name)?
                || self
                    .external_session_get(member_id)?
                    .is_some_and(|session| task.is_some() || session.harness != harness || session.session_id != name)
            {
                return Err(LedgerError::SessionClaimed);
            }
            self.exec(
                "INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (member_id, task_id) DO UPDATE SET harness = excluded.harness,
                 name = excluded.name,
                 began_at_ms = CASE WHEN conversations.harness = excluded.harness AND conversations.name = excluded.name
                     THEN conversations.began_at_ms ELSE excluded.began_at_ms END,
                 acked_role_rev = CASE WHEN conversations.harness = excluded.harness AND conversations.name = excluded.name
                     THEN conversations.acked_role_rev END,
                 acked_rules_rev = CASE WHEN conversations.harness = excluded.harness AND conversations.name = excluded.name
                     THEN conversations.acked_rules_rev END",
                params![member_id, task.unwrap_or(NO_TASK), harness, name, ms(now_ms)],
            )
        })
    }

    /// What the terminal that took a member's conversation was last started on: its model and
    /// effort as the launch passed them.
    pub fn conversation_launched(
        &self,
        member_id: i64,
        task: Option<i64>,
        model: Option<&str>,
        effort: Option<&str>,
        at_ms: u64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE conversations SET launched_model = ?3, launched_effort = ?4, launched_at_ms = ?5 WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK), model, effort, ms(at_ms)],
        )
    }

    /// Forgets what the terminal that took a member's conversation of a task was last started on:
    /// the conversation goes on, and its next terminal runs what the member runs on then.
    pub fn conversation_launch_forget(&self, member_id: i64, task_id: i64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE conversations SET launched_model = NULL, launched_effort = NULL, launched_at_ms = NULL
              WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task_id],
        )
    }

    /// What the terminal that took a member's conversation was last started on, and when,
    /// where that was written down (from layout 26).
    pub fn conversation_launched_on(&self, member_id: i64, task: Option<i64>) -> Result<Option<Launched>, LedgerError> {
        Ok(self.conversation_active(member_id, task)?.and_then(|active| active.launched))
    }

    /// When the conversation a member is in was written down under its name: none for one
    /// written before layout 26.
    pub fn conversation_began(&self, member_id: i64, task: Option<i64>) -> Result<Option<u64>, LedgerError> {
        Ok(self
            .one(
                "SELECT began_at_ms FROM conversations WHERE member_id = ?1 AND task_id = ?2",
                params![member_id, task.unwrap_or(NO_TASK)],
                |row| Ok(Ok(row.get::<_, Option<i64>>(0)?)),
            )?
            .flatten()
            .map(from_ms))
    }

    /// What the conversation a member is in, its own or a task's, is known to have been given.
    /// Nothing is known of one that is not there, or of a revision that does not read back.
    pub fn conversation_acked(&self, member_id: i64, task: Option<i64>) -> Result<AckedRevisions, LedgerError> {
        let read = |raw: Option<String>| raw.and_then(|hex| u64::from_str_radix(&hex, 16).ok());
        let acked = self.one(
            "SELECT acked_role_rev, acked_rules_rev FROM conversations WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
            |row| Ok(Ok(AckedRevisions { role: read(row.get(0)?), rules: read(row.get(1)?) })),
        )?;
        Ok(acked.unwrap_or_default())
    }

    /// Writes down what the conversation a member is in is known to have been given, or, with none, that
    /// this is not known any more.
    pub fn conversation_acked_set(
        &self,
        member_id: i64,
        task: Option<i64>,
        acked: AckedRevisions,
    ) -> Result<(), LedgerError> {
        let hex = |revision: Option<u64>| revision.map(|revision| format!("{revision:016x}"));
        self.exec(
            "UPDATE conversations SET acked_role_rev = ?3, acked_rules_rev = ?4 WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK), hex(acked.role), hex(acked.rules)],
        )
    }

    /// The harness and the name of the conversation a member is in, its own or a task's.
    pub fn conversation_of(&self, member_id: i64, task: Option<i64>) -> Result<Option<(String, String)>, LedgerError> {
        self.one(
            "SELECT harness, name FROM conversations WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )
    }

    /// The conversation a member is in, its own or a task's, with what its last terminal was
    /// started on.
    pub fn conversation_active(
        &self,
        member_id: i64,
        task: Option<i64>,
    ) -> Result<Option<ActiveConversation>, LedgerError> {
        self.one(
            &format!("{ACTIVE} WHERE member_id = ?1 AND task_id = ?2"),
            params![member_id, task.unwrap_or(NO_TASK)],
            active_row,
        )
    }

    /// All active conversations of `member_id` (coordinator `task_id = None` and any active worker
    /// task conversations `task_id = Some(id)`), oldest first (`A2-16`).
    pub fn conversations_of_member(&self, member_id: i64) -> Result<Vec<ActiveConversation>, LedgerError> {
        self.many(
            &format!("{ACTIVE} WHERE member_id = ?1 ORDER BY COALESCE(began_at_ms, 0) ASC, task_id ASC"),
            [member_id],
            active_row,
        )
    }

    /// Every conversation name currently or previously recorded for `harness` across all members.
    /// Used when unambiguously matching an unnamed Codex rollout file so a pane never steals
    /// another member's active or archived thread. One its harness had not named has none, and one a fork
    /// keeps has a name no harness gave.
    pub fn known_conversation_names(&self, harness: &str) -> Result<std::collections::HashSet<String>, LedgerError> {
        let names = self.many(
            "SELECT name FROM conversations WHERE harness = ?1
             UNION
             SELECT name FROM earlier_conversations WHERE harness = ?1 AND name IS NOT NULL AND frozen = 0",
            [harness],
            |row| Ok(Ok(row.get::<_, String>(0)?)),
        )?;
        Ok(names.into_iter().collect())
    }

    /// Forgets one conversation of a member: its own, or a task's.
    pub fn conversation_forget(&self, member_id: i64, task: Option<i64>) -> Result<(), LedgerError> {
        self.exec(
            "DELETE FROM conversations WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
        )
    }

    /// Forgets every conversation of a task, whoever held it: it is accepted, and its
    /// conversation is over.
    pub(crate) fn conversations_forget_for_task(&self, task_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM conversations WHERE task_id = ?1", [task_id])
    }

    /// Archives one active conversation of a member, its own or a task's, into
    /// `earlier_conversations` and removes the active pointer from `conversations` (`A2-04`).
    pub fn conversation_archive_one(
        &self,
        member_id: i64,
        task: Option<i64>,
        ended_at_ms: u64,
        cut: bool,
    ) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(
                &format!("{ARCHIVE} WHERE c.task_id = ?3 AND c.member_id = ?4"),
                params![ms(ended_at_ms), cut, task.unwrap_or(NO_TASK), member_id],
            )?;
            self.conversation_forget(member_id, task)
        })
    }

    /// Archives every active conversation of a task into `earlier_conversations` (with `task_id`)
    /// and removes its active rows from `conversations` (`A2-04`).
    pub fn conversation_archive_for_task(&self, task_id: i64, ended_at_ms: u64, cut: bool) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(&format!("{ARCHIVE} WHERE c.task_id = ?3"), params![ms(ended_at_ms), cut, task_id])?;
            self.conversations_forget_for_task(task_id)
        })
    }

    /// The conversation `(member_id, task_id)` ended in, where that was on `harness`: the one
    /// `--after <T-n>` resumes (`A2-04`). One the task left before, on another harness or for a new
    /// one, is not it: the task went on without it.
    pub fn earlier_conversation_for_task(
        &self,
        member_id: i64,
        task_id: i64,
        harness: &str,
    ) -> Result<Option<String>, LedgerError> {
        self.one(&format!("SELECT name FROM {ENDED_IN}"), params![member_id, task_id, harness], |row| {
            Ok(Ok(row.get(0)?))
        })
    }

    /// What [`Self::earlier_conversation_for_task`]'s conversation ran on: the model, by its name or
    /// as its harness's list names it, and the effort.
    pub fn earlier_conversation_ran_on(
        &self,
        member_id: i64,
        task_id: i64,
        harness: &str,
    ) -> Result<Option<RanOn>, LedgerError> {
        self.one(&format!("SELECT model, effort FROM {ENDED_IN}"), params![member_id, task_id, harness], |row| {
            Ok(Ok((row.get(0)?, row.get(1)?)))
        })
    }

    /// Forgets every conversation of a member: it is switched, and starts afresh.
    pub fn conversations_forget_for_member(&self, member_id: i64) -> Result<(), LedgerError> {
        // Release the import when a switch actually commits, never when one is merely queued.
        self.atomic(|| {
            self.external_session_clear(member_id)?;
            self.exec("DELETE FROM conversations WHERE member_id = ?1", [member_id])
        })
    }

    /// Keeps a conversation that ended (by a Switch, task accept/cancel, or failover), for History
    /// and `--after` session reuse (`A2-04`).
    pub fn earlier_conversation_add(&self, member_id: i64, earlier: &EarlierConversation) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO earlier_conversations (member_id, harness, name, model, effort, began_at_ms, ended_at_ms, cut, task_id,
                                                frozen, origin_thread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 IS NOT NULL, ?10)",
            params![
                member_id,
                earlier.harness,
                earlier.name,
                earlier.model,
                earlier.effort,
                earlier.began_at_ms.map(ms),
                ms(earlier.ended_at_ms),
                earlier.cut,
                earlier.task_id,
                earlier.origin_thread
            ],
        )
    }

    /// A member's earlier conversations, the most recently ended first.
    pub fn earlier_conversations(&self, member_id: i64) -> Result<Vec<EarlierConversation>, LedgerError> {
        self.earlier_conversations_with(member_id, "task_id")
    }

    /// A member's earlier conversations as its history reads them, the most recently ended
    /// first: each of its task, deleted since or not (`archived_task_id`). For showing them.
    pub fn history_earlier_conversations(&self, member_id: i64) -> Result<Vec<EarlierConversation>, LedgerError> {
        self.earlier_conversations_with(member_id, "coalesce(task_id, archived_task_id)")
    }

    fn earlier_conversations_with(
        &self,
        member_id: i64,
        task: &'static str,
    ) -> Result<Vec<EarlierConversation>, LedgerError> {
        self.many(
            &format!(
                "SELECT harness, name, model, effort, began_at_ms, ended_at_ms, cut, {task}, origin_thread
                 FROM earlier_conversations
                 WHERE member_id = ?1 ORDER BY ended_at_ms DESC, id DESC"
            ),
            [member_id],
            |row| {
                Ok(Ok(EarlierConversation {
                    harness: row.get(0)?,
                    name: row.get(1)?,
                    model: row.get(2)?,
                    effort: row.get(3)?,
                    began_at_ms: row.get::<_, Option<i64>>(4)?.map(from_ms),
                    ended_at_ms: from_ms(row.get(5)?),
                    cut: row.get(6)?,
                    task_id: row.get(7)?,
                    origin_thread: row.get(8)?,
                }))
            },
        )
    }

    /// Copies what a conversation's record says into the store, as one change, and says how
    /// many lines were added or grew. Uses a single linear-time `SELECT` + in-memory index
    /// (`O(L log L)` instead of `O(L^2)` per-line SQL scans, `ARCH-25`).
    pub fn said_copy(&self, copy: &SaidCopy<'_>, now_ms: u64) -> Result<usize, LedgerError> {
        self.atomic(|| {
            if self.imported_elsewhere(copy.member_id, copy.harness, copy.conversation)? {
                return Ok(0);
            }
            let conn = self.conn();
            let key = params![copy.member_id, copy.harness, copy.conversation];
            let mut changed = 0;
            if let Some(lines) = copy.lines {
                // A compaction appended after import may summarize private turns from
                // before it. This applies to every capture path, including late exports.
                let imported = self.session_boundary(copy.member_id, copy.harness, copy.conversation)?.is_some();
                let lines = lines.iter().filter(|line| !imported || line.who != Sayer::Summary);
                // Single pass load of all existing rows for this conversation.
                let rows: Vec<SaidRow> = conn
                    .prepare_cached(
                        "SELECT id, place, who, text, at_ms FROM said
                         WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3
                         ORDER BY id",
                    )?
                    .query_map(key, |row| {
                        Ok(SaidRow {
                            id: row.get(0)?,
                            place: row.get(1)?,
                            who: row.get(2)?,
                            text: row.get(3)?,
                            at_ms: row.get(4)?,
                        })
                    })?
                    .collect::<Result<_, _>>()?;

                if copy.from_start {
                    let mut held_pairs: Vec<(usize, SaidRow)> = Vec::new();
                    let mut apart: HashMap<LineKey, BinaryHeap<Reverse<i64>>> = HashMap::new();
                    // Of those apart, the ones an earlier build kept masked, by who said them and when:
                    // healed in place should the record still say them (`BFR-09`).
                    let mut apart_masked: HashMap<SaidBy, Vec<(i64, String)>> = HashMap::new();
                    for row in rows {
                        match row.place.and_then(|p| usize::try_from(p).ok()) {
                            Some(p) => held_pairs.push((p, row)),
                            None => set_apart(&mut apart, &mut apart_masked, &row),
                        }
                    }
                    held_pairs.sort_by_key(|(p, _)| *p);
                    let mut held_now = held_pairs.len();

                    let mut kept = 0;
                    for (place, line) in lines.enumerate() {
                        kept = place + 1;
                        let at_place = held_pairs.get(place).filter(|_| place < held_now);
                        match at_place {
                            Some((_, row)) if row.who == line.who.code() && row.text == line.text => {}
                            // Grown since it was kept; or kept masked by an earlier build, and the
                            // record still says it (the same line, at the same time).
                            Some((_, row))
                                if row.who == line.who.code()
                                    && (line.text.starts_with(row.text.as_str())
                                        || (row.at_ms == line.at_ms.map(ms) && masked_from(&row.text, &line.text))) =>
                            {
                                conn.prepare_cached(
                                    "UPDATE said SET text = ?2, at_ms = ?3, copied_at_ms = ?4 WHERE id = ?1",
                                )?
                                .execute(params![row.id, line.text, line.at_ms.map(ms), ms(now_ms)])?;
                                changed += 1;
                            }
                            found => {
                                if found.is_some() {
                                    said_apart_from(&conn, copy, place)?;
                                    // Move the detached suffix into the in-memory `apart` index.
                                    for (_, row) in &held_pairs[place..held_now] {
                                        set_apart(&mut apart, &mut apart_masked, row);
                                    }
                                    held_now = place;
                                }
                                let at = i64::try_from(place).unwrap_or(i64::MAX);
                                let who = line.who.code().to_owned();
                                let lookup_key = (who.clone(), line.text.clone(), line.at_ms.map(ms));
                                let reused = apart.get_mut(&lookup_key).and_then(|heap| heap.pop()).map(|rev| rev.0);
                                if let Some(id) = reused {
                                    take_masked(&mut apart_masked, &(who, line.at_ms.map(ms)), id);
                                    conn.prepare_cached("UPDATE said SET place = ?2 WHERE id = ?1")?
                                        .execute(params![id, at])?;
                                } else if let Some((id, kept)) =
                                    heal_masked(&mut apart_masked, &(who.clone(), line.at_ms.map(ms)), &line.text)
                                {
                                    // Kept masked, set apart by an earlier line that changed: healed where
                                    // it was, its id and order kept, not added again at the end.
                                    if let Some(heap) = apart.get_mut(&(who, kept, line.at_ms.map(ms))) {
                                        heap.retain(|rev| rev.0 != id);
                                    }
                                    conn.prepare_cached(
                                        "UPDATE said SET place = ?2, text = ?3, copied_at_ms = ?4 WHERE id = ?1",
                                    )?
                                    .execute(params![id, at, line.text, ms(now_ms)])?;
                                    changed += 1;
                                } else {
                                    said_add(&conn, copy, Some(place), line, now_ms)?;
                                    changed += 1;
                                }
                            }
                        }
                    }
                    if held_now > kept {
                        said_apart_from(&conn, copy, kept)?;
                    }
                } else {
                    let mut existing: HashSet<LineKey> =
                        rows.into_iter().map(|row| (row.who, row.text, row.at_ms)).collect();
                    for line in lines {
                        let key = (line.who.code().to_owned(), line.text.clone(), line.at_ms.map(ms));
                        if existing.insert(key) {
                            said_add(&conn, copy, None, line, now_ms)?;
                            changed += 1;
                        }
                    }
                }
            }
            conn.prepare_cached(
                "INSERT INTO said_copies (member_id, harness, conversation, copied_at_ms, missing) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (member_id, harness, conversation) DO UPDATE SET copied_at_ms = excluded.copied_at_ms,
                     missing = excluded.missing",
            )?
            .execute(params![copy.member_id, copy.harness, copy.conversation, ms(now_ms), copy.missing])?;
            Ok(changed)
        })
    }

    /// Whether a line of this conversation was copied. A missing-record notice alone is not a line.
    pub fn has_said(&self, member_id: i64, harness: &str, conversation: &str) -> Result<bool, LedgerError> {
        Ok(self
            .one(
                "SELECT 1 FROM said WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3 LIMIT 1",
                params![member_id, harness, conversation],
                |_| Ok(Ok(())),
            )?
            .is_some())
    }

    /// What was said in each of a member's conversations the store holds a copy of, each in the
    /// order it was first copied; the conversations in the order their first line was, those of
    /// which nothing was copied after them.
    pub fn said_of(&self, member_id: i64) -> Result<Vec<SaidConversation>, LedgerError> {
        let conn = self.conn();
        let mut conversations: Vec<SaidConversation> = conn
            .prepare_cached(
                "SELECT harness, conversation, copied_at_ms, missing,
                     EXISTS (SELECT 1 FROM earlier_conversations AS kept WHERE kept.member_id = said_copies.member_id
                             AND kept.harness = said_copies.harness AND kept.name = said_copies.conversation AND kept.frozen = 1)
                 FROM said_copies WHERE member_id = ?1
                 ORDER BY COALESCE((SELECT MIN(id) FROM said WHERE said.member_id = said_copies.member_id
                     AND said.harness = said_copies.harness AND said.conversation = said_copies.conversation),
                     9223372036854775807), copied_at_ms",
            )?
            .query_map([member_id], |row| {
                Ok(SaidConversation {
                    harness: row.get(0)?,
                    conversation: row.get(1)?,
                    lines: Vec::new(),
                    copied_at_ms: row.get::<_, Option<i64>>(2)?.map(from_ms),
                    missing: row.get(3)?,
                    frozen: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let mut lines = conn.prepare_cached(
            "SELECT id, who, text, at_ms FROM said WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3 ORDER BY id",
        )?;
        for one in &mut conversations {
            // Protect reads of copies saved before the import summary filter existed.
            let imported = self.session_boundary(member_id, &one.harness, &one.conversation)?.is_some();
            one.lines = lines
                .query_map(params![member_id, one.harness, one.conversation], |row| {
                    let id: i64 = row.get(0)?;
                    let who: String = row.get(1)?;
                    Ok(Sayer::of_code(&who).filter(|who| !imported || *who != Sayer::Summary).map(|who| SaidLine {
                        id,
                        who,
                        text: row.get(2).unwrap_or_default(),
                        at_ms: row.get::<_, Option<i64>>(3).ok().flatten().map(from_ms),
                    }))
                })?
                .filter_map(|line| line.transpose())
                .collect::<Result<_, _>>()?;
        }
        Ok(conversations)
    }

    /// A member's turn began: kept until it ends, so that a host started again knows it was cut.
    pub fn turn_began(&self, member_id: i64, at_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO turns_under_way (member_id, began_at_ms, read_message, cut_by) VALUES (?1, ?2, NULL, 0)
             ON CONFLICT (member_id) DO UPDATE SET began_at_ms = excluded.began_at_ms, read_message = NULL, cut_by = 0",
            params![member_id, ms(at_ms)],
        )
    }

    /// The message a member read in its turn under way.
    pub fn turn_read(&self, member_id: i64, message_id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE turns_under_way SET read_message = ?2 WHERE member_id = ?1", params![member_id, message_id])
    }

    /// A member's turn ended, or its terminal did.
    pub fn turn_ended(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM turns_under_way WHERE member_id = ?1", [member_id])
    }

    /// The turn a member had under way, as its terminal last reported it: when it began, the
    /// message it read in it, and what ended its terminal in the middle of it (`cut_by`).
    pub fn turn_under_way(&self, member_id: i64) -> Result<Option<(u64, Option<i64>, i64)>, LedgerError> {
        self.one(
            "SELECT began_at_ms, read_message, cut_by FROM turns_under_way WHERE member_id = ?1",
            [member_id],
            |row| Ok(Ok((from_ms(row.get(0)?), row.get(1)?, row.get(2)?))),
        )
    }

    /// A turn whose terminal was ended in the middle of it, and by what (`cut_by`: 0 the host,
    /// 1 a Switch, 2 the person): kept until a start of the member uses it up.
    pub fn turn_cut(
        &self,
        member_id: i64,
        began_at_ms: u64,
        read: Option<i64>,
        cut_by: i64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO turns_under_way (member_id, began_at_ms, read_message, cut_by) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (member_id) DO UPDATE SET began_at_ms = excluded.began_at_ms, read_message = excluded.read_message,
                 cut_by = excluded.cut_by",
            params![member_id, ms(began_at_ms), read, cut_by],
        )
    }
}
