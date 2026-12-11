use super::*;

/// Who a member's view is shown to, for what it says of a terminal that is not getting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Viewer {
    /// The person: told the `cf4` commands for what only the person can do.
    Person,
    /// Any other agent: told only what it can do.
    Member,
}

impl Viewer {
    /// How `caller` sees `member`.
    pub(super) fn of(caller: &Caller, _member: &Member) -> Self {
        match caller {
            Caller::Person => Self::Person,
            Caller::Member(_) => Self::Member,
        }
    }

    fn for_the_person(self) -> bool {
        self == Self::Person
    }
}

/// Whether `member` is kept from `viewer`: a Counsel sees no other Counsel, on the board or in
/// what its inbox tells of the team (`BFR-08`).
pub(super) fn hidden_from(viewer: &Member, member: &Member) -> bool {
    viewer.role.is_counsel() && member.role.is_counsel() && member.id != viewer.id
}

impl BoardRuntime {
    pub(super) fn project_shown(&self, project: &Project, caller: &Caller) -> cf_proto::board::ProjectView {
        let mut shown = Board::project_view(project, caller);
        shown.paused = self.is_paused(project.id);
        // What waits for the person is the person's alone: no member is shown it.
        if matches!(caller, Caller::Person) {
            shown.inbox_for_you = self.seen_inbox_for_you(project.id).filter(|count| *count > 0);
        }
        shown
    }

    // Views

    /// A member as the board shows it, with each of its terminals. Why it is not getting on is
    /// said to whoever reads: to the person with what the person can do; to a member's agent,
    /// which can neither start a member nor look at a terminal, with what it can.
    pub(super) fn member_view(&self, member: &Member, viewer: Viewer) -> Result<MemberView, BoardError> {
        let ledger = self.board.ledger();
        let keys = self.keys_of(member);
        // Count only active/deliverable unread messages so stale closed-task rows in pre-upgrade
        // stores never pin a ghost `unread: 1` onto subsequent tasks (`A1`).
        let unread_count: usize = if member.role.takes_tasks() {
            let mut total = 0usize;
            for key in &keys {
                total = total.saturating_add(self.board.waiting_for(key.member, key.task)?);
            }
            total
        } else {
            ledger.unread_for_member(member.id)?.len()
        };
        let runs = self.runs_on(member);
        let first = keys.first().copied().unwrap_or(PaneKey::own(member.id));
        let mut shown = Vec::with_capacity(keys.len());
        for key in &keys {
            shown.push((*key, self.terminal_shown(member, *key, viewer)?));
        }
        let restarts_at_rest =
            self.slots().get(&PaneKey::own(member.id)).is_some_and(|slot| slot.change_at_rest && slot.live.is_some());
        let switching_to = self.board.ledger().switch_of(member.id)?.map(|switch| {
            RunsOn { model: switch.model, model_name: switch.model_name, effort: switch.effort, args: Vec::new() }
                .words(&switch.harness)
        });
        // Said only of a terminal that runs on something else than the member does now.
        let started_on = self
            .slots()
            .get(&first)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| &live.started_on)
            .filter(|(harness, was)| *harness != member.harness || *was != runs)
            .map(|(harness, was)| was.words(harness));
        // Of the terminals that run now: how each came to be on the conversation it is on, and
        // what was done about what the terminals before it left running; a task's with the task.
        let note: Vec<String> = keys
            .iter()
            .filter_map(|key| {
                let slots = self.slots();
                let slot = slots.get(key)?;
                slot.live.as_ref()?;
                let said: Vec<String> = [slot.note.clone(), slot.live.as_ref().and_then(|live| live.left.clone())]
                    .into_iter()
                    .flatten()
                    .collect();
                if said.is_empty() {
                    return None;
                }
                let said = said.join("; ");
                Some(match key.task {
                    Some(task) if keys.len() > 1 => format!("{}: {said}", cf_proto::board::task_label(task)),
                    _ => said,
                })
            })
            .collect();
        let (pane_id, running, status, held) = shown
            .first()
            .map(|(_, shown)| (shown.pane_id.clone(), shown.running, shown.status.clone(), shown.held.clone()))
            .unwrap_or_default();
        let terminals = shown
            .into_iter()
            .filter_map(|(key, shown)| {
                Some(TerminalView {
                    task: key.task.map(cf_proto::board::task_label),
                    pane_id: shown.pane_id?,
                    running: shown.running,
                    status: shown.status,
                    held: shown.held,
                })
            })
            .collect();
        let backup_of = match member.backup_of {
            Some(of) => ledger.member(of)?.map(|of| of.name),
            None => None,
        };
        let cooldown = self.board.active_cooldown(member.id)?;
        let (cooldown_reason, cooldown_until_ms) = match cooldown {
            Some(cd) => (Some(cd.reason), Some(cd.until_ms)),
            None => (None, None),
        };
        let has_place = self.has_place(member);
        let starts_on_resume = if member.standing() {
            self.starts_unasked(member) || unread_count > 0
        } else if member.role.outlives_tasks() {
            false
        } else {
            has_place
        };
        let has_start_error = keys.iter().any(|k| self.slots().get(k).is_some_and(|s| s.start_error.is_some()));
        let waiting_first_start =
            !has_start_error && pane_id.is_none() && held.as_deref() == Some(Hold::NoPane.reason());
        let off = if running {
            None
        } else if member.stopped {
            Some(cf_proto::Off::Stopped)
        } else if self.is_paused(member.project_id) && starts_on_resume {
            Some(cf_proto::Off::Paused)
        } else if !has_place
            || waiting_first_start
            || (member.standing()
                && member.role == MemberRole::Lead
                && !has_start_error
                && pane_id.is_none()
                && !self.starts_unasked(member))
        {
            Some(cf_proto::Off::Ready)
        } else {
            Some(cf_proto::Off::Ended)
        };
        Ok(MemberView {
            name: member.name.clone(),
            role: member.role,
            own_hands: member.own_hands,
            tier: member.tier,
            backup_of,
            harness: member.harness.clone(),
            model: runs.model,
            effort: runs.effort,
            model_name: runs.model_name,
            args: runs.args,
            pane_id,
            running,
            status,
            unread: u32::try_from(unread_count).unwrap_or(u32::MAX),
            held,
            stopped: member.stopped,
            started_on: started_on.filter(|_| running),
            restarts_at_rest: restarts_at_rest && running,
            switching_to,
            note: (!note.is_empty()).then(|| note.join("; ")),
            terminals,
            off,
            cooldown_reason,
            cooldown_until_ms,
        })
    }

    /// One terminal of a member's as the board shows it: its pane (running, or ended with its
    /// last screen kept), what its harness reports, and why it is not getting on, when it is
    /// not.
    pub(super) fn terminal_shown(&self, member: &Member, key: PaneKey, viewer: Viewer) -> Result<Shown, BoardError> {
        let for_the_person = viewer.for_the_person();
        let unread = self.board.waiting_for(key.member, key.task)?;
        // What it is to be brought next: the telling is of that one.
        let newest = self.next_unread(key);
        let has_place = self.has_place_for(member, key);
        let (pane_id, start_error, ended_unread) = {
            let slots = self.slots();
            let slot = slots.get(&key);
            (
                slot.and_then(|s| s.live.as_ref().map(|live| live.pane_id.clone()).or_else(|| s.ended_pane.clone())),
                slot.and_then(|s| s.start_error.clone()),
                slot.is_some_and(|s| s.ended_unread),
            )
        };
        // The command that shows its last screen: a task's names the task. Only the person
        // is told it; other viewers are told only the user can inspect the terminal.
        let screen = match key.task {
            Some(task) if !member.standing() => {
                format!("cf4 screen {} {}", member.name, cf_proto::board::task_label(task))
            }
            _ => format!("cf4 screen {}", member.name),
        };
        let start_error = start_error.map(|why| {
            if why != ENDED_AS_IT_STARTED {
                why
            } else if viewer.for_the_person() {
                format!("{why}; last screen: {screen}")
            } else {
                format!("{why}; only the user can inspect the terminal")
            }
        });
        let live = pane_id
            .as_deref()
            .and_then(|id| self.panes.get(id))
            .map(|pane| pane.snapshot())
            .filter(|snapshot| snapshot.alive);
        let running = live.is_some();
        let status = live.and_then(|snapshot| snapshot.root_status);
        // In a paused project no terminal is started by the board: said of each terminal that
        // would start on Resume (not stopped members, unstarted on-demand leads, backups, or
        // idle workers).
        let starts_on_resume = if member.standing() {
            self.starts_unasked(member) || unread > 0
        } else if member.role.outlives_tasks() {
            false
        } else {
            has_place
        };
        let waits_for_resume = !running && !member.stopped && self.is_paused(member.project_id) && starts_on_resume;
        let held = if waits_for_resume {
            Some(if for_the_person {
                "project is paused; resume with: cf4 project resume".to_owned()
            } else {
                "project is paused; only the user can resume it".to_owned()
            })
        } else if unread == 0 {
            if running || member.stopped || !has_place {
                None
            } else if let Some(why) = start_error {
                Some(why)
            } else {
                self.board.under_way_with_nothing_to_read(member, key.task)?.map(|task| {
                    let task = cf_proto::board::task_label(task.id);
                    if for_the_person {
                        format!(
                            "terminal exited while {task} is in progress; restart with: cf4 team start {}",
                            member.name
                        )
                    } else {
                        format!(
                            "terminal exited while {task} is in progress; a message to @{} about {task} restarts it",
                            member.name
                        )
                    }
                })
            }
        } else if !has_place {
            Some("no active task; unread messages will be read with the next task".to_owned())
        } else if member.stopped {
            Some(if for_the_person {
                format!("stopped by you; start again with: cf4 team start {}", member.name)
            } else {
                "stopped by the user; only the user can start it".to_owned()
            })
        } else {
            let from_pane = self
                .slots()
                .get(&key)
                .and_then(|slot| slot.live.as_ref())
                .map(|live| live.telling.held(self.uptime_ms().as_u64(), newest));
            let look = |why: &str| {
                if viewer.for_the_person() {
                    format!("{why}; see: {screen}")
                } else {
                    format!("{why}; only the user can inspect the terminal")
                }
            };
            let reason = |why: Hold| {
                if for_the_person {
                    why.reason()
                } else {
                    why.reason_for_a_member()
                }
            };
            match from_pane {
                Some(Some(
                    why @ (Hold::Silent
                    | Hold::ToldNotStarted
                    | Hold::ToldNotRead
                    | Hold::ScreenOpen
                    | Hold::DoorNotTaken),
                )) => Some(look(reason(why))),
                Some(why) => why.map(|why| reason(why).to_owned()),
                None => Some(match start_error {
                    Some(why) if ended_unread => look(&why),
                    Some(why) => why,
                    None => Hold::NoPane.reason().to_owned(),
                }),
            }
        };
        Ok(Shown { pane_id, running, status, held })
    }

    pub(super) fn view(&self, project: &Project, caller: &Caller) -> Result<BoardView, BoardError> {
        // Read before the board is: the board may then be newer than its number says, which
        // costs one more asking, and never older.
        let change = self.changes.load(std::sync::atomic::Ordering::SeqCst);
        let ledger = self.board.ledger();
        let mut members = Vec::new();
        for member in ledger.members(project.id)? {
            if matches!(caller, Caller::Member(viewer) if hidden_from(viewer, &member)) {
                continue;
            }
            members.push(self.member_view(&member, Viewer::of(caller, &member))?);
        }
        let raw_tasks = ledger.tasks(project.id)?;
        let tasks = self.board.task_views(project.id, &raw_tasks)?;
        let pending_approvals = if matches!(caller, Caller::Person) {
            let pending = ledger.pending_approvals(project.id)?;
            if pending.is_empty() {
                None
            } else {
                Some(self.board.message_views(project.id, &pending)?)
            }
        } else {
            None
        };
        Ok(BoardView {
            project: self.project_shown(project, caller),
            members,
            tasks,
            // The person's unread count is the person's alone: a member is never shown it.
            unread_for_you: match caller {
                Caller::Person => u32::try_from(ledger.unread_for_person(project.id)?.len()).unwrap_or(u32::MAX),
                Caller::Member(_) => 0,
            },
            change,
            pending_approvals,
        })
    }
}
