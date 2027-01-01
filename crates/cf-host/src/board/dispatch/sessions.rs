//! The session an agent's call names: looked at on disk before the turn is taken, then written down as
//! its terminal's conversation, or taken as proof that its thread runs.

use super::*;

/// What was looked at, before the turn, of the session a call names.
pub(super) struct SessionLook {
    /// `MemorySearch`, `MemorySave`, and `MemoryWithdraw` NEVER persist sessions, prove
    /// threads, or wake delivery; persisted `--blind` tasks NEVER adopt arbitrary
    /// client-supplied session strings (`B2` / T-1500).
    skipped: bool,
    /// What is on disk of the conversation it would leave.
    checked_before: lifecycle::ConvCheck,
    /// What its Codex rollout on disk says of it (`CID-06`).
    rollout: Rollout,
    /// The call is a hook's that names its session.
    by_a_hook: bool,
    /// It is that of a prompt its harness takes up: not of a compaction, and not the hook's second
    /// call, which says that its news was handed on.
    by_a_prompt: bool,
}

/// What is on disk of the session a call names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rollout {
    /// The call is from no Codex terminal.
    NotCodex,
    /// Not found, or not to be read.
    Unread,
    /// A conversation of the terminal's own.
    Root,
    /// A sub-agent's, or a side conversation's.
    Beside,
}

impl BoardRuntime {
    /// Whether `args` on `harness_id` explicitly specify a conversation or resume flag.
    pub(in crate::board) fn harness_names_a_conversation(&self, harness_id: &str, args: &[String]) -> bool {
        self.harnesses.get(harness_id).is_some_and(|harness| harness.names_a_conversation(args))
    }

    /// Whether `member`'s persisted harness arguments explicitly specify a conversation or resume flag.
    pub(in crate::board) fn member_names_a_conversation(&self, member: &Member) -> bool {
        self.harness_names_a_conversation(&member.harness, &member.args)
    }

    /// Looks at the session `call` names, off the turn and off the slots.
    pub(super) fn look_at_session(
        &self,
        request: &Request<'_>,
        caller: &Caller,
        call: &BoardCall,
        skipped: bool,
    ) -> SessionLook {
        let by_a_prompt =
            matches!(call, BoardCall::Started | BoardCall::TeamNews { told: None, compacted: false, ends: false, .. });
        let by_a_hook = matches!(call, BoardCall::Started | BoardCall::TeamNews { .. });
        // What is on disk of a conversation the session this call names would leave, looked at
        // before the board's turn, and only where it may be left unused. Never runs on memory
        // calls or blind tasks (`B2` / T-1500).
        let checked_before = match (caller, request.session) {
            (Caller::Member(member), Some(session)) if !skipped => self.checked_before_leaving(member, session),
            _ => lifecycle::ConvCheck::Unchecked,
        };
        // Looked at off-turn and off-slots, and only for a live command-door pane (`CID-06`).
        let rollout = match (caller, request.session) {
            (Caller::Member(member), Some(session)) if !skipped => {
                let key = self.key_of_caller(member);
                let is_command_door = self
                    .slots()
                    .get(&key)
                    .and_then(|slot| slot.live.as_ref())
                    .is_some_and(|live| matches!(live.door, DeliveryDoor::Command { .. }));
                if is_command_door {
                    self.codex_rollout(session)
                } else {
                    Rollout::NotCodex
                }
            }
            _ => Rollout::NotCodex,
        };
        SessionLook { skipped, checked_before, rollout, by_a_hook, by_a_prompt }
    }

    /// Takes note of the session the call names. Gives whether that lets what waits for its terminal
    /// be told to it now.
    pub(super) fn hear_session(self: &Arc<Self>, request: &Request<'_>, caller: &Caller, look: &SessionLook) -> bool {
        if look.skipped {
            return false;
        }
        let (Caller::Member(member), Some(session)) = (caller, request.session) else { return false };
        let key = self.key_of_caller(member);
        if self.key_is_blind_task(key.task) {
            return false;
        }
        let mut woke_proof = false;
        let mut let_go = false;
        // A call made while its terminal is being started (Muse Code starts the board's
        // server as it starts, before its pane is in its slot; Claude Code's and Pi's hooks
        // run as it starts) is kept for that pane, which is told it as it is put in its
        // slot. With no terminal running or being started, nothing is kept.
        let (proved_info, to_keep) = match self.slots().get_mut(&key) {
            Some(TerminalSlot { live: Some(live), .. }) => {
                let held = live.telling.held_for_a_session();
                let bound_to = request.bound.and_then(|scope| scope.proved_conn(live, request.pass));
                let its_own = request.bound.is_none() && request.pass == Some(live.grant.as_str());
                let (proved, conn_id, to_keep) = match (look.rollout, bound_to) {
                    (Rollout::Root, Some(conn_id)) => {
                        let (proved, to_keep) = live.thread_proved(session, cf_engine::Proof::Call, Some(conn_id));
                        (proved, Some(conn_id), to_keep)
                    }
                    (Rollout::Root, None) if its_own && look.by_a_prompt => {
                        if !live.telling.in_turn() && self.reports_a_turn(live) {
                            live.telling.prompt_named_early(session);
                        }
                        let (proved, to_keep) = live.thread_proved(session, cf_engine::Proof::Prompt, None);
                        (proved, None, to_keep)
                    }
                    (Rollout::Beside, _) => (false, None, None),
                    // A hook may be of a conversation left: one that proves nothing is not noted either.
                    (Rollout::Root | Rollout::Unread, _) if look.by_a_hook => (false, None, None),
                    _ => (false, None, live.session_heard(session)),
                };
                // Grok Build may report nothing more once it has taken a conversation up (2.0.31).
                let_go = held && !live.telling.held_for_a_session();
                let info = proved.then(|| (live.pane_id.clone(), live.telling.selection(), conn_id));
                (info, to_keep)
            }
            Some(slot) if slot.launching_dir.is_some() => {
                slot.session_before = Some(session.to_owned());
                (None, None)
            }
            _ => (None, None),
        };
        let proved_now = proved_info.is_some();
        if let Some(heard) = to_keep {
            let replaced_new = heard.replaced_new;
            self.keep_the_agents_session_with_proof(member, key, heard, session, &look.checked_before, proved_info);
            // Begun anew before its first idle: what waits for it may be told to it now,
            // whether or not its name could be written down.
            if replaced_new {
                woke_proof = true;
            }
        }
        if proved_now {
            self.announce(member.id);
            woke_proof = true;
        }
        woke_proof || let_go
    }

    /// Whether `live`'s harness reports that it is in a turn, recorded ([`Self::record_report`]) or not yet.
    fn reports_a_turn(&self, live: &LivePane) -> bool {
        let root = self.panes.get(&live.pane_id).and_then(|pane| pane.snapshot().root_status);
        root.is_some_and(|root| root.state == ProgramState::Working)
    }

    /// The session its agent's own call (or its harness's hook) named for `key`'s terminal, as
    /// its pane heard it ([`SessionToKeep`]). Where that is the name its conversation is taken up
    /// by (Codex), it is written down as it is heard: kept in the store, for a host that comes
    /// after this one, with the team its pane was told ([`BoardRuntime::told_kept`]). One
    /// that replaces another of the same harness (`/clear`, `/new` in its terminal: the one
    /// written down, or the new one it was started on, before its first idle) keeps the one left
    /// for its history and copies what was said in it, unless it held nothing (`session_used`,
    /// and what was looked at of it on disk before the board's turn: [`left_unused`]); and the
    /// terminal forgets what it knew of the session left ([`BoardRuntime::on_session_switched`]).
    /// Never called with `slots()` held: the ledger is never taken under it.
    pub(in crate::board) fn keep_the_agents_session(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        heard: SessionToKeep,
        session: &str,
        checked: &lifecycle::ConvCheck,
    ) {
        self.keep_the_agents_session_with_proof(member, key, heard, session, checked, None);
    }

    pub(in crate::board) fn keep_the_agents_session_with_proof(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        heard: SessionToKeep,
        session: &str,
        checked: &lifecycle::ConvCheck,
        proved: Option<(String, u64, Option<u64>)>,
    ) {
        // Persisted `--blind` (`B2` / T-1500): NEVER adopt an arbitrary/unverified client-supplied
        // session string into `conversations(member_id, task_id)`.
        if self.key_is_blind_task(key.task) || self.key_is_blind_task(heard.named.0) {
            return;
        }
        let SessionToKeep { named: (of_task, harness), runs, used: session_used, replaced_new } = heard;
        let ledger = self.board.ledger();
        if of_task.is_none() && !matches!(ledger.external_session_get(member.id), Ok(None)) {
            return;
        }
        // Written down already under the same name (each call of an agent's carries it, and
        // agy's hook at each turn's first model call): nothing is written again, and the time
        // its terminal was started on it stays the launch's.
        if matches!(
            ledger.conversation_of(member.id, of_task),
            Ok(Some((on, name))) if on == harness && name == session
        ) {
            return;
        }
        let now = self.board.now();
        type Kept = (Option<(String, String)>, Option<Arc<said::Pending>>);
        let kept = ledger.atomic(|| -> Result<Kept, cf_ledger::LedgerError> {
            if said::Owner::of(member).member(ledger, member.id)?.is_none() {
                return Ok((None, None));
            }
            let written = ledger.conversation_of(member.id, of_task)?;
            let began_at_ms = ledger.conversation_began(member.id, of_task)?;
            let left = conversation_left(written.as_ref(), (&harness, session));
            let unused = match &left {
                Some((on, name)) => left_unused(ledger, member.id, (on, name), session_used, checked)?,
                None => false,
            };
            let archived = keep_the_conversation_left(
                ledger,
                member,
                key,
                (&harness, session),
                written,
                began_at_ms,
                (runs.model.as_deref(), runs.effort.as_deref()),
                now,
                unused,
            )?;
            ledger.conversation_set(member.id, of_task, &harness, session, now)?;
            ledger.conversation_launched(member.id, of_task, runs.model.as_deref(), runs.effort.as_deref(), now)?;
            let archived = archived.map(|(on, name)| {
                let of = said::Conversation::new(member, on, name, None);
                self.pending_copies.register(of, began_at_ms, false)
            });
            Ok((left, archived))
        });
        let (left, archived) = match kept {
            Ok(kept) => kept,
            Err(err) => {
                tracing::warn!(op = "agent_conversation_set", error = %err, "board side-effect failed");
                return;
            }
        };
        if let Some(copy) = archived {
            self.copy_scheduled(vec![copy], None);
        }
        if left.is_some() || replaced_new {
            self.on_session_switched_keeping(
                key,
                session,
                proved.as_ref().map(|(pane_id, sel, conn)| (pane_id.as_str(), *sel, *conn)),
            );
            self.announce(member.id);
            // What waits for it may be told to its new session now.
            self.wake.notify_one();
        } else {
            // Written down after its pane was told the team: a start on it again has seen that
            // team (`BCC-05`).
            self.told_kept(key);
        }
    }

    /// What is known on disk of the conversation `member`'s terminal would leave for `session`,
    /// looked at before the board's turn ([`left_unused`]): only where the session is another
    /// than the one written down for it, of the same harness, and the terminal has not used the
    /// one it is in. Each other call (an agent's calls each carry their session) looks at
    /// nothing on disk.
    fn checked_before_leaving(&self, member: &Member, session: &str) -> lifecycle::ConvCheck {
        let key = self.key_of_caller(member);
        let named = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| !live.session_used)
            .and_then(|live| live.session_slot.clone());
        let Some((of_task, harness)) = named else {
            return lifecycle::ConvCheck::Unchecked;
        };
        match self.board.ledger().conversation_of(member.id, of_task) {
            Ok(Some((on, name))) if on == harness && name != session => {
                self.check_conversation_off_turn(key).unwrap_or_default()
            }
            _ => lifecycle::ConvCheck::Unchecked,
        }
    }

    /// What the first line of `session`'s Codex rollout says of it (`CID-06`,
    /// `record::session_meta`). Called off-turn and off-slots.
    fn codex_rollout(&self, session: &str) -> Rollout {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else { return Rollout::Unread };
        let place = folders.place(Path::new(""), None);
        let first_line = crate::history::record_path(&cf_harness::codex::Codex, &place, session)
            .filter(|path| path.extension().and_then(std::ffi::OsStr::to_str) != Some("zst"))
            .and_then(|path| crate::history::read_first_line(&path));
        match first_line {
            None => Rollout::Unread,
            Some(line) => match cf_harness::codex::record::session_meta(&line) {
                Some((id, _, _)) if id == session => Rollout::Root,
                _ => Rollout::Beside,
            },
        }
    }
}
