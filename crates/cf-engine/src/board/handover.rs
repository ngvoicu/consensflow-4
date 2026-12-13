use cf_ledger::{EarlierConversation, Member, Message, NewMessage, Party, Project, Task};
use cf_proto::board::{message_label, task_label, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskState};

use super::{refused, state_word, Board, BoardError, Caller, SwitchCause, Switching, Trouble};
use crate::delivery::GaveUp;
use crate::text;

impl Board {
    /// A Switch of a Chief or a lead, done in one change once its terminal is ended: the
    /// conversation it leaves is kept for its history (by the harness's name for it, where it
    /// had one), it runs on what it is switched to from its next start, on a new conversation,
    /// and the first thing that conversation is brought is the board's hand-over. A message
    /// still needing attention from a cut turn is brought again, after the hand-over. With
    /// `skip_history`, no hand-over is written, but earlier hand-overs are still replaced.
    pub fn member_switch(&self, member_id: i64, switching: &Switching<'_>) -> Result<Member, BoardError> {
        let now = self.now();
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member(member_id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
            let kept = self.ledger.conversation_of(member.id, None)?;
            let began_at_ms = self.ledger.conversation_began(member.id, None)?;
            self.ledger.earlier_conversation_add(
                member.id,
                &EarlierConversation {
                    harness: kept.as_ref().map_or_else(|| member.harness.clone(), |(harness, _)| harness.clone()),
                    name: kept.map(|(_, name)| name),
                    model: switching.from_model.map(str::to_owned),
                    effort: switching.from_effort.map(str::to_owned),
                    began_at_ms,
                    ended_at_ms: now,
                    cut: switching.cut,
                    task_id: None,
                },
            )?;
            let to = switching.to;
            let rests_no_more;
            if let Some(backup_id) = switching.exchange_with {
                let backup =
                    self.ledger.member(backup_id)?.filter(|b| !b.left && b.backup_of == Some(member.id)).ok_or_else(
                        || BoardError::NotFound(format!("{} has no active backup {backup_id}", member.name)),
                    )?;
                // Exchange runs and launch arguments whole between the standing seat and its backup.
                self.ledger.member_change(member.id, to.harness, to.model, to.effort, to.model_name, to.args)?;
                self.ledger.member_change(
                    backup.id,
                    &member.harness,
                    member.model.as_deref(),
                    member.effort.as_deref(),
                    member.model_name.as_deref(),
                    &member.args,
                )?;
                self.ledger.member_cooldown_clear(member.id)?;
                rests_no_more = true;
                match switching.cause {
                    SwitchCause::Failed { why, cooldown_until_ms } => {
                        self.ledger.member_cooldown_set(backup.id, *cooldown_until_ms, why)?;
                    }
                    SwitchCause::ToBackup { .. } | SwitchCause::Person => {
                        self.ledger.member_cooldown_clear(backup.id)?;
                    }
                }
            } else {
                let args: &[String] = if to.harness == member.harness { to.args } else { &[] };
                self.ledger.member_change(member.id, to.harness, to.model, to.effort, to.model_name, args)?;
                // A rest was for what it ran on: on another harness or model it rests no more.
                rests_no_more = to.harness != member.harness || to.model != member.model.as_deref();
                if rests_no_more {
                    self.ledger.member_cooldown_clear(member.id)?;
                }
            }
            self.ledger.conversations_forget_for_member(member.id)?;
            self.ledger.switch_clear(member.id)?;
            // This Switch replaces even a hand-over read in the cut turn. Keep it in history,
            // but leave it out of the cut marker too so host recovery cannot bring it back
            // or attach a notice about it.
            let cut_read = switching
                .read_in_cut_turn
                .map(|id| self.ledger.message(id))
                .transpose()?
                .flatten()
                .filter(|read| read.kind != MessageKind::Handover);
            // A cut turn stays known until the member starts on its new conversation: a later
            // Switch made before then (the project paused) tells it again, in the hand-over that
            // replaces this one.
            if switching.cut {
                self.ledger.turn_cut(
                    member.id,
                    switching.cut_began_ms.unwrap_or(now),
                    cut_read.as_ref().map(|read| read.id),
                    switching.cut_by.code(),
                )?;
            } else {
                self.ledger.turn_ended(member.id)?;
            }
            // A hand-over an earlier Switch wrote and nobody read (switched twice while the
            // project was paused): this one is brought in its place; that one stays on the board.
            self.ledger.handovers_supersede(member.id)?;
            // What it read in the turn cut is brought again, unless it is a question that waits
            // no more: answered, or its task over or deleted (`T-378`).
            let brought_again = match cut_read {
                Some(read) if read.kind != MessageKind::Question || self.question_waits(&read)? => Some(read.id),
                _ => None,
            };
            if let Some(read) = brought_again {
                self.ledger.mark_unread(read)?;
            }
            if !switching.skip_history {
                self.send_handover(&member, switching, brought_again, now)?;
            }
            // What waited in line while it rested goes now, after the hand-over.
            if rests_no_more {
                self.give_next_in_line(member.id)?;
            }
            self.ledger.member(member.id)?.ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))
        })
    }

    /// Writes the hand-over of a Switch to the member's new conversation, once its earlier one
    /// is kept and the message it read in a cut turn, `brought_again`, is marked unread
    /// ([`Self::member_switch`]).
    fn send_handover(
        &self,
        member: &Member,
        switching: &Switching<'_>,
        brought_again: Option<i64>,
        now: u64,
    ) -> Result<(), BoardError> {
        let brief = match brought_again {
            Some(read) => match self.ledger.message(read)? {
                Some(message) if matches!(message.from, Party::Member(id) if self.ledger.member(id)?.is_some_and(|m| m.role.is_counsel())) => {
                    None
                }
                Some(message) => {
                    let first: String = message.body.lines().next().unwrap_or_default().chars().take(200).collect();
                    Some((
                        message_label(read),
                        self.party_name(message.from).map(|from| {
                            if from == PERSON {
                                "the user".to_owned()
                            } else {
                                format!("@{from}")
                            }
                        }),
                        first,
                    ))
                }
                None => None,
            },
            None => None,
        };
        let brief = match brief {
            Some((label, from, first)) => Some((label, from?, first)),
            None => None,
        };
        let began = switching.cut_began_ms.map(crate::history::utc);
        let cause_text = match switching.cause {
            SwitchCause::Person => None,
            SwitchCause::ToBackup { by } => Some(match by {
                Party::Person => "switched to its backup by the user".to_owned(),
                Party::Member(id) => format!("switched to its backup by @{}", self.party_name(Party::Member(*id))?),
                Party::Board => "switched to its backup by the board".to_owned(),
            }),
            SwitchCause::Failed { why, .. } => Some(format!("automatically failed over to its backup ({why})")),
        };
        // Anything earlier on record for it, before this hand-over is sent: a cut turn, a
        // named or cut earlier conversation (the one just kept among them), a board message
        // to or from it that was not withheld, or lines copied of what it said.
        let has_history = switching.cut
            || self.ledger.earlier_conversations(member.id)?.iter().any(|row| row.name.is_some() || row.cut)
            || self.ledger.messages_of(member.project_id)?.iter().any(|message| {
                message.withheld.is_none()
                    && (message.from == Party::Member(member.id) || message.to == Party::Member(member.id))
            })
            || self.ledger.said_of(member.id)?.iter().any(|said| !said.lines.is_empty());
        let body = text::handover_body(&text::Handover {
            role: member.role,
            name: &member.name,
            from: switching.from_words,
            to: switching.to_words,
            cause: cause_text.as_deref(),
            cut: switching.cut.then(|| text::CutTurn {
                began: began.as_deref(),
                by: switching.cut_by,
                brief: brief.as_ref().map(|(label, from, first)| (label.as_str(), from.as_str(), first.as_str())),
            }),
            last_words: self.last_words_to(member)?.as_ref().map(|(said, answered)| (said.as_str(), *answered)),
            open: &self.open_work_of(member)?,
            has_history,
        });
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to: Party::Member(member.id),
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Handover,
                body: &body,
                reply_to: None,
            },
            now,
        )?;
        Ok(())
    }

    /// The last thing a standing member's principal (the Chief for a lead; the person for the
    /// Chief or Counsel) wrote to it on the board, its first line, and whether it wrote back.
    fn last_words_to(&self, member: &Member) -> Result<Option<(String, bool)>, BoardError> {
        let principal = if member.role == MemberRole::Lead {
            self.ledger.chief(member.project_id)?.map_or(Party::Person, |c| Party::Member(c.id))
        } else {
            Party::Person
        };
        let messages = self.ledger.messages_of(member.project_id)?;
        let Some(last) =
            messages.iter().rev().find(|message| message.from == principal && message.to == Party::Member(member.id))
        else {
            return Ok(None);
        };
        let answered = messages
            .iter()
            .any(|message| message.id > last.id && message.from == Party::Member(member.id) && message.to == principal);
        let first: String = last.body.lines().next().unwrap_or_default().chars().take(300).collect();
        Ok(Some((first, answered)))
    }

    /// What is open on the board for a Chief or a lead, a line each: questions asked of it
    /// and not answered, results waiting for its decision, the tasks it gave that are not
    /// done, its own features, and how many messages wait for it.
    fn open_work_of(&self, member: &Member) -> Result<Vec<String>, BoardError> {
        let mut open = Vec::new();
        // As a lead's removal hands them over: none about a task finished, checked, cancelled
        // or deleted (`T-378`).
        for question in self.ledger.unanswered_questions_to(member.id)? {
            if !self.question_waits(&question)? {
                continue;
            }
            let on = question.task_id.map(|task| format!(" on {}", task_label(task))).unwrap_or_default();
            let who = self.party_name(question.from)?;
            let first: String = question.body.lines().next().unwrap_or_default().chars().take(200).collect();
            open.push(format!("@{who} asks{on}: \"{first}\" (question {}, to answer)", message_label(question.id)));
        }
        let tasks = self.ledger.tasks(member.project_id)?;
        for task in tasks.iter().filter(|task| task.given_by == Some(member.id)) {
            let with = match task.assignee {
                Some(id) => format!("@{}", self.party_name(Party::Member(id))?),
                None => "nobody yet".to_owned(),
            };
            let label = task_label(task.id);
            match task.state {
                TaskState::Done => {
                    open.push(format!("{label} \"{}\": {with}'s result waits for your decision", task.title));
                }
                TaskState::Queued
                | TaskState::Working
                | TaskState::Waiting
                | TaskState::Lined
                | TaskState::Backlog
                | TaskState::Reopened => {
                    open.push(format!("{label} \"{}\" is with {with}, {}", task.title, state_word(task.state)));
                }
                TaskState::Finished | TaskState::Checked | TaskState::Cancelled => {}
            }
        }
        for task in tasks.iter().filter(|task| {
            task.assignee == Some(member.id)
                && !matches!(
                    task.state,
                    TaskState::Finished | TaskState::Checked | TaskState::Cancelled | TaskState::Done
                )
        }) {
            let label = task_label(task.id);
            open.push(format!("{label} \"{}\" is yours, {}", task.title, state_word(task.state)));
        }
        let waiting = self.unread_in(member)?.len();
        if waiting > 0 {
            open.push(format!(
                "{waiting} message{} wait{} for you in your board inbox, brought one at a time",
                if waiting == 1 { "" } else { "s" },
                if waiting == 1 { "s" } else { "" }
            ));
        }
        Ok(open)
    }

    /// What a member's new pane is told of the task the member holds there ([`Board::held_task`]:
    /// its terminal's task), beside what it reads now (`read_now`): a harness that was started
    /// again remembers nothing of it. The task as it was given, each note that sent it back and
    /// that is not among what it reads now, and, when the work is reported, what was reported.
    ///
    /// Nothing when the member holds no task, and nothing when the task itself is among what
    /// it reads now: reading it is being told it. A note that sends a task back is not the
    /// task.
    pub fn standing_task(
        &self,
        member: &Member,
        read_now: &[Message],
        channel: text::Channel,
    ) -> Result<Option<String>, BoardError> {
        let Some(task) = self.held_task(member)? else {
            return Ok(None);
        };
        let told = self.ledger.instructions(member.id, task.id)?;
        let reads_now = |m: &Message| read_now.iter().any(|read| read.id == m.id);
        let Some((given, sent_back)) = told.split_first() else {
            return Ok(None);
        };
        if reads_now(given) {
            return Ok(None);
        }
        let earlier: Vec<&str> =
            sent_back.iter().filter(|note| !reads_now(note)).map(|note| note.body.as_str()).collect();
        let reported = (task.state == TaskState::Done).then(|| task.result.as_deref().unwrap_or(""));
        Ok(Some(text::standing_task(&task_label(task.id), &task.title, &task.brief, &earlier, reported, channel)))
    }

    /// Whoever decides on a worker's task (the Chief; the person where there is none) is
    /// told that the worker is not getting on with it, once: until the worker reports or
    /// asks, the task is sent back, or the Chief or the person writes to the worker. Says
    /// whether anything was written. Nothing is, for a member that holds no work under way.
    /// The task is the one of the terminal that is not getting on: `task`'s (none: the
    /// member's oldest).
    pub fn tell_of(&self, member_id: i64, task: Option<i64>, trouble: &Trouble<'_>) -> Result<bool, BoardError> {
        self.tell_of_with_hold(member_id, task, trouble, None)
    }

    /// As [`Self::tell_of`], with the host's current reason a member-wide Start must wait.
    pub fn tell_of_with_hold(
        &self,
        member_id: i64,
        task: Option<i64>,
        trouble: &Trouble<'_>,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if !member.role.takes_tasks() {
                return Ok(false);
            }
            match self.held_task(&member)? {
                Some(task) => self.tell_of_task(&member, &task, trouble, hold),
                None => Ok(false),
            }
        })
    }

    /// Whether the board may automatically move `seat` to its backup now, returning the backup's
    /// row (rule B3: present, active, not stopped, and not currently resting on cooldown).
    pub fn backup_to_use(&self, seat: &Member) -> Result<Option<Member>, BoardError> {
        if !seat.role.allows_backup() || seat.backup_of.is_some() || seat.left || seat.stopped {
            return Ok(None);
        }
        let Some(backup) = self.ledger.backup_of(seat.id)? else {
            return Ok(None);
        };
        if backup.left || backup.stopped {
            return Ok(None);
        }
        if self.ledger.member_cooldown_active(backup.id, self.now())?.is_some() {
            return Ok(None);
        }
        Ok(Some(backup))
    }

    /// Validates a manual `MemberToBackup` request without mutating ledger state.
    /// Does not reject a resting backup: rule B5 clears its rest on manual switch.
    pub fn member_to_backup(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
    ) -> Result<(Member, Member), BoardError> {
        self.member_to_backup_with_hold(caller, project, name, |_| None)
    }

    /// Consult the host only for the advice in an already refused switch to a stopped backup.
    pub fn member_to_backup_with_hold(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        start_hold: impl FnOnce(i64) -> Option<text::StartHold>,
    ) -> Result<(Member, Member), BoardError> {
        let member = self
            .ledger
            .member_by_name(project.id, name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        if let Some(of_id) = member.backup_of {
            let of = self.party_name(Party::Member(of_id))?;
            return refused(format!("{name} is {of}'s backup: name {of}"));
        }
        if !member.role.allows_backup() {
            return refused(if member.role.outlives_tasks() {
                match caller {
                    Caller::Person => format!("{name} has one seat: switch what it runs on (cf4 team switch {name} …)"),
                    Caller::Member(_) => format!("{name} has one seat: only the user can switch what it runs on"),
                }
            } else {
                format!("{name} is an image designer and has no backup")
            });
        }
        match caller {
            Caller::Person => {}
            Caller::Member(c) if c.standing() && c.role == MemberRole::Chief && c.project_id == project.id => {}
            Caller::Member(c) if c.standing() && c.role == MemberRole::Lead && c.project_id == project.id => {
                let owns_active = member.role.takes_tasks()
                    && self
                        .ledger
                        .open_tasks_of(member.id)?
                        .iter()
                        .any(|task| self.owner_of(task).is_ok_and(|owner| owner == Party::Member(c.id)));
                if !owns_active {
                    return Err(BoardError::NotAllowed(format!(
                        "a lead can only switch a worker holding a task that lead owns (not @{name})"
                    )));
                }
            }
            Caller::Member(_) => {
                return Err(BoardError::NotAllowed(
                    "only the user, the Chief, or a lead owning the worker's task may switch to a backup".to_owned(),
                ));
            }
        }
        let Some(backup) = self.ledger.backup_of(member.id)? else {
            return refused(match caller {
                Caller::Person => format!("{name} has no backup: add one with cf4 team backup {name} …"),
                Caller::Member(_) => format!("{name} has no backup; only the user can add one"),
            });
        };
        if backup.stopped {
            if let Some(hold) = start_hold(backup.id) {
                let role = match caller {
                    Caller::Person => None,
                    Caller::Member(member) => Some(member.role),
                };
                let advice = hold.advice(&backup.name, reader(role, &None));
                return refused(format!("{} is stopped. {advice}", backup.name));
            }
            return refused(match caller {
                Caller::Person => {
                    format!("{} is stopped: start it first (cf4 team start {})", backup.name, backup.name)
                }
                Caller::Member(_) => format!("{} is stopped; only the user can start it", backup.name),
            });
        }
        if member.standing() && self.ledger.switch_of(member.id)?.is_some() {
            return refused(format!("{name} is switching already"));
        }
        Ok((member, backup))
    }

    /// Read-only check whether `task_id` on `member_id` may move to the member's backup, and to
    /// which (`ARCH-03` two-phase failover Phase A; the one rule [`Board::moved_to_backup_with`]
    /// applies too). Taking roles only: a Lead's feature uses in-place run exchange via
    /// [`Board::backup_to_use`], never the task mover.
    ///
    /// Automatic (`allow_named = false`): routed tasks of an unstopped primary, to a backup
    /// [`Board::backup_to_use`] passes. Manual (`allow_named = true`, `cf4 team use-backup`):
    /// named tasks too, off a stopped primary as well, to any unstopped backup, resting or not.
    pub fn failover_candidate(
        &self,
        member_id: i64,
        task_id: i64,
        allow_named: bool,
    ) -> Result<Option<Member>, BoardError> {
        let Some(task) = self.ledger.task(task_id)? else {
            return Ok(None);
        };
        let under_way = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        if (!allow_named && task.route.is_none()) || task.assignee != Some(member_id) || !under_way {
            return Ok(None);
        }
        // A manual move goes on off a stopped primary: the person stopped it to move its work.
        let Some(member) = self.ledger.member(member_id)?.filter(|member| {
            member.role.takes_tasks() && member.backup_of.is_none() && !member.left && (allow_named || !member.stopped)
        }) else {
            return Ok(None);
        };
        let backup = if allow_named {
            // A resting backup is taken all the same: the move clears its rest (rule B5).
            self.ledger.backup_of(member.id)?.filter(|backup| !backup.left && !backup.stopped)
        } else {
            self.backup_to_use(&member)?
        };
        let Some(backup) = backup else {
            return Ok(None);
        };
        Ok(self.ledger.open_task_of(backup.id)?.is_none().then_some(backup))
    }

    /// Durable notice when failover to a backup was held because the previous terminal's process
    /// tree could not be confirmed stopped (`ARCH-03`), preventing concurrent writers in the
    /// shared project folder.
    pub fn failover_blocked_notice(
        &self,
        member_id: i64,
        task_id: i64,
        backup_name: &str,
        why: &str,
    ) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let Some(task) = self.ledger.task(task_id)? else {
                return Ok(());
            };
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(());
            };
            let label = task_label(task.id);
            let now = self.now();
            let body = format!(
                "{label} was NOT moved to backup @{backup_name} ({why}) because @{}'s previous terminal could not be \
                 confirmed stopped. Stop its remaining processes before handing {label} over so two agents do not \
                 write in the project folder at once.",
                member.name
            );
            let owner = self.owner_of(&task)?;
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &body,
                    reply_to: None,
                },
                now,
            )?;
            if owner != Party::Person {
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: owner,
                        from: Party::Board,
                        task_id: Some(task.id),
                        kind: MessageKind::Note,
                        body: &body,
                        reply_to: None,
                    },
                    now,
                )?;
            }
            Ok(())
        })
    }

    /// A task its member cannot run, as the host sees it (`why`: its terminal could not be
    /// started, its harness ended as it started, an error of its own stands, or a sign-in
    /// does), moved to the member's backup. It starts over there, given afresh in a terminal
    /// of the backup's own, with each note that sent it back to the member, each question the
    /// member asked of it with its answer, read or not (one that waits is answered to the backup),
    /// and told to look for changes the member made when it had begun; and it finishes there. Whoever owns it is told, in one line. Never a task given by name,
    /// one a backup holds, or one whose member has no backup, or one the person stopped: None.
    pub fn moved_to_backup(&self, member_id: i64, task_id: i64, why: &str) -> Result<Option<Member>, BoardError> {
        self.moved_to_backup_with(member_id, task_id, why, false, None)
    }

    /// Moves an active task of a taking member to its configured backup.
    ///
    /// When `allow_named` is `false` (automatic failover), only routed tasks (`--tier`/`--role`)
    /// move and the backup must pass [`Board::backup_to_use`] (active, not stopped, not resting).
    /// When `allow_named` is `true` (manual `MemberToBackup`), named (`--to`) tasks also move,
    /// a resting backup is permitted, and its cooldown is cleared (rule B5).
    ///
    /// The task's owner is told of the move unless it is `skip_notify`: a coordinator whose own
    /// `cf4 team use-backup` moved the task at once, and whose reply already said so.
    pub fn moved_to_backup_with(
        &self,
        member_id: i64,
        task_id: i64,
        why: &str,
        allow_named: bool,
        skip_notify: Option<Party>,
    ) -> Result<Option<Member>, BoardError> {
        self.ledger.atomic(|| {
            let Some(backup) = self.failover_candidate(member_id, task_id, allow_named)? else {
                return Ok(None);
            };
            if allow_named {
                self.ledger.member_cooldown_clear(backup.id)?;
            }
            let (Some(task), Some(member)) = (self.ledger.task(task_id)?, self.ledger.member(member_id)?) else {
                return Ok(None);
            };
            let now = self.now();
            // Nothing of it is the member's any more: what it had not read, and its conversation.
            let unread: Vec<Message> = self
                .ledger
                .unread_for_member(member.id)?
                .into_iter()
                .filter(|message| message.task_id == Some(task.id))
                .collect();
            // Each question the member asked of it, in the order asked, with its answer, read or
            // not: a decision taken for the task is the backup's too.
            let messages = self.ledger.messages_of(task.project_id)?;
            let asked: Vec<(&Message, Option<&Message>)> = messages
                .iter()
                .filter(|message| {
                    message.kind == MessageKind::Question
                        && message.task_id == Some(task.id)
                        && message.from == Party::Member(member.id)
                })
                .map(|question| {
                    let answer = messages
                        .iter()
                        .find(|message| message.kind == MessageKind::Answer && message.reply_to == Some(question.id));
                    (question, answer)
                })
                .collect();
            self.ledger.mark_read(&unread.iter().map(|message| message.id).collect::<Vec<_>>(), now)?;
            self.ledger.conversation_archive_one(member.id, task.id, now, true)?;
            self.ledger.task_set_assignee(task.id, Some(backup.id), now)?;
            self.new_round(task.id)?;
            self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
            let label = task_label(task.id);
            let mut body = text::task_body(&label, &task.title, &task.brief);
            // Each note that sent it back to the member, and each note or answer written to it on
            // the task (not the board's, not withheld; read or not), the latest last: the backup
            // is to do the task as it stands, not as it was first given. An answer to a question
            // listed below comes with its question there.
            let told = self.ledger.instructions(member.id, task.id)?;
            let sent_back = told.len() > 1;
            let mut since: Vec<&Message> = told.iter().skip(1).collect();
            since.extend(messages.iter().filter(|message| {
                message.to == Party::Member(member.id)
                    && message.task_id == Some(task.id)
                    && message.from != Party::Board
                    && message.withheld.is_none()
                    && match message.kind {
                        MessageKind::Note => true,
                        MessageKind::Answer => {
                            !asked.iter().any(|(question, _)| message.reply_to == Some(question.id))
                        }
                        _ => false,
                    }
            }));
            since.sort_by_key(|message| message.id);
            if !since.is_empty() {
                body.push_str(&format!("\n\nSince it was given to @{}, it was told, the latest last:", member.name));
                for message in &since {
                    let who = self.writer_name(message.from)?;
                    body.push_str(&match message.kind {
                        MessageKind::Note => text::told_line(&who, "wrote", &message.body),
                        MessageKind::Answer => text::told_line(&who, "answered", &message.body),
                        _ => format!("\n- {}", message.body.trim()),
                    });
                }
            }
            if task.state != TaskState::Queued || sent_back {
                body.push_str(&format!(
                    "\n\n@{} began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.",
                    member.name
                ));
            }
            for (question, answer) in &asked {
                match answer {
                    Some(answer) => body.push_str(&format!(
                        "\n\n@{} asked {}: \"{}\"; it was answered: {}",
                        member.name,
                        message_label(question.id),
                        question.body.trim(),
                        answer.body.trim()
                    )),
                    // Answered, the answer comes here.
                    None => body.push_str(&format!(
                        "\n\n@{} asked {}, which waits for its answer: \"{}\". Its answer comes to you.",
                        member.name,
                        message_label(question.id),
                        question.body.trim()
                    )),
                }
            }
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Member(backup.id),
                    from: task.given_by.map_or(Party::Person, Party::Member),
                    task_id: Some(task.id),
                    kind: MessageKind::Task,
                    body: &body,
                    reply_to: None,
                },
                now,
            )?;
            let owner = self.owner_of(&task)?;
            if skip_notify == Some(owner) {
                return Ok(Some(backup));
            }
            let notice = if allow_named {
                format!("{label} is moved to @{}, {}'s backup ({why}). It finishes there.", backup.name, member.name)
            } else {
                format!(
                    "{label} is moved to @{}, {}'s backup: {} could not run it ({why}). It finishes there.",
                    backup.name, member.name, member.name
                )
            };
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: owner,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &notice,
                    reply_to: None,
                },
                now,
            )?;
            Ok(Some(backup))
        })
    }

    /// Whether a member holds work under way in the terminal of `task`: a worker whose task
    /// there is given, being worked on or waiting for an answer. Such a member is told of by
    /// its task, once for each round.
    pub fn work_under_way(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        Ok(member.role.takes_tasks()
            && self
                .held_task(&member)?
                .is_some_and(|task| matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting)))
    }

    /// One notice per incident, deduplicated by the host. This never marks work
    /// as told or a message as unreached.
    pub fn tell_of_board_link(
        &self,
        member_id: i64,
        task: Option<i64>,
        kind: text::BoardLinkNotice,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)?.filter(|m| !m.left && !m.stopped) else {
                return Ok(false);
            };
            let to = match self.held_task(&member)?.filter(|held| Some(held.id) == task) {
                Some(held) => self.owner_of(&held)?,
                None => self.answers_to(&member, None)?,
            };
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: task,
                    kind: MessageKind::Note,
                    body: &text::board_link_body(
                        &member.name,
                        task.map(task_label).as_deref(),
                        kind,
                        to == Party::Person,
                        hold,
                    ),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// What was written to a member that holds no work under way (in the terminal of `task`)
    /// did not get to it, and the board has stopped trying: the person is told of the Chief,
    /// since whatever its workers report waits there; the Chief (the person where there is
    /// none) of a worker. One note each time it is called: whoever calls keeps it to once for
    /// each message that did not arrive. Nothing for a member with work under way there,
    /// which is told of by its task.
    pub fn tell_of_member(
        &self,
        member_id: i64,
        task: Option<i64>,
        why: &str,
        gave_up: GaveUp,
    ) -> Result<bool, BoardError> {
        self.tell_of_member_with_hold(member_id, task, why, gave_up, None)
    }

    /// As [`Self::tell_of_member`], with the same Start advice as [`Self::tell_of_with_hold`].
    pub fn tell_of_member_with_hold(
        &self,
        member_id: i64,
        task: Option<i64>,
        why: &str,
        gave_up: GaveUp,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if self.work_under_way(member.id, member.scope)? {
                return Ok(false);
            }
            let to = self.answers_to(&member, None)?;
            self.mark_what_did_not_arrive(&member)?;
            let (reader_role, chief) = self.reader_of(to, member.project_id)?;
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &text::unread_body_with_hold(
                        &member.name,
                        member.role,
                        why,
                        gave_up,
                        reader(reader_role, &chief),
                        hold,
                    ),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// Who reads a notice sent `to`: the person, or a coordinator's role, with the project's
    /// Chief's name for a lead to report to (`T-125 F-09`).
    fn reader_of(&self, to: Party, project_id: i64) -> Result<(Option<MemberRole>, Option<String>), BoardError> {
        let role = match to {
            Party::Member(id) => self.ledger.member(id)?.map(|member| member.role),
            Party::Person | Party::Board => None,
        };
        let chief = match role {
            Some(MemberRole::Lead) => self.ledger.chief(project_id)?.map(|chief| chief.name),
            _ => None,
        };
        Ok((role, chief))
    }

    /// The message that did not get to a member's terminal is the one it is to be brought
    /// next there: it is marked, so that whoever is told now is told again when that message
    /// is read.
    fn mark_what_did_not_arrive(&self, member: &Member) -> Result<(), BoardError> {
        if let Some(head) = self.queue_of(member)?.first() {
            self.ledger.message_set_said_unreached(head.id, true)?;
        }
        Ok(())
    }

    pub(super) fn read_after_all(&self, member: &Member, task: Option<&Task>) -> Result<(), BoardError> {
        let to = self.answers_to(member, task)?;
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to,
                from: Party::Board,
                task_id: task.map(|task| task.id),
                kind: MessageKind::Note,
                body: &text::read_after_all_body(
                    &member.name,
                    member.role,
                    task.map(|task| task_label(task.id)).as_deref(),
                ),
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(())
    }

    fn tell_of_task(
        &self,
        member: &Member,
        task: &Task,
        trouble: &Trouble<'_>,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        // Work under way: a task reported done waits for whoever decides, not for its worker.
        let under_way = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        if !under_way || task.told {
            return Ok(false);
        }
        // Whoever owns the work is who is told.
        let to = self.owner_of(task)?;
        self.ledger.task_set_told(task.id, true)?;
        if matches!(trouble, Trouble::NotReached { .. }) {
            self.mark_what_did_not_arrive(member)?;
        }
        let (reader_role, chief) = self.reader_of(to, member.project_id)?;
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to,
                from: Party::Board,
                task_id: Some(task.id),
                kind: MessageKind::Note,
                body: &text::trouble_body_with_hold(
                    &text::TroubleWith {
                        task: &task_label(task.id),
                        worker: &member.name,
                        role: member.role,
                        // Given and not yet read by its worker: the task itself did not arrive;
                        // one that has a result was reported done and sent back.
                        unread: match (task.state, &task.result) {
                            (TaskState::Queued, None) => text::Unread::Given,
                            (TaskState::Queued, Some(_)) => text::Unread::SentBack,
                            _ => text::Unread::Later,
                        },
                        reader: reader(reader_role, &chief),
                        reported_before: task.result.is_some(),
                    },
                    trouble,
                    hold,
                ),
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(true)
    }

    /// Something was written to a worker by the Chief or the person, or its task was sent
    /// back or answered: a new round. It may be reminded once more, and told of once more.
    pub(super) fn new_round(&self, task_id: i64) -> Result<(), BoardError> {
        self.ledger.task_set_nudged(task_id, false)?;
        // Nobody was told of this round yet. A message that was said not to have arrived
        // stays marked so until it is read: whoever was told hears of it then.
        self.ledger.task_set_told(task_id, false)?;
        self.ledger.task_set_said(task_id, None)?;
        Ok(())
    }

    /// A member's turn ended, in the terminal of `task` (the Chief's or a lead's one terminal,
    /// whatever `task` says; for a member that takes tasks, none is its oldest task's). A
    /// worker whose task there is being worked on, and who has nothing left to read there, is
    /// told once that the task is not finished; silent again after that, whoever decides on
    /// the task is told, once. Says whether anything was written.
    pub fn turn_ended(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        self.turn_ended_saying(member_id, task, None)
    }

    /// As [`Board::turn_ended`], with what the agent said as this turn ended, where its
    /// harness hands that over: its last reply, whole. It is kept with the task, and goes
    /// to whoever decides on it, in the worker's own words, if the worker stays silent.
    pub fn turn_ended_saying(&self, member_id: i64, task: Option<i64>, said: Option<&str>) -> Result<bool, BoardError> {
        self.turn_ended_with(member_id, task, said, false)
    }

    /// As [`Board::turn_ended_saying`], for a harness that hands over the first line of
    /// what the agent said and no more (its own report of the turn's end carries one line).
    /// Both turns of a round end in the same terminal, so what holds for one holds for both.
    pub fn turn_ended_saying_its_first_line(
        &self,
        member_id: i64,
        task: Option<i64>,
        line: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.turn_ended_with(member_id, task, line, true)
    }

    fn turn_ended_with(
        &self,
        member_id: i64,
        task: Option<i64>,
        said: Option<&str>,
        first_line: bool,
    ) -> Result<bool, BoardError> {
        let said = said.and_then(text::said_clean);
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.turn_ended_as_one(member_id, task, said.as_deref(), first_line))
    }

    /// Whether the end of a turn in this terminal of a member's would have the board write
    /// something: a worker in the middle of the terminal's task, with nothing to read there and
    /// nothing reported, that was not yet reminded or not yet told of.
    pub fn turn_end_counts(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        if member.role == MemberRole::Lead {
            return Ok(!self.to_ask_whether_finished(&member)?.is_empty());
        }
        if !member.role.takes_tasks() {
            return Ok(false);
        }
        let Some(task) = self.held_task(&member)? else {
            return Ok(false);
        };
        Ok(task.state == TaskState::Working && !(task.nudged && task.told) && self.unread_in(&member)?.is_empty())
    }

    /// The person is starting a worker's terminal: the one of `task` (none: its oldest). That
    /// begins a new round for that task; a terminal the host starts by itself does not come
    /// this way. While the task is under way and nothing waits to be read there, the worker is
    /// also written one line, about that task, so that the new terminal is told to read and,
    /// with that, is told the task as it stands. Without it the terminal would sit idle: a
    /// terminal is told only of what is unread. Says whether a line was written.
    pub fn started_again(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if !member.role.takes_tasks() {
                return Ok(false);
            }
            let Some(task) = self.held_task(&member)? else {
                return Ok(false);
            };
            // The person started it: a new round for its task. Whatever was told of the
            // terminal that is no more is over, and a new terminal, which remembers
            // nothing, is reminded as any is.
            self.new_round(task.id)?;
            if task.state != TaskState::Working || !self.unread_in(&member)?.is_empty() {
                return Ok(false);
            }
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Member(member.id),
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Nudge,
                    body: &text::started_again_body(&task_label(task.id)),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// The task of a worker's terminal (`task`; none: its oldest) when it is under way and
    /// nothing waits to be read there: a worker in that state with no terminal for it is
    /// waiting for the person to start it.
    pub fn under_way_with_nothing_to_read(
        &self,
        member: &Member,
        task: Option<i64>,
    ) -> Result<Option<Task>, BoardError> {
        if !member.role.takes_tasks() {
            return Ok(None);
        }
        let member = Member { scope: task, ..member.clone() };
        if !self.unread_in(&member)?.is_empty() {
            return Ok(None);
        }
        Ok(self.held_task(&member)?.filter(|task| task.state == TaskState::Working))
    }

    /// Sends a durable "coordinator needs attention" note when a standing seat hits a standing
    /// harness error or quota/credit refusal (`ARCH-21`): to the Chief for a Lead (falling back to
    /// the person only in a legacy Chief-less store), and to the person for the Chief or Counsel.
    pub fn tell_coordinator_attention(
        &self,
        member_id: i64,
        why: &str,
        said: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(false);
            };
            if !member.standing() {
                return Ok(false);
            }
            let to = if member.role == MemberRole::Lead {
                self.ledger.chief(member.project_id)?.map_or(Party::Person, |c| Party::Member(c.id))
            } else {
                Party::Person
            };
            let has_backup = member.role == MemberRole::Lead
                && self.ledger.backup_of(member.id)?.is_some_and(|b| !b.left && !b.stopped);
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &text::coordinator_attention_body(member.role, &member.name, why, said, has_backup),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// Sends the board's note about a member's terminal to the person: `body` from the member,
    /// its project, and its task's label where there is one. False where the member or its
    /// project is gone.
    fn tell_person_terminal_note(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        body: impl FnOnce(&Member, &Project, Option<&str>) -> String,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(false);
            };
            let Some(project) = self.ledger.project(member.project_id)? else {
                return Ok(false);
            };
            let task = task_id.map(task_label);
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id,
                    kind: MessageKind::Note,
                    body: &body(&member, &project, task.as_deref()),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// Sends a one-time notice to the person when a Claude Code pane reports via OSC 7501
    /// that it is blocked waiting for one-time folder trust (`TEAM-35`).
    pub fn tell_folder_trust_needed(&self, member_id: i64, task_id: Option<i64>) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, project, task| {
            text::folder_trust_body(member.role, &member.name, &project.dir, task)
        })
    }

    /// Tells the person that a prompt the host answered for a member's harness is still open
    /// after its answer: it is not answered again.
    pub fn tell_auto_answer_stuck(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        summary: &str,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::auto_answer_stuck_body(member.role, &member.name, summary, task)
        })
    }

    /// Tells the person that a member's harness waits on a prompt its adapter knows of but not in
    /// the shape it knows, which the host did not answer, and why.
    pub fn tell_auto_answer_unrecognized(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        summary: &str,
        reason: &str,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::auto_answer_unrecognized_body(member.role, &member.name, summary, reason, task)
        })
    }

    /// Tells the person that a member's harness has waited a while in its own terminal (OSC 7501
    /// `blocked`): on a permission, a question, or input of a kind it did not say.
    pub fn tell_member_blocked(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        kind: Option<cf_proto::BlockedKind>,
        detail: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::member_blocked_body(member.role, &member.name, kind, detail, task)
        })
    }

    /// A lead's open features eligible for turn-end check (none unread, no delegated tasks still
    /// running, no unanswered question on them).
    fn lead_idle_features(&self, lead: &Member) -> Result<Vec<Task>, BoardError> {
        if !self.unread_in(lead)?.is_empty() || !self.ledger.open_tasks_given_by(lead.id)?.is_empty() {
            return Ok(Vec::new());
        }
        let in_hand = self.ledger.open_task_of(lead.id)?;
        if in_hand.as_ref().is_some_and(|task| task.state != TaskState::Working) {
            return Ok(Vec::new());
        }
        let mut open: Vec<Task> = in_hand.into_iter().collect();
        open.extend(self.ledger.reopened_of(lead.id)?);
        let pending = self.ledger.unanswered_questions_from(lead.id)?;
        if pending.iter().any(|question| question.task_id.is_some_and(|id| open.iter().any(|task| task.id == id))) {
            return Ok(Vec::new());
        }
        open.sort_by_key(|task| task.id);
        Ok(open)
    }

    fn to_ask_whether_finished(&self, lead: &Member) -> Result<Vec<Task>, BoardError> {
        Ok(self.lead_idle_features(lead)?.into_iter().filter(|task| !task.nudged || !task.told).collect())
    }

    /// A lead's turn ended with a feature open and nothing under it: on the first silence it is
    /// nudged once (`finished_yet_body`); if it stays silent again after that nudge, escalates
    /// once to the Chief or person (`ARCH-21`).
    fn lead_turn_ended(&self, lead: &Member) -> Result<bool, BoardError> {
        let open = self.lead_idle_features(lead)?;
        let not_nudged: Vec<&Task> = open.iter().filter(|t| !t.nudged).collect();
        if let Some(first) = not_nudged.first() {
            for task in &not_nudged {
                self.ledger.task_set_nudged(task.id, true)?;
            }
            let to = match self.owner_of(first)? {
                Party::Member(_) => "the Chief",
                Party::Person | Party::Board => "the user",
            };
            let names: Vec<String> = not_nudged.iter().map(|task| task_label(task.id)).collect();
            self.send(
                &NewMessage {
                    project_id: lead.project_id,
                    to: Party::Member(lead.id),
                    from: Party::Board,
                    task_id: Some(first.id),
                    kind: MessageKind::Nudge,
                    body: &text::finished_yet_body(&names, to),
                    reply_to: None,
                },
                self.now(),
            )?;
            return Ok(true);
        }
        let to_escalate: Vec<&Task> = open.iter().filter(|t| t.nudged && !t.told).collect();
        let Some(first) = to_escalate.first() else {
            return Ok(false);
        };
        for task in &to_escalate {
            self.ledger.task_set_told(task.id, true)?;
        }
        let owner = self.owner_of(first)?;
        let names: Vec<String> = to_escalate.iter().map(|task| task_label(task.id)).collect();
        self.send(
            &NewMessage {
                project_id: lead.project_id,
                to: owner,
                from: Party::Board,
                task_id: Some(first.id),
                kind: MessageKind::Note,
                body: &text::lead_silent_escalation_body(&lead.name, &names),
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(true)
    }

    fn turn_ended_as_one(
        &self,
        member_id: i64,
        task: Option<i64>,
        said: Option<&str>,
        first_line: bool,
    ) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        if member.role == MemberRole::Lead {
            return self.lead_turn_ended(&member);
        }
        if !member.role.takes_tasks() {
            return Ok(false);
        }
        let Some(task) = self.held_task(&member)? else {
            return Ok(false);
        };
        if task.state != TaskState::Working {
            return Ok(false);
        }
        // What it said as its turn ended with nothing reported is what tells what happened:
        // the first such words of a round are kept until it is told of. Kept whatever still
        // waits for it: a worker that did the work and said so, with a line of the Chief's
        // waiting behind its task, is not silent yet, and what it says to that line next
        // is not what it said as it did the work.
        let said_then = match (&task.said, said) {
            (None, Some(said)) if !task.nudged => {
                self.ledger.task_set_said(task.id, Some(said))?;
                Some(said.to_owned())
            }
            (kept, _) => kept.clone(),
        };
        if !self.unread_in(&member)?.is_empty() {
            return Ok(false);
        }
        if task.nudged {
            // Reminded already, and silent again: whoever decides on the task is told,
            // with what the worker said when it did the work and what it said now.
            let trouble = Trouble::Silent { said_then: said_then.as_deref(), said_after: said, first_line };
            return self.tell_of_task(&member, &task, &trouble, None);
        }
        self.ledger.task_set_nudged(task.id, true)?;
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to: Party::Member(member.id),
                from: Party::Board,
                task_id: Some(task.id),
                kind: MessageKind::Nudge,
                body: &text::nudge_body(&task_label(task.id)),
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(true)
    }
}

/// The [`text::Reader`] of a notice whose recipient [`Board::reader_of`] found.
fn reader(role: Option<MemberRole>, chief: &Option<String>) -> text::Reader<'_> {
    match role {
        None => text::Reader::Person,
        Some(MemberRole::Lead) => text::Reader::Lead { chief: chief.as_deref() },
        Some(_) => text::Reader::Chief,
    }
}
