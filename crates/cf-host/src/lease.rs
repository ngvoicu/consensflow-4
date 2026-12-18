use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::time::{Clock, SystemClock};
use cf_proto::{DesktopLeaseHolder, DesktopLeaseSnapshot, DesktopLeaseState, DesktopLeaseWaiter, HostErrorCode};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

pub const DEFAULT_LEASE_TTL_MS: u64 = 60_000;
pub const DEFAULT_SUPERVISE_TTL_MS: u64 = 3_000;
pub const MIN_SUPERVISE_TTL_MS: u64 = 500;
pub const MAX_SUPERVISE_TTL_MS: u64 = 30_000;

#[derive(Debug, Error)]
pub enum LeaseError {
    #[error("desktop lease was revoked by human stop")]
    Revoked,
    #[error("unknown lease id: {0}")]
    UnknownLease(String),
    #[error("desktop lease manager lock poisoned")]
    Poisoned,
    #[error("desktop host identity mismatch: {0}")]
    IdentityMismatch(String),
    #[error("desktop supervision is not armed on this host")]
    NotArmed,
    #[error("desktop control is stop-latched until explicitly re-armed by the person")]
    StopLatched,
    #[error("desktop supervision belongs to another connection")]
    NotSupervisingOwner,
    #[error("desktop cleanup is still pending; control is blocked until reconciled")]
    CleanupPending,
}

impl LeaseError {
    pub const fn host_error_code(&self) -> HostErrorCode {
        match self {
            Self::IdentityMismatch(_) => HostErrorCode::ScopeMismatch,
            Self::NotSupervisingOwner => HostErrorCode::NotAllowed,
            Self::Revoked
            | Self::UnknownLease(_)
            | Self::Poisoned
            | Self::NotArmed
            | Self::StopLatched
            | Self::CleanupPending => HostErrorCode::LeaseFailed,
        }
    }
}

/// Internal request to acquire the host's exclusive cross-project Desktop Lease (`[BCU-09]`).
#[derive(Debug, Clone)]
pub struct LeaseAcquireRequest {
    pub host_id: String,
    pub host_label: String,
    pub session_label: Option<String>,
    pub project_id: i64,
    pub project_slug: String,
    pub member: String,
    pub task_id: Option<String>,
    pub action_mode: Option<String>,
    pub ttl_ms: Option<u64>,
}

/// Monotonic tick source for deadlines: production uses `Instant` (never jumps on wall-clock
/// adjustments), while tests injecting a `ManualClock` can step deadlines deterministically.
enum TickSource {
    Monotonic(Instant),
    Clock(Arc<dyn Clock>),
}

impl TickSource {
    fn now_tick_ms(&self) -> u64 {
        match self {
            Self::Monotonic(origin) => {
                u64::try_from(Instant::now().saturating_duration_since(*origin).as_millis()).unwrap_or(u64::MAX)
            }
            Self::Clock(clock) => clock.now_ms(),
        }
    }
}

struct ActiveLease {
    /// Private internal token — never placed inside public `DesktopLeaseHolder` snapshots.
    lease_id: String,
    holder: DesktopLeaseHolder,
    expires_at_tick_ms: u64,
}

struct QueuedRequest {
    waiter_id: u64,
    host_id: String,
    host_label: String,
    session_label: Option<String>,
    action_mode: Option<String>,
    waiter: DesktopLeaseWaiter,
    ttl_ms: u64,
    tx: oneshot::Sender<Result<(String, DesktopLeaseSnapshot), LeaseError>>,
}

#[derive(Default)]
struct Inner {
    host_id: String,
    boot_id: String,
    host_label: String,
    controller_epoch: u64,
    state_revision: u64,
    state: DesktopLeaseState,
    armed: bool,
    stop_latched: bool,
    cleanup_pending: bool,
    session_label: Option<String>,
    detail: Option<String>,
    supervising_conn_id: Option<u64>,
    supervise_expires_at_tick_ms: Option<u64>,
    next_waiter_id: u64,
    active: Option<ActiveLease>,
    queue: VecDeque<QueuedRequest>,
}

impl Inner {
    fn bump_revision(&mut self) {
        self.state_revision = self.state_revision.saturating_add(1);
    }

    fn bump_epoch(&mut self) {
        self.controller_epoch = self.controller_epoch.saturating_add(1);
    }

    fn verify_expected_identity(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(), LeaseError> {
        if let Some(expected) = expected_host_id.filter(|s| !s.is_empty()) {
            if !self.host_id.is_empty() && self.host_id != expected {
                return Err(LeaseError::IdentityMismatch(format!(
                    "expected host_id {expected}, active host is {}",
                    self.host_id
                )));
            }
        }
        if let Some(expected) = expected_boot_id.filter(|s| !s.is_empty()) {
            if !self.boot_id.is_empty() && self.boot_id != expected {
                return Err(LeaseError::IdentityMismatch(format!(
                    "expected boot_id {expected}, active boot is {}",
                    self.boot_id
                )));
            }
        }
        Ok(())
    }

    fn sync_state(&mut self) {
        if self.cleanup_pending {
            self.state = DesktopLeaseState::CleanupFailed;
        } else if self.stop_latched {
            self.state = DesktopLeaseState::StoppedLatched;
        } else if self.active.is_some() {
            if !matches!(self.state, DesktopLeaseState::Running | DesktopLeaseState::Stopping) {
                self.state = DesktopLeaseState::Held;
            }
        } else if !matches!(self.state, DesktopLeaseState::ExternalBusy) {
            self.state = DesktopLeaseState::Idle;
        }
    }
}

pub struct DesktopLeaseManager {
    inner: Mutex<Inner>,
    events: broadcast::Sender<DesktopLeaseSnapshot>,
    wall_clock: Arc<dyn Clock>,
    ticks: TickSource,
}

impl Default for DesktopLeaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopLeaseManager {
    /// A lease manager on the system wall clock with a monotonic deadline source.
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner::default()),
            events,
            wall_clock: Arc::new(SystemClock),
            ticks: TickSource::Monotonic(Instant::now()),
        }
    }

    /// A lease manager driven by a caller-supplied clock (used by deterministic unit tests).
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner::default()),
            events,
            wall_clock: Arc::clone(&clock),
            ticks: TickSource::Clock(clock),
        }
    }

    /// Seeds the host's persisted `host_id`, per-process `boot_id`, and display label so every
    /// published snapshot binds unambiguously to this host instance.
    pub fn seed_identity(&self, host_id: &str, boot_id: &str, host_label: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.host_id = host_id.to_owned();
            guard.boot_id = boot_id.to_owned();
            guard.host_label = host_label.to_owned();
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.events.subscribe()
    }

    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        let Ok(mut guard) = self.inner.lock() else {
            return poisoned_snapshot();
        };
        let reaped = reap_expired(&mut guard, self.wall_clock.now_ms(), self.ticks.now_tick_ms());
        let snap = make_snapshot(&guard);
        if reaped {
            let _ = self.events.send(snap.clone());
        }
        snap
    }

    /// Arms person-supervised desktop control bound to `conn_id`, clearing any prior stop latch.
    pub fn supervise_arm(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        reap_expired(&mut guard, now_wall, now_tick);
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        if guard.cleanup_pending {
            return Err(LeaseError::CleanupPending);
        }
        let ttl = ttl_ms.unwrap_or(DEFAULT_SUPERVISE_TTL_MS).clamp(MIN_SUPERVISE_TTL_MS, MAX_SUPERVISE_TTL_MS);
        guard.armed = true;
        guard.stop_latched = false;
        guard.supervising_conn_id = Some(conn_id);
        guard.supervise_expires_at_tick_ms = Some(now_tick.saturating_add(ttl));
        guard.detail = None;
        guard.bump_epoch();
        guard.bump_revision();
        guard.sync_state();
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        Ok(snap)
    }

    /// Renews the active person-supervised desktop control deadline on `conn_id`.
    pub fn supervise_renew(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        let reaped = reap_expired(&mut guard, now_wall, now_tick);
        if reaped {
            let _ = self.events.send(make_snapshot(&guard));
        }
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        if guard.stop_latched {
            return Err(LeaseError::StopLatched);
        }
        if !guard.armed {
            return Err(LeaseError::NotArmed);
        }
        if guard.supervising_conn_id != Some(conn_id) {
            return Err(LeaseError::NotSupervisingOwner);
        }
        let ttl = ttl_ms.unwrap_or(DEFAULT_SUPERVISE_TTL_MS).clamp(MIN_SUPERVISE_TTL_MS, MAX_SUPERVISE_TTL_MS);
        guard.supervise_expires_at_tick_ms = Some(now_tick.saturating_add(ttl));
        let snap = make_snapshot(&guard);
        Ok(snap)
    }

    /// Immediately halts desktop control, invalidates the controller epoch, rejects all queued
    /// waiters, and latches stop until explicitly re-armed.
    pub fn force_stop(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        guard.armed = false;
        guard.stop_latched = true;
        guard.supervising_conn_id = None;
        guard.supervise_expires_at_tick_ms = None;
        guard.active = None;
        guard.detail = Some("stopped by person".to_owned());
        while let Some(req) = guard.queue.pop_front() {
            let _ = req.tx.send(Err(LeaseError::Revoked));
        }
        guard.bump_epoch();
        guard.bump_revision();
        guard.sync_state();
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        Ok((true, !guard.cleanup_pending, snap))
    }

    /// Called when any client connection closes. Only revokes supervision/control if the closed
    /// connection was the supervising owner connection; non-supervising viewers disconnecting
    /// leave active control untouched (`eval-bcu-05`).
    pub fn on_connection_closed(&self, conn_id: u64) -> Option<DesktopLeaseSnapshot> {
        let Ok(mut guard) = self.inner.lock() else {
            return Some(poisoned_snapshot());
        };
        if guard.supervising_conn_id != Some(conn_id) {
            return None;
        }
        guard.armed = false;
        guard.supervising_conn_id = None;
        guard.supervise_expires_at_tick_ms = None;
        guard.active = None;
        guard.detail = Some("supervising connection closed".to_owned());
        while let Some(req) = guard.queue.pop_front() {
            let _ = req.tx.send(Err(LeaseError::Revoked));
        }
        guard.bump_epoch();
        guard.bump_revision();
        guard.sync_state();
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        Some(snap)
    }

    /// Acquires the host's exclusive desktop lease (FIFO queued when already held).
    /// Requires active person supervision (`armed && !stop_latched && !cleanup_pending`).
    pub async fn acquire(&self, req: LeaseAcquireRequest) -> Result<(String, DesktopLeaseSnapshot), LeaseError> {
        let ttl = req.ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS).clamp(100, 300_000);
        let (waiter_id, rx) = {
            let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
            let now_wall = self.wall_clock.now_ms();
            let now_tick = self.ticks.now_tick_ms();
            reap_expired(&mut guard, now_wall, now_tick);
            if guard.cleanup_pending {
                return Err(LeaseError::CleanupPending);
            }
            if guard.stop_latched {
                return Err(LeaseError::StopLatched);
            }
            if !guard.armed {
                return Err(LeaseError::NotArmed);
            }
            let host_id = if req.host_id.is_empty() { guard.host_id.clone() } else { req.host_id };
            let host_label = if req.host_label.is_empty() { guard.host_label.clone() } else { req.host_label };
            if guard.active.is_none() {
                let lease_id = Uuid::new_v4().to_string();
                guard.active = Some(ActiveLease {
                    lease_id: lease_id.clone(),
                    holder: DesktopLeaseHolder {
                        host_id,
                        host_label,
                        session_label: req.session_label,
                        project_id: req.project_id,
                        project_slug: req.project_slug,
                        member: req.member,
                        task_id: req.task_id,
                        action_mode: req.action_mode,
                        acquired_at_ms: now_wall,
                        expires_at_ms: now_wall.saturating_add(ttl),
                    },
                    expires_at_tick_ms: now_tick.saturating_add(ttl),
                });
                guard.bump_revision();
                guard.sync_state();
                let snap = make_snapshot(&guard);
                let _ = self.events.send(snap.clone());
                return Ok((lease_id, snap));
            }
            guard.next_waiter_id = guard.next_waiter_id.wrapping_add(1);
            let waiter_id = guard.next_waiter_id;
            let (tx, rx) = oneshot::channel();
            guard.queue.push_back(QueuedRequest {
                waiter_id,
                host_id,
                host_label,
                session_label: req.session_label,
                action_mode: req.action_mode,
                waiter: DesktopLeaseWaiter {
                    project_id: req.project_id,
                    project_slug: req.project_slug,
                    member: req.member,
                    task_id: req.task_id,
                    queued_at_ms: now_wall,
                },
                ttl_ms: ttl,
                tx,
            });
            guard.bump_revision();
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap);
            (waiter_id, rx)
        };

        struct WaiterGuard<'a> {
            mgr: &'a DesktopLeaseManager,
            waiter_id: u64,
            rx: Option<oneshot::Receiver<Result<(String, DesktopLeaseSnapshot), LeaseError>>>,
        }
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                let Some(mut rx) = self.rx.take() else {
                    return;
                };
                if !self.mgr.cancel_waiter(self.waiter_id) {
                    if let Ok(Ok((lease_id, _))) = rx.try_recv() {
                        let _ = self.mgr.release(&lease_id);
                    }
                }
            }
        }

        let mut guard = WaiterGuard { mgr: self, waiter_id, rx: Some(rx) };
        let res = match guard.rx.as_mut() {
            Some(rx) => rx.await.map_err(|_| LeaseError::Revoked)?,
            None => Err(LeaseError::Revoked),
        };
        guard.rx = None;
        res
    }

    fn cancel_waiter(&self, waiter_id: u64) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(pos) = guard.queue.iter().position(|q| q.waiter_id == waiter_id) {
            guard.queue.remove(pos);
            guard.bump_revision();
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap);
            true
        } else {
            false
        }
    }

    pub fn release(&self, lease_id: &str) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        let reaped = reap_expired(&mut guard, now_wall, now_tick);
        let matches = guard.active.as_ref().is_some_and(|a| a.lease_id == lease_id);
        if !matches {
            if reaped {
                let _ = self.events.send(make_snapshot(&guard));
            }
            return Err(LeaseError::UnknownLease(lease_id.to_owned()));
        }
        guard.active = None;
        if guard.armed && !guard.stop_latched && !guard.cleanup_pending {
            promote_next(&mut guard, now_wall, now_tick);
        }
        guard.bump_revision();
        guard.sync_state();
        let snap = make_snapshot(&guard);
        let _ = self.events.send(snap.clone());
        Ok(snap)
    }

    pub fn expire_stale(&self) -> Option<DesktopLeaseSnapshot> {
        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };
        if reap_expired(&mut guard, self.wall_clock.now_ms(), self.ticks.now_tick_ms()) {
            let snap = make_snapshot(&guard);
            let _ = self.events.send(snap.clone());
            Some(snap)
        } else {
            None
        }
    }
}

fn poisoned_snapshot() -> DesktopLeaseSnapshot {
    DesktopLeaseSnapshot {
        state: DesktopLeaseState::CleanupFailed,
        cleanup_pending: true,
        detail: Some("desktop lease manager lock poisoned; restart host to reconcile".to_owned()),
        ..DesktopLeaseSnapshot::default()
    }
}

fn reap_expired(inner: &mut Inner, now_wall: u64, now_tick: u64) -> bool {
    let mut changed = false;
    if inner.armed && inner.supervise_expires_at_tick_ms.is_some_and(|deadline| now_tick >= deadline) {
        inner.armed = false;
        inner.supervising_conn_id = None;
        inner.supervise_expires_at_tick_ms = None;
        inner.active = None;
        inner.detail = Some("supervision renewal deadline expired".to_owned());
        while let Some(req) = inner.queue.pop_front() {
            let _ = req.tx.send(Err(LeaseError::Revoked));
        }
        inner.bump_epoch();
        inner.bump_revision();
        inner.sync_state();
        changed = true;
    }
    let lease_expired = inner.active.as_ref().is_some_and(|a| now_tick >= a.expires_at_tick_ms);
    if lease_expired {
        inner.active = None;
        if inner.armed && !inner.stop_latched && !inner.cleanup_pending {
            promote_next(inner, now_wall, now_tick);
        }
        inner.bump_revision();
        inner.sync_state();
        changed = true;
    }
    changed
}

fn promote_next(inner: &mut Inner, now_wall: u64, now_tick: u64) {
    while let Some(next) = inner.queue.pop_front() {
        let lease_id = Uuid::new_v4().to_string();
        inner.active = Some(ActiveLease {
            lease_id: lease_id.clone(),
            holder: DesktopLeaseHolder {
                host_id: next.host_id,
                host_label: next.host_label,
                session_label: next.session_label,
                project_id: next.waiter.project_id,
                project_slug: next.waiter.project_slug,
                member: next.waiter.member,
                task_id: next.waiter.task_id,
                action_mode: next.action_mode,
                acquired_at_ms: now_wall,
                expires_at_ms: now_wall.saturating_add(next.ttl_ms),
            },
            expires_at_tick_ms: now_tick.saturating_add(next.ttl_ms),
        });
        inner.sync_state();
        let snap = make_snapshot(inner);
        if next.tx.send(Ok((lease_id, snap))).is_ok() {
            return;
        }
        inner.active = None;
    }
}

fn make_snapshot(inner: &Inner) -> DesktopLeaseSnapshot {
    DesktopLeaseSnapshot {
        host_id: inner.host_id.clone(),
        boot_id: inner.boot_id.clone(),
        controller_epoch: inner.controller_epoch,
        state_revision: inner.state_revision,
        state: inner.state,
        armed: inner.armed,
        stop_latched: inner.stop_latched,
        cleanup_pending: inner.cleanup_pending,
        session_label: inner.session_label.clone(),
        holder: inner.active.as_ref().map(|a| a.holder.clone()),
        queue: inner.queue.iter().map(|q| q.waiter.clone()).collect(),
        detail: inner.detail.clone(),
    }
}

/// Default bounded poll period used by `HostServer` to expire stale supervision/leases.
pub const LEASE_REAP_INTERVAL: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cf_base::time::ManualClock;

    use super::*;

    fn req(project_id: i64, slug: &str, member: &str, task: Option<&str>, ttl_ms: Option<u64>) -> LeaseAcquireRequest {
        LeaseAcquireRequest {
            host_id: "host-a".into(),
            host_label: "Studio".into(),
            session_label: Some("Aqua".into()),
            project_id,
            project_slug: slug.into(),
            member: member.into(),
            task_id: task.map(str::to_owned),
            action_mode: Some("semantic".into()),
            ttl_ms,
        }
    }

    #[tokio::test]
    async fn fifo_queue_promotes_next_waiter_on_release() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        mgr.seed_identity("host-a", "boot-1", "Studio");
        let armed = mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        assert!(armed.armed && !armed.stop_latched);

        let (lease1, snap1) = mgr.acquire(req(1, "p1", "w1", Some("T-1"), Some(10_000))).await.unwrap();
        assert_eq!(snap1.state, DesktopLeaseState::Held);
        assert_eq!(snap1.holder.as_ref().unwrap().task_id.as_deref(), Some("T-1"));
        assert!(snap1.queue.is_empty());

        let mgr2 = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move { mgr2.acquire(req(2, "p2", "w2", Some("T-2"), Some(10_000))).await });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let mid = mgr.snapshot();
        assert_eq!(mid.holder.as_ref().unwrap().member, "w1");
        assert_eq!(mid.queue.len(), 1);
        assert_eq!(mid.queue[0].member, "w2");

        mgr.release(&lease1).unwrap();
        let (lease2, snap2) = waiter.await.unwrap().unwrap();
        assert_ne!(lease1, lease2);
        assert_eq!(snap2.holder.as_ref().unwrap().project_slug, "p2");
        assert!(snap2.queue.is_empty());
    }

    #[tokio::test]
    async fn force_stop_latches_and_revokes_active_and_queued_waiters() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        mgr.seed_identity("host-a", "boot-1", "Studio");
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        let (_lease1, _) = mgr.acquire(req(1, "p1", "w1", Some("T-1"), Some(10_000))).await.unwrap();

        let mgr2 = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move { mgr2.acquire(req(2, "p2", "w2", Some("T-2"), Some(10_000))).await });

        tokio::time::sleep(Duration::from_millis(30)).await;
        let (received, completed, cleared) = mgr.force_stop(Some("host-a"), Some("boot-1")).unwrap();
        assert!(received && completed);
        assert_eq!(cleared.state, DesktopLeaseState::StoppedLatched);
        assert!(cleared.stop_latched && !cleared.armed);
        assert!(cleared.holder.is_none());
        assert!(cleared.queue.is_empty());
        assert!(matches!(waiter.await.unwrap(), Err(LeaseError::Revoked)));
        // Stop-latched blocks re-acquisition until explicitly re-armed.
        assert!(matches!(mgr.acquire(req(1, "p1", "w1", None, Some(10_000))).await, Err(LeaseError::StopLatched)));
    }

    #[tokio::test]
    async fn supervision_renewal_identity_checks_and_owner_disconnect_work() {
        let clock = Arc::new(ManualClock::at(1_000_000));
        let mgr = DesktopLeaseManager::with_clock(clock.clone());
        mgr.seed_identity("host-a", "boot-1", "Studio");

        // Wrong host or boot id is refused.
        assert!(matches!(mgr.supervise_arm(1, Some("other"), None, Some(3_000)), Err(LeaseError::IdentityMismatch(_))));
        assert!(matches!(mgr.supervise_arm(1, None, Some("boot-old"), Some(3_000)), Err(LeaseError::IdentityMismatch(_))));

        // Arming binds to conn 1.
        let armed = mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(2_000)).unwrap();
        assert!(armed.armed);
        assert_eq!(armed.controller_epoch, 1);

        // Another connection cannot renew or disarm on disconnect.
        assert!(matches!(mgr.supervise_renew(2, None, None, Some(2_000)), Err(LeaseError::NotSupervisingOwner)));
        assert!(mgr.on_connection_closed(2).is_none());
        assert!(mgr.snapshot().armed);

        // Renewing extends supervision past original deadline.
        clock.advance(1_500);
        mgr.supervise_renew(1, Some("host-a"), Some("boot-1"), Some(2_000)).unwrap();
        clock.advance(1_000);
        assert!(mgr.snapshot().armed);

        // Silence past deadline expires supervision and broadcasts.
        let mut events = mgr.subscribe();
        clock.advance(1_500);
        let expired = mgr.snapshot();
        assert!(!expired.armed);
        assert_eq!(expired.controller_epoch, 2);
        assert!(!events.try_recv().unwrap().armed);

        // Re-arm and prove supervising owner disconnect revokes immediately.
        mgr.supervise_arm(7, None, None, Some(5_000)).unwrap();
        let closed = mgr.on_connection_closed(7).unwrap();
        assert!(!closed.armed);
        assert_eq!(closed.detail.as_deref(), Some("supervising connection closed"));
    }

    #[tokio::test]
    async fn cancelling_a_queued_waiter_removes_it_and_never_locks_out_later_acquires() {
        let mgr = Arc::new(DesktopLeaseManager::new());
        mgr.seed_identity("host-a", "boot-1", "Studio");
        mgr.supervise_arm(1, None, None, Some(10_000)).unwrap();
        let (lease1, _) = mgr.acquire(req(1, "p1", "w1", Some("T-1"), Some(10_000))).await.unwrap();

        let mgr2 = Arc::clone(&mgr);
        let ghost = tokio::spawn(async move { mgr2.acquire(req(2, "p2", "w2", Some("T-ghost"), Some(60_000))).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(mgr.snapshot().queue.len(), 1);

        ghost.abort();
        let _ = ghost.await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(mgr.snapshot().queue.is_empty(), "aborted waiter must be removed from queue");

        let released = mgr.release(&lease1).unwrap();
        assert!(released.holder.is_none());
        let (_lease3, snap3) = mgr.acquire(req(3, "p3", "w3", Some("T-3"), Some(10_000))).await.unwrap();
        assert_eq!(snap3.holder.unwrap().task_id.as_deref(), Some("T-3"));
    }
}
