//! Swappable host Computer Use (`[BCU-09]`) seam: private object-safe [`Desktop`] adapter trait,
//! OS-released physical session lock ([`session_lock`]), shared [`DesktopLeaseController`]
//! (backing [`crate::lease::DesktopLeaseManager`]), and [`DesktopService`] shared between
//! [`crate::HostServer`] and [`crate::BoardRuntime`].

pub mod agent_desktop;
pub mod board_bridge;
#[cfg(test)]
mod contract_tests;
pub mod handles;
mod image;
mod policy;
#[cfg(feature = "fault-inject")]
pub use policy::{allowed_hotkeys, allowed_standalone_keys};
pub mod preflight;
pub mod process;
mod projection;
pub mod session_lock;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cf_base::env::Env;
use cf_engine::BoardError;
use cf_proto::{
    BoardCall, BoardReply, DesktopActionDisposition, DesktopErrorCode, DesktopLeaseSnapshot, DesktopNodeView,
    DesktopOp, DesktopReadinessView, DesktopReply, MAX_FRAME_BYTES,
};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot, watch};

#[cfg(test)]
use crate::lease::BeforeOsUnlockHook;
use crate::lease::{
    block_on_teardown, ActiveOpPermit, CleanupOutcome, DesktopLeaseManager, DesktopRevocation,
    EnabledPersistenceCallback, HolderKey, LeaseAcquireRequest, LeaseCleanupCallback, LeaseError, LeaseOpSlot,
    RecoveryBlocker, SpawnGate,
};

/// Safe ceiling for a serialized [`DesktopReply`] well below [`MAX_FRAME_BYTES`] (1 MiB) so wire
/// JSON envelopes never exceed the host IPC frame limit.
pub const MAX_DESKTOP_REPLY_BYTES: usize = MAX_FRAME_BYTES / 2;

/// Maximum sanitized error message length emitted in a [`DesktopReply`].
const MAX_REPLY_MESSAGE_CHARS: usize = 1_024;

/// Object-safe boxed async future returned by [`Desktop`] adapter methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Optional crash-record / stale-helper reconciliation hook plugged in by the active engine adapter
/// and run during host open (`reconcile_on_open`).
pub(crate) type DesktopReconciler = Arc<dyn Fn(&Env) -> Result<(), String> + Send + Sync>;

const SIGN_IN_PAUSE: &str =
    "Desktop access is paused for a moment while the owner is asked to sign in or to allow the CF4 browser.";

// Any notification, lag or channel closure invalidates this operation,
// even if the browser has already closed by the time we observe it.
async fn wait_for_sign_in(events: &mut Option<broadcast::Receiver<()>>) {
    let Some(events) = events else { return std::future::pending().await };
    let _ = events.recv().await;
}

/// Local, bounded, non-interactive host context passed to [`Desktop::probe`].
#[derive(Debug, Clone)]
pub struct ProbeContext {
    pub host_id: String,
    pub host_label: String,
    pub os: String,
    pub arch: String,
    pub env: Env,
    pub browser_auth_active: bool,
}

/// Host-issued execution context passed to [`Desktop::execute`].
/// Binds verified session, lease generation, operation ID, monotonic deadline, cancellation
/// signal, and private per-lease state directory (`eval-bcu-05`).
#[derive(Debug)]
pub struct ActionContext {
    pub host_id: String,
    pub host_label: String,
    pub boot_id: String,
    pub session_label: Option<String>,
    pub lease_generation: u64,
    pub controller_epoch: u64,
    pub operation_id: String,
    pub deadline: Instant,
    pub cancel: watch::Receiver<bool>,
    pub spawn_gate: Arc<SpawnGate>,
    pub env: Env,
    pub state_root: PathBuf,
    pub state_dir: PathBuf,
    pub browser_auth_active: bool,
    /// The CF4 browser's process, whose windows desktop agents never see.
    pub browser_pid: Option<u32>,
}

/// Normalized error returned by a host-private [`Desktop`] adapter.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct DesktopEngineError {
    pub code: DesktopErrorCode,
    pub disposition: DesktopActionDisposition,
    pub message: String,
}

impl DesktopEngineError {
    pub fn new(code: DesktopErrorCode, disposition: DesktopActionDisposition, message: impl Into<String>) -> Self {
        Self { code, disposition, message: message.into() }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(DesktopErrorCode::Unsupported, DesktopActionDisposition::NotDelivered, message)
    }
}

/// Lightweight OS interactive-session + permission eligibility snapshot used by `auto_restore`
/// and the 250 ms reaper without helper discovery or binary SHA-256 hashing (`m-6098`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionEligibility {
    pub session_class: String,
    pub accessibility_granted: Option<bool>,
    pub reason: Option<String>,
}

/// Small, stable, private object-safe host interface behind which one active desktop engine
/// adapter runs (`eval-bcu-05`). Swapping adapters requires zero changes to UI, board, or harnesses.
pub(crate) trait Desktop: Send + Sync {
    fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>>;
    /// Lightweight session + OS permission eligibility probe for `auto_restore: true` and reaper
    /// liveness/permission checks (`m-6098`, `[BCU-09]` Perf #10: zero binary hashing on
    /// `AgentDesktopEngine`).
    fn probe_eligibility(&self, cx: ProbeContext) -> BoxFuture<'_, SessionEligibility> {
        Box::pin(async move {
            match self.probe(cx.clone()).await {
                Ok(view) => SessionEligibility {
                    session_class: view.session_class,
                    accessibility_granted: view.accessibility_granted,
                    reason: view.reason,
                },
                Err(err) => SessionEligibility {
                    session_class: session_class_for(&cx.os, &cx.env),
                    accessibility_granted: None,
                    reason: Some(err.message),
                },
            }
        })
    }
    fn self_test(&self, _cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move {
            Err(DesktopEngineError::unsupported("Computer Use engine self-test is not supported by this adapter."))
        })
    }
    fn runtime_fingerprint(&self, _env: &Env) -> String {
        String::new()
    }
    fn execute(&self, cx: ActionContext, op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>>;
}

/// Foundation placeholder adapter retained for explicit tests/fallbacks.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct UnavailableDesktopAdapter;

impl UnavailableDesktopAdapter {
    pub(crate) fn probe_sync(cx: &ProbeContext) -> DesktopReadinessView {
        let session_class = session_class_for(&cx.os, &cx.env);
        DesktopReadinessView {
            session_class,
            engine_available: false,
            engine_name: "none".to_owned(),
            engine_version: None,
            semantic_supported: false,
            image_supported: false,
            input_supported: false,
            availability: None,
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "probe-only".to_owned(),
            relaunch_required: false,
            reason: Some("ConsensFlow Computer Use engine adapter is not installed in this build yet.".to_owned()),
            remediation: Some("Use Native Computer Use or wait for the Computer Use adapter.".to_owned()),
        }
    }
}

impl Desktop for UnavailableDesktopAdapter {
    fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move { Ok(Self::probe_sync(&cx)) })
    }

    fn probe_eligibility(&self, cx: ProbeContext) -> BoxFuture<'_, SessionEligibility> {
        Box::pin(async move {
            SessionEligibility {
                session_class: session_class_for(&cx.os, &cx.env),
                accessibility_granted: None,
                reason: None,
            }
        })
    }

    fn execute(&self, _cx: ActionContext, _op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
        Box::pin(async move {
            Err(DesktopEngineError::unsupported("ConsensFlow Computer Use engine adapter is not configured yet."))
        })
    }
}

pub(crate) fn session_class_for(os: &str, env: &Env) -> String {
    match os {
        "macos" => {
            if crate::capabilities::is_headless(os, env) {
                "macos-headless".to_owned()
            } else {
                "macos-aqua".to_owned()
            }
        }
        "windows" => {
            if crate::capabilities::is_headless(os, env) {
                "windows-session-0".to_owned()
            } else {
                "windows-interactive".to_owned()
            }
        }
        "linux" => {
            if crate::capabilities::is_headless(os, env) {
                "linux-headless".to_owned()
            } else if env.text("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty()) {
                "linux-wayland".to_owned()
            } else {
                "linux-x11".to_owned()
            }
        }
        other => format!("{other}-unknown"),
    }
}

/// Maps a normalized `session_class` string into the concise display label used in target labels
/// and snapshots (`"Aqua"`, `"Interactive"`, `"Wayland"`, `"X11"`, `"Session 0"`, `"Headless"`).
pub(crate) fn session_label_for_class(session_class: &str) -> Option<String> {
    let trimmed = session_class.trim();
    if trimmed.is_empty() || trimmed.ends_with("-unknown") {
        return None;
    }
    let mapped = match trimmed {
        "macos-aqua" => "Aqua",
        "macos-headless" | "linux-headless" => "Headless",
        "windows-interactive" => "Interactive",
        "windows-session-0" => "Session 0",
        "windows-disconnected" => "Disconnected",
        "macos-locked" | "windows-locked" => "Locked",
        "linux-wayland" => "Wayland",
        "linux-x11" => "X11",
        other => other,
    };
    Some(mapped.to_owned())
}

/// Whether `session_class` indicates a headless / Session 0 / locked / disconnected desktop
/// session where Computer Use actions must be refused with [`DesktopErrorCode::NoSession`].
pub(crate) fn is_headless_session_class(session_class: &str) -> bool {
    let lower = session_class.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("headless")
        || lower.contains("session-0")
        || lower.contains("session 0")
        || lower.contains("disconnected")
        || lower.contains("locked")
        || lower.ends_with("-unknown")
}

/// Formats the canonical desktop target label (`eval-bcu-05`):
/// `"Desktop · <host_label> · <session_label>"` (or `"Desktop · <host_label>"` when session label
/// is `None`).
pub fn format_target_label(host_label: &str, session_label: Option<&str>) -> String {
    let host = host_label.trim();
    let host = if host.is_empty() { "Local" } else { host };
    match session_label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(session) => format!("Desktop · {host} · {session}"),
        None => format!("Desktop · {host}"),
    }
}

/// Returns `true` for operations that may mutate external desktop/application state (`eval-bcu-05`, `T-1929`).
pub(crate) const fn is_mutating_op(op: &DesktopOp) -> bool {
    op.is_mutating()
}

pub(crate) const fn op_action_name(op: &DesktopOp) -> &'static str {
    op.action_name()
}

/// Single host-wide controller coordinating person supervision, immediate human Stop, cross-project
/// exclusivity, OS session lock, and teardown over [`DesktopLeaseManager`].
pub struct DesktopLeaseController {
    leases: Arc<DesktopLeaseManager>,
}

impl Default for DesktopLeaseController {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopLeaseController {
    pub fn new() -> Self {
        Self::with_manager(Arc::new(DesktopLeaseManager::new()))
    }

    pub fn with_manager(leases: Arc<DesktopLeaseManager>) -> Self {
        Self { leases }
    }

    pub fn leases(&self) -> &Arc<DesktopLeaseManager> {
        &self.leases
    }

    pub fn seed_identity(&self, host_id: &str, boot_id: &str, host_label: &str) {
        self.leases.seed_identity(host_id, boot_id, host_label);
    }

    pub fn configure_session_lock(&self, env: &Env) {
        self.leases.configure_session_lock(env);
    }

    pub fn set_session_label(&self, session_label: Option<String>) {
        self.leases.set_session_label(session_label);
    }

    pub fn set_lease_cleanup(&self, cb: LeaseCleanupCallback) {
        self.leases.set_lease_cleanup(cb);
    }

    pub fn set_enabled_persistence(&self, cb: EnabledPersistenceCallback) {
        self.leases.set_enabled_persistence(cb);
    }

    pub fn load_persisted_enabled(&self, enabled: bool) {
        self.leases.load_persisted_enabled(enabled);
    }

    pub fn note_recovery_blocker(&self, blocker: RecoveryBlocker) {
        self.leases.note_recovery_blocker(blocker);
    }

    pub fn precheck_auto_restore(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<bool, LeaseError> {
        self.leases.precheck_auto_restore(conn_id, expected_host_id, expected_boot_id)
    }

    #[cfg(test)]
    pub(crate) fn set_before_os_unlock_hook(&self, hook: Option<BeforeOsUnlockHook>) {
        self.leases.set_before_os_unlock_hook(hook);
    }

    pub fn is_cleanup_pending(&self) -> bool {
        self.leases.is_cleanup_pending()
    }

    pub fn needs_session_liveness_check(&self) -> bool {
        self.leases.needs_session_liveness_check()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.leases.subscribe()
    }

    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        self.leases.snapshot()
    }

    pub fn supervise_arm(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        self.leases.supervise_arm(conn_id, expected_host_id, expected_boot_id, ttl_ms)
    }

    pub fn supervise_arm_with_mode(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
        auto_restore: bool,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        self.leases.supervise_arm_with_mode(conn_id, expected_host_id, expected_boot_id, ttl_ms, auto_restore)
    }

    pub async fn wait_for_supervision_recovery(
        &self,
        holder_key: &HolderKey,
        conn_closed: &mut Option<watch::Receiver<bool>>,
    ) -> Result<(), LeaseError> {
        self.leases.wait_for_supervision_recovery(holder_key, conn_closed).await
    }

    pub fn supervise_renew(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        self.leases.supervise_renew(conn_id, expected_host_id, expected_boot_id, ttl_ms)
    }

    /// Synchronous atomic Phase 1 of human Stop (`DesktopLeaseForceStop`).
    pub fn begin_force_stop(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<DesktopRevocation, LeaseError> {
        self.leases.begin_force_stop(expected_host_id, expected_boot_id)
    }

    /// Full async human Stop (`DesktopLeaseForceStop`): fences immediately and awaits active worker
    /// teardown confirmation outside the mutex before publishing `StoppedLatched` / `CleanupFailed`.
    pub async fn force_stop_async(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        self.leases.force_stop_async(expected_host_id, expected_boot_id).await
    }

    /// Synchronous human Stop wrapper (fences immediately and confirms teardown outside the mutex).
    pub fn force_stop(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        self.leases.force_stop(expected_host_id, expected_boot_id)
    }

    /// Synchronous Phase 1 on connection close or failed control writer (`server.rs`).
    pub fn begin_connection_closed(&self, conn_id: u64) -> Option<DesktopRevocation> {
        self.leases.begin_connection_closed(conn_id)
    }

    /// Full supervising-connection disconnect handler (no-op for non-supervising viewers).
    pub async fn on_connection_closed(&self, conn_id: u64) -> Option<DesktopLeaseSnapshot> {
        self.leases.on_connection_closed(conn_id).await
    }

    /// Reaps expired supervision/idle deadlines and cancels any active op cleanly.
    pub async fn expire_stale(&self) -> Option<DesktopLeaseSnapshot> {
        self.leases.expire_stale().await
    }

    /// Synchronous non-blocking member fence (safe under `BoardRuntime::turn`).
    pub fn fence_member(&self, member_id: i64, task_id: Option<i64>, reason: &str) -> DesktopRevocation {
        self.leases.fence_member(member_id, task_id, reason)
    }

    /// Synchronous non-blocking project-scoped fence (safe under `BoardRuntime::turn`).
    pub fn fence_project(&self, project_id: i64, reason: &str) -> DesktopRevocation {
        self.leases.fence_project(project_id, reason)
    }

    /// Synchronous non-blocking run-scoped fence (safe under `BoardRuntime::turn`).
    pub fn fence_run(&self, member_id: i64, run_gen: i64, reason: &str) -> DesktopRevocation {
        self.leases.fence_run(member_id, run_gen, reason)
    }

    /// Synchronous non-blocking capability-change fence.
    pub fn fence_capability_change(&self, reason: &str) -> DesktopRevocation {
        self.leases.fence_capability_change(reason)
    }

    /// Synchronous non-blocking fence when the interactive OS session becomes locked/disconnected/headless.
    pub fn fence_session_lost(&self, reason: &str) -> DesktopRevocation {
        self.leases.fence_session_lost(reason)
    }

    /// Synchronous non-blocking shutdown fence closing all admissions.
    pub fn fence_shutdown(&self) -> DesktopRevocation {
        self.leases.fence_shutdown()
    }

    /// Idempotent member/task revocation returning `true` iff clean teardown is confirmed.
    pub async fn revoke_member(&self, member_id: i64, task_id: Option<i64>, reason: &str) -> bool {
        self.leases.fence_member(member_id, task_id, reason).wait().await
    }

    /// Idempotent strictly project-scoped revocation (never interrupts unrelated projects).
    pub async fn revoke_project(&self, project_id: i64, reason: &str) -> bool {
        self.leases.fence_project(project_id, reason).wait().await
    }

    /// Idempotent run-scoped revocation returning `true` iff clean teardown is confirmed.
    pub async fn revoke_run(&self, member_id: i64, run_gen: i64, reason: &str) -> bool {
        self.leases.fence_run(member_id, run_gen, reason).wait().await
    }

    /// Idempotent revocation when host `computer_use` changes away from `ConsensFlow`.
    pub async fn revoke_capability_change(&self, reason: &str) -> bool {
        self.leases.fence_capability_change(reason).wait().await
    }

    /// Idempotent revocation when the OS interactive desktop session locks, disconnects, or becomes headless.
    pub async fn revoke_session_lost(&self, reason: &str) -> bool {
        self.leases.fence_session_lost(reason).wait().await
    }

    /// Revokes the active lease ONLY IF it still matches `(lease_id, lease_generation)` so an
    /// unobserved hold from a lost reply/disconnect never lingers without touching successor leases.
    pub async fn revoke_unobserved_lease(&self, lease_id: &str, lease_generation: u64, reason: &str) -> bool {
        self.leases.revoke_unobserved_lease(lease_id, lease_generation, reason).await
    }

    /// Closes admissions and cancels/drains active desktop workers before panes are killed.
    pub async fn shutdown_drain(&self) -> bool {
        self.leases.fence_shutdown().wait().await
    }

    pub fn reconcile_on_open(&self, env: &Env, reconcile_result: Result<(), String>) -> bool {
        self.leases.reconcile_on_open(env, reconcile_result)
    }

    pub async fn acquire_op_slot(&self, req: LeaseAcquireRequest) -> Result<LeaseOpSlot, LeaseError> {
        self.leases.acquire_op_slot(req).await
    }

    pub fn begin_op(&self, slot: LeaseOpSlot, action_mode: &str, mutating: bool) -> Result<ActiveOpPermit, LeaseError> {
        self.leases.begin_op(slot, action_mode, mutating)
    }

    pub fn complete_op(&self, lease_id: &str, op_id: &str, outcome: CleanupOutcome) -> bool {
        self.leases.complete_op(lease_id, op_id, outcome)
    }

    pub async fn revoke_op(&self, lease_id: &str, op_id: &str, reason: &str) -> bool {
        self.leases.revoke_op(lease_id, op_id, reason).await
    }

    pub async fn release_for_holder(&self, holder_key: &HolderKey) -> DesktopLeaseSnapshot {
        self.leases.release_for_holder(holder_key).await
    }
}

/// Authorized caller metadata + live-turn revalidation closure passed from `BoardRuntime` into
/// [`DesktopService`].
pub(crate) struct DesktopCallContext {
    pub project_id: i64,
    pub project_incarnation: u64,
    pub project_slug: String,
    pub member_id: i64,
    pub member_name: String,
    pub task_db_id: Option<i64>,
    pub task_label: Option<String>,
    pub run_gen: i64,
    pub turn_epoch: u64,
    /// The caller holds a `--blind` task, so it is never told who else holds or waits for the
    /// desktop.
    pub blind_task: bool,
    pub revalidate: Arc<dyn Fn() -> Result<(), BoardError> + Send + Sync>,
}

impl DesktopCallContext {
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

    /// The lease as this caller may see it: a blind task learns that others hold or wait for the
    /// desktop, never which project, member or task they are.
    fn lease_view(&self, mut snapshot: DesktopLeaseSnapshot) -> DesktopLeaseSnapshot {
        if !self.blind_task {
            return snapshot;
        }
        let other = |project_id: i64, member: &str, task_id: &Option<String>| {
            (project_id, member, task_id) != (self.project_id, self.member_name.as_str(), &self.task_label)
        };
        if let Some(holder) = &mut snapshot.holder {
            if other(holder.project_id, &holder.member, &holder.task_id) {
                holder.project_id = 0;
                holder.project_slug = HIDDEN_PARTY.to_owned();
                holder.member = HIDDEN_PARTY.to_owned();
                holder.task_id = None;
            }
        }
        for waiter in &mut snapshot.queue {
            if other(waiter.project_id, &waiter.member, &waiter.task_id) {
                waiter.project_id = 0;
                waiter.project_slug = HIDDEN_PARTY.to_owned();
                waiter.member = HIDDEN_PARTY.to_owned();
                waiter.task_id = None;
            }
        }
        snapshot
    }
}

/// What a blind task reads in place of another party's project and member name.
const HIDDEN_PARTY: &str = "hidden";

/// Identifies the exact active lease held on return from a `DesktopRun` so `HostServer` can
/// revoke an unobserved hold if delivering the response to the client fails (`[BCU-09]`, Blocker #7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesktopHoldRef {
    pub lease_id: String,
    pub lease_generation: u64,
}

/// Outcome of handling a desktop board call, carrying any active lease hold that must be revoked
/// if the wire reply cannot be delivered to the caller.
#[derive(Debug)]
pub(crate) struct DesktopCallOutcome {
    pub reply: BoardReply,
    pub hold: Option<DesktopHoldRef>,
}

/// Shared host Computer Use service owned by [`crate::HostServer`] and shared with
/// [`crate::BoardRuntime`] so person Stop, connection loss, capabilities probes, and agent desktop
/// calls all coordinate through one authoritative controller.
pub struct DesktopService {
    controller: Arc<DesktopLeaseController>,
    adapter: Arc<dyn Desktop>,
    reconciler: Mutex<Option<DesktopReconciler>>,
    host_env: Arc<Mutex<Option<Env>>>,
    host_id: Mutex<String>,
    host_label: Mutex<String>,
    session_label: Mutex<Option<String>>,
    last_accessibility_granted: Mutex<Option<bool>>,
    state_root: Arc<Mutex<Option<PathBuf>>>,
    browser: Mutex<Option<Arc<crate::browser::BrowserService>>>,
    // If worker cleanup fails, the sign-in interlock must outlive the adapter
    // task. Only a successful startup reconciliation proves the worker gone.
    pending_browser_fence: Arc<Mutex<Option<crate::browser::DesktopWorker>>>,
}

impl Default for DesktopService {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopService {
    pub fn new() -> Self {
        let svc = Self::with_adapter_and_controller(
            Arc::new(agent_desktop::AgentDesktopEngine::new()),
            Arc::new(DesktopLeaseController::new()),
        );
        svc.set_reconciler(default_desktop_reconciler());
        svc
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn with_adapter(adapter: Arc<dyn Desktop>) -> Self {
        Self::with_adapter_and_controller(adapter, Arc::new(DesktopLeaseController::new()))
    }

    pub(crate) fn with_adapter_and_controller(
        adapter: Arc<dyn Desktop>,
        controller: Arc<DesktopLeaseController>,
    ) -> Self {
        let host_env = Arc::new(Mutex::new(None));
        let state_root = Arc::new(Mutex::new(None));

        // Register per-generation state directory cleanup on the lease controller so ONLY the
        // retiring `(boot_id, lease_generation)` directory is removed BEFORE releasing the OS lock
        // and BEFORE promoting any queued successor (`[BCU-09]`, Blocker #11). Failures propagate
        // to `CleanupFailed` (`cleanup_pending = true`) while retaining the OS lock!
        let cb_state_root = Arc::clone(&state_root);
        let cb_host_env = Arc::clone(&host_env);
        controller.set_lease_cleanup(Arc::new(move |boot_id: &str, lease_gen: u64| {
            let root = resolve_state_root_from(&cb_state_root, &cb_host_env);
            let dir = lease_state_dir(&root, boot_id, lease_gen);
            remove_lease_state_dir(&root, &dir)
        }));

        Self {
            controller,
            adapter,
            reconciler: Mutex::new(None),
            host_env,
            host_id: Mutex::new(String::new()),
            host_label: Mutex::new("Local".to_owned()),
            session_label: Mutex::new(None),
            last_accessibility_granted: Mutex::new(None),
            state_root,
            browser: Mutex::new(None),
            pending_browser_fence: Arc::default(),
        }
    }

    pub(crate) fn set_browser(&self, browser: &Arc<crate::browser::BrowserService>) {
        *self.browser.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(browser));
    }

    fn browser(&self) -> Option<Arc<crate::browser::BrowserService>> {
        self.browser.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn is_browser_auth_active(&self) -> bool {
        self.browser().is_some_and(|browser| !browser.desktop_allowed())
    }

    pub fn set_enabled_persistence(&self, cb: EnabledPersistenceCallback) {
        self.controller.set_enabled_persistence(cb);
    }

    pub fn load_persisted_enabled(&self, enabled: bool) {
        self.controller.load_persisted_enabled(enabled);
    }

    /// Registers a crash-record / leftover-worker reconciliation hook run during
    /// [`Self::reconcile_on_open`].
    pub(crate) fn set_reconciler(&self, reconciler: DesktopReconciler) {
        if let Ok(mut slot) = self.reconciler.lock() {
            *slot = Some(reconciler);
        }
    }

    /// Pins a private base directory for per-lease adapter state directories (primarily for tests).
    #[cfg(test)]
    pub(crate) fn set_state_root(&self, root: PathBuf) {
        if let Ok(mut slot) = self.state_root.lock() {
            *slot = Some(root);
        }
    }

    pub fn controller(&self) -> &Arc<DesktopLeaseController> {
        &self.controller
    }

    pub fn seed_identity(&self, host_id: &str, boot_id: &str, host_label: &str) {
        self.controller.seed_identity(host_id, boot_id, host_label);
        if let Ok(mut slot) = self.host_id.lock() {
            *slot = host_id.to_owned();
        }
        if let Ok(mut slot) = self.host_label.lock() {
            *slot = host_label.to_owned();
        }
    }

    pub fn seed_host_env(&self, env: &Env) {
        self.controller.configure_session_lock(env);
        if let Ok(mut slot) = self.host_env.lock() {
            *slot = Some(env.clone());
        }
    }

    /// Host-open startup reconciliation: starts disarmed, expires/clears prior epochs, configures
    /// the OS session lock from `env`, runs any registered adapter reconciler hook, and sweeps
    /// stale private lease state directories when reconciliation succeeds.
    pub fn reconcile_on_open(&self, env: &Env) -> bool {
        self.seed_host_env(env);
        let reconciler = self.reconciler.lock().ok().and_then(|slot| slot.clone());
        let outcome = match reconciler {
            Some(hook) => hook(env),
            None => Ok(()),
        };
        let ok = self.controller.reconcile_on_open(env, outcome);
        if ok {
            let root = self.resolve_state_root(env);
            sweep_lease_state_dirs(&root);
            self.pending_browser_fence.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        }
        ok
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.controller.subscribe()
    }

    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        self.controller.snapshot()
    }

    pub fn fence_member(&self, member_id: i64, task_id: Option<i64>, reason: &str) -> DesktopRevocation {
        self.controller.fence_member(member_id, task_id, reason)
    }

    pub fn fence_project(&self, project_id: i64, reason: &str) -> DesktopRevocation {
        self.controller.fence_project(project_id, reason)
    }

    pub fn fence_run(&self, member_id: i64, run_gen: i64, reason: &str) -> DesktopRevocation {
        self.controller.fence_run(member_id, run_gen, reason)
    }

    pub fn fence_capability_change(&self, reason: &str) -> DesktopRevocation {
        self.controller.fence_capability_change(reason)
    }

    pub fn fence_shutdown(&self) -> DesktopRevocation {
        self.controller.fence_shutdown()
    }

    pub async fn revoke_member(&self, member_id: i64, task_id: Option<i64>, reason: &str) -> bool {
        self.controller.revoke_member(member_id, task_id, reason).await
    }

    pub async fn revoke_project(&self, project_id: i64, reason: &str) -> bool {
        self.controller.revoke_project(project_id, reason).await
    }

    pub async fn revoke_run(&self, member_id: i64, run_gen: i64, reason: &str) -> bool {
        self.controller.revoke_run(member_id, run_gen, reason).await
    }

    pub async fn revoke_capability_change(&self, reason: &str) -> bool {
        self.controller.revoke_capability_change(reason).await
    }

    pub async fn shutdown_drain(&self) -> bool {
        self.controller.shutdown_drain().await
    }

    pub fn revoke_member_sync(
        &self,
        rt: Option<&tokio::runtime::Handle>,
        member_id: i64,
        task_id: Option<i64>,
        reason: &str,
    ) -> bool {
        self.controller.fence_member(member_id, task_id, reason).wait_sync(rt)
    }

    pub fn revoke_run_sync(
        &self,
        rt: Option<&tokio::runtime::Handle>,
        member_id: i64,
        run_gen: i64,
        reason: &str,
    ) -> bool {
        self.controller.fence_run(member_id, run_gen, reason).wait_sync(rt)
    }

    pub fn revoke_capability_change_sync(&self, rt: Option<&tokio::runtime::Handle>, reason: &str) -> bool {
        self.controller.fence_capability_change(reason).wait_sync(rt)
    }

    pub fn shutdown_drain_sync(&self, rt: Option<&tokio::runtime::Handle>) -> bool {
        self.controller.fence_shutdown().wait_sync(rt)
    }

    /// Runs a bounded, local, non-interactive readiness probe for `HostCapabilitiesView`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn probe_in_env(&self, env: &Env, host_id: &str, host_label: &str) -> DesktopReadinessView {
        self.probe_in_env_for_platform(env, host_id, host_label, std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Runs a bounded, local, non-interactive readiness probe for the declared host `(os, arch)`.
    /// When `os != std::env::consts::OS` (for example cross-OS unit tests), the adapter evaluates
    /// pure `Env` classification cleanly without executing mismatched native FFI.
    pub fn probe_in_env_for_platform(
        &self,
        env: &Env,
        host_id: &str,
        host_label: &str,
        os: &str,
        arch: &str,
    ) -> DesktopReadinessView {
        let cx = ProbeContext {
            host_id: host_id.to_owned(),
            host_label: host_label.to_owned(),
            os: os.to_owned(),
            arch: arch.to_owned(),
            env: env.clone(),
            browser_auth_active: self.is_browser_auth_active(),
        };
        let adapter = Arc::clone(&self.adapter);
        let cx_for_err = cx.clone();
        let res = block_on_teardown(None, async move { adapter.probe(cx).await });
        match res {
            Some(Ok(view)) => {
                let label = session_label_for_class(&view.session_class);
                self.update_session_label(label);
                view
            }
            Some(Err(err)) => unavailable_readiness_from_error(&cx_for_err, err),
            None => UnavailableDesktopAdapter::probe_sync(&cx_for_err),
        }
    }

    /// Runs a strictly local, bounded, content-free reviewed executor self-test for
    /// `HostCapabilitiesVerify` (`[BCU-09]`, Blocker #14).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn self_test_in_env(
        &self,
        env: &Env,
        host_id: &str,
        host_label: &str,
    ) -> Result<DesktopReadinessView, DesktopEngineError> {
        self.self_test_in_env_for_platform(env, host_id, host_label, std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Runs [`Self::self_test_in_env`] for the declared host `(os, arch)`.
    pub fn self_test_in_env_for_platform(
        &self,
        env: &Env,
        host_id: &str,
        host_label: &str,
        os: &str,
        arch: &str,
    ) -> Result<DesktopReadinessView, DesktopEngineError> {
        let cx = ProbeContext {
            host_id: host_id.to_owned(),
            host_label: host_label.to_owned(),
            os: os.to_owned(),
            arch: arch.to_owned(),
            env: env.clone(),
            browser_auth_active: self.is_browser_auth_active(),
        };
        let adapter = Arc::clone(&self.adapter);
        match block_on_teardown(None, async move { adapter.self_test(cx).await }) {
            Some(Ok(view)) => {
                let label = session_label_for_class(&view.session_class);
                self.update_session_label(label);
                Ok(view)
            }
            Some(Err(err)) => Err(err),
            None => Err(DesktopEngineError::unsupported("Computer Use engine self-test runtime failed.")),
        }
    }

    /// Computes a deterministic non-secret fingerprint of the resolved desktop helper binary and
    /// manifest in `env` so replacing the binary immediately invalidates cached `Verify` results.
    pub fn runtime_fingerprint_in_env(&self, env: &Env) -> String {
        self.adapter.runtime_fingerprint(env)
    }

    async fn probe_async(&self, env: &Env) -> DesktopReadinessView {
        let host_id = self.host_id.lock().map(|g| g.clone()).unwrap_or_default();
        let host_label = self.host_label.lock().map(|g| g.clone()).unwrap_or_else(|_| "Local".to_owned());
        let cx = ProbeContext {
            host_id,
            host_label,
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            env: env.clone(),
            browser_auth_active: self.is_browser_auth_active(),
        };
        match self.adapter.probe(cx.clone()).await {
            Ok(view) => {
                let label = session_label_for_class(&view.session_class);
                self.update_session_label(label);
                view
            }
            Err(err) => unavailable_readiness_from_error(&cx, err),
        }
    }

    /// Lightweight session + permission eligibility probe calling ONLY `adapter.probe_eligibility`
    /// (zero helper discovery and zero SHA-256 binary hashing on `AgentDesktopEngine`).
    async fn probe_eligibility_async(&self, env: &Env) -> SessionEligibility {
        let host_id = self.host_id.lock().map(|g| g.clone()).unwrap_or_default();
        let host_label = self.host_label.lock().map(|g| g.clone()).unwrap_or_else(|_| "Local".to_owned());
        let cx = ProbeContext {
            host_id,
            host_label,
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            env: env.clone(),
            browser_auth_active: self.is_browser_auth_active(),
        };
        let elig = self.adapter.probe_eligibility(cx).await;
        let label = session_label_for_class(&elig.session_class);
        self.update_session_label(label);
        elig
    }

    /// Arms person-supervised desktop control (`HostRequest::DesktopSuperviseArm`, `m-6098`).
    ///
    /// - `auto_restore == false`: explicit user click — persists `enabled = true`, clears
    ///   `stop_latched`, and arms live supervision (rejecting identity mismatch, `ExternalBusy`,
    ///   `Stopping`, `CleanupPending`, `ShuttingDown`, or another supervising owner).
    /// - `auto_restore == true`: automatic reconnect/recovery — succeeds ONLY when persisted
    ///   `enabled == true`, `!stop_latched`, no other controller is active, AND OS interactive
    ///   session is unlocked with OS permissions eligible (never sets `enabled = true`, never
    ///   clears `stop_latched`, never overrides OS permissions or screen lock).
    pub async fn supervise_arm_async(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
        auto_restore: bool,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        if !auto_restore {
            // Run explicit arm off the Tokio worker pool because `supervise_arm_explicit`
            // persists `enabled = true` to SQLite strictly outside `inner` (`m-6098`).
            let controller = Arc::clone(&self.controller);
            let host = expected_host_id.map(str::to_owned);
            let boot = expected_boot_id.map(str::to_owned);
            return tokio::task::spawn_blocking(move || {
                controller.supervise_arm_with_mode(conn_id, host.as_deref(), boot.as_deref(), ttl_ms, false)
            })
            .await
            .map_err(|_| LeaseError::Poisoned)?;
        }

        let _already_owned = self.controller.precheck_auto_restore(conn_id, expected_host_id, expected_boot_id)?;
        let env = self.current_env();
        let elig = self.probe_eligibility_async(&env).await;
        if is_headless_session_class(&elig.session_class) {
            let reason = elig
                .reason
                .unwrap_or_else(|| format!("interactive desktop session unavailable ({})", elig.session_class));
            self.controller.note_recovery_blocker(RecoveryBlocker::SessionUnavailable(reason.clone()));
            return Err(LeaseError::SessionUnavailable(reason));
        }
        if elig.accessibility_granted == Some(false) {
            let reason =
                elig.reason.unwrap_or_else(|| "Accessibility permission is not granted on this host.".to_owned());
            self.controller.note_recovery_blocker(RecoveryBlocker::PermissionDenied(reason.clone()));
            return Err(LeaseError::PermissionDenied(reason));
        }
        if let Ok(mut slot) = self.last_accessibility_granted.lock() {
            *slot = elig.accessibility_granted;
        }
        self.controller.supervise_arm_with_mode(conn_id, expected_host_id, expected_boot_id, ttl_ms, true)
    }

    fn update_session_label(&self, label: Option<String>) {
        if let Ok(mut slot) = self.session_label.lock() {
            *slot = label.clone();
        }
        self.controller.set_session_label(label);
    }

    fn current_env(&self) -> Env {
        self.host_env.lock().ok().and_then(|g| g.clone()).unwrap_or_else(Env::from_process)
    }

    fn resolve_state_root(&self, env: &Env) -> PathBuf {
        if let Ok(slot) = self.state_root.lock() {
            if let Some(root) = slot.as_ref() {
                return root.clone();
            }
        }
        resolve_desktop_state_root(env)
    }

    /// Checks live OS interactive session & permission status whenever supervision is `armed` or a
    /// local lease is `Held`/`Running` (`[BCU-09]`, Blocker #10, `m-6098`).
    ///
    /// Called by `HostServer`'s 250 ms reaper loop. If the session has become locked, disconnected,
    /// or headless — or previously granted OS Accessibility permission was revoked — immediately
    /// triggers full revocation (cancels active worker, cleans retiring generation state dir,
    /// drops OS lock, disarms `armed = false`, bumps epoch + revision, while preserving persisted
    /// `enabled = true`).
    pub async fn check_session_liveness(&self) -> bool {
        if !self.controller.needs_session_liveness_check() {
            return true;
        }
        let env = self.current_env();
        let elig = self.probe_eligibility_async(&env).await;
        if is_headless_session_class(&elig.session_class) {
            let reason =
                elig.reason.unwrap_or_else(|| format!("interactive desktop session lost ({})", elig.session_class));
            let _ = self.controller.revoke_session_lost(&reason).await;
            return false;
        }
        let ax_revoked = {
            let mut slot = self.last_accessibility_granted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let revoked = *slot == Some(true) && elig.accessibility_granted == Some(false);
            *slot = elig.accessibility_granted;
            revoked
        };
        if ax_revoked {
            let reason = elig.reason.unwrap_or_else(|| "Accessibility permission was revoked on this host.".to_owned());
            let _ = self.controller.revoke_session_lost(&reason).await;
            return false;
        }
        true
    }

    /// [`Self::handle_call_with_disconnect`] for a test with no client connection.
    #[cfg(test)]
    pub(crate) async fn handle_call_async(
        &self,
        ctx: DesktopCallContext,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        self.handle_call_with_disconnect(ctx, call, None).await.map(|outcome| outcome.reply)
    }

    /// Executes `DesktopStatus`, `DesktopDone`, or `DesktopRun` with full enqueue and pre-dispatch
    /// revalidation, OS session readiness checks, single-in-flight serialization, teardown
    /// confirmation, and bounded replies. Tied to a client connection's disconnect watch
    /// (`conn_closed`), it cancels queued or running work immediately on EOF / control writer loss
    /// and returns any active [`DesktopHoldRef`] so `HostServer` can revoke an unobserved hold if
    /// delivering the reply fails (`[BCU-09]`, Blocker #7).
    pub(crate) async fn handle_call_with_disconnect(
        &self,
        ctx: DesktopCallContext,
        call: BoardCall,
        mut conn_closed: Option<watch::Receiver<bool>>,
    ) -> Result<DesktopCallOutcome, BoardError> {
        match call {
            BoardCall::DesktopStatus => {
                run_revalidate(&ctx.revalidate, &mut conn_closed).await?;
                let env = self.current_env();
                let mut availability = self.probe_async(&env).await.availability.map(|v| *v);
                run_revalidate(&ctx.revalidate, &mut conn_closed).await?;
                if self.is_browser_auth_active() {
                    availability = Some(Default::default());
                }
                Ok(DesktopCallOutcome {
                    reply: BoardReply::DesktopStatus { snapshot: ctx.lease_view(self.snapshot()), availability },
                    hold: None,
                })
            }
            BoardCall::DesktopDone => {
                run_revalidate(&ctx.revalidate, &mut conn_closed).await?;
                let snapshot = self.controller.release_for_holder(&ctx.holder_key()).await;
                Ok(DesktopCallOutcome {
                    reply: BoardReply::DesktopDone { snapshot: ctx.lease_view(snapshot) },
                    hold: None,
                })
            }
            BoardCall::DesktopRun { op } => {
                let (result, hold) = self.execute_desktop_run_with_disconnect(ctx, op, conn_closed).await?;
                Ok(DesktopCallOutcome { reply: BoardReply::DesktopRun { result }, hold })
            }
            _ => Err(BoardError::Refused("unexpected call routed to desktop service".to_owned())),
        }
    }

    #[cfg(test)]
    pub(crate) async fn execute_desktop_run(
        &self,
        ctx: DesktopCallContext,
        op: DesktopOp,
    ) -> Result<DesktopReply, BoardError> {
        self.execute_desktop_run_with_disconnect(ctx, op, None).await.map(|(reply, _)| reply)
    }

    pub(crate) async fn execute_desktop_run_with_disconnect(
        &self,
        ctx: DesktopCallContext,
        op: DesktopOp,
        mut conn_closed: Option<watch::Receiver<bool>>,
    ) -> Result<(DesktopReply, Option<DesktopHoldRef>), BoardError> {
        // 1. Live authorization check at enqueue.
        run_revalidate(&ctx.revalidate, &mut conn_closed).await?;
        if self.is_browser_auth_active() {
            return Err(BoardError::Refused(SIGN_IN_PAUSE.to_owned()));
        }

        let env = self.current_env();
        let host_id = self.host_id.lock().map(|g| g.clone()).unwrap_or_default();
        let host_label = self.host_label.lock().map(|g| g.clone()).unwrap_or_else(|_| "Local".to_owned());

        // 2. Fast OS session readiness check BEFORE acquiring/queueing the desktop lease.
        let readiness = tokio::select! {
            biased;
            _ = wait_conn_closed(&mut conn_closed) => {
                return Err(BoardError::Refused("desktop caller disconnected".to_owned()));
            }
            r = self.probe_async(&env) => r,
        };
        let session_label = session_label_for_class(&readiness.session_class);
        let target_label = format_target_label(&host_label, session_label.as_deref());
        if is_headless_session_class(&readiness.session_class) {
            let reason = readiness
                .reason
                .unwrap_or_else(|| "No interactive desktop session is available on this host.".to_owned());
            let _ = self.controller.revoke_session_lost(&reason).await;
            return Ok((
                error_reply(target_label, DesktopActionDisposition::NotDelivered, DesktopErrorCode::NoSession, reason),
                None,
            ));
        }
        if readiness.accessibility_granted == Some(false) {
            let reason =
                readiness.reason.unwrap_or_else(|| "Accessibility permission is not granted on this host.".to_owned());
            let _ = self.controller.revoke_session_lost(&reason).await;
            return Ok((
                error_reply(target_label, DesktopActionDisposition::NotDelivered, DesktopErrorCode::Permission, reason),
                None,
            ));
        }
        if let Ok(mut slot) = self.last_accessibility_granted.lock() {
            *slot = readiness.accessibility_granted;
        }

        // 2b + 3. On-demand bounded supervision restore (`m-6098`) followed by exclusive lease +
        //         single in-flight operation slot acquisition (cancelled immediately on caller
        //         disconnect, `[BCU-09]` Blocker #7). At most one retry handles the micro-window
        //         where supervision had <1 ms left during Step 2b and expired right as Step 3 ran.
        let action_name = op_action_name(&op);
        let req = LeaseAcquireRequest {
            host_id,
            host_label: host_label.clone(),
            session_label: session_label.clone(),
            project_id: ctx.project_id,
            project_incarnation: ctx.project_incarnation,
            project_slug: ctx.project_slug.clone(),
            member_id: ctx.member_id,
            member: ctx.member_name.clone(),
            task_db_id: ctx.task_db_id,
            task_id: ctx.task_label.clone(),
            run_gen: ctx.run_gen,
            turn_epoch: ctx.turn_epoch,
            action_mode: Some(action_name.to_owned()),
            ttl_ms: None,
        };
        let mut slot_opt = None;
        for attempt in 0..2u8 {
            if let Err(err) = self.controller.wait_for_supervision_recovery(&ctx.holder_key(), &mut conn_closed).await {
                if matches!(err, LeaseError::Revoked) && is_conn_closed(&conn_closed) {
                    return Err(BoardError::Refused(
                        "desktop caller disconnected while waiting for supervision recovery".to_owned(),
                    ));
                }
                return Ok((
                    error_reply(
                        target_label,
                        DesktopActionDisposition::NotDelivered,
                        err.desktop_error_code(),
                        sanitize_lease_error(&err, ctx.blind_task),
                    ),
                    None,
                ));
            }
            let acquired = tokio::select! {
                biased;
                _ = wait_conn_closed(&mut conn_closed) => {
                    return Err(BoardError::Refused("desktop caller disconnected while queued for lease".to_owned()));
                }
                acquired = self.controller.acquire_op_slot(req.clone()) => acquired,
            };
            match acquired {
                Ok(slot) => {
                    slot_opt = Some(slot);
                    break;
                }
                Err(LeaseError::NotArmed) if attempt == 0 => {
                    // Supervision expired in the micro-window between recovery check and acquire;
                    // loop once so `wait_for_supervision_recovery` handles bounded recovery cleanly.
                    continue;
                }
                Err(err) => {
                    return Ok((
                        error_reply(
                            target_label,
                            DesktopActionDisposition::NotDelivered,
                            err.desktop_error_code(),
                            sanitize_lease_error(&err, ctx.blind_task),
                        ),
                        None,
                    ));
                }
            }
        }
        let Some(slot) = slot_opt else {
            return Ok((
                error_reply(
                    target_label,
                    DesktopActionDisposition::NotDelivered,
                    DesktopErrorCode::Busy,
                    sanitize_lease_error(&LeaseError::SupervisionRecovering, ctx.blind_task),
                ),
                None,
            ));
        };

        // 4. Revalidate live authorization IMMEDIATELY BEFORE adapter dispatch (after acquiring or
        //    promoting from queue, and BEFORE transitioning `Held -> Running`).
        if let Err(board_err) = run_revalidate(&ctx.revalidate, &mut conn_closed).await {
            slot.abort(true);
            return Err(board_err);
        }

        // Coordinate cross-home crash leftovers while holding the newly acquired OS session lock
        // before admitting any new worker (`[BCU-09]`, Blocker #8).
        if slot.newly_acquired {
            let maybe_lock_path = {
                #[cfg(test)]
                {
                    env.text(session_lock::DESKTOP_LOCK_PATH_ENV)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                }
                #[cfg(not(test))]
                {
                    session_lock::DesktopSessionLock::from_env(&env).file_path().map(Path::to_path_buf)
                }
            };
            if let Some(lock_path) = maybe_lock_path {
                let local_state_root = self.resolve_state_root(&env);
                let reconcile_res = tokio::task::spawn_blocking(move || {
                    process::reconcile_session_manifest_while_locked(&lock_path, &local_state_root)
                })
                .await;
                if let Ok(Err(why)) = reconcile_res {
                    slot.abort(true);
                    let _ = self.controller.reconcile_on_open(&env, Err(why.clone()));
                    return Ok((
                        error_reply(
                            target_label,
                            DesktopActionDisposition::NotDelivered,
                            DesktopErrorCode::CleanupPending,
                            why,
                        ),
                        None,
                    ));
                }
            }
        }

        // Re-verify OS session & permission liveness right before dispatch — INCLUDING on reused
        // leases — using the lightweight eligibility probe (zero binary re-hashing). If the
        // session became locked/disconnected/headless or lost Accessibility permission, revoke the
        // lease & disarm immediately while preserving persisted `enabled` (`[BCU-09]`, Blocker #10).
        let elig_now = tokio::select! {
            biased;
            _ = wait_conn_closed(&mut conn_closed) => {
                slot.abort(true);
                return Err(BoardError::Refused("desktop caller disconnected before dispatch".to_owned()));
            }
            r = self.probe_eligibility_async(&env) => r,
        };
        let session_label_now = session_label_for_class(&elig_now.session_class);
        let target_label = format_target_label(&host_label, session_label_now.as_deref());
        if is_headless_session_class(&elig_now.session_class) {
            let reason = elig_now
                .reason
                .unwrap_or_else(|| "No interactive desktop session is available on this host.".to_owned());
            slot.abort(true);
            let _ = self.controller.revoke_session_lost(&reason).await;
            return Ok((
                error_reply(target_label, DesktopActionDisposition::NotDelivered, DesktopErrorCode::NoSession, reason),
                None,
            ));
        }
        if elig_now.accessibility_granted == Some(false) {
            let reason =
                elig_now.reason.unwrap_or_else(|| "Accessibility permission is not granted on this host.".to_owned());
            slot.abort(true);
            let _ = self.controller.revoke_session_lost(&reason).await;
            return Ok((
                error_reply(target_label, DesktopActionDisposition::NotDelivered, DesktopErrorCode::Permission, reason),
                None,
            ));
        }

        if is_conn_closed(&conn_closed) {
            slot.abort(true);
            return Err(BoardError::Refused("desktop caller disconnected before dispatch".to_owned()));
        }

        let (desktop_worker, mut auth_events) = if let Some(browser) = self.browser() {
            let Some((worker, events)) = browser.try_desktop_worker() else {
                slot.abort(true);
                return Err(BoardError::Refused(SIGN_IN_PAUSE.to_owned()));
            };
            (Some(worker), Some(events))
        } else {
            (None, None)
        };

        // 5. Transition `Held -> Running` atomically. Any Stop/revocation racing before this point
        //    returns `NotDelivered` + `Revoked` (cancelled-before-spawn).
        let mutating = is_mutating_op(&op);
        let controller_epoch = slot.controller_epoch;
        let permit = match self.controller.begin_op(slot, action_name, mutating) {
            Ok(permit) => permit,
            Err(err) => {
                return Ok((
                    error_reply(
                        target_label,
                        DesktopActionDisposition::NotDelivered,
                        err.desktop_error_code(),
                        sanitize_lease_error(&err, ctx.blind_task),
                    ),
                    None,
                ));
            }
        };

        // 6. Prepare private per-lease state directory scoped strictly to `(boot_id, lease_generation)`
        //    (`<state_root>/lease-<boot_prefix>-<lease_gen>`, `0o700` on Unix) — never exposed in replies.
        let state_root = self.resolve_state_root(&env);
        let lease_generation = permit.lease_generation;
        let state_dir = lease_state_dir(&state_root, &permit.boot_id, lease_generation);
        let _ = ensure_private_state_dir(&state_dir);

        let lease_id = permit.lease_id.clone();
        let op_id = permit.operation_id.clone();
        let deadline = permit.deadline;
        let spawn_gate_for_disp = Arc::clone(&permit.spawn_gate);
        let cx = ActionContext {
            host_id: permit.host_id,
            host_label: permit.host_label,
            boot_id: permit.boot_id,
            session_label: permit.session_label.or(session_label_now),
            lease_generation,
            controller_epoch,
            operation_id: op_id.clone(),
            deadline,
            cancel: permit.cancel,
            spawn_gate: permit.spawn_gate,
            env,
            state_root,
            state_dir,
            browser_auth_active: self.is_browser_auth_active(),
            browser_pid: self.browser().and_then(|browser| browser.browser_pid()),
        };

        // 7. Run adapter in an isolated task so a per-op timeout or caller disconnect never drops
        //    the adapter future mid-cleanup; a drop guard fails closed to `CleanupPending` if the
        //    worker task panics or aborts unexpectedly.
        let adapter = Arc::clone(&self.adapter);
        let controller_for_worker = Arc::clone(&self.controller);
        let worker_lease_id = lease_id.clone();
        let worker_op_id = op_id.clone();
        let (result_tx, result_rx) = oneshot::channel::<(Result<DesktopReply, DesktopEngineError>, bool, bool)>();

        let pending_browser_fence = Arc::clone(&self.pending_browser_fence);
        tokio::spawn(async move {
            struct PanicFailClosedGuard {
                worker: Option<crate::browser::DesktopWorker>,
                pending: Arc<Mutex<Option<crate::browser::DesktopWorker>>>,
                controller: Arc<DesktopLeaseController>,
                lease_id: String,
                op_id: String,
                armed: bool,
            }
            impl PanicFailClosedGuard {
                fn retain_worker(&mut self) {
                    if let Some(worker) = self.worker.take() {
                        *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(worker);
                    }
                }
            }
            impl Drop for PanicFailClosedGuard {
                fn drop(&mut self) {
                    if self.armed {
                        self.retain_worker();
                        let _ = self.controller.complete_op(
                            &self.lease_id,
                            &self.op_id,
                            CleanupOutcome::CleanupPending(
                                "desktop worker task terminated unexpectedly without cleanup confirmation".to_owned(),
                            ),
                        );
                    }
                }
            }

            let mut guard = PanicFailClosedGuard {
                worker: desktop_worker,
                pending: pending_browser_fence,
                controller: Arc::clone(&controller_for_worker),
                lease_id: worker_lease_id.clone(),
                op_id: worker_op_id.clone(),
                armed: true,
            };
            let res = adapter.execute(cx, op).await;
            let outcome = match &res {
                Err(err) if err.code == DesktopErrorCode::CleanupPending => {
                    guard.retain_worker();
                    CleanupOutcome::CleanupPending(sanitize_message(&err.message))
                }
                _ => CleanupOutcome::Clean,
            };
            let was_revoked = controller_for_worker.complete_op(&worker_lease_id, &worker_op_id, outcome);
            guard.armed = false;
            drop(guard);
            let cleanup_failed = controller_for_worker.is_cleanup_pending();
            let _ = result_tx.send((res, was_revoked, cleanup_failed));
        });

        // If the caller's future is dropped/cancelled mid-op, revoke and cancel the abandoned worker
        // cleanly rather than leaving it running.
        struct CallerAbandonGuard {
            controller: Arc<DesktopLeaseController>,
            lease_id: String,
            op_id: String,
            armed: bool,
        }
        impl Drop for CallerAbandonGuard {
            fn drop(&mut self) {
                if self.armed {
                    let controller = Arc::clone(&self.controller);
                    let lease_id = self.lease_id.clone();
                    let op_id = self.op_id.clone();
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let _ = controller
                                .revoke_op(&lease_id, &op_id, "caller abandoned in-flight desktop call")
                                .await;
                        });
                    }
                }
            }
        }

        let mut abandon_guard = CallerAbandonGuard {
            controller: Arc::clone(&self.controller),
            lease_id: lease_id.clone(),
            op_id: op_id.clone(),
            armed: true,
        };

        let interrupted_disposition =
            if mutating { DesktopActionDisposition::Unknown } else { DesktopActionDisposition::NotDelivered };

        let awaited = tokio::select! {
            biased;
            _ = wait_conn_closed(&mut conn_closed) => {
                // Client disconnected / control writer failed while Running: cancel the active
                // worker immediately and revoke the lease (including any raced `Running -> Held`
                // transition) (`[BCU-09]`, Blocker #7).
                abandon_guard.armed = false;
                let _ = self.controller.revoke_op(&lease_id, &op_id, "desktop caller disconnected").await;
                let _ = self
                    .controller
                    .revoke_unobserved_lease(&lease_id, lease_generation, "desktop caller disconnected")
                    .await;
                return Err(BoardError::Refused("desktop caller disconnected".to_owned()));
            }
            _ = wait_for_sign_in(&mut auth_events) => {
                abandon_guard.armed = false;
                let _ = self.controller.revoke_op(&lease_id, &op_id, SIGN_IN_PAUSE).await;
                let _ = self.controller.revoke_unobserved_lease(&lease_id, lease_generation, SIGN_IN_PAUSE).await;
                let code = if self.controller.is_cleanup_pending() {
                    DesktopErrorCode::CleanupPending
                } else {
                    DesktopErrorCode::Revoked
                };
                return Ok((error_reply(target_label, interrupted_disposition, code, SIGN_IN_PAUSE), None));
            }
            awaited = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), result_rx) => awaited,
        };
        abandon_guard.armed = false;

        match awaited {
            Ok(Ok((res, was_revoked, cleanup_failed))) => {
                if was_revoked {
                    if cleanup_failed {
                        let msg = match &res {
                            Err(err) if err.code == DesktopErrorCode::CleanupPending => sanitize_message(&err.message),
                            _ => "Desktop lease retirement cleanup failed; reconcile required.".to_owned(),
                        };
                        return Ok((
                            error_reply(target_label, interrupted_disposition, DesktopErrorCode::CleanupPending, msg),
                            None,
                        ));
                    }
                    if let Err(err) = res {
                        if err.code == DesktopErrorCode::CleanupPending {
                            return Ok((
                                error_reply(
                                    target_label,
                                    interrupted_disposition,
                                    DesktopErrorCode::CleanupPending,
                                    sanitize_message(&err.message),
                                ),
                                None,
                            ));
                        }
                        // Preserve `NotDelivered` ONLY when the adapter proved cancellation
                        // occurred BEFORE OS start-gate commit (`!spawn_gate.has_spawned()`)
                        // (`[BCU-09]`, Blocker #2/#16).
                        let disp = if err.disposition == DesktopActionDisposition::NotDelivered
                            && !spawn_gate_for_disp.has_spawned()
                        {
                            DesktopActionDisposition::NotDelivered
                        } else {
                            interrupted_disposition
                        };
                        return Ok((
                            error_reply(
                                target_label,
                                disp,
                                DesktopErrorCode::Revoked,
                                "Desktop operation was cancelled.",
                            ),
                            None,
                        ));
                    }
                    return Ok((
                        error_reply(
                            target_label,
                            interrupted_disposition,
                            DesktopErrorCode::Revoked,
                            "Desktop operation was cancelled.",
                        ),
                        None,
                    ));
                }
                match res {
                    Ok(mut reply) => {
                        // The grant may have expired while the worker was running. Never
                        // deliver its observation to a successor turn or a disconnected caller.
                        if let Err(error) = run_revalidate(&ctx.revalidate, &mut conn_closed).await {
                            let _ = self
                                .controller
                                .revoke_unobserved_lease(
                                    &lease_id,
                                    lease_generation,
                                    "desktop caller lost authorization",
                                )
                                .await;
                            return Err(error);
                        }
                        let sign_in = self.is_browser_auth_active()
                            || tokio::select! {
                                biased;
                                _ = wait_for_sign_in(&mut auth_events) => true,
                                _ = std::future::ready(()) => false,
                            };
                        if sign_in || self.controller.snapshot().controller_epoch != controller_epoch {
                            let reason = if sign_in { SIGN_IN_PAUSE } else { "Desktop operation was cancelled." };
                            let _ = self.controller.revoke_unobserved_lease(&lease_id, lease_generation, reason).await;
                            return Ok((
                                error_reply(target_label, interrupted_disposition, DesktopErrorCode::Revoked, reason),
                                None,
                            ));
                        }
                        reply.target_label = target_label;
                        Ok((bound_desktop_reply(reply), Some(DesktopHoldRef { lease_id, lease_generation })))
                    }
                    Err(err) => {
                        let hold = match err.code {
                            DesktopErrorCode::Timeout => {
                                // Adapter hit `cx.deadline` slightly before `timeout_at` woke up:
                                // release the expired lease consistently (per-generation cleanup
                                // runs inside `retire_active` before dropping the OS lock).
                                let _ = self.controller.release_for_holder(&ctx.holder_key()).await;
                                None
                            }
                            DesktopErrorCode::NoSession | DesktopErrorCode::Permission => {
                                let _ = self.controller.revoke_session_lost(&err.message).await;
                                None
                            }
                            DesktopErrorCode::CleanupPending | DesktopErrorCode::Revoked => None,
                            _ => Some(DesktopHoldRef { lease_id, lease_generation }),
                        };
                        Ok((error_reply(target_label, err.disposition, err.code, sanitize_message(&err.message)), hold))
                    }
                }
            }
            Ok(Err(_)) => Ok((
                error_reply(
                    target_label,
                    interrupted_disposition,
                    DesktopErrorCode::CleanupPending,
                    "Desktop worker terminated unexpectedly; cleanup pending.",
                ),
                None,
            )),
            Err(_elapsed) => {
                // Deadline expired: cancel the worker and await teardown confirmation (never orphan!).
                let clean = self.controller.revoke_op(&lease_id, &op_id, "operation deadline exceeded").await;
                if clean {
                    // If `complete_op` raced right as the deadline elapsed, `revoke_op` may have
                    // seen `active_op == None` and left the lease `Held`; ensure the expired hold
                    // is released cleanly (per-generation cleanup runs before OS unlock).
                    let _ = self.controller.release_for_holder(&ctx.holder_key()).await;
                    Ok((
                        error_reply(
                            target_label,
                            interrupted_disposition,
                            DesktopErrorCode::Timeout,
                            "Desktop operation timed out and was cancelled.",
                        ),
                        None,
                    ))
                } else {
                    Ok((
                        error_reply(
                            target_label,
                            interrupted_disposition,
                            DesktopErrorCode::CleanupPending,
                            "Desktop operation timed out and worker cleanup could not be confirmed.",
                        ),
                        None,
                    ))
                }
            }
        }
    }
}

fn is_conn_closed(rx: &Option<watch::Receiver<bool>>) -> bool {
    rx.as_ref().is_some_and(|r| *r.borrow())
}

async fn wait_conn_closed(rx: &mut Option<watch::Receiver<bool>>) {
    match rx.as_mut() {
        Some(r) => {
            let _ = r.wait_for(|&closed| closed).await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn run_revalidate(
    revalidate: &Arc<dyn Fn() -> Result<(), BoardError> + Send + Sync>,
    conn_closed: &mut Option<watch::Receiver<bool>>,
) -> Result<(), BoardError> {
    if is_conn_closed(conn_closed) {
        return Err(BoardError::Refused("desktop caller disconnected".to_owned()));
    }
    let f = Arc::clone(revalidate);
    let task = tokio::task::spawn_blocking(move || f());
    tokio::select! {
        biased;
        _ = wait_conn_closed(conn_closed) => Err(BoardError::Refused("desktop caller disconnected".to_owned())),
        res = task => res.map_err(|_| BoardError::Refused("desktop authorization check failed".to_owned()))?,
    }
}

fn error_reply(
    target_label: String,
    disposition: DesktopActionDisposition,
    code: DesktopErrorCode,
    message: impl Into<String>,
) -> DesktopReply {
    DesktopReply {
        ok: false,
        target_label,
        disposition,
        apps: Vec::new(),
        windows: Vec::new(),
        root: None,
        matches: None,
        frame: None,
        image: None,
        truncated: false,
        incomplete_reason: None,
        message: sanitize_message(&message.into()),
        error_code: Some(code),
    }
}

fn sanitize_lease_error(err: &LeaseError, blind_task: bool) -> String {
    match err {
        LeaseError::ExternalBusy(Some(_)) if blind_task => "Desktop is currently held by another host.".to_owned(),
        LeaseError::ExternalBusy(Some(meta)) => {
            format!(
                "Desktop is currently held by another host ({}, project {}, member {}).",
                meta.host_label, meta.project_slug, meta.member
            )
        }
        LeaseError::ExternalBusy(None) => {
            "Desktop is currently held by another host (owner metadata unreadable).".to_owned()
        }
        LeaseError::UnknownLease(_) => "Desktop lease is no longer valid.".to_owned(),
        other => sanitize_message(&other.to_string()),
    }
}

pub(crate) fn resolve_desktop_state_root(env: &Env) -> PathBuf {
    if let Some(explicit) = env.path("CF4_DESKTOP_STATE_DIR") {
        return explicit;
    }
    if let Some(home) = env.path("CONSENSFLOW4_HOME") {
        return home.join("desktop-state");
    }
    let base = env.path("TMPDIR").or_else(|| env.path("TEMP")).unwrap_or_else(std::env::temp_dir);
    base.join("cf4-desktop-state")
}

fn default_desktop_reconciler() -> DesktopReconciler {
    Arc::new(|env: &Env| {
        let root = resolve_desktop_state_root(env);
        process::reconcile_owned_leftovers(env, &root).map(|_| ())
    })
}

fn sanitize_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_REPLY_MESSAGE_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_REPLY_MESSAGE_CHARS.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Ensures `reply` fits safely under the target serialized ceiling (`48 KiB` for semantic
/// tree/find replies, [`MAX_DESKTOP_REPLY_BYTES`] for screenshot image replies — always well
/// below the 1 MiB IPC frame limit) without ever slicing JSON, opaque tokens, or base64 (`T-1929` §3.1.4).
pub(crate) fn bound_desktop_reply(mut reply: DesktopReply) -> DesktopReply {
    let target_limit = if reply.image.is_some() {
        MAX_DESKTOP_REPLY_BYTES
    } else if reply.root.is_some() || reply.matches.is_some() {
        projection::TARGET_SEMANTIC_REPLY_BYTES
    } else {
        MAX_DESKTOP_REPLY_BYTES
    };
    if serialized_len(&reply) <= target_limit {
        return reply;
    }

    reply.truncated = true;
    if reply.incomplete_reason.is_none() {
        reply.incomplete_reason = Some("reply exceeded wire size bound; inspect a narrower subtree".to_owned());
    }

    // 1. Trim long node values and prune tree depth/breadth progressively.
    for (max_depth, max_nodes, max_val) in
        [(16usize, 250usize, 256usize), (8, 128, 128), (5, 64, 64), (3, 32, 32), (1, 16, 16)]
    {
        if let Some(root) = reply.root.as_mut() {
            let mut remaining = max_nodes;
            prune_node(root, max_depth, &mut remaining, max_val);
        }
        if serialized_len(&reply) <= target_limit {
            return reply;
        }
    }

    // 2. Trim find matches, windows, and apps collections if still over budget.
    while reply.matches.as_ref().is_some_and(|m| !m.is_empty()) && serialized_len(&reply) > target_limit {
        if let Some(matches) = reply.matches.as_mut() {
            let keep = matches.len() / 2;
            matches.truncate(keep);
        }
    }
    while !reply.windows.is_empty() && serialized_len(&reply) > target_limit {
        let keep = reply.windows.len() / 2;
        reply.windows.truncate(keep);
    }
    while !reply.apps.is_empty() && serialized_len(&reply) > target_limit {
        let keep = reply.apps.len() / 2;
        reply.apps.truncate(keep);
    }
    if serialized_len(&reply) > MAX_DESKTOP_REPLY_BYTES {
        reply.root = None;
        reply.matches = None;
        reply.image = None;
        reply.frame = None;
        reply.message = sanitize_message(&reply.message);
    }
    reply
}

fn serialized_len(reply: &DesktopReply) -> usize {
    serde_json::to_vec(reply).map(|v| v.len()).unwrap_or(usize::MAX)
}

fn prune_node(node: &mut DesktopNodeView, depth_left: usize, nodes_left: &mut usize, max_val_chars: usize) {
    if let Some(val) = node.value.as_mut() {
        if val.chars().count() > max_val_chars {
            let truncated: String = val.chars().take(max_val_chars).collect();
            *val = truncated;
        }
    }
    if depth_left == 0 || *nodes_left == 0 {
        node.children.clear();
        return;
    }
    let mut kept = Vec::new();
    for mut child in std::mem::take(&mut node.children) {
        if *nodes_left == 0 {
            break;
        }
        *nodes_left = nodes_left.saturating_sub(1);
        prune_node(&mut child, depth_left - 1, nodes_left, max_val_chars);
        kept.push(child);
    }
    node.children = kept;
}

fn resolve_state_root_from(state_root: &Mutex<Option<PathBuf>>, host_env: &Mutex<Option<Env>>) -> PathBuf {
    if let Ok(slot) = state_root.lock() {
        if let Some(root) = slot.as_ref() {
            return root.clone();
        }
    }
    let env = host_env.lock().ok().and_then(|g| g.clone()).unwrap_or_else(Env::from_process);
    resolve_desktop_state_root(&env)
}

/// Derives the private per-lease state directory strictly scoped to `(boot_id, lease_generation)`:
/// `<state_root>/lease-<boot_prefix>-<lease_gen>` (`[BCU-09]`, Blocker #11).
pub(crate) fn lease_state_dir(state_root: &Path, boot_id: &str, lease_generation: u64) -> PathBuf {
    let prefix = sanitize_boot_prefix(boot_id);
    state_root.join(format!("lease-{prefix}-{lease_generation}"))
}

fn sanitize_boot_prefix(boot_id: &str) -> String {
    let clean: String = boot_id.chars().filter(char::is_ascii_alphanumeric).take(12).collect();
    if clean.is_empty() {
        "boot".to_owned()
    } else {
        clean
    }
}

/// Removes a retiring lease generation's state directory strictly inside `state_root` via
/// [`process::remove_owned_dir_under`], propagating any removal/symlink/boundary failure so
/// [`DesktopLeaseManager::retire_active`] enters `CleanupFailed` BEFORE unlocking the OS lock
/// (`[BCU-09]`, Blocker #9/#11).
fn remove_lease_state_dir(state_root: &Path, dir: &Path) -> Result<(), String> {
    process::remove_owned_dir_under(state_root, dir)
}

fn ensure_private_state_dir(dir: &Path) -> std::io::Result<()> {
    process::ensure_private_dir(dir)
}

/// Host-startup sweep used strictly inside `reconcile_on_open` when no local lease is active.
/// Runtime lease retirement NEVER calls this; it removes only the retiring `(boot_id, lease_gen)`
/// directory inside `DesktopLeaseManager::retire_active` BEFORE dropping the OS lock (`Blocker #11`).
fn sweep_lease_state_dirs(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| n.starts_with("lease-")) {
            let _ = remove_lease_state_dir(root, &entry.path());
        }
    }
}

fn unavailable_readiness_from_error(cx: &ProbeContext, err: DesktopEngineError) -> DesktopReadinessView {
    DesktopReadinessView {
        session_class: session_class_for(&cx.os, &cx.env),
        engine_available: false,
        engine_name: "none".to_owned(),
        engine_version: None,
        semantic_supported: false,
        image_supported: false,
        input_supported: false,
        availability: None,
        accessibility_granted: None,
        screen_recording_granted: None,
        responsible_app: None,
        evidence_level: "probe-only".to_owned(),
        relaunch_required: false,
        reason: Some(err.message),
        remediation: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use cf_proto::DesktopLeaseState;

    use super::*;
    use crate::desktop::session_lock::DesktopSessionLock;
    use crate::lease::DesktopLeaseConfig;

    #[tokio::test]
    async fn transient_sign_in_or_missed_auth_update_fences_in_flight_results() {
        let (tx, rx) = broadcast::channel(1);
        let mut events = Some(rx);
        tokio::select! {
            biased;
            _ = wait_for_sign_in(&mut events) => panic!("idle must not block desktop work"),
            _ = std::future::ready(()) => (),
        }
        tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), wait_for_sign_in(&mut events)).await.unwrap();
        tx.send(()).unwrap();
        tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), wait_for_sign_in(&mut events)).await.unwrap();
    }

    #[derive(Clone)]
    struct FakeAdapter {
        session_class: Arc<Mutex<String>>,
        accessibility_granted: Arc<Mutex<Option<bool>>>,
        behavior: Arc<Mutex<FakeBehavior>>,
        active_calls: Arc<AtomicUsize>,
        max_concurrent: Arc<AtomicUsize>,
        total_calls: Arc<AtomicUsize>,
    }

    #[derive(Clone)]
    enum FakeBehavior {
        ImmediateOk,
        /// Blocks until `cancel` fires (or `unblock` notifies), then exits cleanly.
        BlockUntilCancel {
            started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
            exit_delay: Duration,
        },
        /// Blocks until `release_rx` fires, then returns `Ok(DesktopReply)` (for lost-reply tests).
        #[cfg(unix)]
        BlockUntilReleaseOk {
            started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
            release_rx: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
        },
        /// Ignores cancel and hangs forever (tests teardown timeout -> `CleanupFailed`).
        HangForever {
            started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
        },
        /// Cancellation leaves native cleanup unconfirmed, with or without a reply.
        UnconfirmedCleanup {
            started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
            panic_on_cancel: bool,
        },
    }

    impl FakeAdapter {
        fn new(behavior: FakeBehavior) -> Self {
            Self {
                session_class: Arc::new(Mutex::new("macos-aqua".to_owned())),
                accessibility_granted: Arc::new(Mutex::new(Some(true))),
                behavior: Arc::new(Mutex::new(behavior)),
                active_calls: Arc::new(AtomicUsize::new(0)),
                max_concurrent: Arc::new(AtomicUsize::new(0)),
                total_calls: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn headless() -> Self {
            let fake = Self::new(FakeBehavior::ImmediateOk);
            fake.set_session_class("windows-session-0");
            fake
        }

        fn set_behavior(&self, behavior: FakeBehavior) {
            *self.behavior.lock().unwrap() = behavior;
        }

        fn set_session_class(&self, session_class: &str) {
            *self.session_class.lock().unwrap() = session_class.to_owned();
        }

        #[cfg(unix)]
        fn set_accessibility_granted(&self, granted: Option<bool>) {
            *self.accessibility_granted.lock().unwrap() = granted;
        }
    }

    impl Desktop for FakeAdapter {
        fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
            let class = self.session_class.lock().unwrap().clone();
            let accessibility_granted = *self.accessibility_granted.lock().unwrap();
            Box::pin(async move {
                Ok(DesktopReadinessView {
                    session_class: class,
                    engine_available: true,
                    engine_name: "fake-desktop".to_owned(),
                    engine_version: Some("1.0.0".to_owned()),
                    semantic_supported: accessibility_granted != Some(false),
                    image_supported: false,
                    input_supported: accessibility_granted != Some(false),
                    availability: Some(Box::new(cf_proto::DesktopAvailability {
                        operations: if cx.browser_auth_active {
                            vec![]
                        } else {
                            vec![cf_proto::DesktopOpKind::ListWindows]
                        },
                        ..Default::default()
                    })),
                    accessibility_granted,
                    screen_recording_granted: None,
                    responsible_app: None,
                    evidence_level: "test-fake".to_owned(),
                    relaunch_required: false,
                    reason: (accessibility_granted == Some(false))
                        .then(|| "Accessibility permission is not granted.".to_owned()),
                    remediation: None,
                })
            })
        }

        fn execute(
            &self,
            mut cx: ActionContext,
            op: DesktopOp,
        ) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
            let behavior = self.behavior.lock().unwrap().clone();
            let active = Arc::clone(&self.active_calls);
            let max_c = Arc::clone(&self.max_concurrent);
            let total = Arc::clone(&self.total_calls);
            Box::pin(async move {
                // Materialize per-lease `ad-home` marker inside `cx.state_dir` so Blocker #11
                // tests verify generation-scoped cleanup directly on disk.
                let ad_home = cx.state_dir.join("ad-home");
                let _ = std::fs::create_dir_all(&ad_home);
                let _ = std::fs::write(ad_home.join("marker.txt"), format!("gen-{}", cx.lease_generation));

                total.fetch_add(1, Ordering::SeqCst);
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(cur, Ordering::SeqCst);
                struct ActiveDec(Arc<AtomicUsize>);
                impl Drop for ActiveDec {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let _dec = ActiveDec(active);

                match behavior {
                    FakeBehavior::ImmediateOk => Ok(DesktopReply {
                        ok: true,
                        target_label: "spoofed-by-adapter".to_owned(),
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "ok".to_owned(),
                        error_code: None,
                    }),
                    FakeBehavior::BlockUntilCancel { started_tx, exit_delay } => {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if !*cx.cancel.borrow() {
                            let _ = cx.cancel.changed().await;
                        }
                        if !exit_delay.is_zero() {
                            tokio::time::sleep(exit_delay).await;
                        }
                        let disp = if is_mutating_op(&op) {
                            DesktopActionDisposition::Unknown
                        } else {
                            DesktopActionDisposition::NotDelivered
                        };
                        Err(DesktopEngineError::new(DesktopErrorCode::Revoked, disp, "cancelled"))
                    }
                    #[cfg(unix)]
                    FakeBehavior::BlockUntilReleaseOk { started_tx, release_rx } => {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let maybe_rx = release_rx.lock().unwrap().take();
                        if let Some(rx) = maybe_rx {
                            let _ = rx.await;
                        }
                        Ok(DesktopReply {
                            ok: true,
                            target_label: "ok".to_owned(),
                            disposition: DesktopActionDisposition::DeliveredVerified,
                            apps: Vec::new(),
                            windows: Vec::new(),
                            root: None,
                            matches: None,
                            frame: None,
                            image: None,
                            truncated: false,
                            incomplete_reason: None,
                            message: "ok".to_owned(),
                            error_code: None,
                        })
                    }
                    FakeBehavior::HangForever { started_tx } => {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        std::future::pending::<()>().await;
                        unreachable!()
                    }
                    FakeBehavior::UnconfirmedCleanup { started_tx, panic_on_cancel } => {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if !*cx.cancel.borrow() {
                            let _ = cx.cancel.changed().await;
                        }
                        assert!(!panic_on_cancel, "synthetic adapter panic before cleanup confirmation");
                        Err(DesktopEngineError::new(
                            DesktopErrorCode::CleanupPending,
                            DesktopActionDisposition::Unknown,
                            "child refused to exit",
                        ))
                    }
                }
            })
        }
    }

    /// How long supervision lasts in a test that arms it once and then works through the board: a busy computer
    /// must not see it end before the test does.
    const LONG_SUPERVISE_TTL_MS: u64 = 120_000;

    fn make_service(
        tmp: &tempfile::TempDir,
        adapter: Arc<dyn Desktop>,
        teardown_timeout: Duration,
    ) -> Arc<DesktopService> {
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: LONG_SUPERVISE_TTL_MS,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_secs(5),
            teardown_timeout,
            recovery_wait: Duration::from_millis(120),
            session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
        }));
        let svc = Arc::new(DesktopService::with_adapter_and_controller(
            adapter,
            Arc::new(DesktopLeaseController::with_manager(mgr)),
        ));
        svc.seed_identity("host-a", "boot-1", "mac-studio");
        svc.set_state_root(tmp.path().join("state"));
        svc
    }

    fn call_ctx(project_id: i64, slug: &str, member_id: i64, member: &str, run_gen: i64) -> DesktopCallContext {
        DesktopCallContext {
            project_id,
            project_incarnation: project_id as u64,
            project_slug: slug.to_owned(),
            member_id,
            member_name: member.to_owned(),
            task_db_id: Some(1),
            task_label: Some("T-1".to_owned()),
            run_gen,
            turn_epoch: 0,
            blind_task: false,
            revalidate: Arc::new(|| Ok(())),
        }
    }

    #[tokio::test]
    async fn desktop_trait_is_object_safe_and_default_adapter_reports_unavailable() {
        let adapter: Arc<dyn Desktop> = Arc::new(UnavailableDesktopAdapter);
        let readiness = adapter
            .probe(ProbeContext {
                host_id: "h-1".into(),
                host_label: "Local".into(),
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                env: Env::from_pairs(std::iter::empty::<(&str, &str)>()),
                browser_auth_active: false,
            })
            .await
            .unwrap();
        assert!(!readiness.engine_available);
        assert_eq!(readiness.evidence_level, "probe-only");

        let (_tx, cancel) = watch::channel(false);
        let err = adapter
            .execute(
                ActionContext {
                    host_id: "h-1".into(),
                    host_label: "Local".into(),
                    boot_id: "b-1".into(),
                    session_label: None,
                    lease_generation: 1,
                    controller_epoch: 1,
                    operation_id: "op-1".into(),
                    deadline: Instant::now() + Duration::from_secs(5),
                    cancel,
                    spawn_gate: Arc::new(SpawnGate::new()),
                    env: Env::from_pairs(std::iter::empty::<(&str, &str)>()),
                    state_root: PathBuf::from("/tmp/cf4-desktop-test"),
                    state_dir: PathBuf::from("/tmp/cf4-desktop-test/lease-1"),
                    browser_auth_active: false,
                    browser_pid: None,
                },
                DesktopOp::ListApps,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, DesktopErrorCode::Unsupported);
        assert_eq!(err.disposition, DesktopActionDisposition::NotDelivered);
    }

    #[test]
    fn target_label_formatting_and_reply_size_bounding() {
        assert_eq!(format_target_label("mac-studio", Some("Aqua")), "Desktop · mac-studio · Aqua");
        assert_eq!(format_target_label("mac-studio", None), "Desktop · mac-studio");

        // Build an oversized tree (> 1 MiB) and confirm bound_desktop_reply brings it safely under budget.
        let big_val = "x".repeat(4_096);
        let children: Vec<DesktopNodeView> = (0..350)
            .map(|i| DesktopNodeView {
                handle: format!("el-{i}"),
                role: "text".into(),
                label: format!("Field {i}"),
                state: vec!["enabled".into()],
                actions: Vec::new(),
                value: Some(big_val.clone()),
                children: Vec::new(),
            })
            .collect();
        let reply = DesktopReply {
            ok: true,
            target_label: "Desktop · mac-studio · Aqua".into(),
            disposition: DesktopActionDisposition::DeliveredVerified,
            apps: Vec::new(),
            windows: Vec::new(),
            root: Some(DesktopNodeView {
                handle: "root".into(),
                role: "window".into(),
                label: "Big".into(),
                state: Vec::new(),
                actions: Vec::new(),
                value: None,
                children,
            }),
            matches: None,
            frame: None,
            image: None,
            truncated: false,
            incomplete_reason: None,
            message: "ok".into(),
            error_code: None,
        };
        assert!(serde_json::to_vec(&reply).unwrap().len() > MAX_FRAME_BYTES);
        let bounded = bound_desktop_reply(reply);
        assert!(bounded.truncated);
        assert!(bounded.incomplete_reason.is_some());
        assert!(serde_json::to_vec(&bounded).unwrap().len() <= MAX_DESKTOP_REPLY_BYTES);
    }

    #[tokio::test]
    async fn headless_session_refused_with_no_session_before_adapter_dispatch() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeAdapter::headless());
        let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(200));
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        let reply = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await.unwrap();
        assert!(!reply.ok);
        assert_eq!(reply.error_code, Some(DesktopErrorCode::NoSession));
        assert_eq!(reply.disposition, DesktopActionDisposition::NotDelivered);
        assert_eq!(reply.target_label, "Desktop · mac-studio · Session 0");
        assert_eq!(fake.total_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn sign_in_interrupts_and_drains_desktop_before_launch_then_cleanup_reopens_it() {
        use cf_proto::{HostRequest, HostResponse};
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = oneshot::channel();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
            started_tx: Arc::new(Mutex::new(Some(tx))),
            exit_delay: Duration::ZERO,
        }));
        let service = make_service(&tmp, fake.clone(), Duration::from_secs(1));
        let active = Arc::clone(&fake.active_calls);
        let (browser, request) = crate::browser::BrowserService::desktop_test_browser(tmp.path(), move || {
            assert_eq!(active.load(Ordering::SeqCst), 0, "manual launch raced the desktop adapter");
        });
        service.set_browser(&browser);
        service.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        let run = |svc: Arc<DesktopService>| async move {
            svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListWindows { app: None }).await
        };
        let running = tokio::spawn(run(Arc::clone(&service)));
        rx.await.unwrap();
        let request = tokio::task::spawn_blocking(move || {
            assert!(matches!(
                request(HostRequest::BrowserAuthOpen { request_id: None }),
                HostResponse::BrowserAuth { .. }
            ));
            request
        })
        .await
        .unwrap();
        let suppressed = running.await.unwrap().unwrap();
        assert_eq!(suppressed.error_code, Some(DesktopErrorCode::Revoked));
        assert!(suppressed.windows.is_empty());
        assert_eq!(suppressed.message, SIGN_IN_PAUSE);
        assert!(matches!(run(Arc::clone(&service)).await, Err(BoardError::Refused(_))));
        assert_eq!(fake.total_calls.load(Ordering::SeqCst), 1);
        assert!(matches!(request(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        fake.set_behavior(FakeBehavior::ImmediateOk);
        assert!(run(service).await.unwrap().ok);
    }

    #[tokio::test]
    async fn sign_in_and_retry_wait_for_reconciliation_after_cleanup_pending() {
        check_unconfirmed_cleanup_blocks_sign_in(false).await;
    }

    #[tokio::test]
    async fn sign_in_and_retry_wait_for_reconciliation_after_worker_panic() {
        check_unconfirmed_cleanup_blocks_sign_in(true).await;
    }

    async fn check_unconfirmed_cleanup_blocks_sign_in(panic_on_cancel: bool) {
        use cf_proto::{HostRequest, HostResponse};

        async fn assert_open_blocked<F: Fn(HostRequest) -> HostResponse + Send + 'static>(request: F) -> F {
            tokio::task::spawn_blocking(move || {
                let reply = request(HostRequest::BrowserAuthOpen { request_id: None });
                assert!(matches!(reply, HostResponse::Error { code, .. } if code == "browser-cleanup-pending"));
                request
            })
            .await
            .unwrap()
        }

        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = oneshot::channel();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::UnconfirmedCleanup {
            started_tx: Arc::new(Mutex::new(Some(tx))),
            panic_on_cancel,
        }));
        let service = make_service(&tmp, fake.clone(), Duration::from_secs(1));
        let launches = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&launches);
        let (browser, request) = crate::browser::BrowserService::desktop_test_browser(tmp.path(), move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        service.set_browser(&browser);
        service.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        let worker = Arc::clone(&service);
        let running = tokio::spawn(async move {
            worker.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await
        });
        rx.await.unwrap();
        let (_peer, peer_open) = crate::browser::BrowserService::desktop_test_browser_in_session(
            &tmp.path().join("peer"),
            &tmp.path().join("desktop.lock"),
            || {},
        );
        let request = assert_open_blocked(request).await;
        assert_eq!(running.await.unwrap().unwrap().error_code, Some(DesktopErrorCode::CleanupPending));
        let peer_open = assert_open_blocked(peer_open).await;
        assert_eq!(fake.active_calls.load(Ordering::SeqCst), 0);
        assert!(service.controller().is_cleanup_pending());
        assert_eq!(launches.load(Ordering::SeqCst), 0);

        // A second open after the task has exited must still fail if the
        // reconciler could not prove that the native worker is gone.
        service.set_reconciler(Arc::new(|_| Err("still pending".into())));
        assert!(!service.reconcile_on_open(&Env::default()));
        let request = assert_open_blocked(request).await;
        let peer_open = assert_open_blocked(peer_open).await;
        assert_eq!(launches.load(Ordering::SeqCst), 0);

        service.set_reconciler(Arc::new(|_| Ok(())));
        assert!(service.reconcile_on_open(&Env::default()));
        assert!(matches!(
            peer_open(HostRequest::BrowserAuthOpen { request_id: None }),
            HostResponse::BrowserAuth { .. }
        ));
        assert!(matches!(peer_open(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert!(matches!(request(HostRequest::BrowserAuthOpen { request_id: None }), HostResponse::BrowserAuth { .. }));
        assert_eq!(launches.load(Ordering::SeqCst), 1);
        assert!(matches!(request(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert!(browser.desktop_allowed());
    }

    #[tokio::test]
    async fn sign_in_during_final_revalidation_suppresses_an_already_successful_observation() {
        use cf_proto::{HostRequest, HostResponse};
        let tmp = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
        let service = make_service(&tmp, fake.clone(), Duration::from_secs(1));
        let (browser, request) = crate::browser::BrowserService::desktop_test_browser(tmp.path(), || {});
        service.set_browser(&browser);
        service.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        // Start and complete sign-in after the adapter returned, before the
        // reply leaves the host. A snapshot of the current status would miss it.
        let mut ctx = call_ctx(1, "alpha", 10, "w1", 1);
        let request = Mutex::new(request);
        ctx.revalidate = Arc::new(move || {
            if fake.total_calls.load(Ordering::SeqCst) != 0 {
                let request = request.lock().unwrap();
                assert!(matches!(
                    request(HostRequest::BrowserAuthOpen { request_id: None }),
                    HostResponse::BrowserAuth { .. }
                ));
                assert!(matches!(request(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
            }
            Ok(())
        });
        let (reply, hold) = service.execute_desktop_run_with_disconnect(ctx, DesktopOp::ListApps, None).await.unwrap();
        assert!(browser.desktop_allowed());
        assert_eq!(reply.error_code, Some(DesktopErrorCode::Revoked));
        assert_eq!(reply.message, SIGN_IN_PAUSE);
        assert!(hold.is_none());
    }

    #[tokio::test]
    async fn interrupted_mutating_op_returns_unknown_while_read_only_returns_not_delivered() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx1, rx1) = oneshot::channel();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
            started_tx: Arc::new(Mutex::new(Some(tx1))),
            exit_delay: Duration::from_millis(40),
        }));
        let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(500));
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        // 1. Mutating op (`InvokeControl`) interrupted by human Stop -> `Unknown` + `Revoked`.
        let svc_op = Arc::clone(&svc);
        let op_task = tokio::spawn(async move {
            svc_op
                .execute_desktop_run(
                    call_ctx(1, "alpha", 10, "w1", 1),
                    DesktopOp::InvokeControl { element_handle: "el-1".into() },
                )
                .await
        });
        rx1.await.unwrap();

        let svc_stop = Arc::clone(&svc);
        let stop_task =
            tokio::spawn(async move { svc_stop.controller().force_stop_async(Some("host-a"), Some("boot-1")).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(svc.snapshot().state, DesktopLeaseState::Stopping);

        let (received, completed, ack_snap) = stop_task.await.unwrap().unwrap();
        assert!(received && completed);
        assert_eq!(ack_snap.state, DesktopLeaseState::StoppedLatched);
        let mut_reply = op_task.await.unwrap().unwrap();
        assert!(!mut_reply.ok);
        assert_eq!(mut_reply.error_code, Some(DesktopErrorCode::Revoked));
        assert_eq!(mut_reply.disposition, DesktopActionDisposition::Unknown);

        // Same-turn reentry blocked even after re-arm!
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        let blocked = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await.unwrap();
        assert!(!blocked.ok);
        assert_eq!(blocked.error_code, Some(DesktopErrorCode::Revoked));
        assert_eq!(blocked.disposition, DesktopActionDisposition::NotDelivered);

        // 2. Read-only op (`ListApps`) on a NEW run (`run_gen: 2`) interrupted by Stop -> `NotDelivered` + `Revoked`.
        let (tx2, rx2) = oneshot::channel();
        fake.set_behavior(FakeBehavior::BlockUntilCancel {
            started_tx: Arc::new(Mutex::new(Some(tx2))),
            exit_delay: Duration::from_millis(20),
        });
        let svc_op2 = Arc::clone(&svc);
        let read_task = tokio::spawn(async move {
            svc_op2.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListApps).await
        });
        rx2.await.unwrap();
        let (received2, completed2, _) =
            svc.controller().force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
        assert!(received2 && completed2);
        let read_reply = read_task.await.unwrap().unwrap();
        assert!(!read_reply.ok);
        assert_eq!(read_reply.error_code, Some(DesktopErrorCode::Revoked));
        assert_eq!(read_reply.disposition, DesktopActionDisposition::NotDelivered);
    }

    #[tokio::test]
    async fn cleanup_pending_and_hanging_child_block_rearm_until_reconcile_on_open() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx1, rx1) = oneshot::channel();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::UnconfirmedCleanup {
            started_tx: Arc::new(Mutex::new(Some(tx1))),
            panic_on_cancel: false,
        }));
        let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(120));
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();

        let svc_op = Arc::clone(&svc);
        let op_task = tokio::spawn(async move {
            svc_op
                .execute_desktop_run(
                    call_ctx(1, "alpha", 10, "w1", 1),
                    DesktopOp::SetText {
                        element_handle: "el-2".into(),
                        text: "hello".into(),
                        mode: cf_proto::DesktopTextMode::Replace,
                    },
                )
                .await
        });
        rx1.await.unwrap();
        let (received, completed, snap) =
            svc.controller().force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
        assert!(received && !completed);
        assert_eq!(snap.state, DesktopLeaseState::CleanupFailed);
        assert!(snap.cleanup_pending);
        let reply = op_task.await.unwrap().unwrap();
        assert_eq!(reply.error_code, Some(DesktopErrorCode::CleanupPending));
        assert_eq!(reply.disposition, DesktopActionDisposition::Unknown);

        // Re-arm refused while cleanup_pending.
        assert!(matches!(
            svc.controller().supervise_arm(2, Some("host-a"), Some("boot-1"), Some(5_000)),
            Err(LeaseError::CleanupPending)
        ));

        // Reconciler returning Err keeps CleanupFailed; reconciler returning Ok restores Idle.
        svc.set_reconciler(Arc::new(|_| Err("still dirty".to_owned())));
        assert!(!svc.reconcile_on_open(&Env::default()));
        assert_eq!(svc.snapshot().state, DesktopLeaseState::CleanupFailed);

        svc.set_reconciler(Arc::new(|_| Ok(())));
        assert!(svc.reconcile_on_open(&Env::default()));
        assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
        assert!(!svc.snapshot().cleanup_pending);

        // Also test a child that hangs completely past teardown_timeout.
        let (tx2, rx2) = oneshot::channel();
        fake.set_behavior(FakeBehavior::HangForever { started_tx: Arc::new(Mutex::new(Some(tx2))) });
        svc.controller().supervise_arm(3, Some("host-a"), Some("boot-1"), Some(5_000)).unwrap();
        let svc_op2 = Arc::clone(&svc);
        let _hung = tokio::spawn(async move {
            svc_op2
                .execute_desktop_run(
                    call_ctx(1, "alpha", 10, "w1", 2),
                    DesktopOp::Scroll {
                        element_handle: "el-3".into(),
                        direction: cf_proto::DesktopScrollDirection::Down,
                        amount: Some(2),
                    },
                )
                .await
        });
        rx2.await.unwrap();
        let (rec2, comp2, snap2) = svc.controller().force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
        assert!(rec2 && !comp2);
        assert_eq!(snap2.state, DesktopLeaseState::CleanupFailed);
        assert!(snap2.cleanup_pending);
    }

    #[tokio::test]
    async fn desktop_done_releases_only_own_lease_and_promotes_revalidated_waiter() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
        let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(200));
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        // Member A runs an op -> keeps lease in `Held`.
        let r1 = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "wa", 1), DesktopOp::ListApps).await.unwrap();
        assert!(r1.ok);
        assert_eq!(r1.target_label, "Desktop · mac-studio · Aqua");
        assert_eq!(svc.snapshot().state, DesktopLeaseState::Held);
        assert_eq!(svc.snapshot().holder.unwrap().member, "wa");

        // Member B calling DesktopDone MUST NOT release Member A's lease!
        let BoardReply::DesktopDone { snapshot: after_b_done } =
            svc.handle_call_async(call_ctx(2, "beta", 20, "wb", 1), BoardCall::DesktopDone).await.unwrap()
        else {
            panic!("expected DesktopDone");
        };
        assert_eq!(after_b_done.state, DesktopLeaseState::Held);
        assert_eq!(after_b_done.holder.unwrap().member, "wa");

        // Queue two waiters behind Member A: Waiter B (whose revalidation will fail on promotion!)
        // and Waiter C (valid!).
        let b_allowed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let b_flag = Arc::clone(&b_allowed);
        let mut ctx_b = call_ctx(2, "beta", 20, "wb", 1);
        ctx_b.revalidate = Arc::new(move || {
            if b_flag.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(BoardError::Refused("wb stopped while waiting".to_owned()))
            }
        });
        let svc_b = Arc::clone(&svc);
        let task_b = tokio::spawn(async move { svc_b.execute_desktop_run(ctx_b, DesktopOp::ListApps).await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let svc_c = Arc::clone(&svc);
        let task_c = tokio::spawn(async move {
            svc_c.execute_desktop_run(call_ctx(3, "gamma", 30, "wc", 1), DesktopOp::ListApps).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(svc.snapshot().queue.len(), 2);

        // Invalidate B right before Member A calls DesktopDone -> B is refused on promotion AND C
        // is automatically promoted and succeeds!
        b_allowed.store(false, Ordering::SeqCst);
        let BoardReply::DesktopDone { .. } =
            svc.handle_call_async(call_ctx(1, "alpha", 10, "wa", 1), BoardCall::DesktopDone).await.unwrap()
        else {
            panic!("expected DesktopDone");
        };

        assert!(matches!(task_b.await.unwrap(), Err(BoardError::Refused(_))));
        let rc = task_c.await.unwrap().unwrap();
        assert!(rc.ok);
        assert_eq!(svc.snapshot().holder.unwrap().member, "wc");
        assert_eq!(fake.max_concurrent.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn same_holder_concurrent_runs_serialize_and_per_op_timeout_cancels_cleanly_or_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx1, rx1) = oneshot::channel();
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
            started_tx: Arc::new(Mutex::new(Some(tx1))),
            exit_delay: Duration::from_millis(15),
        }));
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 30_000,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_millis(80),
            teardown_timeout: Duration::from_millis(120),
            recovery_wait: Duration::from_millis(120),
            session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
        }));
        let svc = Arc::new(DesktopService::with_adapter_and_controller(
            Arc::clone(&fake) as Arc<dyn Desktop>,
            Arc::new(DesktopLeaseController::with_manager(mgr)),
        ));
        svc.seed_identity("host-a", "boot-1", "mac-studio");
        svc.set_state_root(tmp.path().join("state"));
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();

        // 1. Mutating op hits per-op timeout -> cancels worker cleanly -> returns Timeout + Unknown.
        let reply = svc
            .execute_desktop_run(
                call_ctx(1, "alpha", 10, "w1", 1),
                DesktopOp::InvokeControl { element_handle: "btn-1".into() },
            )
            .await
            .unwrap();
        rx1.await.unwrap();
        assert!(!reply.ok);
        assert_eq!(reply.error_code, Some(DesktopErrorCode::Timeout));
        assert_eq!(reply.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);

        // 2. Two concurrent ops from the SAME holder serialize cleanly (`max_concurrent == 1`).
        fake.set_behavior(FakeBehavior::ImmediateOk);
        let s1 = Arc::clone(&svc);
        let s2 = Arc::clone(&svc);
        let (r1, r2) = tokio::join!(
            s1.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListApps),
            s2.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListWindows { app: None }),
        );
        assert!(r1.unwrap().ok);
        assert!(r2.unwrap().ok);
        assert_eq!(fake.max_concurrent.load(Ordering::SeqCst), 1);

        // 3. Mutating op hits per-op timeout AND hangs -> enters CleanupFailed + returns CleanupPending + Unknown.
        let (tx2, rx2) = oneshot::channel();
        fake.set_behavior(FakeBehavior::HangForever { started_tx: Arc::new(Mutex::new(Some(tx2))) });
        let reply2 = svc
            .execute_desktop_run(
                call_ctx(1, "alpha", 10, "w1", 2),
                DesktopOp::SetText {
                    element_handle: "in-1".into(),
                    text: "abc".into(),
                    mode: cf_proto::DesktopTextMode::Replace,
                },
            )
            .await
            .unwrap();
        rx2.await.unwrap();
        assert!(!reply2.ok);
        assert_eq!(reply2.error_code, Some(DesktopErrorCode::CleanupPending));
        assert_eq!(reply2.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(svc.snapshot().state, DesktopLeaseState::CleanupFailed);
    }

    #[tokio::test]
    async fn peer_status_and_admission_follow_a_sign_in_through_its_pending_close() {
        use crate::browser::BrowserService;
        use cf_proto::{HostRequest, HostResponse};

        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("desktop.lock");
        let (_a, request) = BrowserService::desktop_test_browser_with_cleanup(&tmp.path().join("a"), &lock, 1, || {});
        let (b, _peer) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("b"), &lock, || {});
        let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
        let svc = make_service(&tmp, fake.clone(), Duration::from_secs(1));
        svc.set_browser(&b);
        svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(10_000)).unwrap();
        let ctx = || call_ctx(1, "beta", 20, "wb", 1);
        let available = || async {
            let BoardReply::DesktopStatus { availability: Some(ops), snapshot } =
                svc.handle_call_async(ctx(), BoardCall::DesktopStatus).await.unwrap()
            else {
                panic!("missing peer status")
            };
            assert!(snapshot.armed && snapshot.enabled);
            ops
        };
        let list = || svc.execute_desktop_run(ctx(), DesktopOp::ListWindows { app: None });
        let initial = available().await;
        assert!(initial.supports_op(cf_proto::DesktopOpKind::ListWindows));
        // Merely enabling desktop does not exclude sign-in.
        assert!(matches!(request(HostRequest::BrowserAuthOpen { request_id: None }), HostResponse::BrowserAuth { .. }));
        for pending in [false, true] {
            if pending {
                assert!(
                    matches!(request(HostRequest::BrowserAuthStop), HostResponse::Error {code, ..} if code == "browser-cleanup-pending")
                );
            }
            assert_eq!(available().await, cf_proto::DesktopAvailability::default());
            assert!(matches!(list().await, Err(BoardError::Refused(message)) if message == SIGN_IN_PAUSE));
            assert_eq!(fake.total_calls.load(Ordering::SeqCst), 0);
        }
        assert!(matches!(request(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert_eq!(available().await, initial);
        assert!(list().await.unwrap().ok);
    }

    #[tokio::test]
    async fn two_home_desktop_services_keep_external_busy_until_stopping_worker_exits() {
        use crate::browser::BrowserService;
        use cf_proto::{HostRequest, HostResponse};

        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("shared-session.lock");
        let (tx, rx) = oneshot::channel();
        let fake_a = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
            started_tx: Arc::new(Mutex::new(Some(tx))),
            exit_delay: Duration::from_millis(60),
        }));
        let fake_b = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));

        let env = Env::from_pairs([(session_lock::DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref())]);
        let svc_a = Arc::new(DesktopService::with_adapter(Arc::clone(&fake_a) as Arc<dyn Desktop>));
        let svc_b = Arc::new(DesktopService::with_adapter(Arc::clone(&fake_b) as Arc<dyn Desktop>));
        let (browser_a, request_a) =
            BrowserService::desktop_test_browser_in_session(&tmp.path().join("home-a"), &lock_path, || {});
        let launches = Arc::new(AtomicUsize::new(0));
        let on_start = Arc::clone(&launches);
        let (browser_b, request_b) =
            BrowserService::desktop_test_browser_in_session(&tmp.path().join("home-b"), &lock_path, move || {
                on_start.fetch_add(1, Ordering::SeqCst);
            });
        svc_a.set_browser(&browser_a);
        svc_b.set_browser(&browser_b);
        svc_a.seed_identity("home-a", "boot-a", "Mac-A");
        svc_b.seed_identity("home-b", "boot-b", "Mac-B");
        assert!(svc_a.reconcile_on_open(&env));
        assert!(svc_b.reconcile_on_open(&env));
        svc_a.set_state_root(tmp.path().join("state-a"));
        svc_b.set_state_root(tmp.path().join("state-b"));

        svc_a.controller().supervise_arm(1, Some("home-a"), Some("boot-a"), Some(5_000)).unwrap();
        svc_b.controller().supervise_arm(2, Some("home-b"), Some("boot-b"), Some(5_000)).unwrap();

        let sa = Arc::clone(&svc_a);
        let op_a = tokio::spawn(async move {
            sa.execute_desktop_run(call_ctx(1, "alpha", 10, "wa", 1), DesktopOp::ListApps).await
        });
        rx.await.unwrap();

        // The second home has no local workers and cannot interrupt A.
        let open_b = || request_b(HostRequest::BrowserAuthOpen { request_id: None });
        assert!(matches!(open_b(), HostResponse::Error { code, .. } if code == "browser-cleanup-pending"));
        assert_eq!(launches.load(Ordering::SeqCst), 0);

        // While Host A is Running, Host B sees ExternalBusy and refuses acquire with Busy.
        assert_eq!(svc_b.snapshot().state, DesktopLeaseState::ExternalBusy);
        let busy_reply =
            svc_b.execute_desktop_run(call_ctx(2, "beta", 20, "wb", 1), DesktopOp::ListApps).await.unwrap();
        assert!(!busy_reply.ok);
        assert_eq!(busy_reply.error_code, Some(DesktopErrorCode::Busy));

        // Begin stopping Host A: while worker is still exiting (Stopping), Host B STILL sees ExternalBusy!
        let rev = svc_a.fence_project(1, "closing alpha");
        assert_eq!(svc_a.snapshot().state, DesktopLeaseState::Stopping);
        assert_eq!(svc_b.snapshot().state, DesktopLeaseState::ExternalBusy);

        // Once Host A confirms worker exit, OS lock drops and Host B succeeds cleanly!
        assert!(rev.wait().await);
        let _ = op_a.await.unwrap().unwrap();
        assert_eq!(svc_b.snapshot().state, DesktopLeaseState::Idle);
        assert!(matches!(open_b(), HostResponse::BrowserAuth { .. }));
        assert_eq!(launches.load(Ordering::SeqCst), 1);
        assert!(matches!(request_b(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        let ok_b = svc_b.execute_desktop_run(call_ctx(2, "beta", 20, "wb", 1), DesktopOp::ListApps).await.unwrap();
        assert!(ok_b.ok);
        assert_eq!(svc_b.snapshot().holder.unwrap().project_slug, "beta");
        // An idle lease is fine. A new worker under B's existing lease
        // cannot inspect A's manual sign-in until confirmed closure.
        assert!(matches!(
            request_a(HostRequest::BrowserAuthOpen { request_id: None }),
            HostResponse::BrowserAuth { .. }
        ));
        let list = || svc_b.execute_desktop_run(call_ctx(2, "beta", 20, "wb", 1), DesktopOp::ListWindows { app: None });
        assert!(matches!(list().await, Err(BoardError::Refused(message)) if message == SIGN_IN_PAUSE));
        assert_eq!(fake_b.total_calls.load(Ordering::SeqCst), 1);
        assert!(matches!(request_a(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert!(list().await.unwrap().ok);
        assert_eq!(fake_b.total_calls.load(Ordering::SeqCst), 2);
    }

    #[cfg(unix)]
    mod integration {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        use cf_base::time::ManualClock;
        use cf_harness::{
            DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
            Named, StatusSource,
        };
        use cf_proto::{
            BoardCall, BoardReply, CapabilityMode, DesktopActionDisposition, DesktopErrorCode, DesktopLeaseState,
            DesktopOp, HarnessEffectiveIntegration, HostRequest, HostResponse, MemberRole, SessionMode,
            PROTOCOL_VERSION,
        };
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        use tokio::net::UnixStream;
        use tokio::sync::oneshot;

        use super::*;
        use crate::board::{BoardConfig, BoardRuntime, Leftovers};
        use crate::client::HostClient;
        use crate::registry::PaneRegistry;
        use crate::server::{HostServer, WireFrame};

        struct SleepHarness;
        impl Harness for SleepHarness {
            fn id(&self) -> &'static str {
                "claude"
            }
            fn meta(&self) -> HarnessMeta {
                HarnessMeta {
                    id: "claude",
                    display_name: "Claude Code",
                    program: "",
                    capabilities: HarnessCapabilities { supports_mcp: true, ..Default::default() },
                    install: InstallPaths::default(),
                    asks_folder_trust: false,
                    login_args: &[],
                }
            }
            fn flags(&self) -> &'static [Flag] {
                &[]
            }
            fn launch(&self, _: &MemberLaunch<'_>) -> LaunchSpec {
                LaunchSpec {
                    program: "/bin/sh".to_owned(),
                    args: vec!["-c".to_owned(), "exec /bin/sleep 60".to_owned()],
                    env: Vec::new(),
                    files: Vec::new(),
                    door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                    status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                    briefed: true,
                    conversation: Named::NotKept,
                }
            }
        }

        struct BoardFixture {
            _tmp: tempfile::TempDir,
            rt: Arc<BoardRuntime>,
            desktop: Arc<DesktopService>,
            fake: Arc<FakeAdapter>,
            proj_a: cf_ledger::Project,
            proj_b: cf_ledger::Project,
            chief_a: cf_ledger::Member,
            worker_a: cf_ledger::Member,
            chief_b: cf_ledger::Member,
            counsel_a: cf_ledger::Member,
        }

        impl BoardFixture {
            fn new(behavior: FakeBehavior, teardown_timeout: Duration) -> Self {
                let tmp = tempfile::tempdir().unwrap();
                let repo_a = tmp.path().join("repo-a");
                let repo_b = tmp.path().join("repo-b");
                std::fs::create_dir_all(&repo_a).unwrap();
                std::fs::create_dir_all(&repo_b).unwrap();
                let ledger_path = tmp.path().join("board.sqlite3");
                let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();

                let proj_a = ledger.project_add("proj-a", "Project A", &repo_a.to_string_lossy(), 1000).unwrap();
                let proj_b = ledger.project_add("proj-b", "Project B", &repo_b.to_string_lossy(), 1000).unwrap();

                let add_member = |project_id, name, role| {
                    ledger
                        .member_add(
                            &cf_ledger::NewMember {
                                project_id,
                                name,
                                role,
                                harness: "claude",
                                model: None,
                                effort: None,
                                model_name: None,
                                args: &[],
                                pass: &format!("legacy-{project_id}-{name}"),
                                tier: (role == MemberRole::Worker).then_some(cf_proto::Tier::Standard),
                                roles: &[],
                            },
                            1000,
                        )
                        .unwrap()
                };
                let chief_a = add_member(proj_a.id, "chief-a", MemberRole::Chief);
                let worker_a = add_member(proj_a.id, "w-a", MemberRole::Worker);
                let chief_b = add_member(proj_b.id, "chief-b", MemberRole::Chief);
                let counsel_a = add_member(proj_a.id, "counsel-a", MemberRole::Counsel);

                let fake = Arc::new(FakeAdapter::new(behavior));
                let desktop = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, teardown_timeout);
                let lock_path = tmp.path().join("desktop.lock");
                let env = Env::from_pairs([
                    ("HOME", tmp.path().to_string_lossy().as_ref()),
                    ("PATH", "/usr/bin:/bin"),
                    (session_lock::DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
                ]);
                let cfg = BoardConfig {
                    ledger_path,
                    launches_root: tmp.path().join("launches"),
                    cf4: PathBuf::from("/usr/bin/true"),
                    env,
                    harnesses: vec![Arc::new(SleepHarness)],
                    leftovers: Leftovers::End,
                    #[cfg(feature = "fault-inject")]
                    crash_at: None,
                };
                let rt = BoardRuntime::open_with_services(
                    ledger,
                    Arc::new(ManualClock::at(1000)),
                    cfg,
                    &tmp.path().join("host.sock"),
                    Arc::new(PaneRegistry::new()),
                    Arc::new(crate::browser::BrowserService::new()),
                    Arc::clone(&desktop),
                    tokio::runtime::Handle::current(),
                )
                .unwrap();
                assert!(Arc::ptr_eq(&desktop.browser().unwrap(), rt.browser()));
                rt.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow), None).unwrap();
                // Resume both projects so standing seats start and acquire live grants.
                rt.handle(None, Some(&proj_a.slug), None, None, BoardCall::ProjectResume).unwrap();
                rt.handle(None, Some(&proj_b.slug), None, None, BoardCall::ProjectResume).unwrap();
                let start_counsel = BoardCall::MemberStart { name: counsel_a.name.clone() };
                rt.handle(None, Some(&proj_a.slug), None, None, start_counsel).unwrap();
                rt.set_launched_computer_for_test(chief_a.id, None, HarnessEffectiveIntegration::ConsensFlow);
                rt.set_launched_computer_for_test(chief_b.id, None, HarnessEffectiveIntegration::ConsensFlow);
                rt.set_launched_computer_for_test(counsel_a.id, None, HarnessEffectiveIntegration::ConsensFlow);
                rt.set_desktop_in_turn_for_test(chief_a.id, None, true);
                rt.set_desktop_in_turn_for_test(chief_b.id, None, true);
                rt.set_desktop_in_turn_for_test(counsel_a.id, None, true);

                Self { _tmp: tmp, rt, desktop, fake, proj_a, proj_b, chief_a, worker_a, chief_b, counsel_a }
            }

            fn pane_pid(&self, member_id: i64, task_id: Option<i64>) -> u32 {
                self.rt.live_pane_pid_for_test(member_id, task_id).expect("expected live pane OS pid")
            }

            async fn desktop_call(
                &self,
                peer_pid: Option<u32>,
                grant: &str,
                call: BoardCall,
            ) -> Result<BoardReply, BoardError> {
                self.rt.call_for_desktop(peer_pid, Some(grant), None, call, None).await.map(|o| o.reply)
            }

            fn active_grant(&self, member_id: i64, task_id: Option<i64>) -> String {
                let conn = rusqlite::Connection::open(self._tmp.path().join("board.sqlite3")).unwrap();
                let sql = match task_id {
                    Some(_) => {
                        "SELECT token FROM run_grants WHERE member_id = ?1 AND task_id = ?2 AND revoked_at_ms IS NULL ORDER BY run_gen DESC LIMIT 1"
                    }
                    None => {
                        "SELECT token FROM run_grants WHERE member_id = ?1 AND task_id IS NULL AND revoked_at_ms IS NULL ORDER BY run_gen DESC LIMIT 1"
                    }
                };
                match task_id {
                    Some(tid) => conn.query_row(sql, rusqlite::params![member_id, tid], |r| r.get(0)).unwrap(),
                    None => conn.query_row(sql, rusqlite::params![member_id], |r| r.get(0)).unwrap(),
                }
            }
        }

        impl Drop for BoardFixture {
            fn drop(&mut self) {
                self.rt.closing();
                self.rt.closed();
            }
        }

        /// Waits until the fake has begun the operation. One that is refused never begins, and the fake keeps its
        /// sender: without a limit the test would wait forever.
        async fn begun(started: oneshot::Receiver<()>) {
            tokio::time::timeout(Duration::from_secs(60), started)
                .await
                .expect("the desktop operation did not begin within 60 seconds: was it refused?")
                .unwrap();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn project_close_and_remove_revoke_only_target_project_and_report_all_ended() {
            let fix = BoardFixture::new(FakeBehavior::ImmediateOk, Duration::from_millis(120));
            fix.desktop
                .controller()
                .supervise_arm(1, Some("host-a"), Some("boot-1"), Some(LONG_SUPERVISE_TTL_MS))
                .unwrap();

            let grant_a = fix.active_grant(fix.chief_a.id, None);
            let grant_b = fix.active_grant(fix.chief_b.id, None);
            let pid_b = fix.pane_pid(fix.chief_b.id, None);

            // Project B acquires and holds the desktop.
            let reply_b = fix
                .desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                .await
                .unwrap();
            assert!(matches!(reply_b, BoardReply::DesktopRun { ref result } if result.ok));
            assert_eq!(fix.desktop.snapshot().holder.unwrap().project_slug, "proj-b");

            // Closing Project A MUST NOT interrupt Project B's hold!
            let rt_close_a = Arc::clone(&fix.rt);
            let slug_a = fix.proj_a.slug.clone();
            let closed_a = tokio::task::spawn_blocking(move || {
                rt_close_a.handle(None, Some(&slug_a), None, None, BoardCall::ProjectClose)
            })
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(closed_a, BoardReply::ProjectClosed { all_ended: true, .. }));
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Held);
            assert_eq!(fix.desktop.snapshot().holder.unwrap().project_slug, "proj-b");

            // Resume Project A, release Project B, start a blocking op in Project A, then ProjectRemove A -> cancels A!
            let rt_res = Arc::clone(&fix.rt);
            let slug_a2 = fix.proj_a.slug.clone();
            tokio::task::spawn_blocking(move || {
                rt_res.handle(None, Some(&slug_a2), None, None, BoardCall::ProjectResume)
            })
            .await
            .unwrap()
            .unwrap();
            fix.rt.set_launched_computer_for_test(fix.chief_a.id, None, HarnessEffectiveIntegration::ConsensFlow);
            fix.rt.set_desktop_in_turn_for_test(fix.chief_a.id, None, true);
            let grant_a2 = fix.active_grant(fix.chief_a.id, None);
            let pid_a2 = fix.pane_pid(fix.chief_a.id, None);
            assert_ne!(grant_a, grant_a2);

            fix.desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopDone).await.unwrap();
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Idle);

            let (tx_a, rx_a) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx_a))),
                exit_delay: Duration::from_millis(20),
            });
            let rt_op_a = Arc::clone(&fix.rt);
            let ga2 = grant_a2.clone();
            let op_a = tokio::spawn(async move {
                rt_op_a
                    .call_for_desktop(
                        Some(pid_a2),
                        Some(&ga2),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::InvokeControl { element_handle: "el-a".into() } },
                        None,
                    )
                    .await
                    .map(|o| o.reply)
            });
            begun(rx_a).await;

            let rt_rm_a = Arc::clone(&fix.rt);
            let slug_a3 = fix.proj_a.slug.clone();
            let removed_a = tokio::task::spawn_blocking(move || {
                rt_rm_a.handle(
                    None,
                    Some(&slug_a3),
                    None,
                    None,
                    BoardCall::ProjectRemove { expected_store_id: None, allow_delete_store: None },
                )
            })
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(removed_a, BoardReply::ProjectRemoved { all_ended: true, .. }));
            let op_a_reply = op_a.await.unwrap().unwrap();
            assert!(matches!(
                op_a_reply,
                BoardReply::DesktopRun { ref result }
                    if !result.ok
                        && result.error_code == Some(DesktopErrorCode::Revoked)
                        && result.disposition == DesktopActionDisposition::Unknown
            ));

            // Now start a hanging worker in Project B and confirm ProjectClose reports `all_ended == false`!
            let (tx_b, rx_b) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::HangForever { started_tx: Arc::new(Mutex::new(Some(tx_b))) });
            let grant_b2 = fix.active_grant(fix.chief_b.id, None);
            let rt_op_b = Arc::clone(&fix.rt);
            let _op_b = tokio::spawn(async move {
                rt_op_b
                    .call_for_desktop(
                        Some(pid_b),
                        Some(&grant_b2),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        None,
                    )
                    .await
            });
            begun(rx_b).await;

            let rt_close_b = Arc::clone(&fix.rt);
            let slug_b = fix.proj_b.slug.clone();
            let closed_b = tokio::task::spawn_blocking(move || {
                rt_close_b.handle(None, Some(&slug_b), None, None, BoardCall::ProjectClose)
            })
            .await
            .unwrap()
            .unwrap();
            assert!(
                matches!(closed_b, BoardReply::ProjectClosed { all_ended: false, .. }),
                "unconfirmed desktop cleanup must set all_ended = false on ProjectClose: {closed_b:?}"
            );
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::CleanupFailed);
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn member_stop_task_cancel_capability_switch_and_shutdown_revoke_desktop() {
            let fix = BoardFixture::new(FakeBehavior::ImmediateOk, Duration::from_millis(120));
            fix.desktop
                .controller()
                .supervise_arm(1, Some("host-a"), Some("boot-1"), Some(LONG_SUPERVISE_TTL_MS))
                .unwrap();

            // 1. MemberStop cancels running op cleanly (`all_ended == true`) and refuses subsequent calls.
            let (tx1, rx1) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx1))),
                exit_delay: Duration::from_millis(20),
            });
            let grant_a = fix.active_grant(fix.chief_a.id, None);
            let pid_a = fix.pane_pid(fix.chief_a.id, None);
            let rt_op = Arc::clone(&fix.rt);
            let ga = grant_a.clone();
            let op_task = tokio::spawn(async move {
                rt_op
                    .call_for_desktop(
                        Some(pid_a),
                        Some(&ga),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        None,
                    )
                    .await
                    .map(|o| o.reply)
            });
            begun(rx1).await;

            let rt_stop = Arc::clone(&fix.rt);
            let slug_a = fix.proj_a.slug.clone();
            let stopped = tokio::task::spawn_blocking(move || {
                rt_stop.handle(None, Some(&slug_a), None, None, BoardCall::MemberStop { name: "chief-a".into() })
            })
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(stopped, BoardReply::MemberStopped { all_ended: true, .. }));
            let op_res = op_task.await.unwrap().unwrap();
            assert!(matches!(
                op_res,
                BoardReply::DesktopRun { ref result } if !result.ok && result.error_code == Some(DesktopErrorCode::Revoked)
            ));

            // 2. TaskCancel revokes worker's task-scoped desktop op without interrupting Project B.
            let created = fix
                .rt
                .handle(
                    None,
                    Some(&fix.proj_a.slug),
                    None,
                    None,
                    BoardCall::TaskNew {
                        title: "desktop-task".into(),
                        brief: "do desktop work".into(),
                        assignee: Some(fix.worker_a.name.clone()),
                        role: None,
                        tier: None,
                        after: None,
                        needs: None,
                        checks: None,
                        specs: None,
                        blind: false,
                    },
                )
                .unwrap();
            let BoardReply::Task { task: task_view } = created else { panic!("expected Task") };
            let task_id_num: i64 = task_view.id.strip_prefix("T-").unwrap().parse().unwrap();
            // Start the worker's task terminal directly via MemberStart.
            let rt_ms = Arc::clone(&fix.rt);
            let slug_a2 = fix.proj_a.slug.clone();
            let w_name = fix.worker_a.name.clone();
            tokio::task::spawn_blocking(move || {
                rt_ms.handle(None, Some(&slug_a2), None, None, BoardCall::MemberStart { name: w_name })
            })
            .await
            .unwrap()
            .unwrap();
            fix.rt.set_launched_computer_for_test(
                fix.worker_a.id,
                Some(task_id_num),
                HarnessEffectiveIntegration::ConsensFlow,
            );
            fix.rt.set_desktop_in_turn_for_test(fix.worker_a.id, Some(task_id_num), true);
            let w_grant = fix.active_grant(fix.worker_a.id, Some(task_id_num));
            let w_pid = fix.pane_pid(fix.worker_a.id, Some(task_id_num));

            let (tx2, rx2) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx2))),
                exit_delay: Duration::from_millis(20),
            });
            let rt_wop = Arc::clone(&fix.rt);
            let wg = w_grant.clone();
            let w_op = tokio::spawn(async move {
                rt_wop
                    .call_for_desktop(
                        Some(w_pid),
                        Some(&wg),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        None,
                    )
                    .await
                    .map(|o| o.reply)
            });
            begun(rx2).await;

            let rt_cancel = Arc::clone(&fix.rt);
            let slug_a3 = fix.proj_a.slug.clone();
            let tid_str = task_view.id.clone();
            tokio::task::spawn_blocking(move || {
                rt_cancel.handle(
                    None,
                    Some(&slug_a3),
                    None,
                    None,
                    BoardCall::TaskCancel { task_id: tid_str, reason: Some("no longer needed".into()) },
                )
            })
            .await
            .unwrap()
            .unwrap();
            let w_res = w_op.await.unwrap().unwrap();
            assert!(matches!(
                w_res,
                BoardReply::DesktopRun { ref result } if !result.ok && result.error_code == Some(DesktopErrorCode::Revoked)
            ));

            // 3. Switching host `computer_use` to `Native` revokes Project B's active desktop op immediately!
            let (tx3, rx3) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx3))),
                exit_delay: Duration::from_millis(20),
            });
            let grant_b = fix.active_grant(fix.chief_b.id, None);
            let pid_b = fix.pane_pid(fix.chief_b.id, None);
            let rt_bop = Arc::clone(&fix.rt);
            let gb = grant_b.clone();
            let b_op = tokio::spawn(async move {
                rt_bop
                    .call_for_desktop(
                        Some(pid_b),
                        Some(&gb),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        None,
                    )
                    .await
                    .map(|o| o.reply)
            });
            begun(rx3).await;

            let rt_cap = Arc::clone(&fix.rt);
            tokio::task::spawn_blocking(move || rt_cap.host_capabilities_set(None, Some(CapabilityMode::Native), None))
                .await
                .unwrap()
                .unwrap();
            let b_res = b_op.await.unwrap().unwrap();
            assert!(matches!(
                b_res,
                BoardReply::DesktopRun { ref result } if !result.ok && result.error_code == Some(DesktopErrorCode::Revoked)
            ));
            assert!(!fix.desktop.snapshot().armed);

            // Subsequent desktop call is refused because host `computer_use` is now `Native`.
            let refused =
                fix.desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps }).await;
            assert!(refused.is_err());

            // 4. Switch back to ConsensFlow, test same-turn Stop vs next turn, then host shutdown drain.
            fix.rt.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow), None).unwrap();
            fix.desktop
                .controller()
                .supervise_arm(2, Some("host-a"), Some("boot-1"), Some(LONG_SUPERVISE_TTL_MS))
                .unwrap();
            fix.fake.set_behavior(FakeBehavior::ImmediateOk);
            let r_ok = fix
                .desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                .await
                .unwrap();
            assert!(matches!(r_ok, BoardReply::DesktopRun { ref result } if result.ok));

            // Human Stop blocks same-turn reentry even after re-arm, until the next turn begins.
            let (rec, comp, _) =
                fix.desktop.controller().force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
            assert!(rec && comp);
            fix.desktop
                .controller()
                .supervise_arm(3, Some("host-a"), Some("boot-1"), Some(LONG_SUPERVISE_TTL_MS))
                .unwrap();
            let r_same = fix
                .desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                .await
                .unwrap();
            assert!(matches!(
                r_same,
                BoardReply::DesktopRun { ref result } if !result.ok && result.error_code == Some(DesktopErrorCode::Revoked)
            ));

            // Advancing to a genuinely new turn allows chief_b again, then `closing()` drains active op.
            fix.rt.advance_desktop_turn_for_test(fix.chief_b.id, None);
            let (tx4, rx4) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx4))),
                exit_delay: Duration::from_millis(20),
            });
            let rt_shut_op = Arc::clone(&fix.rt);
            let gb5 = grant_b.clone();
            let shut_op = tokio::spawn(async move {
                rt_shut_op
                    .call_for_desktop(
                        Some(pid_b),
                        Some(&gb5),
                        None,
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        None,
                    )
                    .await
                    .map(|o| o.reply)
            });
            begun(rx4).await;
            let rt_close = Arc::clone(&fix.rt);
            tokio::task::spawn_blocking(move || rt_close.closing()).await.unwrap();
            let shut_res = shut_op.await.unwrap().unwrap();
            assert!(matches!(
                shut_res,
                BoardReply::DesktopRun { ref result } if !result.ok && result.error_code == Some(DesktopErrorCode::Revoked)
            ));
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Idle);
        }

        /// Blocker #1 regression: copied pass from outside pane or sibling pane, missing peer PID,
        /// post-turn idle child, and across-turn-boundary queued calls are all refused!
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn peer_ancestry_copied_pass_post_turn_idle_and_turn_boundary_refused() {
            let fix = BoardFixture::new(FakeBehavior::ImmediateOk, Duration::from_millis(120));
            fix.desktop
                .controller()
                .supervise_arm(1, Some("host-a"), Some("boot-1"), Some(LONG_SUPERVISE_TTL_MS))
                .unwrap();

            let grant_a = fix.active_grant(fix.chief_a.id, None);
            let grant_b = fix.active_grant(fix.chief_b.id, None);
            let pid_a = fix.pane_pid(fix.chief_a.id, None);
            let pid_b = fix.pane_pid(fix.chief_b.id, None);

            // 1. Missing peer PID (`None`) and legacy `rt.handle` path MUST fail closed!
            assert!(matches!(
                fix.desktop_call(None, &grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps }).await,
                Err(BoardError::NotAllowed(_))
            ));
            let rt_legacy = Arc::clone(&fix.rt);
            let ga_legacy = grant_a.clone();
            let legacy_res = tokio::task::spawn_blocking(move || {
                rt_legacy.handle(Some(&ga_legacy), None, None, None, BoardCall::DesktopRun { op: DesktopOp::ListApps })
            })
            .await
            .unwrap();
            assert!(matches!(legacy_res, Err(BoardError::NotAllowed(_))));

            // 2. Copied grant pass used by a process OUTSIDE the pane (this test process PID) -> REFUSED!
            assert!(matches!(
                fix.desktop_call(Some(std::process::id()), &grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    .await,
                Err(BoardError::NotAllowed(_))
            ));
            // Copied grant pass of chief_a used from sibling pane chief_b -> REFUSED!
            assert!(matches!(
                fix.desktop_call(Some(pid_b), &grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps }).await,
                Err(BoardError::NotAllowed(_))
            ));
            assert_eq!(fix.fake.total_calls.load(Ordering::SeqCst), 0);

            // 3. Valid in-turn pane PID succeeds.
            let ok = fix
                .desktop_call(Some(pid_a), &grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                .await
                .unwrap();
            assert!(matches!(ok, BoardReply::DesktopRun { ref result } if result.ok));

            // 4. Post-turn idle child (same live pane PID & valid grant, but turn ended -> `in_turn() == false`):
            //    ALL desktop calls (`DesktopRun`, `DesktopStatus`, `DesktopDone`) MUST be refused!
            fix.rt.set_desktop_in_turn_for_test(fix.chief_a.id, None, false);
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Idle);
            for call in
                [BoardCall::DesktopRun { op: DesktopOp::ListApps }, BoardCall::DesktopStatus, BoardCall::DesktopDone]
            {
                assert!(
                    matches!(fix.desktop_call(Some(pid_a), &grant_a, call).await, Err(BoardError::Refused(_))),
                    "idle post-turn child must be refused"
                );
            }

            // 5. Queued call across turn boundary (enqueued in Turn N, turn ends and Turn N+1 starts before
            //    promotion -> pre-dispatch revalidation refuses on `turn_epoch` mismatch!).
            fix.rt.set_desktop_in_turn_for_test(fix.chief_a.id, None, true);
            let b_hold = fix
                .desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                .await
                .unwrap();
            assert!(matches!(b_hold, BoardReply::DesktopRun { ref result } if result.ok));

            let calls_before = fix.fake.total_calls.load(Ordering::SeqCst);
            let rt_q = Arc::clone(&fix.rt);
            let ga_q = grant_a.clone();
            let queued_a = tokio::spawn(async move {
                rt_q.call_for_desktop(
                    Some(pid_a),
                    Some(&ga_q),
                    None,
                    BoardCall::DesktopRun { op: DesktopOp::ListApps },
                    None,
                )
                .await
            });
            let q_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            while fix.desktop.snapshot().queue.is_empty() {
                assert!(tokio::time::Instant::now() < q_deadline, "chief_a never entered admission queue");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(fix.desktop.snapshot().queue.len(), 1);

            // End chief_a's Turn N (also fences queued waiter) OR advance turn epoch directly ->
            // ensure queued call NEVER dispatches across turn boundaries!
            fix.rt.advance_desktop_turn_for_test(fix.chief_a.id, None);
            fix.desktop_call(Some(pid_b), &grant_b, BoardCall::DesktopDone).await.unwrap();
            let q_res = queued_a.await.unwrap();
            assert!(
                matches!(q_res, Err(BoardError::Refused(_))),
                "queued desktop call from a previous turn_epoch must be refused before dispatch: {q_res:?}"
            );
            assert_eq!(fix.fake.total_calls.load(Ordering::SeqCst), calls_before);
        }

        /// Computer Use is the same for a Counsel and for a `--blind` task as for anyone. A blind
        /// task is told that others hold or wait for the desktop, never who they are.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn counsel_and_blind_tasks_use_the_desktop_and_a_blind_task_sees_no_other_party() {
            let fix = BoardFixture::new(FakeBehavior::ImmediateOk, Duration::from_millis(120));
            fix.desktop.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();
            let reply = fix
                .rt
                .handle(
                    None,
                    Some(&fix.proj_a.slug),
                    None,
                    None,
                    BoardCall::TaskNew {
                        title: "Review".to_owned(),
                        brief: "Neutral review".to_owned(),
                        assignee: Some(fix.worker_a.name.clone()),
                        role: None,
                        tier: None,
                        after: None,
                        needs: None,
                        checks: None,
                        specs: None,
                        blind: true,
                    },
                )
                .unwrap();
            let BoardReply::Task { task } = reply else { panic!("expected Task") };
            let task = cf_proto::board::parse_label('T', &task.id).unwrap();
            let start = BoardCall::MemberStart { name: fix.worker_a.name.clone() };
            fix.rt.handle(None, Some(&fix.proj_a.slug), None, None, start).unwrap();
            fix.rt.set_launched_computer_for_test(
                fix.worker_a.id,
                Some(task),
                HarnessEffectiveIntegration::ConsensFlow,
            );
            fix.rt.set_desktop_in_turn_for_test(fix.worker_a.id, Some(task), true);
            let blind = fix.active_grant(fix.worker_a.id, Some(task));
            let blind_pid = fix.pane_pid(fix.worker_a.id, Some(task));
            let counsel = fix.active_grant(fix.counsel_a.id, None);
            let counsel_pid = fix.pane_pid(fix.counsel_a.id, None);
            let list_apps = || BoardCall::DesktopRun { op: DesktopOp::ListApps };
            let holder_of = |reply: BoardReply| match reply {
                BoardReply::DesktopStatus { snapshot, .. } | BoardReply::DesktopDone { snapshot } => snapshot,
                other => panic!("expected a lease, got {other:?}"),
            };
            let named = |holder: &cf_proto::DesktopLeaseHolder| {
                (holder.project_slug.clone(), holder.member.clone(), holder.task_id.clone())
            };
            let hidden = ("hidden".to_owned(), "hidden".to_owned(), None);

            // The Counsel takes the desktop; a blind task sees it held, not by whom.
            let ran = fix.desktop_call(Some(counsel_pid), &counsel, list_apps()).await.unwrap();
            assert!(matches!(ran, BoardReply::DesktopRun { ref result } if result.ok), "{ran:?}");
            let own = holder_of(fix.desktop_call(Some(counsel_pid), &counsel, BoardCall::DesktopStatus).await.unwrap());
            assert_eq!(own.holder.as_ref().unwrap().member, "counsel-a");
            let seen = holder_of(fix.desktop_call(Some(blind_pid), &blind, BoardCall::DesktopStatus).await.unwrap());
            assert_eq!(seen.holder.as_ref().map(named), Some(hidden.clone()));
            fix.desktop_call(Some(counsel_pid), &counsel, BoardCall::DesktopDone).await.unwrap();

            // The blind task takes it and reads itself; who waits behind it stays hidden.
            let ran = fix.desktop_call(Some(blind_pid), &blind, list_apps()).await.unwrap();
            assert!(matches!(ran, BoardReply::DesktopRun { ref result } if result.ok), "{ran:?}");
            let (rt, grant, pid) =
                (Arc::clone(&fix.rt), fix.active_grant(fix.chief_a.id, None), fix.pane_pid(fix.chief_a.id, None));
            let waiting =
                tokio::spawn(
                    async move { rt.call_for_desktop(Some(pid), Some(&grant), None, list_apps(), None).await },
                );
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while fix.desktop.snapshot().queue.is_empty() {
                assert!(tokio::time::Instant::now() < deadline, "chief-a never entered the queue");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let seen = holder_of(fix.desktop_call(Some(blind_pid), &blind, BoardCall::DesktopStatus).await.unwrap());
            assert_eq!(seen.holder.as_ref().unwrap().member, fix.worker_a.name);
            assert_eq!(seen.queue.len(), 1);
            assert_eq!((seen.queue[0].member.as_str(), seen.queue[0].project_slug.as_str()), ("hidden", "hidden"));
            holder_of(fix.desktop_call(Some(blind_pid), &blind, BoardCall::DesktopDone).await.unwrap());
            waiting.await.unwrap().unwrap();

            // Another host's holder is not named to a blind task either.
            let meta = session_lock::SessionLockMetadata {
                host_id: "host-b".to_owned(),
                boot_id: "boot-2".to_owned(),
                host_label: "other".to_owned(),
                pid: 1,
                session_label: None,
                project_slug: "secret-project".to_owned(),
                member: "secret-member".to_owned(),
                acquired_at_ms: 1,
            };
            let said = sanitize_lease_error(&LeaseError::ExternalBusy(Some(Box::new(meta))), true);
            assert_eq!(said, "Desktop is currently held by another host.");
        }

        /// Blocker #7 regression: caller disconnect while queued, while Running, or on lost reply
        /// immediately cancels/revokes without leaving a lingering `Held` lease.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn abandoned_queued_running_and_lost_reply_calls_cancelled_and_revoked() {
            let tmp = tempfile::tempdir().unwrap();
            let lock_path = tmp.path().join("desktop.lock");
            let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
            let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(250));
            svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();

            // 1. Caller disconnects while QUEUED -> removed from queue immediately, NEVER dispatched!
            let hold_a = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "wa", 1), DesktopOp::ListApps).await.unwrap();
            assert!(hold_a.ok);
            let calls_before_q = fake.total_calls.load(Ordering::SeqCst);

            let (q_closed_tx, q_closed_rx) = watch::channel(false);
            let svc_q = Arc::clone(&svc);
            let q_task = tokio::spawn(async move {
                svc_q
                    .handle_call_with_disconnect(
                        call_ctx(2, "beta", 20, "wb", 1),
                        BoardCall::DesktopRun { op: DesktopOp::ListApps },
                        Some(q_closed_rx),
                    )
                    .await
            });
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(svc.snapshot().queue.len(), 1);

            q_closed_tx.send(true).unwrap();
            assert!(matches!(q_task.await.unwrap(), Err(BoardError::Refused(_))));
            assert!(svc.snapshot().queue.is_empty(), "abandoned queued caller must be removed immediately");

            // Release Member A -> Member B was never promoted or dispatched!
            let _ = svc.handle_call_async(call_ctx(1, "alpha", 10, "wa", 1), BoardCall::DesktopDone).await.unwrap();
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
            assert_eq!(fake.total_calls.load(Ordering::SeqCst), calls_before_q);

            // 2. Caller disconnects while RUNNING -> worker cancelled immediately & lease revoked!
            let (tx_run, rx_run) = oneshot::channel();
            fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx_run))),
                exit_delay: Duration::from_millis(20),
            });
            let (r_closed_tx, r_closed_rx) = watch::channel(false);
            let svc_r = Arc::clone(&svc);
            let r_task = tokio::spawn(async move {
                svc_r
                    .handle_call_with_disconnect(
                        call_ctx(1, "alpha", 10, "wa", 2),
                        BoardCall::DesktopRun { op: DesktopOp::InvokeControl { element_handle: "el-1".into() } },
                        Some(r_closed_rx),
                    )
                    .await
            });
            rx_run.await.unwrap();
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Running);

            r_closed_tx.send(true).unwrap();
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(2), r_task).await.unwrap().unwrap(),
                Err(BoardError::Refused(_))
            ));
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);

            // 3. Lost reply after DesktopRun completion -> revoking the returned DesktopHoldRef
            //    immediately drops the unobserved Held lease and cleans its generation dir!
            fake.set_behavior(FakeBehavior::ImmediateOk);
            let outcome = svc
                .handle_call_with_disconnect(
                    call_ctx(1, "alpha", 10, "wa", 3),
                    BoardCall::DesktopRun { op: DesktopOp::ListApps },
                    None,
                )
                .await
                .unwrap();
            let hold = outcome.hold.expect("successful DesktopRun must return DesktopHoldRef");
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Held);
            let gen_dir = lease_state_dir(&tmp.path().join("state"), "boot-1", hold.lease_generation);
            assert!(gen_dir.exists());

            assert!(
                svc.controller().revoke_unobserved_lease(&hold.lease_id, hold.lease_generation, "lost reply").await
            );
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
            assert!(!gen_dir.exists(), "revoked unobserved hold must clean its retiring state dir");
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);
        }

        /// Blocker #10 regression: session locking (`macos-locked` / `windows-locked`) while armed,
        /// `Running`, or before dispatching on a reused `Held` lease immediately revokes, cleans
        /// state dir, drops OS lock, disarms (`armed = false`), bumps epoch + revision, and
        /// requires a fresh explicit `Arm`!
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn locked_session_revokes_armed_running_and_reused_lease() {
            let tmp = tempfile::tempdir().unwrap();
            let lock_path = tmp.path().join("desktop.lock");
            let state_root = tmp.path().join("state");
            let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
            let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(250));

            // 1. Reused Held lease when session locks right before dispatch -> MUST NOT retain lease!
            let armed1 = svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();
            let r1 = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await.unwrap();
            assert!(r1.ok);
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Held);
            let gen1_dir = lease_state_dir(&state_root, "boot-1", 1);
            assert!(gen1_dir.exists());

            // Lock the macOS session BEFORE reusing the held lease.
            fake.set_session_class("macos-locked");
            let locked_reply =
                svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await.unwrap();
            assert!(!locked_reply.ok);
            assert_eq!(locked_reply.error_code, Some(DesktopErrorCode::NoSession));
            assert_eq!(locked_reply.disposition, DesktopActionDisposition::NotDelivered);
            let after_lock = svc.snapshot();
            assert_eq!(after_lock.state, DesktopLeaseState::Idle, "reused lease must NOT be retained when locked");
            assert!(!after_lock.armed, "session lock must disarm supervision");
            assert!(after_lock.controller_epoch > armed1.controller_epoch);
            assert!(!gen1_dir.exists(), "retiring generation state dir must be cleaned on session loss");
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);

            // Unlock session: old supervision is GONE, persisted `enabled` stays true; with no
            // supervising UI recovering within `recovery_wait`, `DesktopRun` never executes
            // unsupervised and returns a retryable `Busy` reply!
            fake.set_session_class("macos-aqua");
            assert!(svc.snapshot().enabled, "session lock must keep persisted enabled=true");
            let unarmed_reply =
                svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListApps).await.unwrap();
            assert!(!unarmed_reply.ok);
            assert_eq!(unarmed_reply.error_code, Some(DesktopErrorCode::Busy));
            assert_eq!(unarmed_reply.disposition, DesktopActionDisposition::NotDelivered);
            assert!(unarmed_reply.message.contains("retry"), "{}", unarmed_reply.message);

            // 2. `check_session_liveness` (called by HostServer's 250ms reaper) cancels active Running op
            //    and disarms when session transitions to `macos-locked`!
            let armed2 = svc.controller().supervise_arm(2, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();
            let (tx, rx) = oneshot::channel();
            fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx))),
                exit_delay: Duration::from_millis(20),
            });
            let svc_op = Arc::clone(&svc);
            let running_task = tokio::spawn(async move {
                svc_op.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 3), DesktopOp::ListApps).await
            });
            rx.await.unwrap();
            assert_eq!(svc.snapshot().state, DesktopLeaseState::Running);

            fake.set_session_class("macos-locked");
            assert!(!svc.check_session_liveness().await, "check_session_liveness must detect locked session");
            let run_reply = running_task.await.unwrap().unwrap();
            assert_eq!(run_reply.error_code, Some(DesktopErrorCode::Revoked));
            let after_reap = svc.snapshot();
            assert_eq!(after_reap.state, DesktopLeaseState::Idle);
            assert!(!after_reap.armed);
            assert!(after_reap.controller_epoch > armed2.controller_epoch);
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);

            // 3. Armed-while-Idle also disarms via `check_session_liveness` when locked!
            fake.set_session_class("macos-aqua");
            let armed3 = svc.controller().supervise_arm(3, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();
            assert!(armed3.armed);
            fake.set_session_class("windows-disconnected");
            assert!(!svc.check_session_liveness().await);
            assert!(!svc.snapshot().armed);
            assert!(svc.snapshot().controller_epoch > armed3.controller_epoch);
        }

        /// Blocker #11 regression: generation-scoped state dirs (`lease-<boot_prefix>-<gen>`) are
        /// cleaned for ONLY the retiring generation BEFORE successor promotion so a successor's
        /// `ad-home` is never swept.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn generation_scoped_state_dir_cleaned_before_promotion_preserves_successor_ad_home() {
            let tmp = tempfile::tempdir().unwrap();
            let state_root = tmp.path().join("state");
            let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
            let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(250));
            svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();

            // Gen 1 runs and creates `lease-boot1-1/ad-home/marker.txt`.
            let r1 = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "wa", 1), DesktopOp::ListApps).await.unwrap();
            assert!(r1.ok);
            let dir1 = lease_state_dir(&state_root, "boot-1", 1);
            assert!(dir1.join("ad-home").join("marker.txt").is_file());

            // Queue Member B (gen 2) behind Member A, then release Member A via DesktopDone.
            let svc_b = Arc::clone(&svc);
            let task_b = tokio::spawn(async move {
                svc_b.execute_desktop_run(call_ctx(2, "beta", 20, "wb", 1), DesktopOp::ListApps).await
            });
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(svc.snapshot().queue.len(), 1);

            let _ = svc.handle_call_async(call_ctx(1, "alpha", 10, "wa", 1), BoardCall::DesktopDone).await.unwrap();
            let r2 = task_b.await.unwrap().unwrap();
            assert!(r2.ok);

            // Gen 1 dir MUST be gone while Gen 2's `ad-home/marker.txt` MUST still exist!
            let dir2 = lease_state_dir(&state_root, "boot-1", 2);
            assert!(!dir1.exists(), "retiring generation 1 dir must be removed on DesktopDone");
            assert!(
                dir2.join("ad-home").join("marker.txt").is_file(),
                "successor generation 2 ad-home must NEVER be swept by retiring generation 1"
            );

            // Releasing Member B cleans Gen 2 dir too.
            let _ = svc.handle_call_async(call_ctx(2, "beta", 20, "wb", 1), BoardCall::DesktopDone).await.unwrap();
            assert!(!dir2.exists(), "retiring generation 2 dir must be removed on DesktopDone");
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn host_server_ipc_supervision_writer_error_viewer_disconnect_and_force_stop() {
            let tmp = tempfile::tempdir().unwrap();
            let sock = tmp.path().join("host.sock");
            let lock_path = tmp.path().join("desktop.lock");
            let (tx, rx) = oneshot::channel();
            let fake = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx))),
                exit_delay: Duration::from_millis(60),
            }));
            let desktop = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(400));
            let reconciler_called = Arc::new(AtomicUsize::new(0));
            let rc_clone = Arc::clone(&reconciler_called);
            desktop.set_reconciler(Arc::new(move |_| {
                rc_clone.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }));

            let server = Arc::new(HostServer::new(&sock).with_desktop(Arc::clone(&desktop)));
            let shutdown = server.shutdown_handle();
            let srv = Arc::clone(&server);
            let srv_task = tokio::spawn(async move { srv.run().await });

            // Connect supervising owner + non-owner viewer.
            let (owner, hello) = loop {
                if let Ok(pair) = HostClient::connect(&sock, "owner-ui").await {
                    break pair;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert!(reconciler_called.load(Ordering::SeqCst) >= 1, "host open must call reconcile_on_open");
            let (host_id, boot_id) = match hello {
                HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
                other => panic!("expected Hello, got {other:?}"),
            };
            let (viewer, _) = HostClient::connect(&sock, "viewer-ui").await.unwrap();

            // RemoteDesktop and Person (member: None) MUST be refused for BoardCall::DesktopRun at server.rs.
            let mut remote_raw = UnixStream::connect(&sock).await.unwrap();
            let remote_hello = serde_json::to_string(&WireFrame::Request {
                id: 1,
                req: HostRequest::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_name: "remote-ui".into(),
                    min_protocol: None,
                    max_protocol: None,
                    client_version: None,
                    session_mode: Some(SessionMode::RemoteDesktop),
                    subscribe_events: Some(false),
                },
            })
            .unwrap();
            let remote_call = serde_json::to_string(&WireFrame::Request {
                id: 2,
                req: HostRequest::Board {
                    member: Some("rg-fake".into()),
                    project: None,
                    call: BoardCall::DesktopRun { op: DesktopOp::ListApps },
                    session: None,
                    op_id: None,
                },
            })
            .unwrap();
            remote_raw.write_all(format!("{remote_hello}\n{remote_call}\n").as_bytes()).await.unwrap();
            let mut remote_lines = BufReader::new(remote_raw).lines();
            let _ = remote_lines.next_line().await.unwrap().unwrap();
            let refused_line = remote_lines.next_line().await.unwrap().unwrap();
            assert!(refused_line.contains("not-allowed"), "RemoteDesktop must refuse DesktopRun: {refused_line}");

            // Arm supervision on owner.
            match owner
                .request(HostRequest::DesktopSuperviseArm {
                    expected_host_id: Some(host_id.clone()),
                    expected_boot_id: Some(boot_id.clone()),
                    ttl_ms: Some(5_000),
                    auto_restore: false,
                })
                .await
                .unwrap()
            {
                HostResponse::DesktopLeaseStatus { snapshot } => assert!(snapshot.armed),
                other => panic!("expected armed status, got {other:?}"),
            }

            // Start an active op directly via desktop service (simulating local member run).
            let svc_op = Arc::clone(&desktop);
            let op_task = tokio::spawn(async move {
                svc_op
                    .execute_desktop_run(
                        call_ctx(1, "alpha", 10, "w1", 1),
                        DesktopOp::InvokeControl { element_handle: "el-1".into() },
                    )
                    .await
            });
            rx.await.unwrap();

            // Non-owner viewer disconnecting MUST NOT revoke supervision or cancel the op!
            drop(viewer);
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert_eq!(desktop.snapshot().state, DesktopLeaseState::Running);
            assert!(desktop.snapshot().armed);

            // ForceStop over IPC: another client sees Stopping while worker exits, then StopAck returns completed=true!
            let (observer, _) = HostClient::connect(&sock, "observer").await.unwrap();
            let stop_fut = tokio::spawn({
                let hid = host_id.clone();
                let bid = boot_id.clone();
                async move {
                    owner
                        .request(HostRequest::DesktopLeaseForceStop {
                            expected_host_id: Some(hid),
                            expected_boot_id: Some(bid),
                        })
                        .await
                        .unwrap()
                }
            });
            tokio::time::sleep(Duration::from_millis(15)).await;
            match observer.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
                HostResponse::DesktopLeaseStatus { snapshot } => {
                    assert_eq!(snapshot.state, DesktopLeaseState::Stopping);
                }
                other => panic!("expected Stopping status, got {other:?}"),
            }
            match stop_fut.await.unwrap() {
                HostResponse::DesktopStopAck { received, completed, snapshot } => {
                    assert!(received && completed);
                    assert_eq!(snapshot.state, DesktopLeaseState::StoppedLatched);
                }
                other => panic!("expected DesktopStopAck, got {other:?}"),
            }
            let op_reply = op_task.await.unwrap().unwrap();
            assert_eq!(op_reply.error_code, Some(DesktopErrorCode::Revoked));
            assert_eq!(op_reply.disposition, DesktopActionDisposition::Unknown);

            // 1. Abrupt supervising owner disconnect (broken pipe / EOF) revokes active op immediately!
            let (tx2, rx2) = oneshot::channel();
            fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx2))),
                exit_delay: Duration::from_millis(15),
            });
            let mut bad_owner = UnixStream::connect(&sock).await.unwrap();
            let h = serde_json::to_string(&WireFrame::Request {
                id: 1,
                req: HostRequest::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_name: "flaky-owner".into(),
                    min_protocol: None,
                    max_protocol: None,
                    client_version: None,
                    session_mode: Some(SessionMode::Local),
                    subscribe_events: Some(true),
                },
            })
            .unwrap();
            let arm = serde_json::to_string(&WireFrame::Request {
                id: 2,
                req: HostRequest::DesktopSuperviseArm {
                    expected_host_id: Some(host_id.clone()),
                    expected_boot_id: Some(boot_id.clone()),
                    ttl_ms: Some(5_000),
                    auto_restore: false,
                },
            })
            .unwrap();
            bad_owner.write_all(format!("{h}\n{arm}\n").as_bytes()).await.unwrap();
            let mut bad_lines = BufReader::new(&mut bad_owner).lines();
            let _ = bad_lines.next_line().await.unwrap().unwrap();
            let _ = bad_lines.next_line().await.unwrap().unwrap();

            let svc_op2 = Arc::clone(&desktop);
            let op_task2 = tokio::spawn(async move {
                svc_op2.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListApps).await
            });
            rx2.await.unwrap();

            drop(bad_owner);
            let op_reply2 = tokio::time::timeout(Duration::from_secs(2), op_task2).await.unwrap().unwrap().unwrap();
            assert_eq!(op_reply2.error_code, Some(DesktopErrorCode::Revoked));
            assert!(!desktop.snapshot().armed);
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);

            // 2. Black-holed supervising link (socket stays OPEN, no renew sent): HostServer's
            //    250ms reaper independently expires supervision and cancels the active op!
            let (tx3, rx3) = oneshot::channel();
            fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx3))),
                exit_delay: Duration::from_millis(15),
            });
            let (blackholed_owner, _) = HostClient::connect(&sock, "blackholed-owner").await.unwrap();
            blackholed_owner
                .request(HostRequest::DesktopSuperviseArm {
                    expected_host_id: Some(host_id),
                    expected_boot_id: Some(boot_id),
                    ttl_ms: Some(200),
                    auto_restore: false,
                })
                .await
                .unwrap();
            let svc_op3 = Arc::clone(&desktop);
            let op_task3 = tokio::spawn(async move {
                svc_op3.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 3), DesktopOp::ListApps).await
            });
            rx3.await.unwrap();
            // Keep `blackholed_owner` open without renewing: reaper cancels active op automatically!
            let op_reply3 = tokio::time::timeout(Duration::from_secs(2), op_task3).await.unwrap().unwrap().unwrap();
            assert_eq!(op_reply3.error_code, Some(DesktopErrorCode::Revoked));
            assert!(!desktop.snapshot().armed);
            assert_eq!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::Free);
            drop(blackholed_owner);

            let _ = shutdown.send(true);
            let _ = srv_task.await;
        }

        /// End-to-end `HostServer` IPC regression covering Blockers #1, #5, #7, and #10 over real
        /// Unix sockets (`serve_client_for_test` + `HostServer::run`):
        /// - `LocalPeer { pid: None }` refused at `server.rs`
        /// - Copied grant from outside pane refused
        /// - Normal one-shot CLI call preserves `Held` lease after clean reply delivery
        /// - Abandoned queued, abandoned Running, and lost-reply calls cancel/revoke immediately
        /// - `HostServer`'s 250 ms reaper loop detects `"macos-locked"` and revokes + disarms
        /// - `HostServer` ForceStop on `ExternalBusy` returns `completed: false` with `ExternalBusy`
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn server_ipc_desktop_peer_pid_disconnect_lost_reply_and_reaper_session_lock() {
            let fix = BoardFixture::new(FakeBehavior::ImmediateOk, Duration::from_millis(250));
            // Use a sentinel supervising conn_id that can never collide with `CLIENT_CONNS`
            // (which starts at 1 when this test runs standalone in its own process).
            fix.desktop.controller().supervise_arm(u64::MAX, Some("host-a"), Some("boot-1"), Some(20_000)).unwrap();

            let grant_a = fix.active_grant(fix.chief_a.id, None);
            let grant_b = fix.active_grant(fix.chief_b.id, None);
            let pid_a = fix.pane_pid(fix.chief_a.id, None);
            let pid_b = fix.pane_pid(fix.chief_b.id, None);

            let local_hello = || {
                serde_json::to_string(&WireFrame::Request {
                    id: 1,
                    req: HostRequest::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_name: "cf4-cli".into(),
                        min_protocol: None,
                        max_protocol: None,
                        client_version: None,
                        session_mode: Some(SessionMode::Local),
                        subscribe_events: Some(false),
                    },
                })
                .unwrap()
            };
            let desktop_req = |grant: &str, call: BoardCall| {
                serde_json::to_string(&WireFrame::Request {
                    id: 2,
                    req: HostRequest::Board {
                        member: Some(grant.to_owned()),
                        project: None,
                        call,
                        session: None,
                        op_id: None,
                    },
                })
                .unwrap()
            };

            let spawn_pair = |principal: crate::server::CallerPrincipal| {
                let (client, server) = UnixStream::pair().unwrap();
                let rt = Arc::clone(&fix.rt);
                let desktop = Arc::clone(&fix.desktop);
                let task = tokio::spawn(async move {
                    crate::server::serve_client_for_test(server, principal, Some(rt), desktop, "host-a", "boot-1")
                        .await;
                });
                (client, task)
            };

            // 1. `CallerPrincipal::LocalPeer { pid: None }` MUST be refused at `server.rs`!
            let (mut cli_none, srv_none) = spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: None });
            cli_none
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut lines = BufReader::new(&mut cli_none).lines();
            let _ = lines.next_line().await.unwrap().unwrap();
            let resp_none = lines.next_line().await.unwrap().unwrap();
            assert!(resp_none.contains("not-allowed"), "pid=None must fail closed at server.rs: {resp_none}");
            drop(cli_none);
            srv_none.await.unwrap();

            // 2. Copied pass from outside pane (`std::process::id()`) refused over IPC!
            let (mut cli_outside, srv_outside) =
                spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: Some(std::process::id()) });
            cli_outside
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut lines = BufReader::new(&mut cli_outside).lines();
            let _ = lines.next_line().await.unwrap().unwrap();
            let resp_outside = lines.next_line().await.unwrap().unwrap();
            assert!(resp_outside.contains("not-allowed"), "copied pass outside pane must fail: {resp_outside}");
            drop(cli_outside);
            srv_outside.await.unwrap();

            // 3. Normal one-shot CLI call from inside chief_a's pane delivers reply cleanly, closes
            //    socket, and PRESERVES the normal `Held` lease!
            let (mut cli_ok, srv_ok) = spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: Some(pid_a) });
            cli_ok
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut lines = BufReader::new(&mut cli_ok).lines();
            let _ = lines.next_line().await.unwrap().unwrap();
            let resp_ok = lines.next_line().await.unwrap().unwrap();
            assert!(resp_ok.contains("\"ok\":true"), "expected ok DesktopRun reply: {resp_ok}");
            drop(cli_ok);
            srv_ok.await.unwrap();
            assert_eq!(
                fix.desktop.snapshot().state,
                DesktopLeaseState::Held,
                "normal one-shot CLI call must preserve Held lease after reply delivery"
            );
            assert_eq!(fix.desktop.snapshot().holder.unwrap().member, "chief-a");

            // 4. Abandoned QUEUED IPC call (chief_b disconnects while waiting behind chief_a) ->
            //    removed from queue immediately and NEVER dispatched when chief_a finishes!
            let calls_before_abandoned_q = fix.fake.total_calls.load(Ordering::SeqCst);
            let (mut cli_q, srv_q) = spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: Some(pid_b) });
            cli_q
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_b, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut q_lines = BufReader::new(&mut cli_q).lines();
            let _ = q_lines.next_line().await.unwrap().unwrap();
            // Wait until chief_b is visible in the queue.
            let q_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while fix.desktop.snapshot().queue.is_empty() {
                assert!(tokio::time::Instant::now() < q_deadline, "chief_b never entered admission queue");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let _ = cli_q.into_std().map(|s| s.shutdown(std::net::Shutdown::Both));
            tokio::time::timeout(Duration::from_secs(2), srv_q).await.unwrap().unwrap();
            assert!(fix.desktop.snapshot().queue.is_empty(), "disconnected queued IPC caller must leave queue");

            // Release chief_a -> chief_b must NOT have been dispatched!
            fix.desktop_call(Some(pid_a), &grant_a, BoardCall::DesktopDone).await.unwrap();
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Idle);
            assert_eq!(fix.fake.total_calls.load(Ordering::SeqCst), calls_before_abandoned_q);

            // 5. Abandoned RUNNING IPC call (chief_a disconnects mid-execution) -> worker cancelled
            //    immediately and lease revoked!
            let (tx_run, rx_run) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx_run))),
                exit_delay: Duration::from_millis(20),
            });
            let (mut cli_run, srv_run) = spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: Some(pid_a) });
            cli_run
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut run_lines = BufReader::new(&mut cli_run).lines();
            let _ = run_lines.next_line().await.unwrap().unwrap();
            rx_run.await.unwrap();
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Running);

            let _ = cli_run.into_std().map(|s| s.shutdown(std::net::Shutdown::Both));
            tokio::time::timeout(Duration::from_secs(2), srv_run).await.unwrap().unwrap();
            assert_eq!(fix.desktop.snapshot().state, DesktopLeaseState::Idle);

            // 6. Lost-reply IPC call: adapter completes cleanly right AFTER client socket closes ->
            //    unobserved Held lease MUST be immediately revoked (never lingers as Held)!
            let (tx_lr_start, rx_lr_start) = oneshot::channel();
            let (tx_lr_rel, rx_lr_rel) = oneshot::channel();
            fix.fake.set_behavior(FakeBehavior::BlockUntilReleaseOk {
                started_tx: Arc::new(Mutex::new(Some(tx_lr_start))),
                release_rx: Arc::new(Mutex::new(Some(rx_lr_rel))),
            });
            let (mut cli_lr, srv_lr) = spawn_pair(crate::server::CallerPrincipal::LocalPeer { pid: Some(pid_a) });
            cli_lr
                .write_all(
                    format!(
                        "{}\n{}\n",
                        local_hello(),
                        desktop_req(&grant_a, BoardCall::DesktopRun { op: DesktopOp::ListApps })
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut lr_lines = BufReader::new(&mut cli_lr).lines();
            let _ = lr_lines.next_line().await.unwrap().unwrap();
            rx_lr_start.await.unwrap();

            // Drop client socket right as adapter finishes and tries to send reply!
            // Shut down both halves explicitly so a sibling parallel test mid-`fork()`/`pre_exec`
            // cannot briefly keep the peer socket FD refcount > 0 across `close(2)`.
            let _ = cli_lr.into_std().map(|s| s.shutdown(std::net::Shutdown::Both));
            let _ = tx_lr_rel.send(());
            tokio::time::timeout(Duration::from_secs(2), srv_lr).await.unwrap().unwrap();
            assert_eq!(
                fix.desktop.snapshot().state,
                DesktopLeaseState::Idle,
                "lost DesktopRun reply must revoke unobserved hold immediately"
            );

            // 7. HostServer 250ms reaper loop detects `"macos-locked"` while armed & Running,
            //    cancels worker, disarms, and drops OS lock; and ForceStop on ExternalBusy returns
            //    `completed == false` with `ExternalBusy`!
            let tmp2 = tempfile::tempdir_in("/tmp").unwrap();
            let sock2 = tmp2.path().join("r.sock");
            let shared_lock = tmp2.path().join("desktop.lock");
            let (tx_l, rx_l) = oneshot::channel();
            let fake2 = Arc::new(FakeAdapter::new(FakeBehavior::BlockUntilCancel {
                started_tx: Arc::new(Mutex::new(Some(tx_l))),
                exit_delay: Duration::from_millis(15),
            }));
            let desktop2 = make_service(&tmp2, Arc::clone(&fake2) as Arc<dyn Desktop>, Duration::from_millis(400));
            let server2 = Arc::new(HostServer::new(&sock2).with_desktop(Arc::clone(&desktop2)));
            let shutdown2 = server2.shutdown_handle();
            let srv2 = Arc::clone(&server2);
            let srv2_task = tokio::spawn(async move { srv2.run().await });

            let connect_deadline = Instant::now() + Duration::from_secs(5);
            let (owner2, hello2) = loop {
                if let Ok(pair) = HostClient::connect(&sock2, "owner2").await {
                    break pair;
                }
                assert!(
                    Instant::now() < connect_deadline,
                    "timed out connecting to test HostServer at {}",
                    sock2.display()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let (hid2, bid2) = match hello2 {
                HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
                other => panic!("expected Hello, got {other:?}"),
            };
            owner2
                .request(HostRequest::DesktopSuperviseArm {
                    expected_host_id: Some(hid2.clone()),
                    expected_boot_id: Some(bid2.clone()),
                    ttl_ms: Some(15_000),
                    auto_restore: false,
                })
                .await
                .unwrap();

            let d2_op = Arc::clone(&desktop2);
            let op_lock = tokio::spawn(async move {
                d2_op.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await
            });
            rx_l.await.unwrap();

            // Lock OS session -> HostServer's 250ms reaper loop must revoke & disarm automatically!
            fake2.set_session_class("macos-locked");
            let lock_reply = tokio::time::timeout(Duration::from_secs(2), op_lock).await.unwrap().unwrap().unwrap();
            assert_eq!(lock_reply.error_code, Some(DesktopErrorCode::Revoked));
            assert!(!desktop2.snapshot().armed);
            assert_eq!(desktop2.snapshot().state, DesktopLeaseState::Idle);
            assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), session_lock::SessionLockProbe::Free);

            // External host acquires OS lock -> ForceStop over IPC returns completed=false & ExternalBusy!
            fake2.set_session_class("macos-aqua");
            let ext_lock = DesktopSessionLock::at(&shared_lock);
            let ext_guard = ext_lock
                .try_acquire(&session_lock::SessionLockMetadata {
                    host_id: "other-home".into(),
                    boot_id: "other-boot".into(),
                    host_label: "OtherMac".into(),
                    pid: std::process::id(),
                    session_label: Some("Aqua".into()),
                    project_slug: "ext-proj".into(),
                    member: "ext-w1".into(),
                    acquired_at_ms: 1_700_000_000_000,
                })
                .unwrap();
            match owner2
                .request(HostRequest::DesktopLeaseForceStop {
                    expected_host_id: Some(hid2),
                    expected_boot_id: Some(bid2),
                })
                .await
                .unwrap()
            {
                HostResponse::DesktopStopAck { received, completed, snapshot } => {
                    assert!(received);
                    assert!(!completed, "IPC ForceStop on ExternalBusy must return completed=false");
                    assert_eq!(snapshot.state, DesktopLeaseState::ExternalBusy);
                    assert!(!snapshot.stop_latched);
                }
                other => panic!("expected DesktopStopAck, got {other:?}"),
            }
            ext_guard.release();

            drop(owner2);
            let _ = shutdown2.send(true);
            let _ = srv2_task.await;
        }

        /// Critical #9/#11 regression: when `DesktopService`'s retiring per-generation state
        /// directory cannot be removed cleanly (e.g. replaced with a symlink), retirement MUST
        /// fail closed into `CleanupFailed` (`cleanup_pending = true`), keep the OS session lock
        /// held, leave the symlink target untouched, and block further admission!
        #[tokio::test]
        async fn desktop_service_retirement_cleanup_failure_propagates_to_cleanup_failed() {
            use std::os::unix::fs::symlink;

            let tmp = tempfile::tempdir().unwrap();
            let lock_path = tmp.path().join("desktop.lock");
            let state_root = tmp.path().join("desktop-state");
            let victim = tmp.path().join("victim-dir");
            std::fs::create_dir_all(&victim).unwrap();
            std::fs::write(victim.join("keep.txt"), b"untouched").unwrap();

            let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
            let svc = make_service(&tmp, Arc::clone(&fake) as Arc<dyn Desktop>, Duration::from_millis(300));
            svc.set_state_root(state_root.clone());
            svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();

            // Run one op to acquire generation 1 and create `lease-boot1-1`.
            let reply = svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await.unwrap();
            assert!(reply.ok);
            let gen1_dir = lease_state_dir(&state_root, "boot-1", 1);
            assert!(gen1_dir.is_dir());

            // Replace `lease-boot1-1` with a symlink pointing outside `state_root` so retirement
            // cleanup refuses it with an error!
            std::fs::remove_dir_all(&gen1_dir).unwrap();
            symlink(&victim, &gen1_dir).unwrap();

            let (received, completed, snap) =
                svc.controller().force_stop_async(Some("host-a"), Some("boot-1")).await.unwrap();
            assert!(received);
            assert!(!completed, "Stop must return completed=false when retirement cleanup fails");
            assert_eq!(snap.state, DesktopLeaseState::CleanupFailed);
            assert!(snap.cleanup_pending);
            assert!(victim.join("keep.txt").is_file(), "symlink target MUST remain untouched!");
            assert!(
                matches!(DesktopSessionLock::at(&lock_path).probe(), session_lock::SessionLockProbe::ExternalBusy(_)),
                "OS session lock MUST remain held until cleanup is reconciled!"
            );
            assert!(matches!(
                svc.controller().supervise_arm(2, Some("host-a"), Some("boot-1"), Some(15_000)),
                Err(LeaseError::CleanupPending)
            ));
        }

        /// Perf #10 regression: `DesktopService::check_session_liveness` (called by `server.rs`'s
        /// 250ms reaper loop) uses `probe_session_only` and performs ZERO SHA-256 binary hashing!
        #[tokio::test(flavor = "current_thread")]
        async fn desktop_service_reaper_liveness_check_performs_zero_binary_hashing() {
            use std::os::unix::fs::PermissionsExt as _;

            let tmp = tempfile::tempdir().unwrap();
            let bin = tmp.path().join("agent-desktop");
            std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            agent_desktop::write_reviewed_manifest(&bin);

            let lock_path = tmp.path().join("desktop.lock");
            let env = Env::from_pairs([
                (agent_desktop::AGENT_DESKTOP_BIN_ENV, bin.to_string_lossy().as_ref()),
                (session_lock::DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
            ]);

            let engine = Arc::new(agent_desktop::AgentDesktopEngine::with_config(agent_desktop::AgentDesktopConfig {
                binary_override: None,
                preflight_override: Some(preflight::PreflightOverride::ready_for(std::env::consts::OS)),
                ..agent_desktop::AgentDesktopConfig::default()
            }));
            let svc = make_service(&tmp, engine as Arc<dyn Desktop>, Duration::from_millis(300));
            svc.seed_host_env(&env);
            svc.controller().supervise_arm(1, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();

            // Full async probe runs on this current-thread runtime and DOES hash the binary.
            agent_desktop::reset_sha256_file_call_count();
            let readiness = svc.probe_async(&env).await;
            assert!(readiness.engine_available);
            assert!(agent_desktop::sha256_file_call_count() >= 1);

            // 250ms reaper liveness check MUST perform ZERO SHA-256 binary hashing!
            agent_desktop::reset_sha256_file_call_count();
            for _ in 0..5 {
                assert!(svc.check_session_liveness().await);
            }
            assert_eq!(
                agent_desktop::sha256_file_call_count(),
                0,
                "DesktopService::check_session_liveness must do ZERO binary SHA-256 hashing!"
            );

            // Session-only probe MUST still detect a locked session and revoke/disarm with ZERO hashing!
            let locked_engine =
                Arc::new(agent_desktop::AgentDesktopEngine::with_config(agent_desktop::AgentDesktopConfig {
                    binary_override: None,
                    preflight_override: Some(preflight::PreflightOverride {
                        session_class: Some("macos-locked".to_owned()),
                        ..preflight::PreflightOverride::ready_for(std::env::consts::OS)
                    }),
                    ..agent_desktop::AgentDesktopConfig::default()
                }));
            let svc_locked = make_service(&tmp, locked_engine as Arc<dyn Desktop>, Duration::from_millis(300));
            svc_locked.seed_host_env(&env);
            svc_locked.controller().supervise_arm(2, Some("host-a"), Some("boot-1"), Some(15_000)).unwrap();
            agent_desktop::reset_sha256_file_call_count();
            assert!(!svc_locked.check_session_liveness().await);
            assert!(!svc_locked.snapshot().armed, "locked session must disarm supervision");
            assert_eq!(
                agent_desktop::sha256_file_call_count(),
                0,
                "locked-session revocation check must perform ZERO SHA-256 binary hashing!"
            );
        }

        /// `m-6098` regression: idle supervision expiry + bounded on-demand recovery succeeds
        /// automatically when UI sends `auto_restore: true`, times out with retryable `Busy` when
        /// no UI recovers, and enforces screen-lock / OS-permission revocation without overriding
        /// OS permissions or executing unsupervised.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn idle_expiry_on_demand_recovery_timeout_and_os_permission_revocation() {
            let tmp = tempfile::tempdir().unwrap();
            let clock = Arc::new(cf_base::time::ManualClock::at(50_000));
            let fake = Arc::new(FakeAdapter::new(FakeBehavior::ImmediateOk));
            let mgr = Arc::new(DesktopLeaseManager::with_clock_and_config(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                DesktopLeaseConfig {
                    min_supervise_ttl_ms: 100,
                    max_supervise_ttl_ms: 30_000,
                    queue_wait: Duration::from_secs(5),
                    op_timeout: Duration::from_secs(5),
                    teardown_timeout: Duration::from_millis(200),
                    recovery_wait: Duration::from_millis(250),
                    session_lock: Some(DesktopSessionLock::at(tmp.path().join("desktop.lock"))),
                },
            ));
            let svc = Arc::new(DesktopService::with_adapter_and_controller(
                Arc::clone(&fake) as Arc<dyn Desktop>,
                Arc::new(DesktopLeaseController::with_manager(mgr)),
            ));
            svc.seed_identity("host-a", "boot-1", "mac-studio");
            svc.set_state_root(tmp.path().join("state"));

            // 1. Explicit Enable (`auto_restore: false`) arms live supervision and sets enabled=true.
            let armed = svc.supervise_arm_async(1, Some("host-a"), Some("boot-1"), Some(3_000), false).await.unwrap();
            assert!(armed.enabled && armed.armed);

            // 2. Idle supervision expiry (NO active agent): disarms & bumps epoch, keeps enabled=true!
            clock.advance(4_000);
            let expired = svc.controller().expire_stale().await.expect("expiry must publish snapshot");
            assert!(expired.enabled && !expired.armed);
            assert!(expired.controller_epoch > armed.controller_epoch);

            // 3. New `DesktopRun` triggers on-demand recovery broadcast -> UI sends `auto_restore: true`
            //    -> `DesktopRun` succeeds automatically!
            let mut sub = svc.subscribe();
            let svc_run = Arc::clone(&svc);
            let run_task = tokio::spawn(async move {
                svc_run.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 1), DesktopOp::ListApps).await
            });
            let wake = tokio::time::timeout(Duration::from_secs(1), sub.recv()).await.unwrap().unwrap();
            assert!(wake.enabled && !wake.armed && wake.recovery_needed);

            let restored = svc.supervise_arm_async(2, Some("host-a"), Some("boot-1"), Some(3_000), true).await.unwrap();
            assert!(restored.enabled && restored.armed && !restored.recovery_needed);
            let reply = run_task.await.unwrap().unwrap();
            assert!(reply.ok, "DesktopRun must succeed once UI auto-restores: {reply:?}");

            // 4. Release & expire again; with NO UI restoring, `DesktopRun` returns bounded retryable Busy!
            let _ = svc.handle_call_async(call_ctx(1, "alpha", 10, "w1", 1), BoardCall::DesktopDone).await.unwrap();
            clock.advance(4_000);
            let _ = svc.controller().expire_stale().await;
            let timeout_reply =
                svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 2), DesktopOp::ListApps).await.unwrap();
            assert!(!timeout_reply.ok);
            assert_eq!(timeout_reply.error_code, Some(DesktopErrorCode::Busy));
            assert_eq!(timeout_reply.disposition, DesktopActionDisposition::NotDelivered);
            assert!(timeout_reply.message.contains("retry"), "{}", timeout_reply.message);

            // 5. Screen lock rejects `auto_restore: true` (never overrides screen lock), keeping enabled=true.
            fake.set_session_class("macos-locked");
            let lock_err =
                svc.supervise_arm_async(3, Some("host-a"), Some("boot-1"), Some(3_000), true).await.unwrap_err();
            assert!(matches!(lock_err, LeaseError::SessionUnavailable(_)), "{lock_err:?}");
            assert!(svc.snapshot().enabled && !svc.snapshot().armed);

            // Unlock -> `auto_restore: true` succeeds cleanly!
            fake.set_session_class("macos-aqua");
            let unlocked = svc.supervise_arm_async(3, Some("host-a"), Some("boot-1"), Some(3_000), true).await.unwrap();
            assert!(unlocked.enabled && unlocked.armed);
            assert!(svc.check_session_liveness().await);

            // 6. OS Accessibility permission revoked while armed -> reaper `check_session_liveness`
            //    disarms & bumps epoch (preserving enabled=true), `auto_restore: true` is refused
            //    with `PermissionDenied`, and `DesktopRun` fails fast with `Permission`!
            fake.set_accessibility_granted(Some(false));
            assert!(!svc.check_session_liveness().await, "revoked Accessibility must disarm supervision");
            let after_revoke = svc.snapshot();
            assert!(after_revoke.enabled && !after_revoke.armed);
            assert!(after_revoke.controller_epoch > unlocked.controller_epoch);

            let perm_arm_err =
                svc.supervise_arm_async(4, Some("host-a"), Some("boot-1"), Some(3_000), true).await.unwrap_err();
            assert!(matches!(perm_arm_err, LeaseError::PermissionDenied(_)), "{perm_arm_err:?}");
            let perm_run =
                svc.execute_desktop_run(call_ctx(1, "alpha", 10, "w1", 3), DesktopOp::ListApps).await.unwrap();
            assert!(!perm_run.ok);
            assert_eq!(perm_run.error_code, Some(DesktopErrorCode::Permission));
            assert_eq!(perm_run.disposition, DesktopActionDisposition::NotDelivered);

            // Re-grant Accessibility -> `auto_restore: true` succeeds!
            fake.set_accessibility_granted(Some(true));
            let reg_snap = svc.supervise_arm_async(4, Some("host-a"), Some("boot-1"), Some(3_000), true).await.unwrap();
            assert!(reg_snap.enabled && reg_snap.armed);
        }
    }
}
