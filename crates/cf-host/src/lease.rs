use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock, SystemClock};
use cf_proto::{
    DesktopErrorCode, DesktopLeaseHolder, DesktopLeaseSnapshot, DesktopLeaseState, DesktopLeaseWaiter, HostErrorCode,
};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot, watch};
use uuid::Uuid;

use crate::desktop::session_lock::{
    DesktopSessionLock, SessionLockAcquireError, SessionLockGuard, SessionLockMetadata, SessionLockProbe,
};

pub const DEFAULT_LEASE_TTL_MS: u64 = 60_000;
pub const DEFAULT_SUPERVISE_TTL_MS: u64 = 3_000;
pub const MIN_SUPERVISE_TTL_MS: u64 = 1_000;
pub const MAX_SUPERVISE_TTL_MS: u64 = 5_000;
pub const DEFAULT_OP_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_QUEUE_WAIT: Duration = Duration::from_secs(30);
pub const DEFAULT_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_QUEUE_LEN: usize = 64;

/// Default bounded poll period used by `HostServer` to expire stale supervision/leases (`[BCU-09]`).
pub const LEASE_REAP_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Error)]
pub enum LeaseError {
    #[error("desktop lease was revoked")]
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
    #[error("desktop teardown is currently in progress")]
    Stopping,
    #[error("desktop is held by another host on this physical session")]
    ExternalBusy(Option<Box<SessionLockMetadata>>),
    #[error("desktop is busy: {0}")]
    Busy(String),
    #[error("desktop control was stopped by the person during this turn; reentry is blocked until a new turn")]
    SameTurnStopped,
    #[error("desktop host is shutting down")]
    ShuttingDown,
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
            | Self::CleanupPending
            | Self::Stopping
            | Self::ExternalBusy(_)
            | Self::Busy(_)
            | Self::SameTurnStopped
            | Self::ShuttingDown => HostErrorCode::LeaseFailed,
        }
    }

    pub const fn desktop_error_code(&self) -> DesktopErrorCode {
        match self {
            Self::Revoked
            | Self::UnknownLease(_)
            | Self::NotArmed
            | Self::StopLatched
            | Self::SameTurnStopped
            | Self::ShuttingDown
            | Self::NotSupervisingOwner
            | Self::IdentityMismatch(_) => DesktopErrorCode::Revoked,
            Self::CleanupPending | Self::Poisoned => DesktopErrorCode::CleanupPending,
            Self::Stopping | Self::ExternalBusy(_) | Self::Busy(_) => DesktopErrorCode::Busy,
        }
    }
}

/// Configurable bounds for [`DesktopLeaseManager`] (defaults enforce production `[BCU-09]` limits;
/// tests override timeouts/clamps and inject an isolated session lock path).
#[derive(Debug, Clone)]
pub struct DesktopLeaseConfig {
    pub min_supervise_ttl_ms: u64,
    pub max_supervise_ttl_ms: u64,
    pub queue_wait: Duration,
    pub op_timeout: Duration,
    pub teardown_timeout: Duration,
    pub session_lock: Option<DesktopSessionLock>,
}

impl Default for DesktopLeaseConfig {
    fn default() -> Self {
        Self {
            min_supervise_ttl_ms: MIN_SUPERVISE_TTL_MS,
            max_supervise_ttl_ms: MAX_SUPERVISE_TTL_MS,
            queue_wait: DEFAULT_QUEUE_WAIT,
            op_timeout: DEFAULT_OP_TIMEOUT,
            teardown_timeout: DEFAULT_TEARDOWN_TIMEOUT,
            session_lock: None,
        }
    }
}

/// Authoritative identity of one live member terminal run owning (or requesting) the desktop lease.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HolderKey {
    pub project_id: i64,
    pub project_incarnation: u64,
    pub member_id: i64,
    pub task_id: Option<i64>,
    pub run_gen: i64,
    pub turn_epoch: u64,
}

impl HolderKey {
    /// Identity of the specific turn/run blocked from same-turn reentry after human Stop.
    pub(crate) fn turn_key(&self) -> StoppedTurnKey {
        StoppedTurnKey { member_id: self.member_id, run_gen: self.run_gen, turn_epoch: self.turn_epoch }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StoppedTurnKey {
    pub member_id: i64,
    pub run_gen: i64,
    pub turn_epoch: u64,
}

/// Internal request to acquire or reuse the host's exclusive cross-project Desktop Lease (`[BCU-09]`).
#[derive(Debug, Clone)]
pub struct LeaseAcquireRequest {
    pub host_id: String,
    pub host_label: String,
    pub session_label: Option<String>,
    pub project_id: i64,
    pub project_incarnation: u64,
    pub project_slug: String,
    pub member_id: i64,
    pub member: String,
    pub task_db_id: Option<i64>,
    pub task_id: Option<String>,
    pub run_gen: i64,
    pub turn_epoch: u64,
    pub action_mode: Option<String>,
    pub ttl_ms: Option<u64>,
}

impl LeaseAcquireRequest {
    pub fn holder_key(&self) -> HolderKey {
        HolderKey {
            project_id: self.project_id,
            project_incarnation: self.project_incarnation,
            member_id: self.member_id,
            task_id: self.task_db_id,
            run_gen: self.run_gen,
            turn_epoch: self.turn_epoch,
        }
    }
}

/// Cleanup confirmation reported when an in-flight desktop operation finishes or is cancelled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    Clean,
    CleanupPending(String),
}

/// Reserved lease slot acquired before live-turn revalidation and [`DesktopLeaseManager::begin_op`].
///
/// Guarantees strictly ONE operation can enter `Running` at a time even for the same holder: if
/// dropped before [`DesktopLeaseManager::begin_op`] consumes it (e.g. revalidation failed or the
/// caller was cancelled), the reservation is automatically released and the next waiter woken.
pub struct LeaseOpSlot {
    mgr: Arc<DesktopLeaseManager>,
    pub lease_id: String,
    pub lease_generation: u64,
    pub controller_epoch: u64,
    pub holder_key: HolderKey,
    pub newly_acquired: bool,
    slot_token: u64,
    consumed: bool,
}

impl LeaseOpSlot {
    /// Explicitly abandons a reserved slot (for example when live-turn revalidation fails).
    /// When `release_lease` is `true`, releases the active lease and OS lock (promoting the next
    /// waiter) as long as no op is running; otherwise frees only the op-slot reservation.
    pub fn abort(mut self, release_lease: bool) {
        self.consumed = true;
        self.mgr.release_reserved_slot(&self.lease_id, self.slot_token, release_lease);
    }
}

impl Drop for LeaseOpSlot {
    fn drop(&mut self) {
        if !self.consumed {
            self.mgr.release_reserved_slot(&self.lease_id, self.slot_token, self.newly_acquired);
        }
    }
}

/// Reason [`SpawnGate::try_commit_spawn`] refused to release the OS start-gate / resume gate
/// strictly BEFORE any worker instructions ran (`[BCU-09]`, Blocker #2/#16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreStartFence {
    Cancelled,
    TimedOut,
}

/// Tiny mutex-synchronized launch-commit fence shared between [`DesktopLeaseManager`] revocation
/// and the worker spawner's OS start-gate (`b'G'` on Unix / `resume_suspended` on Windows)
/// (`[BCU-09]`, Blocker #2/#16).
///
/// Lock order invariant: `DesktopLeaseManager::inner` -> `SpawnGate::state`. Spawners acquire ONLY
/// `SpawnGate::state` (never `DesktopLeaseManager::inner`), holding it strictly around the
/// non-blocking 1-byte gate write / `resume_suspended` call so there is ZERO race window between
/// cancellation and gate release.
#[derive(Debug, Default)]
pub struct SpawnGate {
    state: Mutex<SpawnGateState>,
}

#[derive(Debug, Default)]
struct SpawnGateState {
    cancelled: bool,
    spawned: bool,
}

impl SpawnGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Atomically fences spawn commit BEFORE signalling `cancel_tx`.
    /// Returns `true` iff the worker had already committed spawn before cancellation arrived.
    pub fn cancel(&self, cancel_tx: &watch::Sender<bool>) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.cancelled = true;
        let already_spawned = guard.spawned;
        let _ = cancel_tx.send(true);
        already_spawned
    }

    /// Atomically verifies `!cancelled && Instant::now() < deadline` and executes `release`
    /// strictly UNDER the gate mutex so Stop/revocation cannot slip between the check and OS
    /// start-gate release / Windows resume.
    pub fn try_commit_spawn<T, E>(
        &self,
        deadline: Instant,
        release: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, PreStartFence> {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.cancelled {
            return Err(PreStartFence::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(PreStartFence::TimedOut);
        }
        let res = release();
        if res.is_ok() {
            guard.spawned = true;
        }
        Ok(res)
    }

    /// Returns `true` iff spawn was already committed before any cancellation arrived.
    pub fn has_spawned(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).spawned
    }

    /// Returns `true` iff revocation/Stop has already fenced this gate.
    pub fn is_cancelled(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cancelled
    }
}

/// Active in-flight operation permit returned by [`DesktopLeaseManager::begin_op`].
#[derive(Debug)]
pub struct ActiveOpPermit {
    pub lease_id: String,
    pub lease_generation: u64,
    pub operation_id: String,
    pub host_id: String,
    pub host_label: String,
    pub boot_id: String,
    pub session_label: Option<String>,
    pub cancel: watch::Receiver<bool>,
    pub spawn_gate: Arc<SpawnGate>,
    pub deadline: Instant,
}

/// Two-phase non-blocking revocation handle returned by `fence_*` methods (safe to invoke under
/// `BoardRuntime`'s `self.turn` lock). Awaiting [`Self::wait`] or [`Self::wait_sync`] strictly
/// OUTSIDE `self.turn` confirms worker teardown before returning whether cleanup succeeded.
pub struct DesktopRevocation {
    inner: RevocationState,
}

enum RevocationState {
    Done(bool),
    Pending { mgr: Arc<DesktopLeaseManager>, op_id: String, finished_rx: watch::Receiver<Option<CleanupOutcome>> },
}

impl DesktopRevocation {
    pub(crate) fn done(ok: bool) -> Self {
        Self { inner: RevocationState::Done(ok) }
    }

    /// Awaits active worker teardown confirmation asynchronously (outside all locks).
    /// Returns `true` iff teardown confirmed cleanly (or no matching active work existed).
    pub async fn wait(self) -> bool {
        match self.inner {
            RevocationState::Done(ok) => ok,
            RevocationState::Pending { mgr, op_id, finished_rx } => {
                mgr.await_teardown_completion(&op_id, finished_rx).await
            }
        }
    }

    /// Awaits active worker teardown confirmation from synchronous off-turn code.
    /// Fast-paths `Done` with zero runtime interaction.
    pub fn wait_sync(self, rt: Option<&tokio::runtime::Handle>) -> bool {
        match self.inner {
            RevocationState::Done(ok) => ok,
            pending @ RevocationState::Pending { .. } => {
                let fut = DesktopRevocation { inner: pending }.wait();
                block_on_teardown(rt, fut).unwrap_or(false)
            }
        }
    }
}

pub(crate) fn block_on_teardown<T: Send + 'static>(
    rt: Option<&tokio::runtime::Handle>,
    fut: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            Some(tokio::task::block_in_place(|| handle.block_on(fut)))
        }
        Ok(_) => {
            // Current-thread Tokio runtime: drive watch/timer on a short-lived worker thread so we
            // never panic with "Cannot start a runtime from within a runtime".
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread().enable_all().build().ok().map(|local| local.block_on(fut))
            })
            .join()
            .ok()
            .flatten()
        }
        Err(_) => {
            if let Some(handle) = rt {
                Some(handle.block_on(fut))
            } else {
                std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()
                        .map(|local| local.block_on(fut))
                })
                .join()
                .ok()
                .flatten()
            }
        }
    }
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

struct RunningOp {
    op_id: String,
    #[allow(dead_code)]
    mutating: bool,
    cancel_tx: watch::Sender<bool>,
    spawn_gate: Arc<SpawnGate>,
    finished_tx: watch::Sender<Option<CleanupOutcome>>,
    finished_rx: watch::Receiver<Option<CleanupOutcome>>,
}

struct SameHolderWaiter {
    waiter_id: u64,
    tx: oneshot::Sender<Result<u64, LeaseError>>,
}

struct ActiveLease {
    /// Private internal token — never placed inside public `DesktopLeaseHolder` snapshots.
    lease_id: String,
    lease_generation: u64,
    holder_key: HolderKey,
    holder: DesktopLeaseHolder,
    expires_at_tick_ms: u64,
    ttl_ms: u64,
    os_lock: Option<SessionLockGuard>,
    op_slot_reserved_by: Option<u64>,
    active_op: Option<RunningOp>,
    stopping: bool,
    stop_detail: Option<String>,
    same_holder_waiters: VecDeque<SameHolderWaiter>,
}

struct QueuedRequest {
    waiter_id: u64,
    host_id: String,
    host_label: String,
    session_label: Option<String>,
    action_mode: Option<String>,
    holder_key: HolderKey,
    waiter: DesktopLeaseWaiter,
    ttl_ms: u64,
    tx: oneshot::Sender<Result<PromotedLease, LeaseError>>,
}

struct PromotedLease {
    lease_id: String,
    lease_generation: u64,
    controller_epoch: u64,
    slot_token: u64,
}

/// Invoked synchronously on lease retirement with `(boot_id, lease_generation)` STRICTLY BEFORE
/// releasing the OS physical session lock and BEFORE promoting the next queued waiter (`[BCU-09]`,
/// Blocker #11). Any `Err(reason)` transitions the controller to `CleanupFailed`
/// (`cleanup_pending = true`), retains the OS session lock, and blocks further admission!
pub type LeaseCleanupCallback = Arc<dyn Fn(&str, u64) -> Result<(), String> + Send + Sync>;

#[cfg(test)]
pub(crate) type BeforeOsUnlockHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Inner {
    host_id: String,
    boot_id: String,
    host_label: String,
    controller_epoch: u64,
    state_revision: u64,
    lease_generation: u64,
    state: DesktopLeaseState,
    armed: bool,
    stop_latched: bool,
    cleanup_pending: bool,
    shutting_down: bool,
    cleanup_failed_holder: Option<HolderKey>,
    retained_os_lock: Option<SessionLockGuard>,
    session_label: Option<String>,
    detail: Option<String>,
    supervising_conn_id: Option<u64>,
    supervise_expires_at_tick_ms: Option<u64>,
    stopped_turns: HashSet<StoppedTurnKey>,
    next_waiter_id: u64,
    next_slot_token: u64,
    active: Option<ActiveLease>,
    queue: VecDeque<QueuedRequest>,
    /// Physical session lock; `explicit_lock` prevents `configure_session_lock` from overriding a
    /// test-pinned lock path.
    session_lock: Option<DesktopSessionLock>,
    explicit_lock: bool,
    /// Per-generation private state cleanup callback invoked before dropping the OS lock or
    /// promoting any queued successor (`[BCU-09]`, Blocker #11).
    on_lease_retire: Option<LeaseCleanupCallback>,
    /// Test-only hook invoked right before dropping `active.os_lock` on clean retirement so
    /// contract tests can prove workers/held input are completely released BEFORE OS unlock.
    #[cfg(test)]
    on_before_os_unlock: Option<BeforeOsUnlockHook>,
    /// Tracks the last observed `ExternalBusy` probe detail so transitions into/out of
    /// `ExternalBusy` bump `state_revision` and broadcast cleanly (`[BCU-09]`, Blocker #5).
    last_external_busy: Option<Option<String>>,
}

impl Inner {
    fn bump_revision(&mut self) {
        self.state_revision = self.state_revision.saturating_add(1);
    }

    fn bump_epoch(&mut self) {
        self.controller_epoch = self.controller_epoch.saturating_add(1);
    }

    fn next_token(&mut self) -> u64 {
        self.next_slot_token = self.next_slot_token.wrapping_add(1).max(1);
        self.next_slot_token
    }

    fn next_waiter(&mut self) -> u64 {
        self.next_waiter_id = self.next_waiter_id.wrapping_add(1).max(1);
        self.next_waiter_id
    }

    /// Requires non-empty `expected_host_id` AND `expected_boot_id` matching this host's seeded
    /// identity (`[BCU-09]`, Blocker #4). Missing, empty, or mismatched pins fail closed.
    fn verify_expected_identity(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(), LeaseError> {
        if self.host_id.is_empty() || self.boot_id.is_empty() {
            return Err(LeaseError::IdentityMismatch("host identity is not seeded on this host".to_owned()));
        }
        let Some(expected_host) = expected_host_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(LeaseError::IdentityMismatch("expected_host_id is required for desktop control".to_owned()));
        };
        if self.host_id != expected_host {
            return Err(LeaseError::IdentityMismatch(format!(
                "expected host_id {expected_host}, active host is {}",
                self.host_id
            )));
        }
        let Some(expected_boot) = expected_boot_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(LeaseError::IdentityMismatch("expected_boot_id is required for desktop control".to_owned()));
        };
        if self.boot_id != expected_boot {
            return Err(LeaseError::IdentityMismatch(format!(
                "expected boot_id {expected_boot}, active boot is {}",
                self.boot_id
            )));
        }
        Ok(())
    }

    /// Retires the active lease (when no worker op is still running):
    /// 1. Rejects any same-holder waiters.
    /// 2. Cleans ONLY this retiring generation's private state directory via `on_lease_retire`
    ///    STRICTLY WHILE THE OS LOCK IS STILL HELD and BEFORE any successor can be promoted.
    /// 3. If cleanup fails, transitions to `CleanupFailed` (`cleanup_pending = true`), keeps the
    ///    OS lock retained (NEVER unlocking before cleanup succeeds!), rejects all queued waiters,
    ///    and returns `Err(reason)`.
    /// 4. Only on confirmed cleanup `Ok(())`, releases the OS physical session lock (`active.os_lock`).
    fn retire_active(&mut self) -> Result<(), String> {
        let Some(mut active) = self.active.take() else {
            return Ok(());
        };
        while let Some(w) = active.same_holder_waiters.pop_front() {
            let _ = w.tx.send(Err(LeaseError::Revoked));
        }
        if let Some(cleanup) = self.on_lease_retire.as_ref() {
            if let Err(err) = cleanup(&self.boot_id, active.lease_generation) {
                let reason = format!(
                    "failed to clean retiring desktop lease generation {} state directory: {err}",
                    active.lease_generation
                );
                // Put `active` back so `enter_cleanup_failed` records `cleanup_failed_holder` and
                // moves `active.os_lock` into `self.retained_os_lock` WITHOUT releasing the OS lock.
                self.active = Some(active);
                self.enter_cleanup_failed(reason.clone());
                return Err(reason);
            }
        }
        #[cfg(test)]
        if let Some(hook) = self.on_before_os_unlock.as_ref() {
            hook();
        }
        drop(active.os_lock);
        Ok(())
    }

    fn sync_state(&mut self) {
        if self.cleanup_pending {
            self.state = DesktopLeaseState::CleanupFailed;
        } else if let Some(active) = &self.active {
            if active.stopping {
                self.state = DesktopLeaseState::Stopping;
            } else if active.active_op.is_some() {
                self.state = DesktopLeaseState::Running;
            } else {
                self.state = DesktopLeaseState::Held;
            }
        } else if self.stop_latched {
            self.state = DesktopLeaseState::StoppedLatched;
        } else {
            self.state = DesktopLeaseState::Idle;
        }
    }

    fn reject_all_queued(&mut self, make_err: impl Fn() -> LeaseError) {
        while let Some(req) = self.queue.pop_front() {
            let _ = req.tx.send(Err(make_err()));
        }
    }

    fn enter_cleanup_failed(&mut self, reason: String) {
        self.cleanup_pending = true;
        self.armed = false;
        self.supervising_conn_id = None;
        self.supervise_expires_at_tick_ms = None;
        self.detail = Some(reason);
        if let Some(mut active) = self.active.take() {
            self.cleanup_failed_holder = Some(active.holder_key);
            while let Some(w) = active.same_holder_waiters.pop_front() {
                let _ = w.tx.send(Err(LeaseError::CleanupPending));
            }
            if let Some(guard) = active.os_lock.take() {
                self.retained_os_lock = Some(guard);
            }
        }
        self.reject_all_queued(|| LeaseError::CleanupPending);
        self.bump_epoch();
        self.bump_revision();
        self.sync_state();
    }

    fn session_lock_for_use(&mut self) -> &DesktopSessionLock {
        if self.session_lock.is_none() {
            let env = Env::from_process();
            self.session_lock = Some(DesktopSessionLock::from_env(&env));
        }
        // Guaranteed Some by the line above.
        match self.session_lock.as_ref() {
            Some(lock) => lock,
            None => unreachable!(),
        }
    }
}

struct PendingOpRef {
    op_id: String,
    finished_rx: watch::Receiver<Option<CleanupOutcome>>,
}

pub struct DesktopLeaseManager {
    inner: Mutex<Inner>,
    events: broadcast::Sender<DesktopLeaseSnapshot>,
    wall_clock: Arc<dyn Clock>,
    ticks: TickSource,
    config: DesktopLeaseConfig,
}

impl Default for DesktopLeaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopLeaseManager {
    /// A lease manager on the system wall clock with a monotonic deadline source.
    pub fn new() -> Self {
        Self::with_config(DesktopLeaseConfig::default())
    }

    /// A lease manager with explicit configuration (bounds, timeouts, optional isolated lock path).
    pub fn with_config(config: DesktopLeaseConfig) -> Self {
        let (events, _) = broadcast::channel(64);
        let explicit_lock = config.session_lock.is_some();
        let inner = Inner { session_lock: config.session_lock.clone(), explicit_lock, ..Inner::default() };
        Self {
            inner: Mutex::new(inner),
            events,
            wall_clock: Arc::new(SystemClock),
            ticks: TickSource::Monotonic(Instant::now()),
            config,
        }
    }

    /// A lease manager driven by a caller-supplied clock (used by deterministic unit tests).
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self::with_clock_and_config(clock, DesktopLeaseConfig::default())
    }

    /// A lease manager with a caller-supplied clock and explicit config (deterministic tests).
    pub fn with_clock_and_config(clock: Arc<dyn Clock>, config: DesktopLeaseConfig) -> Self {
        let (events, _) = broadcast::channel(64);
        let explicit_lock = config.session_lock.is_some();
        let inner = Inner { session_lock: config.session_lock.clone(), explicit_lock, ..Inner::default() };
        Self {
            inner: Mutex::new(inner),
            events,
            wall_clock: Arc::clone(&clock),
            ticks: TickSource::Clock(clock),
            config,
        }
    }

    /// Pins an isolated session lock path (primarily for tests).
    pub fn with_lock_path(path: impl Into<PathBuf>) -> Self {
        Self::with_config(DesktopLeaseConfig {
            session_lock: Some(DesktopSessionLock::at(path)),
            ..DesktopLeaseConfig::default()
        })
    }

    pub fn config(&self) -> &DesktopLeaseConfig {
        &self.config
    }

    /// Configures the OS session lock from `env` unless an explicit lock path was already pinned.
    pub fn configure_session_lock(&self, env: &Env) {
        if let Ok(mut guard) = self.inner.lock() {
            if !guard.explicit_lock {
                guard.session_lock = Some(DesktopSessionLock::from_env(env));
            }
        }
    }

    /// Updates the current host session label (e.g. `"Aqua"`, `"Interactive"`, `"Wayland"`).
    pub fn set_session_label(&self, session_label: Option<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.session_label = session_label;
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

    /// Registers a per-generation cleanup callback invoked on every lease retirement BEFORE the OS
    /// physical session lock is released and BEFORE any queued waiter is promoted (`[BCU-09]`,
    /// Blocker #11).
    pub fn set_lease_cleanup(&self, cb: LeaseCleanupCallback) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.on_lease_retire = Some(cb);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_os_unlock_hook(&self, hook: Option<BeforeOsUnlockHook>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.on_before_os_unlock = hook;
        }
    }

    /// Returns `true` when the controller is blocked in `CleanupFailed` (`cleanup_pending = true`).
    pub fn is_cleanup_pending(&self) -> bool {
        self.inner.lock().map_or(true, |guard| guard.cleanup_pending)
    }

    /// Returns `true` when supervision is armed or a local lease is `Held`/`Running`, so the host
    /// reaper should verify live OS interactive session liveness (`[BCU-09]`, Blocker #10).
    pub fn needs_session_liveness_check(&self) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        !guard.cleanup_pending && (guard.armed || guard.active.as_ref().is_some_and(|a| !a.stopping))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.events.subscribe()
    }

    /// Authoritative snapshot of lease/supervision/teardown state.
    /// Never bypasses `Stopping` teardown and probes the OS physical session lock when no local
    /// lease is active so a competing CF home is always reported as `ExternalBusy` (never `Idle`)
    /// and transitions back to `Idle`/`StoppedLatched` broadcast cleanly (`[BCU-09]`, Blocker #5).
    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        let Ok(mut guard) = self.inner.lock() else {
            return poisoned_snapshot();
        };
        let (reaped, _pending) = reap_expired(&mut guard, self.wall_clock.now_ms(), self.ticks.now_tick_ms());
        let (snap, external_changed) = make_snapshot_with_probe(&mut guard);
        if reaped || external_changed {
            let _ = self.events.send(snap.clone());
        }
        snap
    }

    /// Resets controller state on host open (starts disarmed, clears prior epochs/stopped turns),
    /// and updates `cleanup_pending` according to the host reconciler outcome.
    pub fn reconcile_on_open(&self, env: &Env, reconcile_result: Result<(), String>) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if !guard.explicit_lock {
            guard.session_lock = Some(DesktopSessionLock::from_env(env));
        }
        guard.shutting_down = false;
        guard.armed = false;
        guard.stop_latched = false;
        guard.supervising_conn_id = None;
        guard.supervise_expires_at_tick_ms = None;
        guard.stopped_turns.clear();
        guard.reject_all_queued(|| LeaseError::Revoked);
        let retire_res = guard.retire_active();
        let ok = match retire_res.and(reconcile_result) {
            Ok(()) => {
                guard.cleanup_pending = false;
                guard.cleanup_failed_holder = None;
                guard.retained_os_lock = None;
                guard.detail = None;
                true
            }
            Err(msg) => {
                guard.cleanup_pending = true;
                guard.detail = Some(msg);
                false
            }
        };
        guard.bump_epoch();
        guard.bump_revision();
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap);
        ok
    }

    /// Arms person-supervised desktop control bound to `conn_id`, clearing any prior stop latch
    /// (while keeping same-turn human-Stop fences intact).
    ///
    /// Requires explicit non-empty `(expected_host_id, expected_boot_id)` pins and refuses silent
    /// takeover while already armed by another connection OR while a lease is `Held`/`Running`/
    /// `Stopping` (`[BCU-09]`, Blocker #4).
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
        let (reaped, _) = reap_expired(&mut guard, now_wall, now_tick);
        if reaped {
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
        }
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        if guard.shutting_down {
            return Err(LeaseError::ShuttingDown);
        }
        if guard.cleanup_pending {
            return Err(LeaseError::CleanupPending);
        }
        if guard.active.as_ref().is_some_and(|a| a.stopping) {
            return Err(LeaseError::Stopping);
        }
        if guard.armed && guard.supervising_conn_id != Some(conn_id) {
            return Err(LeaseError::NotSupervisingOwner);
        }
        if guard.active.is_some() {
            return Err(if guard.supervising_conn_id != Some(conn_id) {
                LeaseError::NotSupervisingOwner
            } else {
                LeaseError::Busy(
                    "desktop lease is currently active; renew supervision or stop before re-arming".to_owned(),
                )
            });
        }
        let ttl = ttl_ms
            .unwrap_or(DEFAULT_SUPERVISE_TTL_MS)
            .clamp(self.config.min_supervise_ttl_ms, self.config.max_supervise_ttl_ms);
        guard.armed = true;
        guard.stop_latched = false;
        guard.supervising_conn_id = Some(conn_id);
        guard.supervise_expires_at_tick_ms = Some(now_tick.saturating_add(ttl));
        guard.detail = None;
        guard.bump_epoch();
        guard.bump_revision();
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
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
        let (reaped, _) = reap_expired(&mut guard, now_wall, now_tick);
        if reaped {
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
        }
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        if guard.cleanup_pending {
            return Err(LeaseError::CleanupPending);
        }
        if guard.stop_latched {
            return Err(LeaseError::StopLatched);
        }
        if !guard.armed {
            return Err(LeaseError::NotArmed);
        }
        if guard.supervising_conn_id != Some(conn_id) {
            return Err(LeaseError::NotSupervisingOwner);
        }
        let ttl = ttl_ms
            .unwrap_or(DEFAULT_SUPERVISE_TTL_MS)
            .clamp(self.config.min_supervise_ttl_ms, self.config.max_supervise_ttl_ms);
        guard.supervise_expires_at_tick_ms = Some(now_tick.saturating_add(ttl));
        let (snap, external_changed) = make_snapshot_with_probe(&mut guard);
        if external_changed {
            let _ = self.events.send(snap.clone());
        }
        Ok(snap)
    }

    /// Phase 1 (synchronous, atomic) of human Stop (`DesktopLeaseForceStop`).
    /// Validates mandatory host/boot identity, disarms supervision, rejects queued waiters,
    /// bumps epoch + revision, and cancels/cleans any local active lease.
    ///
    /// When this host has NO local active lease and the physical OS lock reports another host owns
    /// the desktop (`ExternalBusy` or `Unknown`), NEVER transitions to `StoppedLatched` or reports
    /// `completed: true`: preserves `ExternalBusy` with `stop_latched == false` and returns
    /// `DesktopRevocation::done(false)` (`[BCU-09]`, Blocker #5).
    pub fn begin_force_stop(
        self: &Arc<Self>,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<DesktopRevocation, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        guard.verify_expected_identity(expected_host_id, expected_boot_id)?;
        guard.armed = false;
        guard.supervising_conn_id = None;
        guard.supervise_expires_at_tick_ms = None;
        guard.reject_all_queued(|| LeaseError::Revoked);
        guard.bump_epoch();
        guard.bump_revision();

        if guard.cleanup_pending {
            guard.stop_latched = true;
            guard.sync_state();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            return Ok(DesktopRevocation::done(false));
        }

        if guard.active.is_none() {
            match guard.session_lock_for_use().probe() {
                SessionLockProbe::ExternalBusy(_) | SessionLockProbe::Unknown(_) => {
                    // Another host holds the physical desktop session lock: do NOT falsely latch
                    // `StoppedLatched` or confirm completion!
                    guard.stop_latched = false;
                    guard.detail = None;
                    guard.sync_state();
                    let (snap, _) = make_snapshot_with_probe(&mut guard);
                    let _ = self.events.send(snap);
                    return Ok(DesktopRevocation::done(false));
                }
                SessionLockProbe::Free => {
                    guard.stop_latched = true;
                    guard.detail = Some("stopped by person".to_owned());
                    guard.sync_state();
                    let (snap, _) = make_snapshot_with_probe(&mut guard);
                    let _ = self.events.send(snap);
                    return Ok(DesktopRevocation::done(true));
                }
            }
        }

        guard.stop_latched = true;
        let pending = {
            let inner = &mut *guard;
            if let Some(active) = inner.active.as_mut() {
                // Prevent same-turn reentry even if the person re-arms during the same turn.
                inner.stopped_turns.insert(active.holder_key.turn_key());
                while let Some(w) = active.same_holder_waiters.pop_front() {
                    let _ = w.tx.send(Err(LeaseError::Revoked));
                }
                if let Some(op) = active.active_op.as_ref() {
                    active.stopping = true;
                    active.stop_detail = Some("stopped by person".to_owned());
                    inner.detail = Some("stopping desktop action by person".to_owned());
                    let _ = op.spawn_gate.cancel(&op.cancel_tx);
                    Some(PendingOpRef { op_id: op.op_id.clone(), finished_rx: op.finished_rx.clone() })
                } else {
                    // No active op running: clean retiring generation state dir BEFORE dropping OS lock.
                    if inner.retire_active().is_ok() {
                        inner.detail = Some("stopped by person".to_owned());
                    }
                    None
                }
            } else {
                inner.detail = Some("stopped by person".to_owned());
                None
            }
        };

        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap);

        Ok(match pending {
            Some(p) => DesktopRevocation {
                inner: RevocationState::Pending { mgr: Arc::clone(self), op_id: p.op_id, finished_rx: p.finished_rx },
            },
            None => DesktopRevocation::done(!guard.cleanup_pending),
        })
    }

    /// Full async human Stop (`DesktopLeaseForceStop`): fences immediately and awaits active worker
    /// teardown outside the mutex before returning `(received, completed, snapshot)`.
    pub async fn force_stop_async(
        self: &Arc<Self>,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        let rev = self.begin_force_stop(expected_host_id, expected_boot_id)?;
        let completed = rev.wait().await;
        let snap = self.snapshot();
        Ok((true, completed && !snap.cleanup_pending && snap.state != DesktopLeaseState::ExternalBusy, snap))
    }

    /// Synchronous human Stop wrapper: fences immediately and confirms teardown outside the mutex.
    pub fn force_stop(
        self: &Arc<Self>,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        let rev = self.begin_force_stop(expected_host_id, expected_boot_id)?;
        let completed = rev.wait_sync(None);
        let snap = self.snapshot();
        Ok((true, completed && !snap.cleanup_pending && snap.state != DesktopLeaseState::ExternalBusy, snap))
    }

    /// Phase 1 (synchronous, non-blocking) when a client connection closes or control writer fails.
    /// Returns `None` if `conn_id` is NOT the supervising owner (other viewers disconnecting leave
    /// active control untouched).
    pub fn begin_connection_closed(self: &Arc<Self>, conn_id: u64) -> Option<DesktopRevocation> {
        let Ok(mut guard) = self.inner.lock() else {
            return Some(DesktopRevocation::done(false));
        };
        if guard.supervising_conn_id != Some(conn_id) {
            return None;
        }
        guard.armed = false;
        guard.supervising_conn_id = None;
        guard.supervise_expires_at_tick_ms = None;
        guard.reject_all_queued(|| LeaseError::Revoked);
        guard.bump_epoch();
        guard.bump_revision();
        let pending = begin_stop_active(&mut guard, "supervising connection closed");
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap);
        Some(match pending {
            Some(p) => DesktopRevocation {
                inner: RevocationState::Pending { mgr: Arc::clone(self), op_id: p.op_id, finished_rx: p.finished_rx },
            },
            None => DesktopRevocation::done(!guard.cleanup_pending),
        })
    }

    /// Full disconnect handler: fences immediately if `conn_id` is the supervising owner and awaits
    /// teardown outside the mutex. Non-owner disconnects return `None` without side effects.
    pub async fn on_connection_closed(self: &Arc<Self>, conn_id: u64) -> Option<DesktopLeaseSnapshot> {
        let rev = self.begin_connection_closed(conn_id)?;
        let _ = rev.wait().await;
        Some(self.snapshot())
    }

    /// Synchronous non-blocking fence for a member (and optional task) revocation.
    /// When `task_id` is `None`, matches all leases/waiters of `member_id`; when `Some(tid)`,
    /// matches only `(member_id, Some(tid))`.
    pub fn fence_member(self: &Arc<Self>, member_id: i64, task_id: Option<i64>, reason: &str) -> DesktopRevocation {
        self.fence_matching(
            |k| k.member_id == member_id && (task_id.is_none() || k.task_id == task_id),
            reason,
            false,
            false,
        )
    }

    /// Synchronous non-blocking fence strictly scoped to `project_id` — NEVER interrupts an
    /// unrelated project's desktop hold!
    pub fn fence_project(self: &Arc<Self>, project_id: i64, reason: &str) -> DesktopRevocation {
        self.fence_matching(|k| k.project_id == project_id, reason, false, false)
    }

    /// Synchronous non-blocking fence for one specific `(member_id, run_gen)`.
    pub fn fence_run(self: &Arc<Self>, member_id: i64, run_gen: i64, reason: &str) -> DesktopRevocation {
        self.fence_matching(|k| k.member_id == member_id && k.run_gen == run_gen, reason, false, false)
    }

    /// Synchronous non-blocking fence when `computer_use` changes away from `ConsensFlow`.
    pub fn fence_capability_change(self: &Arc<Self>, reason: &str) -> DesktopRevocation {
        self.fence_matching(|_| true, reason, true, false)
    }

    /// Synchronous non-blocking fence when the interactive OS session becomes locked, disconnected,
    /// or headless (`[BCU-09]`, Blocker #10): cancels any active worker, cleans retiring state dir,
    /// drops OS lock, disarms supervision, bumps epoch + revision, and requires a fresh `Arm`.
    pub fn fence_session_lost(self: &Arc<Self>, reason: &str) -> DesktopRevocation {
        self.fence_matching(|_| true, reason, true, false)
    }

    /// Synchronous non-blocking fence closing all admissions on host shutdown.
    pub fn fence_shutdown(self: &Arc<Self>) -> DesktopRevocation {
        self.fence_matching(|_| true, "host shutting down", true, true)
    }

    fn fence_matching(
        self: &Arc<Self>,
        matches: impl Fn(&HolderKey) -> bool,
        reason: &str,
        disarm_supervision: bool,
        mark_shutting_down: bool,
    ) -> DesktopRevocation {
        let Ok(mut guard) = self.inner.lock() else {
            return DesktopRevocation::done(false);
        };
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();

        let mut changed = false;
        if mark_shutting_down && !guard.shutting_down {
            guard.shutting_down = true;
            changed = true;
        }
        if disarm_supervision && (guard.armed || guard.supervising_conn_id.is_some()) {
            guard.armed = false;
            guard.supervising_conn_id = None;
            guard.supervise_expires_at_tick_ms = None;
            guard.bump_epoch();
            changed = true;
        }

        // Remove only matching queued waiters (preserving unrelated projects/members in FIFO order).
        let mut retained = VecDeque::with_capacity(guard.queue.len());
        while let Some(req) = guard.queue.pop_front() {
            if matches(&req.holder_key) {
                let _ = req.tx.send(Err(LeaseError::Revoked));
                changed = true;
            } else {
                retained.push_back(req);
            }
        }
        guard.queue = retained;

        // If already in CleanupFailed for a matching holder, report unconfirmed cleanup (`false`).
        if guard.cleanup_pending {
            let affected = guard.cleanup_failed_holder.as_ref().is_none_or(&matches);
            if changed {
                guard.bump_revision();
                guard.sync_state();
                let (snap, _) = make_snapshot_with_probe(&mut guard);
                let _ = self.events.send(snap);
            }
            return DesktopRevocation::done(!affected);
        }

        let active_matches = guard.active.as_ref().is_some_and(|a| matches(&a.holder_key));
        let pending = if active_matches {
            changed = true;
            let p = begin_stop_active(&mut guard, reason);
            if p.is_none() && guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down {
                promote_next(&mut guard, now_wall, now_tick);
            }
            p
        } else {
            if disarm_supervision && changed && guard.active.is_none() {
                guard.detail = Some(reason.to_owned());
            }
            None
        };

        if changed {
            guard.bump_revision();
            guard.sync_state();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
        }

        match pending {
            Some(p) => DesktopRevocation {
                inner: RevocationState::Pending { mgr: Arc::clone(self), op_id: p.op_id, finished_rx: p.finished_rx },
            },
            None => DesktopRevocation::done(!guard.cleanup_pending),
        }
    }

    /// Revokes the active lease ONLY IF it still matches `(lease_id, lease_generation)` (used when
    /// a `DesktopRun` response could not be delivered to a disconnected caller so an unobserved
    /// hold never lingers, without touching any successor lease — `[BCU-09]`, Blocker #7).
    pub async fn revoke_unobserved_lease(
        self: &Arc<Self>,
        lease_id: &str,
        lease_generation: u64,
        reason: &str,
    ) -> bool {
        let rev = {
            let Ok(mut guard) = self.inner.lock() else {
                return false;
            };
            let now_wall = self.wall_clock.now_ms();
            let now_tick = self.ticks.now_tick_ms();
            let matches =
                guard.active.as_ref().is_some_and(|a| a.lease_id == lease_id && a.lease_generation == lease_generation);
            if !matches {
                return !guard.cleanup_pending;
            }
            let pending = begin_stop_active(&mut guard, reason);
            if pending.is_none() && guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down
            {
                promote_next(&mut guard, now_wall, now_tick);
            }
            guard.bump_revision();
            guard.sync_state();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            match pending {
                Some(p) => DesktopRevocation {
                    inner: RevocationState::Pending {
                        mgr: Arc::clone(self),
                        op_id: p.op_id,
                        finished_rx: p.finished_rx,
                    },
                },
                None => DesktopRevocation::done(!guard.cleanup_pending),
            }
        };
        rev.wait().await
    }

    /// Releases ONLY `holder_key`'s own active lease (`DesktopDone`), safely no-oping if another
    /// holder owns the lease. Awaits teardown if an op of `holder_key` is still active, drops the
    /// OS lock, promotes the next valid waiter, and returns the current snapshot.
    pub async fn release_for_holder(self: &Arc<Self>, holder_key: &HolderKey) -> DesktopLeaseSnapshot {
        let rev = {
            let Ok(mut guard) = self.inner.lock() else {
                return poisoned_snapshot();
            };
            let now_wall = self.wall_clock.now_ms();
            let now_tick = self.ticks.now_tick_ms();
            let (mut changed, _) = reap_expired(&mut guard, now_wall, now_tick);

            // Drop only caller's own queued waiters (never another holder's).
            let mut retained = VecDeque::with_capacity(guard.queue.len());
            while let Some(req) = guard.queue.pop_front() {
                if &req.holder_key == holder_key {
                    let _ = req.tx.send(Err(LeaseError::Revoked));
                    changed = true;
                } else {
                    retained.push_back(req);
                }
            }
            guard.queue = retained;

            let owns_active = guard.active.as_ref().is_some_and(|a| &a.holder_key == holder_key);
            let pending = if owns_active {
                changed = true;
                let p = begin_stop_active(&mut guard, "released by holder");
                if p.is_none() && guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down {
                    promote_next(&mut guard, now_wall, now_tick);
                }
                p
            } else {
                None
            };

            if changed {
                guard.bump_revision();
                guard.sync_state();
                let (snap, _) = make_snapshot_with_probe(&mut guard);
                let _ = self.events.send(snap);
            }

            match pending {
                Some(p) => Some(DesktopRevocation {
                    inner: RevocationState::Pending {
                        mgr: Arc::clone(self),
                        op_id: p.op_id,
                        finished_rx: p.finished_rx,
                    },
                }),
                None => None,
            }
        };

        if let Some(rev) = rev {
            let _ = rev.wait().await;
        }
        self.snapshot()
    }

    /// Acquires or reuses the exclusive desktop lease AND reserves the single in-flight operation
    /// slot for `req`.
    ///
    /// - If idle: acquires the OS physical session lock (`try_lock()`) and creates an `ActiveLease`
    ///   in `Held` with the op slot reserved.
    /// - If already held by the **same holder**: serializes strictly one in-flight op via a bounded
    ///   same-holder queue with cancelled-waiter cleanup.
    /// - If held by **another holder**: enters the bounded FIFO cross-holder admission queue
    ///   (`config.queue_wait`) with immediate Drop cleanup on waiter cancellation.
    pub async fn acquire_op_slot(self: &Arc<Self>, req: LeaseAcquireRequest) -> Result<LeaseOpSlot, LeaseError> {
        let ttl = req.ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS).clamp(100, 300_000);
        let holder_key = req.holder_key();

        enum AcquirePath {
            Immediate(LeaseOpSlot),
            SameHolderWait {
                lease_id: String,
                lease_generation: u64,
                controller_epoch: u64,
                waiter_id: u64,
                rx: oneshot::Receiver<Result<u64, LeaseError>>,
            },
            CrossHolderWait {
                waiter_id: u64,
                rx: oneshot::Receiver<Result<PromotedLease, LeaseError>>,
            },
        }

        let path = {
            let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
            let now_wall = self.wall_clock.now_ms();
            let now_tick = self.ticks.now_tick_ms();
            let (reaped, _) = reap_expired(&mut guard, now_wall, now_tick);
            if reaped {
                let (snap, _) = make_snapshot_with_probe(&mut guard);
                let _ = self.events.send(snap);
            }
            if guard.shutting_down {
                return Err(LeaseError::ShuttingDown);
            }
            if guard.cleanup_pending {
                return Err(LeaseError::CleanupPending);
            }
            if guard.stop_latched {
                return Err(LeaseError::StopLatched);
            }
            if !guard.armed {
                return Err(LeaseError::NotArmed);
            }
            if guard.stopped_turns.contains(&holder_key.turn_key()) {
                return Err(LeaseError::SameTurnStopped);
            }

            let host_id = if req.host_id.is_empty() { guard.host_id.clone() } else { req.host_id.clone() };
            let host_label = if req.host_label.is_empty() { guard.host_label.clone() } else { req.host_label.clone() };
            let session_label = req.session_label.clone().or_else(|| guard.session_label.clone());

            match guard.active.as_ref() {
                None => {
                    let meta = SessionLockMetadata {
                        host_id: host_id.clone(),
                        boot_id: guard.boot_id.clone(),
                        host_label: host_label.clone(),
                        pid: std::process::id(),
                        session_label: session_label.clone(),
                        project_slug: req.project_slug.clone(),
                        member: req.member.clone(),
                        acquired_at_ms: now_wall,
                    };
                    let os_guard = match guard.session_lock_for_use().try_acquire(&meta) {
                        Ok(g) => g,
                        Err(SessionLockAcquireError::ExternalBusy(owner)) => {
                            let (snap, _) = make_snapshot_with_probe(&mut guard);
                            let _ = self.events.send(snap);
                            return Err(LeaseError::ExternalBusy(owner));
                        }
                        Err(SessionLockAcquireError::Io(msg)) => {
                            return Err(LeaseError::Busy(format!("cannot acquire physical session lock: {msg}")));
                        }
                    };
                    let lease_id = Uuid::new_v4().to_string();
                    guard.lease_generation = guard.lease_generation.saturating_add(1);
                    let lease_generation = guard.lease_generation;
                    let slot_token = guard.next_token();
                    let controller_epoch = guard.controller_epoch;
                    guard.active = Some(ActiveLease {
                        lease_id: lease_id.clone(),
                        lease_generation,
                        holder_key: holder_key.clone(),
                        holder: DesktopLeaseHolder {
                            host_id,
                            host_label,
                            session_label,
                            project_id: req.project_id,
                            project_slug: req.project_slug,
                            member: req.member,
                            task_id: req.task_id,
                            action_mode: req.action_mode,
                            acquired_at_ms: now_wall,
                            expires_at_ms: now_wall.saturating_add(ttl),
                        },
                        expires_at_tick_ms: now_tick.saturating_add(ttl),
                        ttl_ms: ttl,
                        os_lock: Some(os_guard),
                        op_slot_reserved_by: Some(slot_token),
                        active_op: None,
                        stopping: false,
                        stop_detail: None,
                        same_holder_waiters: VecDeque::new(),
                    });
                    guard.detail = None;
                    guard.bump_revision();
                    guard.sync_state();
                    let (snap, _) = make_snapshot_with_probe(&mut guard);
                    let _ = self.events.send(snap);
                    AcquirePath::Immediate(LeaseOpSlot {
                        mgr: Arc::clone(self),
                        lease_id,
                        lease_generation,
                        controller_epoch,
                        holder_key: holder_key.clone(),
                        newly_acquired: true,
                        slot_token,
                        consumed: false,
                    })
                }
                Some(active) if active.holder_key == holder_key => {
                    if active.stopping {
                        return Err(LeaseError::Revoked);
                    }
                    let slot_free = active.active_op.is_none()
                        && active.op_slot_reserved_by.is_none()
                        && active.same_holder_waiters.is_empty();
                    let controller_epoch = guard.controller_epoch;
                    if slot_free {
                        let slot_token = guard.next_token();
                        let Some(active_mut) = guard.active.as_mut() else {
                            return Err(LeaseError::Revoked);
                        };
                        active_mut.op_slot_reserved_by = Some(slot_token);
                        active_mut.expires_at_tick_ms = now_tick.saturating_add(active_mut.ttl_ms);
                        active_mut.holder.expires_at_ms = now_wall.saturating_add(active_mut.ttl_ms);
                        let lease_id = active_mut.lease_id.clone();
                        let lease_generation = active_mut.lease_generation;
                        AcquirePath::Immediate(LeaseOpSlot {
                            mgr: Arc::clone(self),
                            lease_id,
                            lease_generation,
                            controller_epoch,
                            holder_key: holder_key.clone(),
                            newly_acquired: false,
                            slot_token,
                            consumed: false,
                        })
                    } else {
                        if active.same_holder_waiters.len() >= MAX_QUEUE_LEN {
                            return Err(LeaseError::Busy("too many concurrent desktop ops for this member".to_owned()));
                        }
                        let waiter_id = guard.next_waiter();
                        let (tx, rx) = oneshot::channel();
                        let Some(active_mut) = guard.active.as_mut() else {
                            return Err(LeaseError::Revoked);
                        };
                        let lease_id = active_mut.lease_id.clone();
                        let lease_generation = active_mut.lease_generation;
                        active_mut.same_holder_waiters.push_back(SameHolderWaiter { waiter_id, tx });
                        AcquirePath::SameHolderWait { lease_id, lease_generation, controller_epoch, waiter_id, rx }
                    }
                }
                Some(_) => {
                    if guard.queue.len() >= MAX_QUEUE_LEN {
                        return Err(LeaseError::Busy("desktop admission queue is full".to_owned()));
                    }
                    let waiter_id = guard.next_waiter();
                    let (tx, rx) = oneshot::channel();
                    guard.queue.push_back(QueuedRequest {
                        waiter_id,
                        host_id,
                        host_label,
                        session_label,
                        action_mode: req.action_mode,
                        holder_key: holder_key.clone(),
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
                    let (snap, _) = make_snapshot_with_probe(&mut guard);
                    let _ = self.events.send(snap);
                    AcquirePath::CrossHolderWait { waiter_id, rx }
                }
            }
        };

        match path {
            AcquirePath::Immediate(slot) => Ok(slot),
            AcquirePath::SameHolderWait { lease_id, lease_generation, controller_epoch, waiter_id, rx } => {
                struct SameWaiterGuard<'a> {
                    mgr: &'a DesktopLeaseManager,
                    lease_id: String,
                    waiter_id: u64,
                    rx: Option<oneshot::Receiver<Result<u64, LeaseError>>>,
                }
                impl Drop for SameWaiterGuard<'_> {
                    fn drop(&mut self) {
                        let Some(mut rx) = self.rx.take() else {
                            return;
                        };
                        if !self.mgr.cancel_same_holder_waiter(&self.lease_id, self.waiter_id) {
                            if let Ok(Ok(slot_token)) = rx.try_recv() {
                                self.mgr.release_reserved_slot(&self.lease_id, slot_token, false);
                            }
                        }
                    }
                }

                let mut wguard = SameWaiterGuard { mgr: self, lease_id: lease_id.clone(), waiter_id, rx: Some(rx) };
                let waited = match wguard.rx.as_mut() {
                    Some(rx) => tokio::time::timeout(self.config.queue_wait, rx).await,
                    None => return Err(LeaseError::Revoked),
                };
                match waited {
                    Ok(Ok(Ok(slot_token))) => {
                        wguard.rx = None;
                        Ok(LeaseOpSlot {
                            mgr: Arc::clone(self),
                            lease_id,
                            lease_generation,
                            controller_epoch,
                            holder_key,
                            newly_acquired: false,
                            slot_token,
                            consumed: false,
                        })
                    }
                    Ok(Ok(Err(err))) => {
                        wguard.rx = None;
                        Err(err)
                    }
                    Ok(Err(_)) => {
                        wguard.rx = None;
                        Err(LeaseError::Revoked)
                    }
                    Err(_) => {
                        // Drop guard cleans up waiter (or releases slot if raced).
                        drop(wguard);
                        Err(LeaseError::Busy("timed out waiting for active desktop operation to finish".to_owned()))
                    }
                }
            }
            AcquirePath::CrossHolderWait { waiter_id, rx } => {
                struct CrossWaiterGuard<'a> {
                    mgr: &'a DesktopLeaseManager,
                    waiter_id: u64,
                    rx: Option<oneshot::Receiver<Result<PromotedLease, LeaseError>>>,
                }
                impl Drop for CrossWaiterGuard<'_> {
                    fn drop(&mut self) {
                        let Some(mut rx) = self.rx.take() else {
                            return;
                        };
                        if !self.mgr.cancel_queued_waiter(self.waiter_id) {
                            if let Ok(Ok(promoted)) = rx.try_recv() {
                                self.mgr.release_reserved_slot(&promoted.lease_id, promoted.slot_token, true);
                            }
                        }
                    }
                }

                let mut wguard = CrossWaiterGuard { mgr: self, waiter_id, rx: Some(rx) };
                let waited = match wguard.rx.as_mut() {
                    Some(rx) => tokio::time::timeout(self.config.queue_wait, rx).await,
                    None => return Err(LeaseError::Revoked),
                };
                match waited {
                    Ok(Ok(Ok(promoted))) => {
                        wguard.rx = None;
                        Ok(LeaseOpSlot {
                            mgr: Arc::clone(self),
                            lease_id: promoted.lease_id,
                            lease_generation: promoted.lease_generation,
                            controller_epoch: promoted.controller_epoch,
                            holder_key,
                            newly_acquired: true,
                            slot_token: promoted.slot_token,
                            consumed: false,
                        })
                    }
                    Ok(Ok(Err(err))) => {
                        wguard.rx = None;
                        Err(err)
                    }
                    Ok(Err(_)) => {
                        wguard.rx = None;
                        Err(LeaseError::Revoked)
                    }
                    Err(_) => {
                        drop(wguard);
                        Err(LeaseError::Busy("timed out waiting in desktop admission queue".to_owned()))
                    }
                }
            }
        }
    }

    /// Transitions a reserved [`LeaseOpSlot`] atomically from `Held -> Running`, verifying supervision,
    /// epoch, stop-latch, same-turn stop, and monotonic deadlines right before adapter dispatch.
    pub fn begin_op(
        &self,
        mut slot: LeaseOpSlot,
        action_mode: &str,
        mutating: bool,
    ) -> Result<ActiveOpPermit, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        let (reaped, _) = reap_expired(&mut guard, now_wall, now_tick);
        if reaped {
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
        }
        // Mark consumed right before returning or succeeding (if we fail here, clean up the slot
        // inside this same lock acquisition!).
        slot.consumed = true;
        let cleanup_slot_on_err = |guard: &mut Inner, lease_id: &str, token: u64, release_if_new: bool| {
            release_reserved_slot_locked(guard, lease_id, token, release_if_new, now_wall, now_tick, &self.events);
        };

        if guard.shutting_down {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::ShuttingDown);
        }
        if guard.cleanup_pending {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::CleanupPending);
        }
        if guard.stop_latched {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::StopLatched);
        }
        if !guard.armed {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::NotArmed);
        }
        if guard.controller_epoch != slot.controller_epoch {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::Revoked);
        }
        if guard.stopped_turns.contains(&slot.holder_key.turn_key()) {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::SameTurnStopped);
        }

        let host_id = guard.host_id.clone();
        let boot_id = guard.boot_id.clone();
        let host_label = guard.host_label.clone();

        let valid = guard.active.as_ref().is_some_and(|a| {
            a.lease_id == slot.lease_id
                && a.op_slot_reserved_by == Some(slot.slot_token)
                && !a.stopping
                && a.active_op.is_none()
        });
        if !valid {
            cleanup_slot_on_err(&mut guard, &slot.lease_id, slot.slot_token, slot.newly_acquired);
            return Err(LeaseError::Revoked);
        }

        let op_id = Uuid::new_v4().to_string();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let spawn_gate = Arc::new(SpawnGate::new());
        let (finished_tx, finished_rx) = watch::channel(None);

        let (lease_generation, session_label, active_host_id, active_host_label) = {
            let Some(active) = guard.active.as_mut() else {
                return Err(LeaseError::Revoked);
            };
            active.op_slot_reserved_by = None;
            active.holder.action_mode = Some(action_mode.to_owned());
            active.expires_at_tick_ms = now_tick.saturating_add(active.ttl_ms);
            active.holder.expires_at_ms = now_wall.saturating_add(active.ttl_ms);
            active.active_op = Some(RunningOp {
                op_id: op_id.clone(),
                mutating,
                cancel_tx,
                spawn_gate: Arc::clone(&spawn_gate),
                finished_tx,
                finished_rx,
            });
            (
                active.lease_generation,
                active.holder.session_label.clone(),
                active.holder.host_id.clone(),
                active.holder.host_label.clone(),
            )
        };
        guard.detail = Some(format!("running {action_mode}"));
        guard.bump_revision();
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap);

        Ok(ActiveOpPermit {
            lease_id: slot.lease_id.clone(),
            lease_generation,
            operation_id: op_id,
            host_id: if active_host_id.is_empty() { host_id } else { active_host_id },
            host_label: if active_host_label.is_empty() { host_label } else { active_host_label },
            boot_id,
            session_label,
            cancel: cancel_rx,
            spawn_gate,
            deadline: Instant::now() + self.config.op_timeout,
        })
    }

    /// Completes an in-flight operation started via [`Self::begin_op`].
    ///
    /// - If `outcome` is [`CleanupOutcome::CleanupPending`]: enters `CleanupFailed` (`cleanup_pending = true`)
    ///   and keeps the OS lock held until reconciled.
    /// - If the lease was `Stopping` while the op ran and `outcome` is [`CleanupOutcome::Clean`]:
    ///   finalizes teardown, drops the OS lock ONLY NOW, transitions to `StoppedLatched` / `Idle`
    ///   (or promotes next valid waiter if still armed and not stopped/shutting down), and signals
    ///   all teardown waiters!
    /// - Otherwise (`Running -> Held`): refreshes idle TTL from completion time, wakes the next
    ///   same-holder waiter (if any), and broadcasts `Held`.
    ///
    /// Returns `true` if the operation was cancelled/revoked during execution.
    pub fn complete_op(&self, lease_id: &str, op_id: &str, outcome: CleanupOutcome) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return true;
        };
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();

        // If cleanup already failed earlier (e.g. teardown timed out before a hung worker exited),
        // stay in CleanupFailed until explicit reconciliation!
        if guard.cleanup_pending {
            return true;
        }

        let matches = guard
            .active
            .as_ref()
            .is_some_and(|a| a.lease_id == lease_id && a.active_op.as_ref().is_some_and(|op| op.op_id == op_id));
        if !matches {
            return true;
        }

        let finished_tx = {
            let Some(active) = guard.active.as_mut() else {
                return true;
            };
            let Some(op) = active.active_op.take() else {
                return true;
            };
            op.finished_tx
        };

        let was_stopping = guard.active.as_ref().is_some_and(|a| a.stopping);

        if let CleanupOutcome::CleanupPending(reason) = outcome {
            guard.enter_cleanup_failed(reason.clone());
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            let _ = finished_tx.send(Some(CleanupOutcome::CleanupPending(reason)));
            return true;
        }

        if was_stopping {
            // Teardown confirmed cleanly: clean retiring generation state dir BEFORE dropping OS
            // lock and BEFORE promoting the next waiter (`[BCU-09]`, Blocker #11).
            let stop_detail = guard.active.as_ref().and_then(|a| a.stop_detail.clone());
            if let Err(reason) = guard.retire_active() {
                let (snap, _) = make_snapshot_with_probe(&mut guard);
                let _ = self.events.send(snap);
                let _ = finished_tx.send(Some(CleanupOutcome::CleanupPending(reason)));
                return true;
            }
            if guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down {
                promote_next(&mut guard, now_wall, now_tick);
            }
            if guard.active.is_none() {
                guard.detail =
                    stop_detail.or_else(
                        || {
                            if guard.stop_latched {
                                Some("stopped by person".to_owned())
                            } else {
                                None
                            }
                        },
                    );
            } else {
                guard.detail = None;
            }
            guard.bump_revision();
            guard.sync_state();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            let _ = finished_tx.send(Some(CleanupOutcome::Clean));
            return true;
        }

        // Normal completion: `Running -> Held`, reset idle TTL, wake next same-holder waiter.
        if let Some(active) = guard.active.as_mut() {
            active.expires_at_tick_ms = now_tick.saturating_add(active.ttl_ms);
            active.holder.expires_at_ms = now_wall.saturating_add(active.ttl_ms);
        }
        guard.detail = None;
        wake_next_same_holder_waiter(&mut guard);
        guard.bump_revision();
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap);
        let _ = finished_tx.send(Some(CleanupOutcome::Clean));
        false
    }

    /// Cancels an in-flight op whose per-op deadline expired or whose caller dropped mid-op,
    /// revoking its lease and awaiting worker exit confirmation up to `teardown_timeout`.
    pub async fn revoke_op(self: &Arc<Self>, lease_id: &str, op_id: &str, reason: &str) -> bool {
        let rev = {
            let Ok(mut guard) = self.inner.lock() else {
                return false;
            };
            let matches = guard
                .active
                .as_ref()
                .is_some_and(|a| a.lease_id == lease_id && a.active_op.as_ref().is_some_and(|op| op.op_id == op_id));
            if !matches {
                return !guard.cleanup_pending;
            }
            let pending = begin_stop_active(&mut guard, reason);
            guard.bump_revision();
            guard.sync_state();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            match pending {
                Some(p) => DesktopRevocation {
                    inner: RevocationState::Pending {
                        mgr: Arc::clone(self),
                        op_id: p.op_id,
                        finished_rx: p.finished_rx,
                    },
                },
                None => DesktopRevocation::done(!guard.cleanup_pending),
            }
        };
        rev.wait().await
    }

    /// Acquires the host's exclusive desktop lease directly (low-level helper; prefers
    /// [`Self::acquire_op_slot`] + [`Self::begin_op`] + [`Self::complete_op`] for full op lifecycle).
    pub async fn acquire(
        self: &Arc<Self>,
        req: LeaseAcquireRequest,
    ) -> Result<(String, DesktopLeaseSnapshot), LeaseError> {
        let mut slot = self.acquire_op_slot(req).await?;
        let lease_id = slot.lease_id.clone();
        // Release only the op-slot reservation while keeping the lease itself in `Held`.
        slot.consumed = true;
        self.release_reserved_slot(&lease_id, slot.slot_token, false);
        Ok((lease_id, self.snapshot()))
    }

    /// Releases an active lease by its private `lease_id` (only when no op is running; for running
    /// ops use [`Self::release_for_holder`] or [`Self::revoke_op`]).
    pub fn release(&self, lease_id: &str) -> Result<DesktopLeaseSnapshot, LeaseError> {
        let mut guard = self.inner.lock().map_err(|_| LeaseError::Poisoned)?;
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        let (reaped, _) = reap_expired(&mut guard, now_wall, now_tick);
        let matches = guard.active.as_ref().is_some_and(|a| a.lease_id == lease_id);
        if !matches {
            if reaped {
                let (snap, _) = make_snapshot_with_probe(&mut guard);
                let _ = self.events.send(snap);
            }
            return Err(LeaseError::UnknownLease(lease_id.to_owned()));
        }
        if guard.active.as_ref().is_some_and(|a| a.active_op.is_some()) {
            return Err(LeaseError::Stopping);
        }
        if guard.retire_active().is_err() {
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            return Err(LeaseError::CleanupPending);
        }
        if guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down {
            promote_next(&mut guard, now_wall, now_tick);
        }
        guard.bump_revision();
        guard.sync_state();
        let (snap, _) = make_snapshot_with_probe(&mut guard);
        let _ = self.events.send(snap.clone());
        Ok(snap)
    }

    /// Expires stale supervision renewals and idle/active leases, triggering the EXACT SAME
    /// cancellation + teardown confirmation + OS-lock-release path as revocation/Stop, and
    /// broadcasts `ExternalBusy` <-> `Idle`/`StoppedLatched` transitions cleanly (`[BCU-09]`,
    /// Blocker #5).
    pub async fn expire_stale(self: &Arc<Self>) -> Option<DesktopLeaseSnapshot> {
        let (changed, pending) = {
            let Ok(mut guard) = self.inner.lock() else {
                return None;
            };
            let (reaped, mut pending) = reap_expired(&mut guard, self.wall_clock.now_ms(), self.ticks.now_tick_ms());
            let (snap, external_changed) = make_snapshot_with_probe(&mut guard);
            let changed = reaped || external_changed;
            if changed {
                let _ = self.events.send(snap);
            }
            // If an earlier synchronous `snapshot()` already initiated Stopping for a running op,
            // make sure the reaper still awaits teardown and enforces `teardown_timeout`.
            if pending.is_none() {
                if let Some(active) = guard.active.as_ref().filter(|a| a.stopping) {
                    if let Some(op) = active.active_op.as_ref() {
                        pending = Some(PendingOpRef { op_id: op.op_id.clone(), finished_rx: op.finished_rx.clone() });
                    }
                }
            }
            (changed, pending)
        };

        if let Some(p) = pending {
            let _ = self.await_teardown_completion(&p.op_id, p.finished_rx).await;
            return Some(self.snapshot());
        }
        changed.then(|| self.snapshot())
    }

    async fn await_teardown_completion(
        &self,
        op_id: &str,
        mut finished_rx: watch::Receiver<Option<CleanupOutcome>>,
    ) -> bool {
        let waited = tokio::time::timeout(self.config.teardown_timeout, finished_rx.wait_for(|v| v.is_some())).await;
        match waited {
            Ok(Ok(val)) => matches!(val.as_ref(), Some(CleanupOutcome::Clean)),
            Ok(Err(_)) => {
                // Sender dropped without sending Clean -> fail closed to CleanupFailed!
                self.mark_teardown_failed_if_still_pending(
                    op_id,
                    "desktop worker task ended unexpectedly without confirming cleanup",
                );
                false
            }
            Err(_) => {
                // Teardown budget elapsed while child still hung -> fail closed to CleanupFailed!
                self.mark_teardown_failed_if_still_pending(
                    op_id,
                    "desktop worker did not exit within teardown deadline; reconcile required",
                );
                false
            }
        }
    }

    fn mark_teardown_failed_if_still_pending(&self, op_id: &str, reason: &str) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let still_running =
            guard.active.as_ref().is_some_and(|a| a.active_op.as_ref().is_some_and(|op| op.op_id == op_id));
        if still_running {
            guard.enter_cleanup_failed(reason.to_owned());
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
        }
    }

    fn cancel_queued_waiter(&self, waiter_id: u64) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(pos) = guard.queue.iter().position(|q| q.waiter_id == waiter_id) {
            guard.queue.remove(pos);
            guard.bump_revision();
            let (snap, _) = make_snapshot_with_probe(&mut guard);
            let _ = self.events.send(snap);
            true
        } else {
            false
        }
    }

    fn cancel_same_holder_waiter(&self, lease_id: &str, waiter_id: u64) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if let Some(active) = guard.active.as_mut().filter(|a| a.lease_id == lease_id) {
            if let Some(pos) = active.same_holder_waiters.iter().position(|w| w.waiter_id == waiter_id) {
                active.same_holder_waiters.remove(pos);
                return true;
            }
        }
        false
    }

    fn release_reserved_slot(&self, lease_id: &str, slot_token: u64, release_lease: bool) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let now_wall = self.wall_clock.now_ms();
        let now_tick = self.ticks.now_tick_ms();
        release_reserved_slot_locked(&mut guard, lease_id, slot_token, release_lease, now_wall, now_tick, &self.events);
    }
}

fn release_reserved_slot_locked(
    guard: &mut Inner,
    lease_id: &str,
    slot_token: u64,
    release_lease: bool,
    now_wall: u64,
    now_tick: u64,
    events: &broadcast::Sender<DesktopLeaseSnapshot>,
) {
    let matches =
        guard.active.as_ref().is_some_and(|a| a.lease_id == lease_id && a.op_slot_reserved_by == Some(slot_token));
    if !matches {
        return;
    }
    if release_lease && guard.active.as_ref().is_some_and(|a| a.active_op.is_none() && !a.stopping) {
        if guard.retire_active().is_ok() {
            if guard.armed && !guard.stop_latched && !guard.cleanup_pending && !guard.shutting_down {
                promote_next(guard, now_wall, now_tick);
            }
            guard.bump_revision();
            guard.sync_state();
        }
        let (snap, _) = make_snapshot_with_probe(guard);
        let _ = events.send(snap);
    } else {
        if let Some(active) = guard.active.as_mut() {
            active.op_slot_reserved_by = None;
        }
        wake_next_same_holder_waiter(guard);
    }
}

fn wake_next_same_holder_waiter(guard: &mut Inner) {
    let can_wake = guard.active.as_ref().is_some_and(|a| {
        !a.stopping && a.active_op.is_none() && a.op_slot_reserved_by.is_none() && !a.same_holder_waiters.is_empty()
    });
    if !can_wake {
        return;
    }
    loop {
        let waiter = guard.active.as_mut().and_then(|a| a.same_holder_waiters.pop_front());
        let Some(waiter) = waiter else {
            return;
        };
        let token = guard.next_token();
        if let Some(active) = guard.active.as_mut() {
            active.op_slot_reserved_by = Some(token);
        }
        if waiter.tx.send(Ok(token)).is_ok() {
            return;
        }
        if let Some(active) = guard.active.as_mut() {
            active.op_slot_reserved_by = None;
        }
    }
}

fn begin_stop_active(guard: &mut Inner, reason: &str) -> Option<PendingOpRef> {
    let active = guard.active.as_mut()?;
    while let Some(w) = active.same_holder_waiters.pop_front() {
        let _ = w.tx.send(Err(LeaseError::Revoked));
    }
    if let Some(op) = active.active_op.as_ref() {
        active.stopping = true;
        active.stop_detail = Some(reason.to_owned());
        guard.detail = Some(format!("stopping desktop action: {reason}"));
        let _ = op.spawn_gate.cancel(&op.cancel_tx);
        Some(PendingOpRef { op_id: op.op_id.clone(), finished_rx: op.finished_rx.clone() })
    } else {
        // No op running: clean retiring generation state dir BEFORE dropping OS lock (`[BCU-09]`, Blocker #11).
        if guard.retire_active().is_ok() {
            guard.detail = Some(reason.to_owned());
        }
        None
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

fn reap_expired(inner: &mut Inner, now_wall: u64, now_tick: u64) -> (bool, Option<PendingOpRef>) {
    let mut changed = false;
    let mut pending = None;

    if inner.armed && inner.supervise_expires_at_tick_ms.is_some_and(|deadline| now_tick >= deadline) {
        inner.armed = false;
        inner.supervising_conn_id = None;
        inner.supervise_expires_at_tick_ms = None;
        inner.reject_all_queued(|| LeaseError::Revoked);
        inner.bump_epoch();
        inner.bump_revision();
        pending = begin_stop_active(inner, "supervision renewal deadline expired");
        if inner.active.is_none() && !inner.cleanup_pending {
            inner.detail = Some("supervision renewal deadline expired".to_owned());
        }
        inner.sync_state();
        changed = true;
    }

    let lease_expired = inner.active.as_ref().is_some_and(|a| !a.stopping && now_tick >= a.expires_at_tick_ms);
    if lease_expired {
        let p = begin_stop_active(inner, "desktop lease TTL expired");
        if p.is_none() && inner.armed && !inner.stop_latched && !inner.cleanup_pending && !inner.shutting_down {
            promote_next(inner, now_wall, now_tick);
        }
        if pending.is_none() {
            pending = p;
        }
        inner.bump_revision();
        inner.sync_state();
        changed = true;
    }

    (changed, pending)
}

fn promote_next(inner: &mut Inner, now_wall: u64, now_tick: u64) {
    while let Some(next) = inner.queue.pop_front() {
        if next.tx.is_closed() {
            continue;
        }
        if inner.stopped_turns.contains(&next.holder_key.turn_key()) {
            let _ = next.tx.send(Err(LeaseError::SameTurnStopped));
            continue;
        }
        let meta = SessionLockMetadata {
            host_id: next.host_id.clone(),
            boot_id: inner.boot_id.clone(),
            host_label: next.host_label.clone(),
            pid: std::process::id(),
            session_label: next.session_label.clone(),
            project_slug: next.waiter.project_slug.clone(),
            member: next.waiter.member.clone(),
            acquired_at_ms: now_wall,
        };
        let os_guard = match inner.session_lock_for_use().try_acquire(&meta) {
            Ok(g) => g,
            Err(SessionLockAcquireError::ExternalBusy(owner)) => {
                let _ = next.tx.send(Err(LeaseError::ExternalBusy(owner)));
                return;
            }
            Err(SessionLockAcquireError::Io(msg)) => {
                let _ = next.tx.send(Err(LeaseError::Busy(format!("cannot acquire physical session lock: {msg}"))));
                return;
            }
        };

        let lease_id = Uuid::new_v4().to_string();
        inner.lease_generation = inner.lease_generation.saturating_add(1);
        let lease_generation = inner.lease_generation;
        let slot_token = inner.next_token();
        let controller_epoch = inner.controller_epoch;
        inner.active = Some(ActiveLease {
            lease_id: lease_id.clone(),
            lease_generation,
            holder_key: next.holder_key,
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
            ttl_ms: next.ttl_ms,
            os_lock: Some(os_guard),
            op_slot_reserved_by: Some(slot_token),
            active_op: None,
            stopping: false,
            stop_detail: None,
            same_holder_waiters: VecDeque::new(),
        });
        inner.sync_state();
        if next.tx.send(Ok(PromotedLease { lease_id, lease_generation, controller_epoch, slot_token })).is_ok() {
            return;
        }
        // Receiver dropped between `is_closed()` and `send`: clean retiring gen, drop OS lock, try next waiter.
        if inner.retire_active().is_err() {
            return;
        }
    }
}

fn make_snapshot_with_probe(inner: &mut Inner) -> (DesktopLeaseSnapshot, bool) {
    inner.sync_state();
    let mut external_changed = false;
    let mut snap = DesktopLeaseSnapshot {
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
    };

    // Never bypass Stopping, CleanupFailed, Held, or Running. When this host has no local active
    // lease (Idle OR StoppedLatched), probe the OS physical session lock so another CF home
    // holding the desktop is ALWAYS reported as ExternalBusy, and once it releases, snapshot()
    // refreshes cleanly back to Idle / StoppedLatched and broadcasts (`[BCU-09]`, Blocker #5).
    if !inner.cleanup_pending && inner.active.is_none() {
        match inner.session_lock_for_use().probe() {
            SessionLockProbe::Free => {
                if inner.last_external_busy.take().is_some() {
                    inner.bump_revision();
                    snap.state_revision = inner.state_revision;
                    external_changed = true;
                }
            }
            SessionLockProbe::ExternalBusy(meta) => {
                snap.state = DesktopLeaseState::ExternalBusy;
                if let Some(m) = meta {
                    snap.detail = Some(format!("held by another host ({}, pid {})", m.host_label, m.pid));
                    snap.holder = Some(DesktopLeaseHolder {
                        host_id: m.host_id,
                        host_label: m.host_label,
                        session_label: m.session_label,
                        project_id: 0,
                        project_slug: m.project_slug,
                        member: m.member,
                        task_id: None,
                        action_mode: Some("external".to_owned()),
                        acquired_at_ms: m.acquired_at_ms,
                        expires_at_ms: 0,
                    });
                } else {
                    snap.detail = Some("held by another host (owner metadata unreadable)".to_owned());
                    snap.holder = None;
                }
                let observed = Some(snap.detail.clone());
                if inner.last_external_busy != observed {
                    inner.last_external_busy = observed;
                    inner.bump_revision();
                    snap.state_revision = inner.state_revision;
                    external_changed = true;
                }
            }
            SessionLockProbe::Unknown(err) => {
                snap.state = DesktopLeaseState::ExternalBusy;
                snap.detail = Some(format!("physical desktop session lock unavailable: {err}"));
                snap.holder = None;
                let observed = Some(snap.detail.clone());
                if inner.last_external_busy != observed {
                    inner.last_external_busy = observed;
                    inner.bump_revision();
                    snap.state_revision = inner.state_revision;
                    external_changed = true;
                }
            }
        }
    } else {
        inner.last_external_busy = None;
    }

    (snap, external_changed)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cf_base::time::ManualClock;

    use super::*;

    fn test_mgr(tmp: &tempfile::TempDir) -> Arc<DesktopLeaseManager> {
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 30_000,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_secs(5),
            teardown_timeout: Duration::from_millis(300),
            session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
        }));
        mgr.seed_identity("host-a", "boot-1", "Studio");
        mgr
    }

    #[allow(clippy::too_many_arguments)]
    fn req(
        project_id: i64,
        slug: &str,
        member_id: i64,
        member: &str,
        task_db_id: Option<i64>,
        task: Option<&str>,
        run_gen: i64,
        ttl_ms: Option<u64>,
    ) -> LeaseAcquireRequest {
        LeaseAcquireRequest {
            host_id: "host-a".into(),
            host_label: "Studio".into(),
            session_label: Some("Aqua".into()),
            project_id,
            project_incarnation: project_id as u64,
            project_slug: slug.into(),
            member_id,
            member: member.into(),
            task_db_id,
            task_id: task.map(str::to_owned),
            run_gen,
            turn_epoch: 0,
            action_mode: Some("semantic".into()),
            ttl_ms,
        }
    }

    #[tokio::test]
    async fn fifo_queue_promotes_next_waiter_on_release() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        let armed = mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        assert!(armed.armed && !armed.stop_latched);

        let (lease1, snap1) = mgr.acquire(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();
        assert_eq!(snap1.state, DesktopLeaseState::Held);
        assert_eq!(snap1.holder.as_ref().unwrap().task_id.as_deref(), Some("T-1"));
        assert!(snap1.queue.is_empty());

        let mgr2 = Arc::clone(&mgr);
        let waiter =
            tokio::spawn(
                async move { mgr2.acquire(req(2, "p2", 20, "w2", Some(2), Some("T-2"), 1, Some(10_000))).await },
            );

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
        mgr.release(&lease2).unwrap();
    }

    #[tokio::test]
    async fn same_holder_concurrent_ops_serialize_strictly_one_in_flight() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        let slot1 = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();
        let permit1 = mgr.begin_op(slot1, "listApps", false).unwrap();
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Running);

        // Second concurrent request from the SAME holder waits until op 1 completes.
        let mgr2 = Arc::clone(&mgr);
        let second = tokio::spawn(async move {
            let slot2 = mgr2.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await?;
            assert!(!slot2.newly_acquired, "same holder reuses existing lease");
            mgr2.begin_op(slot2, "listWindows", false)
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!second.is_finished(), "same-holder second op must serialize while op 1 is Running");
        assert!(mgr.snapshot().queue.is_empty(), "same-holder serialization stays off cross-project queue");

        // Completing op 1 transitions Running -> Held and wakes op 2.
        assert!(!mgr.complete_op(&permit1.lease_id, &permit1.operation_id, CleanupOutcome::Clean));
        let permit2 = second.await.unwrap().unwrap();
        assert_eq!(permit2.lease_id, permit1.lease_id);
        assert_ne!(permit2.operation_id, permit1.operation_id);
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Running);

        assert!(!mgr.complete_op(&permit2.lease_id, &permit2.operation_id, CleanupOutcome::Clean));
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Held);
    }

    #[tokio::test]
    async fn force_stop_latches_blocks_same_turn_reentry_and_shows_stopping_until_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        // Wrong host/boot identity is refused without mutating state.
        assert!(matches!(
            mgr.force_stop_async(Some("other"), Some("boot-1")).await,
            Err(LeaseError::IdentityMismatch(_))
        ));
        assert!(matches!(
            mgr.force_stop_async(Some("host-a"), Some("boot-old")).await,
            Err(LeaseError::IdentityMismatch(_))
        ));
        assert!(mgr.snapshot().armed);

        let slot1 = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 7, Some(10_000))).await.unwrap();
        let mut permit1 = mgr.begin_op(slot1, "invokeControl", true).unwrap();

        // Queue a second project behind it.
        let mgr_q = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move {
            mgr_q.acquire_op_slot(req(2, "p2", 20, "w2", Some(2), Some("T-2"), 1, Some(10_000))).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(mgr.snapshot().queue.len(), 1);

        // Trigger Stop while op 1 is still running.
        let mgr_stop = Arc::clone(&mgr);
        let stop_task = tokio::spawn(async move { mgr_stop.force_stop_async(Some("host-a"), Some("boot-1")).await });

        // Op 1 receives cancel signal immediately, and snapshot reports `Stopping` (NOT `Idle`)
        // while OS lock stays held until op 1 confirms exit.
        permit1.cancel.changed().await.unwrap();
        assert!(*permit1.cancel.borrow());
        let mid = mgr.snapshot();
        assert_eq!(mid.state, DesktopLeaseState::Stopping);
        assert!(mid.stop_latched && !mid.armed);
        assert!(matches!(waiter.await.unwrap(), Err(LeaseError::Revoked)));
        // Competing host still sees ExternalBusy while Stopping (OS lock NOT dropped yet!).
        let other_lock = DesktopSessionLock::at(tmp.path().join("desktop.lock"));
        assert!(matches!(other_lock.probe(), SessionLockProbe::ExternalBusy(Some(_))));
        // Re-arming is refused while still Stopping.
        assert!(matches!(mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)), Err(LeaseError::Stopping)));

        // Confirm op 1 exit -> OS lock released, state transitions to StoppedLatched, Stop acks completed=true.
        assert!(mgr.complete_op(&permit1.lease_id, &permit1.operation_id, CleanupOutcome::Clean));
        let (received, completed, cleared) = stop_task.await.unwrap().unwrap();
        assert!(received && completed);
        assert_eq!(cleared.state, DesktopLeaseState::StoppedLatched);
        assert!(cleared.stop_latched && !cleared.armed && !cleared.cleanup_pending);
        assert!(cleared.holder.is_none());
        assert_eq!(other_lock.probe(), SessionLockProbe::Free);

        // Stop-latched blocks re-acquisition until explicitly re-armed.
        assert!(matches!(
            mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 7, Some(10_000))).await,
            Err(LeaseError::StopLatched)
        ));

        // Even AFTER re-arm, the SAME stopped turn/run `(member 10, run_gen 7)` is blocked!
        mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        assert!(matches!(
            mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 7, Some(10_000))).await,
            Err(LeaseError::SameTurnStopped)
        ));

        // A NEW run `(member 10, run_gen 8)` OR another project CAN acquire after re-arm!
        let next = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 8, Some(10_000))).await.unwrap();
        next.abort(true);
    }

    #[tokio::test]
    async fn hanging_worker_enters_cleanup_failed_blocks_rearm_and_keeps_os_lock_until_reconciled() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("desktop.lock");
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 5_000,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_secs(5),
            teardown_timeout: Duration::from_millis(80),
            session_lock: Some(DesktopSessionLock::at(&lock_path)),
        }));
        mgr.seed_identity("host-a", "boot-1", "Studio");
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        let slot = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();
        let _hung_permit = mgr.begin_op(slot, "setText", true).unwrap();

        // Worker refuses to call complete_op -> force_stop hits teardown_timeout -> CleanupFailed!
        let (received, completed, snap) = mgr.force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
        assert!(received && !completed);
        assert_eq!(snap.state, DesktopLeaseState::CleanupFailed);
        assert!(snap.cleanup_pending);
        assert!(!snap.armed);

        // OS lock stays held until reconciled, and re-arming is refused with CleanupPending.
        assert!(matches!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::ExternalBusy(Some(_))));
        assert!(matches!(
            mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(3_000)),
            Err(LeaseError::CleanupPending)
        ));

        // Explicit reconciliation clears CleanupPending and releases the retained OS lock.
        assert!(mgr.reconcile_on_open(&Env::default(), Ok(())));
        let reconciled = mgr.snapshot();
        assert_eq!(reconciled.state, DesktopLeaseState::Idle);
        assert!(!reconciled.cleanup_pending);
        assert_eq!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::Free);
    }

    #[tokio::test]
    async fn two_home_os_lock_exclusion_reports_external_busy_and_clears_after_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let shared_lock = tmp.path().join("physical.lock");
        let host_a = Arc::new(DesktopLeaseManager::with_lock_path(&shared_lock));
        let host_b = Arc::new(DesktopLeaseManager::with_lock_path(&shared_lock));
        host_a.seed_identity("host-a", "boot-a", "Studio-A");
        host_b.seed_identity("host-b", "boot-b", "Studio-B");

        host_a.supervise_arm(1, Some("host-a"), Some("boot-a"), Some(5_000)).unwrap();
        host_b.supervise_arm(2, Some("host-b"), Some("boot-b"), Some(5_000)).unwrap();

        let (lease_a, _) = host_a.acquire(req(1, "alpha", 10, "w1", None, None, 1, Some(10_000))).await.unwrap();

        // Host B's snapshot reports ExternalBusy with verifiable owner metadata (never Idle!).
        let snap_b = host_b.snapshot();
        assert_eq!(snap_b.state, DesktopLeaseState::ExternalBusy);
        let ext_holder = snap_b.holder.expect("verifiable external holder metadata");
        assert_eq!(ext_holder.host_id, "host-a");
        assert_eq!(ext_holder.project_slug, "alpha");
        assert_eq!(ext_holder.member, "w1");

        // Host B refuses acquire with ExternalBusy.
        let err = host_b
            .acquire_op_slot(req(2, "beta", 20, "w2", None, None, 1, Some(10_000)))
            .await
            .err()
            .expect("host_b must be refused while host_a holds physical lock");
        assert!(matches!(err, LeaseError::ExternalBusy(Some(_))));

        // Once Host A releases cleanly, Host B sees Idle and can acquire.
        host_a.release(&lease_a).unwrap();
        assert_eq!(host_b.snapshot().state, DesktopLeaseState::Idle);
        let (lease_b, snap_b2) = host_b.acquire(req(2, "beta", 20, "w2", None, None, 1, Some(10_000))).await.unwrap();
        assert_eq!(snap_b2.state, DesktopLeaseState::Held);
        host_b.release(&lease_b).unwrap();
    }

    #[tokio::test]
    async fn supervision_renewal_silence_expiry_and_owner_disconnect_cancel_active_ops() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(1_000_000));
        let mgr = Arc::new(DesktopLeaseManager::with_clock_and_config(
            clock.clone(),
            DesktopLeaseConfig {
                min_supervise_ttl_ms: 1_000,
                max_supervise_ttl_ms: 5_000,
                queue_wait: Duration::from_secs(5),
                op_timeout: Duration::from_secs(5),
                teardown_timeout: Duration::from_millis(300),
                session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
            },
        ));
        mgr.seed_identity("host-a", "boot-1", "Studio");

        // Arming binds to conn 1, clamped to 1_000..=5_000 ms.
        let armed = mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(2_000)).unwrap();
        assert!(armed.armed);
        assert_eq!(armed.controller_epoch, 1);

        // Non-owner viewer cannot renew and disconnecting does NOT revoke.
        assert!(matches!(
            mgr.supervise_renew(2, Some("host-a"), Some("boot-1"), Some(2_000)),
            Err(LeaseError::NotSupervisingOwner)
        ));
        assert!(mgr.on_connection_closed(2).await.is_none());
        assert!(mgr.snapshot().armed);

        // Start a running op and renew supervision past original deadline.
        let slot = mgr.acquire_op_slot(req(1, "p1", 10, "w1", None, None, 1, Some(60_000))).await.unwrap();
        let mut permit = mgr.begin_op(slot, "inspectWindow", false).unwrap();
        clock.advance(1_500);
        mgr.supervise_renew(1, Some("host-a"), Some("boot-1"), Some(2_000)).unwrap();
        clock.advance(1_000);
        assert!(mgr.snapshot().armed);
        assert!(!*permit.cancel.borrow());

        // Silence past renewed deadline expires supervision and cancels the active op!
        clock.advance(1_500);
        let mgr_exp = Arc::clone(&mgr);
        let exp_task = tokio::spawn(async move { mgr_exp.expire_stale().await });
        permit.cancel.changed().await.unwrap();
        assert!(*permit.cancel.borrow());
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Stopping);
        assert!(mgr.complete_op(&permit.lease_id, &permit.operation_id, CleanupOutcome::Clean));
        let expired = exp_task.await.unwrap().unwrap();
        assert!(!expired.armed);
        assert_eq!(expired.state, DesktopLeaseState::Idle);
        assert_eq!(expired.controller_epoch, 2);

        // Re-arm and prove supervising owner disconnect cancels active op immediately.
        mgr.supervise_arm(7, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        let slot2 = mgr.acquire_op_slot(req(1, "p1", 10, "w1", None, None, 2, Some(60_000))).await.unwrap();
        let mut permit2 = mgr.begin_op(slot2, "listApps", false).unwrap();
        let mgr_dc = Arc::clone(&mgr);
        let dc_task = tokio::spawn(async move { mgr_dc.on_connection_closed(7).await });
        permit2.cancel.changed().await.unwrap();
        assert!(*permit2.cancel.borrow());
        assert!(mgr.complete_op(&permit2.lease_id, &permit2.operation_id, CleanupOutcome::Clean));
        let closed = dc_task.await.unwrap().unwrap();
        assert!(!closed.armed);
        assert_eq!(closed.state, DesktopLeaseState::Idle);
        assert_eq!(closed.detail.as_deref(), Some("supervising connection closed"));
    }

    #[tokio::test]
    async fn project_scoped_revocation_never_interrupts_unrelated_project() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        // Project B holds the desktop; Project A is queued behind it.
        let slot_b = mgr.acquire_op_slot(req(2, "proj-b", 20, "wb", None, None, 1, Some(10_000))).await.unwrap();
        let permit_b = mgr.begin_op(slot_b, "inspectWindow", false).unwrap();

        let mgr_a = Arc::clone(&mgr);
        let waiter_a = tokio::spawn(async move {
            mgr_a.acquire_op_slot(req(1, "proj-a", 10, "wa", None, None, 1, Some(10_000))).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(mgr.snapshot().queue.len(), 1);

        // Revoking Project A drops Project A's waiter WITHOUT touching Project B's running op!
        assert!(mgr.fence_project(1, "project A closed").wait().await);
        assert!(matches!(waiter_a.await.unwrap(), Err(LeaseError::Revoked)));
        assert!(!*permit_b.cancel.borrow(), "Project B must NOT be cancelled when Project A revokes");
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Running);
        assert_eq!(mgr.snapshot().holder.unwrap().project_slug, "proj-b");
        assert!(mgr.snapshot().queue.is_empty());

        // Now revoking Project B cancels Project B cleanly.
        let mut cancel_b = permit_b.cancel.clone();
        let mgr_rev = Arc::clone(&mgr);
        let rev_task = tokio::spawn(async move { mgr_rev.fence_project(2, "project B closed").wait().await });
        cancel_b.changed().await.unwrap();
        assert!(*cancel_b.borrow());
        assert!(mgr.complete_op(&permit_b.lease_id, &permit_b.operation_id, CleanupOutcome::Clean));
        assert!(rev_task.await.unwrap());
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Idle);
    }

    #[tokio::test]
    async fn cancelling_a_queued_waiter_removes_it_and_never_locks_out_later_acquires() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        let (lease1, _) = mgr.acquire(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();

        let mgr2 = Arc::clone(&mgr);
        let ghost = tokio::spawn(async move {
            mgr2.acquire(req(2, "p2", 20, "w2", Some(2), Some("T-ghost"), 1, Some(60_000))).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(mgr.snapshot().queue.len(), 1);

        ghost.abort();
        let _ = ghost.await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(mgr.snapshot().queue.is_empty(), "aborted waiter must be removed from queue");

        let released = mgr.release(&lease1).unwrap();
        assert!(released.holder.is_none());
        let (lease3, snap3) = mgr.acquire(req(3, "p3", 30, "w3", Some(3), Some("T-3"), 1, Some(10_000))).await.unwrap();
        assert_eq!(snap3.holder.unwrap().task_id.as_deref(), Some("T-3"));
        mgr.release(&lease3).unwrap();
    }

    #[tokio::test]
    async fn bounded_queue_wait_times_out_and_cleans_up_waiter() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 5_000,
            queue_wait: Duration::from_millis(60),
            op_timeout: Duration::from_secs(5),
            teardown_timeout: Duration::from_millis(200),
            session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
        }));
        mgr.seed_identity("host-a", "boot-1", "Studio");
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        let (lease1, _) = mgr.acquire(req(1, "p1", 10, "w1", None, None, 1, Some(10_000))).await.unwrap();
        let err = mgr
            .acquire_op_slot(req(2, "p2", 20, "w2", None, None, 1, Some(10_000)))
            .await
            .err()
            .expect("second holder must time out on bounded queue_wait");
        assert!(matches!(err, LeaseError::Busy(_)));
        assert!(mgr.snapshot().queue.is_empty(), "timed-out waiter must be removed from queue");
        mgr.release(&lease1).unwrap();
    }

    #[tokio::test]
    async fn poisoned_lock_fails_closed_with_cleanup_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);
        let mgr_poison = Arc::clone(&mgr);
        let _ = std::thread::spawn(move || {
            let _guard = mgr_poison.inner.lock().unwrap();
            panic!("intentional poison");
        })
        .join();

        let snap = mgr.snapshot();
        assert_eq!(snap.state, DesktopLeaseState::CleanupFailed);
        assert!(snap.cleanup_pending);
        assert!(matches!(mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(3_000)), Err(LeaseError::Poisoned)));
        assert!(matches!(
            mgr.acquire_op_slot(req(1, "p1", 10, "w1", None, None, 1, Some(5_000))).await,
            Err(LeaseError::Poisoned)
        ));
    }

    /// Blocker #4 regression: mandatory non-empty host/boot pins on `supervise_arm`,
    /// `supervise_renew`, and `force_stop`, AND refusal of silent supervision takeover from a
    /// different connection while armed or while a lease is `Held`/`Running`/`Stopping`.
    #[tokio::test]
    async fn mandatory_host_boot_pins_and_supervision_takeover_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_mgr(&tmp);

        // Missing or empty pins are rejected on supervise_arm without mutating state.
        for (h, b) in [
            (None, None),
            (Some("host-a"), None),
            (None, Some("boot-1")),
            (Some(""), Some("boot-1")),
            (Some("host-a"), Some("   ")),
            (Some("wrong"), Some("boot-1")),
            (Some("host-a"), Some("wrong")),
        ] {
            assert!(
                matches!(mgr.supervise_arm(1, h, b, Some(5_000)), Err(LeaseError::IdentityMismatch(_))),
                "supervise_arm must reject missing/empty/wrong pins ({h:?}, {b:?})"
            );
        }
        assert!(!mgr.snapshot().armed);
        assert_eq!(mgr.snapshot().controller_epoch, 0);

        // Valid pins arm conn 1.
        let armed = mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        assert!(armed.armed);
        assert_eq!(armed.controller_epoch, 1);

        // Missing/empty pins rejected on supervise_renew and force_stop too!
        assert!(matches!(
            mgr.supervise_renew(1, None, Some("boot-1"), Some(5_000)),
            Err(LeaseError::IdentityMismatch(_))
        ));
        assert!(matches!(
            mgr.supervise_renew(1, Some("host-a"), Some(""), Some(5_000)),
            Err(LeaseError::IdentityMismatch(_))
        ));
        assert!(matches!(mgr.force_stop_async(None, Some("boot-1")).await, Err(LeaseError::IdentityMismatch(_))));
        assert!(matches!(mgr.force_stop_async(Some("host-a"), None).await, Err(LeaseError::IdentityMismatch(_))));
        assert!(matches!(mgr.force_stop_async(Some(""), Some("boot-1")).await, Err(LeaseError::IdentityMismatch(_))));
        assert!(mgr.snapshot().armed);
        assert_eq!(mgr.snapshot().controller_epoch, 1);

        // A second connection MUST NOT silently take over armed supervision while idle.
        assert!(matches!(
            mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(10_000)),
            Err(LeaseError::NotSupervisingOwner)
        ));
        assert_eq!(mgr.snapshot().controller_epoch, 1, "refused takeover must not bump epoch");
        // Conn 1 still owns supervision and can renew cleanly.
        mgr.supervise_renew(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        // While Held: BOTH another conn_id AND same conn_id cannot re-arm/take over an active lease.
        let (lease_id, _) = mgr.acquire(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Held);
        assert!(matches!(
            mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(10_000)),
            Err(LeaseError::NotSupervisingOwner)
        ));
        assert!(matches!(mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)), Err(LeaseError::Busy(_))));
        assert_eq!(mgr.snapshot().controller_epoch, 1);

        // While Running: second conn_id takeover refused without bumping epoch or interrupting op!
        let slot = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(10_000))).await.unwrap();
        let permit = mgr.begin_op(slot, "listApps", false).unwrap();
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Running);
        assert!(matches!(
            mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(10_000)),
            Err(LeaseError::NotSupervisingOwner)
        ));
        assert!(!*permit.cancel.borrow());
        assert_eq!(mgr.snapshot().controller_epoch, 1);
        assert!(!mgr.complete_op(&permit.lease_id, &permit.operation_id, CleanupOutcome::Clean));
        mgr.release(&lease_id).unwrap();
    }

    /// Blocker #5 regression: human Stop on a host with no local lease while another host holds
    /// the physical OS session lock MUST return `completed == false`, preserve `ExternalBusy` with
    /// `stop_latched == false`, and refresh + broadcast cleanly back to `Idle` (or `StoppedLatched`
    /// if locally latched) once the external host releases the OS lock.
    #[tokio::test]
    async fn external_busy_force_stop_never_falsely_confirms_and_refreshes_on_release() {
        let tmp = tempfile::tempdir().unwrap();
        let shared_lock = tmp.path().join("shared.lock");
        let host_a = Arc::new(DesktopLeaseManager::with_lock_path(&shared_lock));
        let host_b = Arc::new(DesktopLeaseManager::with_lock_path(&shared_lock));
        host_a.seed_identity("host-a", "boot-a", "Studio-A");
        host_b.seed_identity("host-b", "boot-b", "Studio-B");

        host_a.supervise_arm(1, Some("host-a"), Some("boot-a"), Some(5_000)).unwrap();
        host_b.supervise_arm(2, Some("host-b"), Some("boot-b"), Some(5_000)).unwrap();
        let mut sub_b = host_b.subscribe();

        // Host A acquires the physical desktop lock.
        let mut req_a = req(1, "alpha", 10, "w1", None, None, 1, Some(10_000));
        req_a.host_label = "Studio-A".into();
        let (lease_a, _) = host_a.acquire(req_a).await.unwrap();
        let obs_b = host_b.snapshot();
        assert_eq!(obs_b.state, DesktopLeaseState::ExternalBusy);

        // Calling ForceStop on Host B MUST NOT transition to StoppedLatched or confirm completion!
        let (received, completed, ack_snap) = host_b.force_stop_async(Some("host-b"), Some("boot-b")).await.unwrap();
        assert!(received);
        assert!(!completed, "Stop on ExternalBusy must return completed = false");
        assert_eq!(ack_snap.state, DesktopLeaseState::ExternalBusy);
        assert!(!ack_snap.stop_latched, "Stop on ExternalBusy must keep stop_latched = false");
        assert!(!ack_snap.armed, "local supervision is still disarmed");
        assert!(
            ack_snap.detail.as_deref().unwrap_or("").contains("Studio-A"),
            "ExternalBusy detail must name external owner: {:?}",
            ack_snap.detail
        );

        // Drain prior broadcast events, then release Host A and verify Host B refreshes to Idle and broadcasts!
        while sub_b.try_recv().is_ok() {}
        host_a.release(&lease_a).unwrap();
        let refreshed = host_b.expire_stale().await.expect("reaper must detect ExternalBusy -> Idle transition");
        assert_eq!(refreshed.state, DesktopLeaseState::Idle);
        let broadcast_idle = sub_b.try_recv().expect("ExternalBusy -> Idle must broadcast");
        assert_eq!(broadcast_idle.state, DesktopLeaseState::Idle);

        // Also test locally StoppedLatched host observing ExternalBusy while Host A runs, then
        // returning cleanly to StoppedLatched once Host A releases!
        let (rec_local, comp_local, latched) = host_b.force_stop_async(Some("host-b"), Some("boot-b")).await.unwrap();
        assert!(rec_local && comp_local);
        assert_eq!(latched.state, DesktopLeaseState::StoppedLatched);
        assert!(latched.stop_latched);

        let (lease_a2, _) = host_a.acquire(req(1, "alpha", 10, "w1", None, None, 2, Some(10_000))).await.unwrap();
        assert_eq!(host_b.snapshot().state, DesktopLeaseState::ExternalBusy);
        while sub_b.try_recv().is_ok() {}
        host_a.release(&lease_a2).unwrap();
        let back_to_latched = host_b.snapshot();
        assert_eq!(back_to_latched.state, DesktopLeaseState::StoppedLatched);
        assert!(back_to_latched.stop_latched);
        let broadcast_latched = sub_b.try_recv().expect("ExternalBusy -> StoppedLatched must broadcast");
        assert_eq!(broadcast_latched.state, DesktopLeaseState::StoppedLatched);
    }

    /// Blocker #11 regression: per-generation cleanup runs STRICTLY BEFORE dropping the OS lock
    /// and BEFORE promoting the next queued waiter, removing ONLY the retiring generation's dir.
    #[tokio::test]
    async fn retiring_generation_cleaned_before_os_unlock_and_successor_promotion() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("desktop.lock");
        let state_root = tmp.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();

        let clock = Arc::new(ManualClock::at(1_000_000));
        let mgr = Arc::new(DesktopLeaseManager::with_clock_and_config(
            clock.clone(),
            DesktopLeaseConfig {
                min_supervise_ttl_ms: 100,
                max_supervise_ttl_ms: 30_000,
                queue_wait: Duration::from_secs(5),
                op_timeout: Duration::from_secs(5),
                teardown_timeout: Duration::from_millis(300),
                session_lock: Some(DesktopSessionLock::at(&lock_path)),
            },
        ));
        mgr.seed_identity("host-a", "boot-1", "Studio");

        // Track `(boot_id, gen, os_lock_still_held_during_cleanup)` on every retirement!
        let events_log: Arc<Mutex<Vec<(String, u64, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let log_cb = Arc::clone(&events_log);
        let lock_probe_path = lock_path.clone();
        let root_cb = state_root.clone();
        mgr.set_lease_cleanup(Arc::new(move |boot_id: &str, lease_gen: u64| {
            let lock_still_held =
                matches!(DesktopSessionLock::at(&lock_probe_path).probe(), SessionLockProbe::ExternalBusy(_));
            log_cb.lock().unwrap().push((boot_id.to_owned(), lease_gen, lock_still_held));
            let dir = root_cb.join(format!("lease-{boot_id}-{lease_gen}"));
            if dir.exists() {
                std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
            }
            Ok(())
        }));

        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(20_000)).unwrap();

        // 1. Acquire gen 1, create its private state dir, queue gen 2 behind it.
        let slot1 = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(5_000))).await.unwrap();
        assert_eq!(slot1.lease_generation, 1);
        let permit1 = mgr.begin_op(slot1, "listApps", false).unwrap();
        let dir_gen1 = state_root.join("lease-boot-1-1");
        std::fs::create_dir_all(dir_gen1.join("ad-home")).unwrap();
        assert!(!mgr.complete_op(&permit1.lease_id, &permit1.operation_id, CleanupOutcome::Clean));

        let mgr_q = Arc::clone(&mgr);
        let waiter2 = tokio::spawn(async move {
            mgr_q.acquire_op_slot(req(2, "p2", 20, "w2", Some(2), Some("T-2"), 1, Some(5_000))).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Release gen 1 -> gen 1 dir MUST be removed WHILE OS lock is held and BEFORE gen 2 promotes!
        mgr.release_for_holder(&req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(5_000)).holder_key()).await;
        let slot2 = waiter2.await.unwrap().unwrap();
        assert_eq!(slot2.lease_generation, 2);
        assert!(!dir_gen1.exists(), "retiring gen 1 state dir must be removed before promotion");
        assert_eq!(*events_log.lock().unwrap(), vec![("boot-1".to_owned(), 1, true)]);

        // Create gen 2's state dir, then advance clock past idle TTL so idle expiry cleans gen 2!
        let permit2 = mgr.begin_op(slot2, "listApps", false).unwrap();
        let dir_gen2 = state_root.join("lease-boot-1-2");
        std::fs::create_dir_all(dir_gen2.join("ad-home")).unwrap();
        assert!(!mgr.complete_op(&permit2.lease_id, &permit2.operation_id, CleanupOutcome::Clean));

        clock.advance(6_000);
        let _ = mgr.expire_stale().await;
        assert!(!dir_gen2.exists(), "idle TTL expiry must clean retiring gen 2 state dir");
        assert_eq!(*events_log.lock().unwrap(), vec![("boot-1".to_owned(), 1, true), ("boot-1".to_owned(), 2, true)]);
    }

    /// Blocker #9/#11 regression: retirement cleanup failure MUST propagate BEFORE unlocking the
    /// OS session lock, transition to `CleanupFailed` (`cleanup_pending = true`), keep the OS lock
    /// held, reject queued waiters, and block admission until reconciled!
    #[tokio::test]
    async fn retiring_generation_cleanup_failure_propagates_to_cleanup_failed_and_retains_os_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("desktop.lock");
        let fail_cleanup = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 30_000,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_secs(5),
            teardown_timeout: Duration::from_millis(300),
            session_lock: Some(DesktopSessionLock::at(&lock_path)),
        }));
        mgr.seed_identity("host-a", "boot-1", "Studio");

        let fail_flag = Arc::clone(&fail_cleanup);
        let lock_probe = lock_path.clone();
        mgr.set_lease_cleanup(Arc::new(move |_boot_id: &str, _lease_gen: u64| {
            // OS session lock MUST still be held when cleanup runs!
            assert!(matches!(DesktopSessionLock::at(&lock_probe).probe(), SessionLockProbe::ExternalBusy(_)));
            if fail_flag.load(std::sync::atomic::Ordering::SeqCst) {
                Err("simulated EACCES removing retiring lease state dir".to_owned())
            } else {
                Ok(())
            }
        }));

        // 1. Failure during `release`: returns Err(CleanupPending), stays CleanupFailed, keeps OS lock!
        mgr.supervise_arm(1, Some("host-a"), Some("boot-1"), Some(20_000)).unwrap();
        let (lease_id, _) = mgr.acquire(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 1, Some(5_000))).await.unwrap();
        let mgr_waiter = Arc::clone(&mgr);
        let waiter = tokio::spawn(async move {
            mgr_waiter.acquire_op_slot(req(2, "p2", 20, "w2", Some(2), Some("T-2"), 1, Some(5_000))).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(matches!(mgr.release(&lease_id), Err(LeaseError::CleanupPending)));
        let snap = mgr.snapshot();
        assert_eq!(snap.state, DesktopLeaseState::CleanupFailed);
        assert!(snap.cleanup_pending);
        assert!(
            matches!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::ExternalBusy(_)),
            "OS lock MUST remain held when retirement cleanup fails!"
        );
        assert!(matches!(waiter.await.unwrap(), Err(LeaseError::CleanupPending)));
        assert!(matches!(
            mgr.supervise_arm(2, Some("host-a"), Some("boot-1"), Some(20_000)),
            Err(LeaseError::CleanupPending)
        ));

        // Reconcile recovers back to Idle and drops the retained OS lock.
        let env = Env::from_pairs([(
            crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV,
            lock_path.to_string_lossy().as_ref(),
        )]);
        assert!(mgr.reconcile_on_open(&env, Ok(())));
        assert_eq!(mgr.snapshot().state, DesktopLeaseState::Idle);
        assert_eq!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::Free);

        // 2. Failure during `force_stop_async` while Running: `completed == false`, CleanupFailed, OS lock held!
        mgr.supervise_arm(3, Some("host-a"), Some("boot-1"), Some(20_000)).unwrap();
        let slot = mgr.acquire_op_slot(req(1, "p1", 10, "w1", Some(1), Some("T-1"), 2, Some(5_000))).await.unwrap();
        let permit = mgr.begin_op(slot, "invokeControl", true).unwrap();
        let mgr_done = Arc::clone(&mgr);
        let op_task = tokio::spawn(async move {
            let mut cancel = permit.cancel;
            let _ = cancel.wait_for(|&c| c).await;
            mgr_done.complete_op(&permit.lease_id, &permit.operation_id, CleanupOutcome::Clean)
        });
        let (received, completed, stop_snap) = mgr.force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
        assert!(received);
        assert!(!completed, "Stop MUST report completed=false when retirement cleanup fails");
        assert_eq!(stop_snap.state, DesktopLeaseState::CleanupFailed);
        assert!(stop_snap.cleanup_pending);
        assert!(matches!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::ExternalBusy(_)));
        assert!(op_task.await.unwrap());

        // Reconcile cleanly once underlying failure is resolved.
        fail_cleanup.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(mgr.reconcile_on_open(&env, Ok(())));
        assert_eq!(DesktopSessionLock::at(&lock_path).probe(), SessionLockProbe::Free);
    }

    /// Blocker #2/#16 regression: `SpawnGate` strictly serializes Stop cancellation with spawn
    /// commit so there is ZERO race window between cancel check and gate release.
    #[test]
    fn spawn_gate_serializes_cancel_and_commit_with_zero_race_window() {
        // 1. Cancel wins before commit -> commit NEVER runs release closure -> `NotDelivered`.
        let gate1 = Arc::new(SpawnGate::new());
        let (tx1, _rx1) = watch::channel(false);
        assert!(!gate1.cancel(&tx1));
        let ran = std::sync::atomic::AtomicBool::new(false);
        let res = gate1.try_commit_spawn(Instant::now() + Duration::from_secs(5), || {
            ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok::<(), ()>(())
        });
        assert_eq!(res, Err(PreStartFence::Cancelled));
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!gate1.has_spawned());

        // 2. Commit acquires gate mutex first -> concurrent cancel blocks until release finishes,
        //    then observes `already_spawned == true`!
        let gate2 = Arc::new(SpawnGate::new());
        let (tx2, rx2) = watch::channel(false);
        let entered_release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let gate_for_cancel = Arc::clone(&gate2);
        let entered_for_cancel = Arc::clone(&entered_release);
        let finished_for_cancel = Arc::clone(&cancel_finished);
        let cancel_thread = std::thread::spawn(move || {
            while !entered_for_cancel.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            let already_spawned = gate_for_cancel.cancel(&tx2);
            finished_for_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            already_spawned
        });

        let commit_res = gate2.try_commit_spawn(Instant::now() + Duration::from_secs(5), || {
            entered_release.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            // Cancel MUST still be blocked on the gate mutex until we finish releasing!
            assert!(
                !cancel_finished.load(std::sync::atomic::Ordering::SeqCst),
                "Stop cancel slipped past SpawnGate mutex during gate release!"
            );
            Ok::<(), ()>(())
        });
        assert_eq!(commit_res, Ok(Ok(())));
        assert!(cancel_thread.join().unwrap(), "Stop must observe already_spawned == true");
        assert!(gate2.has_spawned());
        assert!(gate2.is_cancelled());
        assert!(*rx2.borrow());
    }
}
