//! Swappable host Computer Use (`[BCU-09]`) seam: private object-safe [`Desktop`] adapter trait,
//! shared [`DesktopLeaseController`] (backing [`crate::lease::DesktopLeaseManager`]), and
//! [`DesktopService`] shared between [`crate::HostServer`] and [`crate::BoardRuntime`].
//!
//! Stream A owns this directory (`crates/cf-host/src/desktop/`) so implementing the active desktop
//! adapter, OS session lock/reaping, and lease lifecycle requires zero edits to `cf-proto`,
//! `board/dispatch.rs`, or `server.rs`.

pub mod board_bridge;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cf_base::env::Env;
use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{
    BoardCall, BoardReply, DesktopActionDisposition, DesktopErrorCode, DesktopLeaseSnapshot, DesktopOp,
    DesktopReadinessView, DesktopReply,
};
use thiserror::Error;
use tokio::sync::{broadcast, watch};

use crate::lease::{DesktopLeaseManager, LeaseError};

/// Object-safe boxed async future returned by [`Desktop`] adapter methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Local, bounded, non-interactive host context passed to [`Desktop::probe`].
#[derive(Debug, Clone)]
pub struct ProbeContext {
    pub host_id: String,
    pub host_label: String,
    pub os: String,
    pub arch: String,
    pub env: Env,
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
    pub operation_id: String,
    pub deadline: Instant,
    pub cancel: watch::Receiver<bool>,
    pub state_dir: PathBuf,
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

/// Small, stable, private object-safe host interface behind which one active desktop engine
/// adapter runs (`eval-bcu-05`). Swapping adapters requires zero changes to UI, board, or harnesses.
pub(crate) trait Desktop: Send + Sync {
    fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>>;
    #[allow(dead_code)]
    fn execute(&self, cx: ActionContext, op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>>;
}

/// Foundation placeholder adapter used until Stream A plugs in the active OS engine adapter.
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

    fn execute(&self, _cx: ActionContext, _op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
        Box::pin(async move {
            Err(DesktopEngineError::unsupported(
                "ConsensFlow Computer Use engine adapter is not configured yet.",
            ))
        })
    }
}

fn session_class_for(os: &str, env: &Env) -> String {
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

/// Single host-wide controller coordinating person supervision, immediate human Stop, cross-project
/// exclusivity, and teardown over [`DesktopLeaseManager`].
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

    pub fn supervise_renew(
        &self,
        conn_id: u64,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> Result<DesktopLeaseSnapshot, LeaseError> {
        self.leases.supervise_renew(conn_id, expected_host_id, expected_boot_id, ttl_ms)
    }

    pub fn force_stop(
        &self,
        expected_host_id: Option<&str>,
        expected_boot_id: Option<&str>,
    ) -> Result<(bool, bool, DesktopLeaseSnapshot), LeaseError> {
        self.leases.force_stop(expected_host_id, expected_boot_id)
    }

    pub fn on_connection_closed(&self, conn_id: u64) -> Option<DesktopLeaseSnapshot> {
        self.leases.on_connection_closed(conn_id)
    }

    pub fn expire_stale(&self) -> Option<DesktopLeaseSnapshot> {
        self.leases.expire_stale()
    }
}

/// Shared host Computer Use service owned by [`crate::HostServer`] and shared with
/// [`crate::BoardRuntime`] so person Stop, connection loss, capabilities probes, and agent desktop
/// calls all coordinate through one authoritative controller.
pub struct DesktopService {
    controller: Arc<DesktopLeaseController>,
    adapter: Arc<dyn Desktop>,
    host_env: Mutex<Option<Env>>,
    host_label: Mutex<String>,
}

impl Default for DesktopService {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopService {
    pub fn new() -> Self {
        Self {
            controller: Arc::new(DesktopLeaseController::new()),
            adapter: Arc::new(UnavailableDesktopAdapter),
            host_env: Mutex::new(None),
            host_label: Mutex::new("Local".to_owned()),
        }
    }

    pub fn with_lease_manager(leases: Arc<DesktopLeaseManager>) -> Self {
        Self {
            controller: Arc::new(DesktopLeaseController::with_manager(leases)),
            adapter: Arc::new(UnavailableDesktopAdapter),
            host_env: Mutex::new(None),
            host_label: Mutex::new("Local".to_owned()),
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn with_adapter(adapter: Arc<dyn Desktop>) -> Self {
        Self {
            controller: Arc::new(DesktopLeaseController::new()),
            adapter,
            host_env: Mutex::new(None),
            host_label: Mutex::new("Local".to_owned()),
        }
    }

    pub fn controller(&self) -> &Arc<DesktopLeaseController> {
        &self.controller
    }

    pub fn seed_identity(&self, host_id: &str, boot_id: &str, host_label: &str) {
        self.controller.seed_identity(host_id, boot_id, host_label);
        if let Ok(mut slot) = self.host_label.lock() {
            *slot = host_label.to_owned();
        }
    }

    pub fn seed_host_env(&self, env: &Env) {
        if let Ok(mut slot) = self.host_env.lock() {
            *slot = Some(env.clone());
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DesktopLeaseSnapshot> {
        self.controller.subscribe()
    }

    pub fn snapshot(&self) -> DesktopLeaseSnapshot {
        self.controller.snapshot()
    }

    /// Runs a bounded, local, non-interactive readiness probe for `HostCapabilitiesView`.
    pub fn probe_in_env(&self, env: &Env, host_id: &str, host_label: &str) -> DesktopReadinessView {
        let cx = ProbeContext {
            host_id: host_id.to_owned(),
            host_label: host_label.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            env: env.clone(),
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                let adapter = Arc::clone(&self.adapter);
                let res = tokio::task::block_in_place(|| handle.block_on(adapter.probe(cx.clone())));
                match res {
                    Ok(view) => view,
                    Err(err) => unavailable_readiness_from_error(&cx, err),
                }
            }
            Ok(_) => {
                let adapter = Arc::clone(&self.adapter);
                let cx_thread = cx.clone();
                let joined = std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map(|rt| rt.block_on(adapter.probe(cx_thread)))
                })
                .join();
                match joined {
                    Ok(Ok(Ok(view))) => view,
                    Ok(Ok(Err(err))) => unavailable_readiness_from_error(&cx, err),
                    _ => UnavailableDesktopAdapter::probe_sync(&cx),
                }
            }
            Err(_) => {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    match rt.block_on(self.adapter.probe(cx.clone())) {
                        Ok(view) => view,
                        Err(err) => unavailable_readiness_from_error(&cx, err),
                    }
                } else {
                    UnavailableDesktopAdapter::probe_sync(&cx)
                }
            }
        }
    }

    pub(crate) fn target_label(&self) -> String {
        let label = self.host_label.lock().map(|g| g.clone()).unwrap_or_else(|_| "Local".to_owned());
        format!("Desktop · {label}")
    }

    pub(crate) fn handle_board_call(
        &self,
        _caller: &Caller,
        _project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        match call {
            BoardCall::DesktopStatus => Ok(BoardReply::DesktopStatus { snapshot: self.snapshot() }),
            BoardCall::DesktopDone => Ok(BoardReply::DesktopDone { snapshot: self.snapshot() }),
            BoardCall::DesktopRun { .. } => Ok(BoardReply::DesktopRun {
                result: DesktopReply {
                    ok: false,
                    target_label: self.target_label(),
                    disposition: DesktopActionDisposition::NotDelivered,
                    apps: Vec::new(),
                    windows: Vec::new(),
                    root: None,
                    truncated: false,
                    incomplete_reason: None,
                    message: "ConsensFlow desktop control is not implemented yet.".to_owned(),
                    error_code: Some(DesktopErrorCode::Unsupported),
                },
            }),
            _ => Err(BoardError::Refused("unexpected call routed to desktop service".to_owned())),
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
    use super::*;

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
                    operation_id: "op-1".into(),
                    deadline: Instant::now() + std::time::Duration::from_secs(5),
                    cancel,
                    state_dir: PathBuf::from("/tmp/cf4-desktop-test"),
                },
                DesktopOp::ListApps,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, DesktopErrorCode::Unsupported);
        assert_eq!(err.disposition, DesktopActionDisposition::NotDelivered);
    }
}
