//! Whether a member's own board MCP server reaches the board for its current run: host-only
//! state kept beside the run's [`super::LivePane`], for a harness that opts in
//! ([`cf_harness::Harness::board_link`]). Never told to the pane's `Telling`.
//!
//! Binding and proof belong to a single socket. Only Ready publishes a new current link.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use cf_engine::text::BoardLinkNotice;
use cf_proto::{HostErrorCode as Code, MemberRole};

use super::{BoardRuntime, EpochMs, LinkIncident, LivePane, PaneKey, TerminalSlot, UptimeMs};

#[cfg(test)]
#[cfg(unix)]
pub(crate) mod fixture;
mod verify;
pub(super) use verify::route;

/// An opted-in run's board link, made with the run as [`LinkState::Pending`]. It names the
/// run's generation and role as they were launched; it never holds the run's grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MemberLink {
    pub(super) state: LinkState,
    /// The generation of the grant this run was started with, as written beside that grant.
    pub(super) run_gen: i64,
    /// The role this run was started in, as passed to it in `CF4_ROLE`.
    pub(super) role: MemberRole,
    /// Since when the link has been in its state, by the board's clock.
    pub(super) since_ms: EpochMs,
    /// Only the current uninterrupted Lost counts toward the settle.
    pub(super) lost_at: Option<UptimeMs>,
    /// Turn accounting must still see a loss even if the run has already reconnected.
    pub(super) losses: u64,
    pub(super) turn: TurnProof,
    #[cfg(test)]
    pub(super) writes: Option<super::delivery_loop::RecordedWrites>,
    /// Last accepted connection, even after EOF, to distinguish a reconnect from a stale child.
    pub(super) conn: Option<LinkConn>,
}

impl MemberLink {
    /// A link for a run just started, still to be proven.
    pub(super) const fn pending(run_gen: i64, role: MemberRole, since_ms: EpochMs) -> Self {
        Self {
            state: LinkState::Pending,
            run_gen,
            role,
            since_ms,
            lost_at: None,
            losses: 0,
            turn: TurnProof::empty(),
            #[cfg(test)]
            writes: None,
            conn: None,
        }
    }

    /// Socket closure can precede publication of Closed under the slots.
    pub(super) fn ready(&self) -> bool {
        self.state == LinkState::Ready && self.conn.as_ref().is_some_and(LinkConn::is_open)
    }

    /// Return whether the board and delivery loop need to hear about this transition.
    fn transition(
        &mut self,
        next: LinkState,
        first: &mut FirstAttempt,
        incident: &mut Option<LinkIncident>,
        now: UptimeMs,
        wall: EpochMs,
    ) -> bool {
        if self.state == next {
            return false;
        }
        if matches!((self.state, next), (LinkState::Lost(_), LinkState::Lost(_))) {
            // More precise evidence about the same loss. Keep both clocks and the count.
            self.state = next;
            return false;
        }
        let warning = match next {
            LinkState::Unverified => Some(BoardLinkNotice::Unverified),
            LinkState::Lost(_) => Some(BoardLinkNotice::Lost),
            LinkState::Pending | LinkState::Ready => None,
        };
        if let Some(kind) = warning {
            if let Some(open) = incident {
                open.last_warning = (kind, wall);
            } else {
                *incident = Some(LinkIncident::new(kind, wall));
            }
        }
        if matches!(next, LinkState::Lost(_)) {
            self.losses = self.losses.saturating_add(1);
            self.lost_at = Some(now);
        } else {
            self.lost_at = None;
        }
        if next == LinkState::Ready && *first == FirstAttempt::Unused {
            *first = FirstAttempt::NotNeeded;
        }
        self.state = next;
        self.since_ms = wall;
        true
    }
}

/// Where an opted-in run's link stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkState {
    /// Started; its board MCP server has not yet shown that it reaches the board.
    Pending,
    /// Its board MCP server is bound to this run and ready.
    Ready,
    /// No proof came within the host's time after the first attempt was submitted.
    Unverified,
    /// A confirmed loss of the link.
    Lost(LinkLoss),
}

/// What confirmed a lost link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkLoss {
    /// Its current connection closed with no newer one.
    ConnectionClosed,
    /// Its board MCP server started without its member context.
    MemberContextMissing,
    /// Its board MCP server carries a grant that is not this run's.
    GrantInvalid,
    /// Its board MCP server's scope does not match this run.
    ScopeMismatch,
}

/// The one first delivery an opted-in run may be given before its link is proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FirstAttempt {
    /// Not used: every run starts here.
    Unused,
    /// The board typed its line and the line waits for its Enter.
    LineAwaitingEnter { line: u64 },
    /// The line was given up before it was entered.
    Cancelled,
    /// Entered (by the board's Enter or Run, or the person's own Enter) at this time.
    Submitted { at: UptimeMs },
    /// The link was ready before any attempt.
    NotNeeded,
    /// A fresh verified read took what it was for.
    Done,
}

/// The caller checks the pane, run and session under the input gate and slots before
/// reserving a write. The line token identifies the original reservation throughout.
pub(super) enum FirstEvent {
    ReserveLine {
        line: u64,
    },
    ReserveRun {
        at: UptimeMs,
    },
    ReserveEnter {
        line: u64,
        at: UptimeMs,
    },
    /// Only a successful write to the prompt. Some if keys accepted the original line's Enter.
    PromptWrite {
        line: u64,
        entered: Option<UptimeMs>,
    },
    CancelLine {
        line: u64,
    },
    /// Only after a fresh verified Inbox committed. A subsequent EOF cannot undo the read.
    VerifiedRead,
}

/// Starting conditions and receipt for just this turn. A refused Finish may
/// discard the replay buffer, but it cannot undo a committed receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TurnProof {
    losses: u64,
    blocked: bool,
    read: bool,
}

impl TurnProof {
    const fn empty() -> Self {
        Self { losses: 0, blocked: false, read: false }
    }
}

impl LivePane {
    pub(super) fn run_gen(&self) -> Option<i64> {
        self.link.as_ref().map(|link| link.run_gen)
    }

    pub(super) fn begin_link_turn(&mut self, adopted_read: bool) {
        if let Some(link) = &mut self.link {
            // Lazy activation (Pending -> Ready) is not itself a failed turn.
            link.turn = TurnProof {
                losses: link.losses,
                blocked: link.state != LinkState::Pending && !link.ready(),
                read: adopted_read,
            };
        }
    }

    /// Take this before clearing the early read, not later when a record arrives.
    pub(super) fn failed_link_turn(&self) -> bool {
        let Some(link) = &self.link else { return false };
        let lacks_proof = !(link.ready() || link.state == LinkState::Pending && self.first == FirstAttempt::Unused);
        !(link.turn.read || self.early_read.is_some())
            && (link.turn.blocked || link.losses != link.turn.losses || lacks_proof)
    }

    pub(super) fn verified_read(&mut self) {
        if let Some(link) = &mut self.link {
            if self.telling.in_turn() {
                link.turn.read = true;
            }
            if self.first_event(FirstEvent::VerifiedRead) && self.telling.line_waits_for_enter() {
                // Receipt does not authorize entering an unsubmitted or edited prompt.
                self.telling.hold_prompt();
            }
        }
    }

    /// Cancel only the original reservation. Never clear or replace the person's draft.
    pub(super) fn cancel_first_line(&mut self) -> bool {
        if let FirstAttempt::LineAwaitingEnter { line } = self.first {
            if self.first_event(FirstEvent::CancelLine { line }) {
                self.telling.hold_prompt();
                return true;
            }
        }
        false
    }

    pub(super) fn owns_first_line(&self, line: u64) -> bool {
        self.telling.line_waits_for_enter() && self.telling.prompt_revision() == line
    }

    /// A failed reservation authorizes no I/O. The first attempt is outside Telling rollback.
    pub(super) fn first_event(&mut self, event: FirstEvent) -> bool {
        use FirstAttempt::*;
        use FirstEvent::*;
        let Some(link) = &self.link else { return false };
        let pending = link.state == LinkState::Pending;
        self.first = match (self.first, event) {
            (Unused, ReserveLine { line }) if pending => LineAwaitingEnter { line },
            (Unused, ReserveRun { at }) if pending => Submitted { at },
            (LineAwaitingEnter { line }, ReserveEnter { line: owned, at })
                if line == owned && (pending || link.ready()) && self.telling.line_waits_for_enter() =>
            {
                Submitted { at }
            }
            (LineAwaitingEnter { line }, PromptWrite { line: owned, entered }) if line == owned => {
                entered.map_or(Cancelled, |at| Submitted { at })
            }
            (LineAwaitingEnter { line }, CancelLine { line: owned }) if line == owned => Cancelled,
            (Submitted { .. } | LineAwaitingEnter { .. } | Cancelled, VerifiedRead) if link.conn.is_some() => Done,
            _ => return false,
        };
        true
    }

    /// Absolute uptime. A delivery pass schedules only future deadlines.
    pub(super) fn link_deadline(&self) -> Option<UptimeMs> {
        let link = self.link.as_ref()?;
        match (link.state, self.first) {
            (LinkState::Pending, FirstAttempt::Submitted { at }) => Some(at.saturating_add_ms(180_000)),
            (LinkState::Lost(_), _) => link.lost_at.map(|at| at.saturating_add_ms(2_000)),
            _ => None,
        }
    }
}

impl TerminalSlot {
    /// Recheck the live run in place during the deadline scan. Announce a change only
    /// after releasing slots. A scan of an already Unverified run has no further effect.
    pub(super) fn unverify_if_due(&mut self, now: UptimeMs, wall: EpochMs) -> bool {
        let Some(live) = &mut self.live else { return false };
        if live.link_deadline().is_none_or(|at| now < at) {
            return false;
        }
        let Some(link) = live.link.as_mut().filter(|link| link.state == LinkState::Pending) else {
            return false;
        };
        link.transition(LinkState::Unverified, &mut live.first, &mut self.link_incident, now, wall)
    }
}

/// The socket owns the only transition to closed. A validation can outlive the socket.
#[derive(Clone, Debug)]
pub(crate) struct LinkConn {
    pub(crate) id: u64,
    open: Arc<AtomicBool>,
}

impl PartialEq for LinkConn {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && Arc::ptr_eq(&self.open, &other.open)
    }
}
impl Eq for LinkConn {}

impl LinkConn {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), open: Arc::new(AtomicBool::new(true)) }
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        self.open.store(false, Ordering::Release);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Run {
    key: PaneKey,
    pane_id: String,
    run_gen: i64,
    role: MemberRole,
}

/// Scope carried by the dedicated line. Deliberately no Debug: includes the run's pass.
#[derive(Clone)]
pub(crate) struct BoundMember {
    run: Run,
    grant: String,
    conn: LinkConn,
    prior: Option<u64>,
}

impl BoundMember {
    /// Exact run generation bound to this dedicated member MCP connection (`T-1660` #3).
    pub(super) fn run_gen(&self) -> i64 {
        self.run.run_gen
    }

    /// Connection id that proves `live`'s live root conversation (`CID-06`): requires the exact
    /// pane, run generation, grant, role, active connection, and `LinkState::Ready`.
    pub(super) fn proved_conn(&self, live: &LivePane, pass: Option<&str>) -> Option<u64> {
        if live.pane_id != self.run.pane_id || pass != Some(self.grant.as_str()) || live.grant != self.grant {
            return None;
        }
        let link = live.link.as_ref()?;
        if link.run_gen != self.run.run_gen
            || link.role != self.run.role
            || !link.ready()
            || link.conn.as_ref() != Some(&self.conn)
        {
            return None;
        }
        Some(self.conn.id)
    }
}

enum LinkEvent {
    Bound,
    Ready,
    Closed,
    Fault(LinkLoss),
}

impl BoardRuntime {
    /// Compare and publish in the same slot critical section. No process or store work under slots.
    /// Bound checks freshness without reserving the slot: two reconnects may pass Bound,
    /// but only one can still name the last accepted connection at Ready.
    fn link_event(&self, run: &Run, conn: &LinkConn, prior: Option<u64>, event: LinkEvent) -> Result<(), Code> {
        let mut slots = self.slots();
        let slot = slots.get_mut(&run.key).ok_or(Code::PaneGone)?;
        let live = slot.live.as_mut().filter(|live| live.pane_id == run.pane_id).ok_or(Code::PaneGone)?;
        let link = live
            .link
            .as_mut()
            .filter(|link| link.run_gen == run.run_gen && link.role == run.role)
            .ok_or(Code::PaneGone)?;
        let current = link.conn.as_ref();
        let next = if matches!(event, LinkEvent::Closed) {
            if current != Some(conn) || conn.is_open() || link.state != LinkState::Ready {
                return Err(Code::ConnectionReplaced);
            }
            LinkState::Lost(LinkLoss::ConnectionClosed)
        } else {
            if !conn.is_open() || self.closing.load(Ordering::SeqCst) {
                return Err(Code::PaneGone);
            }
            if current.is_some_and(|c| c.id >= conn.id) || prior.is_some_and(|id| current.map(|c| c.id) != Some(id)) {
                return Err(Code::ConnectionReplaced);
            }
            match event {
                LinkEvent::Bound => return Ok(()),
                LinkEvent::Ready => LinkState::Ready,
                LinkEvent::Fault(loss) => {
                    if current.is_some_and(LinkConn::is_open) {
                        return Ok(());
                    }
                    LinkState::Lost(loss)
                }
                LinkEvent::Closed => unreachable!(),
            }
        };
        let now = self.uptime_ms();
        let wall = self.wall_now();
        if next == LinkState::Ready {
            // The socket may have closed before its callback could take slots. Record
            // that loss before replacing it, or the stale callback can never count it.
            if link.state == LinkState::Ready && current.is_some_and(|c| !c.is_open()) {
                link.transition(
                    LinkState::Lost(LinkLoss::ConnectionClosed),
                    &mut live.first,
                    &mut slot.link_incident,
                    now,
                    wall,
                );
            }
            // The run's first is of the conversation its terminal was started on, however late it
            // comes. One after it may be another's.
            let another = link.conn.replace(conn.clone()).is_some();
            if another && matches!(live.door, cf_harness::DeliveryDoor::Command { .. }) {
                live.telling.selection_changed();
                live.proof_conn = None;
            }
        }
        if next == LinkState::Ready
            && matches!(link.state, LinkState::Lost(_))
            && matches!(live.first, FirstAttempt::Unused | FirstAttempt::NotNeeded | FirstAttempt::Done)
        {
            live.telling.link_restored();
        }
        // Both explicit and raced closes reach Lost -> Ready here. Publish only the final state.
        let changed = link.transition(next, &mut live.first, &mut slot.link_incident, now, wall);
        drop(slots);
        if changed {
            // announce_change also wakes delivery.
            self.announce(run.key.member);
        }
        Ok(())
    }

    pub(crate) fn member_closed(&self, scope: &BoundMember) {
        let _ = self.link_event(&scope.run, &scope.conn, None, LinkEvent::Closed);
    }

    /// Even a non-Board frame on a superseded line gets connection-replaced.
    pub(crate) fn check_member_socket(&self, scope: &BoundMember, ready: bool) -> Result<(), Code> {
        if ready {
            self.check_member_line(scope, Some(&scope.grant))
        } else {
            self.link_event(&scope.run, &scope.conn, scope.prior, LinkEvent::Bound)
        }
    }

    /// Before dispatch, and again under the turn. Never infer a missing pass.
    pub(crate) fn check_member_line(&self, scope: &BoundMember, pass: Option<&str>) -> Result<(), Code> {
        self.check_living(&scope.run)?;
        let slots = self.slots();
        let live = slots
            .get(&scope.run.key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| live.pane_id == scope.run.pane_id)
            .ok_or(Code::PaneGone)?;
        let link = live.link.as_ref().filter(|l| l.run_gen == scope.run.run_gen).ok_or(Code::PaneGone)?;
        if link.conn.as_ref() != Some(&scope.conn) || !link.ready() {
            return Err(Code::ConnectionReplaced);
        }
        if pass != Some(scope.grant.as_str()) || live.grant != scope.grant || link.role != scope.run.role {
            return Err(Code::ScopeMismatch);
        }
        Ok(())
    }
}
