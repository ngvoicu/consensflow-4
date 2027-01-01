//! A terminal whose harness has reported no status since it started, for longer than a start takes.
//!
//! A harness asks its terminal once, as it starts, whether it takes status reports (OSC 7501).
//! Claude Code waits 2 s for the answer: where it stalls for longer it finds the answer late, takes
//! the terminal to have none, and reports nothing for as long as it runs
//! (`anthropics/claude-code#110826`). Only starting it again brings that back. Meanwhile the board
//! cannot tell when it may be told of anything, and tells it nothing.
//!
//! So a terminal that asked, that nobody used and that something waits for is started again, once.
//! Every other one is left running, and whoever answers for it is told.
//!
//! Concurrent Claude Code starts can cause that stall. The delivery loop paces starts and restarts
//! across projects until the previous terminal reports, exits or reaches the startup deadline
//! ([`BoardRuntime::waits_to_start`]).
//!
//! Such a terminal is judged by what is known of it, never by [`Hold::Starting`], which Codex's
//! first turn shows too, and never by what its agent or its hooks do, which say nothing of its
//! prompt.

use super::*;

/// How long the first report is waited for once its harness has asked: healthy starts were seen to
/// read the answer up to 21 s late.
const REPORTS_WITHIN_MS: u64 = 60_000;
/// The latest observed Claude Code query came 7.6 s after launch. Allow another 2 s for its answer.
const COMES_UP_WITHIN_MS: u64 = 10_000;
/// How long a harness that has not asked is waited for. It may wait to be signed in, or have been
/// told not to report.
const ASKS_WITHIN_MS: u64 = 180_000;

/// A running terminal whose harness has reported nothing yet.
struct Unreported {
    started: UptimeMs,
    /// When its harness first asked whether the terminal takes status reports.
    asked: Option<UptimeMs>,
    /// How often it asked.
    questions: u32,
    /// The answers to its harness's queries that never went in.
    replies_dropped: u32,
}

/// What is done about an [`Unreported`] terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judgement {
    /// Its first report may still come, or nobody waits for it.
    Wait,
    /// Overdue with nothing waiting for it, but used: its conversation is kept, or looked for where
    /// its harness names it, so that a stop and start takes it up.
    Keep,
    /// Overdue with something waiting for it, and nobody has used it: starting it again cuts
    /// nothing, and may well bring its reports back.
    Restart,
    /// Overdue with something waiting for it: its conversation is kept as well, it is left running,
    /// and whoever answers for it is told, once.
    GiveUp,
}

/// What came of judging one terminal.
pub(super) enum Judged {
    /// Nothing, or nothing anybody is to be told now.
    LetBe,
    /// Its run was taken, to be ended and started again ([`BoardRuntime::end_to_start_again`]).
    Taken(cf_ledger::StopRun),
    /// It was given up on now: whoever answers for it is to be told.
    GivenUp,
}

impl Unreported {
    /// When a harness that [starts alone](Harness::starts_alone) stops holding up the next start.
    fn comes_up_by(&self) -> UptimeMs {
        self.started.saturating_add_ms(COMES_UP_WITHIN_MS)
    }

    /// When its first report is overdue.
    fn due(&self) -> UptimeMs {
        match self.asked {
            Some(asked) => asked.saturating_add_ms(REPORTS_WITHIN_MS),
            None => self.started.saturating_add_ms(ASKS_WITHIN_MS),
        }
    }

    /// When to look at it again by the clock alone, none once its first report is overdue. Nothing
    /// says when its harness asks, so that is looked for once on the way.
    fn next_look(&self, now: UptimeMs) -> Option<UptimeMs> {
        let on_the_way = self.started.saturating_add_ms(REPORTS_WITHIN_MS);
        let at = if self.asked.is_none() && now < on_the_way { on_the_way } else { self.due() };
        (at > now).then_some(at)
    }

    /// `waits`: whether something waits for it. `used`: whether anybody or anything has used it.
    /// `may_restart`: whether the board may still start it again by itself. One that never asked is
    /// not started again: it would not ask then either, or its person is signing in there.
    fn judge(&self, waits: bool, used: bool, may_restart: bool, now: UptimeMs) -> Judgement {
        match (waits, used) {
            _ if now < self.due() => Judgement::Wait,
            (true, false) if self.asked.is_some() && may_restart => Judgement::Restart,
            (true, _) => Judgement::GiveUp,
            (false, true) => Judgement::Keep,
            (false, false) => Judgement::Wait,
        }
    }

    fn log(&self, key: PaneKey, live: &LivePane, now: UptimeMs, action: &str) {
        tracing::warn!(
            member_id = key.member,
            task_id = key.task,
            pane_id = %live.pane_id,
            harness = %live.started_on.0,
            age_ms = now.saturating_sub(self.started),
            asked_ms_ago = self.asked.map(|asked| now.saturating_sub(asked)),
            questions = self.questions,
            replies_dropped = self.replies_dropped,
            touched = live.used(),
            action,
            "harness has reported no status since its terminal started"
        );
    }
}

impl TerminalSlot {
    /// Whether the board may still start this terminal again by itself because its harness
    /// reported nothing: it did not yet, for that or for a lost board link, and nothing else that
    /// is being done with it would be crossed.
    fn may_restart_unreported(&self) -> bool {
        !self.unreported_restart_spent
            && self.link_incident.is_none_or(|incident| !incident.relaunched)
            && self.changing.is_none()
            && self.free_to_recover()
    }
}

impl LivePane {
    /// Whether anything but its own start has happened in it: the person typed there, its agent
    /// read its inbox or called the board, or something of the board's is under way in it.
    pub(super) fn used(&self) -> bool {
        self.had_person_input || self.has_read || self.called_board || !self.nothing_in_flight()
    }
}

impl BoardRuntime {
    /// `live`, while its harness has reported nothing. What the terminal itself heard goes first:
    /// its watcher may be a moment behind.
    fn unreported(&self, live: &LivePane) -> Option<Unreported> {
        let started = UptimeMs::from_raw(live.telling.unreported_since()?);
        let pane = self.panes.get(&live.pane_id)?.snapshot();
        (pane.alive && !pane.status_seen).then(|| Unreported {
            started,
            asked: pane.status_asked_at.map(|at| self.uptime_at(at)),
            questions: pane.osc7501_queries_seen,
            replies_dropped: pane.replies_dropped,
        })
    }

    /// Wake for the next start as well as for the first report's own deadline.
    pub(super) fn next_first_report_look(&self, live: &LivePane, now: UptimeMs) -> Option<UptimeMs> {
        let unreported = self.unreported(live)?;
        let by = unreported.comes_up_by();
        if by > now && self.starts_alone(&live.started_on.0) {
            return Some(by);
        }
        unreported.next_look(now)
    }

    /// Defer a board start while another terminal on this host is coming up. A report, exit or
    /// deadline wakes the loop. The person's starts are immediate and can also make the board wait.
    pub(super) fn waits_to_start(&self, key: PaneKey, now: UptimeMs) -> bool {
        self.member_running(key).is_some_and(|member| self.starts_alone(&member.harness))
            && self
                .slots()
                .values()
                .filter_map(|slot| slot.live.as_ref())
                .filter(|live| self.starts_alone(&live.started_on.0))
                .filter_map(|live| self.unreported(live))
                .any(|unreported| now < unreported.comes_up_by())
    }

    fn starts_alone(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|harness| harness.starts_alone())
    }

    /// Notes that `call` came from the terminal that runs with `pass`: something there uses the
    /// board. Not what a harness asks as its session starts, which it does with nobody at it.
    pub(super) fn note_call_from(&self, caller: &Caller, pass: Option<&str>, call: &BoardCall) {
        let Caller::Member(member) = caller else { return };
        if matches!(call, BoardCall::Started | BoardCall::TeamNews { starts: true, .. }) {
            return;
        }
        let key = self.key_of_caller(member);
        let mut slots = self.slots();
        let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut());
        let Some(live) = live.filter(|live| Some(live.grant.as_str()) == pass) else { return };
        let first = !std::mem::replace(&mut live.called_board, true);
        // Past its deadline no clock has it looked at again: its conversation is to be seen to now.
        let overdue = || self.unreported(live).is_some_and(|unreported| unreported.due() <= self.uptime_ms());
        if first && !live.overdue_kept && overdue() {
            self.wake.notify_one();
        }
    }

    /// Looks at each terminal whose harness has reported nothing yet, and does what
    /// [`Unreported::judge`] says. Returns the runs it took, each to be ended off this pass and
    /// started again ([`Self::end_to_start_again`]).
    pub(super) fn judge_first_reports(self: &Arc<Self>, now: UptimeMs) -> Vec<cf_ledger::StopRun> {
        let overdue: Vec<(PaneKey, String)> = self
            .slots()
            .iter()
            .filter_map(|(key, slot)| {
                let live = slot.live.as_ref().filter(|live| !live.telling.never_reported())?;
                (self.unreported(live)?.due() <= now).then(|| (*key, live.pane_id.clone()))
            })
            .collect();
        let mut taken = Vec::new();
        for (key, pane_id) in overdue {
            let judged = {
                let Some(_turn) = self.turn_if_free() else { break };
                if self.is_closing() {
                    break;
                }
                self.judge_first_report(key, &pane_id, now)
            };
            match judged {
                Judged::LetBe => {}
                Judged::Taken(run) => {
                    self.announce(key.member);
                    taken.push(run);
                }
                Judged::GivenUp => {
                    self.tell_of_what_did_not_arrive(key);
                    self.announce(key.member);
                }
            }
        }
        taken
    }

    /// Judges the terminal `pane_id` of `key`, under the board's turn. It is taken with its input's
    /// gate held too: a report or a key that comes first always wins.
    pub(super) fn judge_first_report(self: &Arc<Self>, key: PaneKey, pane_id: &str, now: UptimeMs) -> Judged {
        // The store is never read with `slots()` held.
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return Judged::LetBe };
        let waits = !self.task_awaits_recovery(key)
            && (self.next_unread(key).is_some() || self.holds_working_task(&member, key));
        let switches = key.task.is_none() && !matches!(ledger.switch_of(member.id), Ok(None));
        let may_start = self.may_start_again(key);
        let rest = self.board.active_cooldown(member.id).ok().flatten();
        let gate = self.input_owner.gate(pane_id);
        let held = gate.try_lock();
        let (judged, kept, unnamed) = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return Judged::LetBe };
            let may_restart = !switches && slot.may_restart_unreported();
            let Some(live) = slot.live.as_mut().filter(|live| live.pane_id == pane_id) else { return Judged::LetBe };
            let Some(unreported) = self.unreported(live) else { return Judged::LetBe };
            match unreported.judge(waits, live.used(), may_restart, now) {
                Judgement::Wait => return Judged::LetBe,
                // Whoever holds its input may be typing there: looked at again in a moment.
                Judgement::Restart if matches!(held, Err(std::sync::TryLockError::WouldBlock)) => {
                    self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                    return Judged::LetBe;
                }
                // Its member is paused or rests, say: it is started again when that is over.
                Judgement::Restart if !may_start => {
                    slot.rest_until = rest.map(|rest| EpochMs::from_raw(rest.until_ms));
                    return Judged::LetBe;
                }
                Judgement::Restart => {
                    unreported.log(key, live, now, "restarting once");
                    slot.unreported_restart_spent = true;
                    drop(slots);
                    let taken = self.take_to_start_again(key, pane_id);
                    if taken.is_none() {
                        // Its one start again is spent: the next pass gives up on it.
                        self.wake.notify_one();
                    }
                    return taken.map_or(Judged::LetBe, Judged::Taken);
                }
                judgement @ (Judgement::Keep | Judgement::GiveUp) => {
                    let first = !std::mem::replace(&mut live.overdue_kept, true);
                    let judged = if judgement == Judgement::GiveUp {
                        unreported.log(key, live, now, "left running, alert");
                        live.telling.give_up_on_first_report();
                        Judged::GivenUp
                    } else {
                        if first {
                            let kept = live.to_keep.is_some();
                            let action = if kept { "left running, conversation kept" } else { "left running" };
                            unreported.log(key, live, now, action);
                        }
                        Judged::LetBe
                    };
                    (judged, live.take_to_keep(), first.then(|| self.to_discover(live)).flatten())
                }
            }
        };
        if let Some(kept) = kept {
            self.write_down_conversation(key.member, kept);
        }
        if let Some((of_task, harness, launched_at_ms, runs)) = unnamed {
            self.discover_session_soon(key, of_task, harness, launched_at_ms, runs);
        }
        judged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 5_000;

    fn asked_after(asked: Option<u64>) -> Unreported {
        Unreported {
            started: UptimeMs::from_raw(START),
            asked: asked.map(|after| UptimeMs::from_raw(START + after)),
            questions: u32::from(asked.is_some()),
            replies_dropped: 0,
        }
    }

    #[test]
    fn a_first_report_is_overdue_a_minute_after_it_was_asked_for_and_else_three_after_the_start() {
        for (asked, due) in [(Some(0), 60_000), (Some(3_000), 63_000), (Some(100_000), 160_000), (None, 180_000)] {
            let (terminal, due) = (asked_after(asked), UptimeMs::from_raw(START + due));
            assert_eq!(terminal.due(), due, "{asked:?}");
            let just_before = UptimeMs::from_raw(due.as_u64() - 1);
            let untouched = if asked.is_some() { Judgement::Restart } else { Judgement::GiveUp };
            for (waits, used, may_restart, then) in [
                (true, false, true, untouched),
                (true, false, false, Judgement::GiveUp),
                (true, true, true, Judgement::GiveUp),
                (false, true, true, Judgement::Keep),
                (false, false, true, Judgement::Wait),
            ] {
                assert_eq!(terminal.judge(waits, used, may_restart, just_before), Judgement::Wait, "{asked:?}");
                assert_eq!(
                    terminal.judge(waits, used, may_restart, due),
                    then,
                    "{asked:?} {waits} {used} {may_restart}"
                );
            }
        }
    }

    #[test]
    fn a_pass_looks_again_after_a_minute_then_as_it_falls_due_and_never_after() {
        let looks = |asked: Option<u64>| {
            let (terminal, mut now, mut looks) = (asked_after(asked), UptimeMs::from_raw(START), Vec::new());
            while let Some(next) = terminal.next_look(now) {
                assert!(next > now, "it would spin");
                looks.push(next.as_u64() - START);
                now = next;
            }
            looks
        };
        assert_eq!(looks(None), [60_000, 180_000]);
        assert_eq!(looks(Some(3_000)), [63_000]);
        assert_eq!(looks(Some(100_000)), [160_000]);
    }
}
