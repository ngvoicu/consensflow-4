//! Blocking work for the local socket. The process walk holds no board locks, and neither
//! the grant nor its ledger row ever selects the pane to fault.

use std::collections::VecDeque;

use cf_process::tree::{is_under, Root};

use super::*;
use cf_engine::BoardError;
use cf_ledger::{LedgerError, Member};

enum RunFailure {
    Route(Code),
    Store(LedgerError),
}

impl From<Code> for RunFailure {
    fn from(code: Code) -> Self {
        Self::Route(code)
    }
}

impl From<LedgerError> for RunFailure {
    fn from(error: LedgerError) -> Self {
        Self::Store(error)
    }
}

impl RunFailure {
    fn handshake(self) -> Code {
        match self {
            Self::Route(code) => code,
            Self::Store(_) => Code::BoardFailed,
        }
    }
}

pub(in crate::board) fn route(code: Code) -> BoardError {
    BoardError::Route { code: code.as_str(), text: "member board connection refused" }
}

impl BoardRuntime {
    fn candidates(&self, pass: Option<&str>) -> Result<Vec<(Run, Root)>, Code> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(Code::PaneGone);
        }
        // The pass only orders the walk. Its owner still needs independent peer proof.
        let mut runs = VecDeque::new();
        for (&key, slot) in self.slots().iter() {
            let Some(live) = &slot.live else { continue };
            let Some(link) = &live.link else { continue };
            let run = Run { key, pane_id: live.pane_id.clone(), run_gen: link.run_gen, role: link.role };
            if pass == Some(live.grant.as_str()) {
                runs.push_front(run);
            } else {
                runs.push_back(run);
            }
        }
        // A live pane without a recorded root cannot prove a caller or contradict a
        // sibling's positive proof. This does not change the separate person-only gate.
        Ok(runs.into_iter().filter_map(|run| self.pane_program(&run.pane_id).map(|root| (run, root))).collect())
    }

    pub(super) fn check_living(&self, run: &Run) -> Result<(), Code> {
        if self.closing.load(Ordering::SeqCst)
            || !self.panes.get(&run.pane_id).is_some_and(|pane| pane.snapshot().alive)
        {
            return Err(Code::PaneGone);
        }
        Ok(())
    }

    /// The caller holds the turn. No oldest-task fallback, even if the worker has only one task.
    fn validate_run(&self, run: &Run, pass: Option<&str>, role: Option<MemberRole>) -> Result<Member, RunFailure> {
        self.check_living(run)?;
        let pass = pass.ok_or(Code::MemberContextMissing)?;
        let same = self
            .slots()
            .get(&run.key)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.pane_id == run.pane_id && live.grant == pass);
        if !same {
            return Err(Code::GrantInvalid.into());
        }
        let ledger = self.board.ledger();
        let grant = ledger.run_grant_lookup(pass)?.ok_or(Code::GrantInvalid)?;
        if grant.revoked_at_ms.is_some()
            || grant.run_gen != run.run_gen
            || grant.member_id != run.key.member
            || grant.task_id != run.key.task
        {
            return Err(Code::GrantInvalid.into());
        }
        let mut member = ledger.member(run.key.member)?.ok_or(Code::PaneGone)?;
        if member.left || member.stopped || ledger.project(member.project_id)?.is_none() {
            return Err(Code::PaneGone.into());
        }
        let held = match run.key.task {
            None => member.standing(),
            Some(task) => {
                member.role.takes_tasks()
                    && !member.standing()
                    && ledger
                        .open_tasks_of(member.id)?
                        .iter()
                        .any(|t| t.id == task && t.project_id == member.project_id)
            }
        };
        if !held || self.role_in(&member, Some(run.key)) != run.role {
            return Err(Code::ScopeMismatch.into());
        }
        member.scope = run.key.task;
        match role {
            None => Err(Code::MemberContextMissing.into()),
            Some(role) if role != run.role => Err(Code::ScopeMismatch.into()),
            Some(_) => Ok(member),
        }
    }

    /// Rebuild the caller from this exact run under the turn. A missing frame grant
    /// cannot become a person call. Close can race ledger access even under the turn.
    pub(in crate::board) fn bound_caller(&self, scope: &BoundMember, pass: Option<&str>) -> Result<Member, BoardError> {
        self.check_member_line(scope, pass).map_err(route)?;
        let member = self.validate_run(&scope.run, pass, Some(scope.run.role)).map_err(|error| match error {
            RunFailure::Route(code) => route(code),
            RunFailure::Store(error) => BoardError::Ledger(error),
        })?;
        self.check_member_line(scope, pass).map_err(route)?;
        Ok(member)
    }

    pub(crate) fn bind_member(
        &self,
        pid: u32,
        conn: LinkConn,
        pass: Option<String>,
        role: Option<MemberRole>,
        prior: Option<u64>,
    ) -> Result<BoundMember, Code> {
        // The child's own launch holds this through installation. Release it before asking
        // the OS. An unknown, changed or ambiguous root cannot be used for attribution.
        let candidates = {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !conn.is_open() {
                return Err(Code::PaneGone);
            }
            self.candidates(pass.as_deref())?
        };
        let mut candidates = candidates.into_iter();
        let (run, proven) = loop {
            let (run, root) = candidates.next().ok_or(Code::PeerUnverified)?;
            if !conn.is_open() {
                return Err(Code::PaneGone);
            }
            if is_under(pid, std::slice::from_ref(&root)).ok_or(Code::PeerUnverified)? {
                break (run, root);
            }
        };
        // Earlier roots were ruled out individually. Rule out all remaining known roots
        // with one OS snapshot. A failed walk is never a negative match.
        let others: Vec<_> = candidates.map(|(_, root)| root).collect();
        if !others.is_empty() && is_under(pid, &others) != Some(false) {
            return Err(Code::PeerUnverified);
        }
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_living(&run)?;
        // An unrelated pane launched since the walk cannot be the parent of a peer
        // that connected before it existed. Revalidate this exact root and generation.
        let root = self.pane_program(&run.pane_id).ok_or(Code::PaneGone)?;
        if root != proven {
            return Err(Code::PeerUnverified);
        }
        self.link_event(&run, &conn, prior, LinkEvent::Bound)?;
        if let Err(error) = self.validate_run(&run, pass.as_deref(), role) {
            let code = error.handshake();
            let loss = match code {
                Code::MemberContextMissing => LinkLoss::MemberContextMissing,
                Code::GrantInvalid => LinkLoss::GrantInvalid,
                Code::ScopeMismatch => LinkLoss::ScopeMismatch,
                _ => return Err(code),
            };
            self.check_living(&run)?;
            self.link_event(&run, &conn, prior, LinkEvent::Fault(loss))?;
            return Err(code);
        }
        Ok(BoundMember { run, grant: pass.ok_or(Code::MemberContextMissing)?, conn, prior })
    }

    pub(crate) fn ready_member(&self, scope: &BoundMember) -> Result<(), Code> {
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let run = &scope.run;
        self.link_event(run, &scope.conn, scope.prior, LinkEvent::Bound)?;
        self.validate_run(run, Some(&scope.grant), Some(run.role)).map_err(RunFailure::handshake)?;
        self.check_living(run)?;
        self.link_event(run, &scope.conn, scope.prior, LinkEvent::Ready)
    }
}
