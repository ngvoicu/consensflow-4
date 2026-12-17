//! Swappable host-owned `BrowserEngine` / `OwnedBrowserSession` contract and `BrowserService`
//! seam (`BCU-08` — Stream A seam).
//!
//! `server.rs` shares ONE `Arc<BrowserService>` with `BoardRuntime`, delegates
//! `HostRequest::BrowserAuth*` and `HostRequest::BrowserViewer*` (with owner-scoped
//! [`ViewerOwner`] frame delivery and disconnect cleanup) directly here, and `board/dispatch.rs`
//! delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` (completely off `self.turn`)
//! to [`BoardRuntime::handle_browser_call`] so Stream A plugs in the private Playwright library
//! adapter, manual sign-in handover, and Xvnc-over-SSH interactive viewer strictly inside
//! `crates/cf-host/src/browser/` without touching `server.rs`, `board/mod.rs`, or `dispatch.rs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cf_base::env::Env;
use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserDiagnosticKind, BrowserDiagnosticResult,
    HostErrorCode, HostEvent, HostRequest, HostResponse,
};
use thiserror::Error;
use tokio::sync::mpsc;

use crate::board::BoardRuntime;
use crate::server::HostIdentity;

/// Owner connection identity and per-connection display-lane sender passed by `server.rs` into
/// [`BrowserService::handle_host_request`] for `BrowserViewerStart` / `BrowserViewerInput` /
/// `BrowserViewerStop` (`BCU-08`).
///
/// Viewer frames (`HostEvent::BrowserViewerFrame`) sent through `event_tx` are delivered strictly
/// to this owning client connection and never broadcast globally.
#[derive(Debug, Clone)]
pub struct ViewerOwner {
    pub conn_id: u64,
    pub event_tx: mpsc::Sender<HostEvent>,
}

/// Private launch mode requested by `BrowserService` (`eval-bcu-04b`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserLaunchMode {
    /// Ephemeral per-run isolated browser context (default for all agents).
    Disposable,
    /// Standalone manual owner sign-in browser with zero automation/capture/debugging channels.
    ManualOnly,
    /// Host-controlled persistent profile reused after verified owner sign-in handover.
    ControlledPersistent,
}

/// Non-secret availability report from the active [`BrowserEngine`] (`eval-bcu-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEngineProbe {
    pub available: bool,
    pub engine_name: String,
    pub browser_version: Option<String>,
    pub detail: Option<String>,
}

/// Host-constructed launch parameters handed to [`BrowserEngine::start`].
/// Callers never supply arbitrary profile paths, CDP endpoints, or engine flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLaunchRequest {
    pub mode: BrowserLaunchMode,
    pub project_slug: String,
    pub session_key: String,
    pub profile_dir: Option<PathBuf>,
    pub url: Option<String>,
}

/// Verified shutdown outcome returned by [`OwnedBrowserSession::close`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserShutdownState {
    Closed,
    AlreadyClosed,
    CleanupPending { detail: String },
}

/// Vendor-neutral typed error returned by [`BrowserEngine`] / [`OwnedBrowserSession`].
/// Never carries raw vendor stdout, CDP URLs, cookies, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserEngineError {
    #[error("browser engine unavailable: {0}")]
    Unavailable(String),
    #[error("browser operation unsupported: {0}")]
    Unsupported(String),
    #[error("browser operation refused: {0}")]
    Refused(String),
    #[error("browser operation timed out: {0}")]
    Timeout(String),
    #[error("browser operation cancelled: {0}")]
    Cancelled(String),
    #[error("browser session closed: {0}")]
    SessionClosed(String),
    #[error("browser engine error: {0}")]
    Internal(String),
}

/// One host-owned live browser session behind the single swappable [`BrowserEngine`] contract
/// (`eval-bcu-04`, `eval-bcu-04b`).
pub trait OwnedBrowserSession: Send + Sync {
    /// Executes one vendor-neutral browser action and returns a compact bounded result.
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError>;

    /// Executes one allowlisted host-private diagnostic operation with verified child teardown.
    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError>;

    /// Closes the session and its owned process tree within `deadline_ms`.
    fn close(&self, deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError>;
}

/// Small swappable engine interface owned by `cf-host`. Swapping adapters requires zero changes to
/// UI, board, or the six harnesses (`m-3662`, `eval-bcu-04`).
pub trait BrowserEngine: Send + Sync {
    /// Local zero-cost availability probe (no network, no tab inspection, no OS prompts).
    fn probe(&self) -> BrowserEngineProbe;

    /// Launches one owned browser session under host-generated paths and identity.
    fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError>;
}

/// Default placeholder engine active until Stream A (`BCU-08`) wires the host-private Playwright
/// library adapter.
#[derive(Debug, Default)]
pub struct StubBrowserEngine;

impl BrowserEngine for StubBrowserEngine {
    fn probe(&self) -> BrowserEngineProbe {
        BrowserEngineProbe {
            available: false,
            engine_name: "unconfigured".to_owned(),
            browser_version: None,
            detail: Some("CF4 host-private browser adapter is not configured yet".to_owned()),
        }
    }

    fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        Err(BrowserEngineError::Unavailable("CF4 host-private browser adapter is not configured yet".to_owned()))
    }
}

/// Host-scoped coordinator for isolated browser sessions, authenticated CF4-managed persistent
/// browser handover, and owner-scoped headless interactive remote viewer streaming (`BCU-08`).
///
/// One `Arc<BrowserService>` is shared between [`crate::server::HostServer`] and [`BoardRuntime`]
/// so owner auth/viewer controls and agent `BrowserRun`/`BrowserDiagnose` calls observe the exact
/// same live session registry.
pub struct BrowserService {
    engine: Arc<dyn BrowserEngine>,
    /// Active owner-scoped viewer registrations keyed by `viewer_id`.
    viewers: Mutex<HashMap<String, ViewerOwner>>,
    #[cfg(all(test, unix))]
    observed_disconnects: Mutex<Vec<u64>>,
    #[cfg(all(test, unix))]
    last_viewer_owner: Mutex<Option<ViewerOwner>>,
}

impl Default for BrowserService {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserService {
    pub fn new() -> Self {
        Self::with_engine(Arc::new(StubBrowserEngine))
    }

    pub fn with_engine(engine: Arc<dyn BrowserEngine>) -> Self {
        Self {
            engine,
            viewers: Mutex::new(HashMap::new()),
            #[cfg(all(test, unix))]
            observed_disconnects: Mutex::new(Vec::new()),
            #[cfg(all(test, unix))]
            last_viewer_owner: Mutex::new(None),
        }
    }

    pub fn engine(&self) -> &dyn BrowserEngine {
        self.engine.as_ref()
    }

    /// Registers an owner-scoped viewer session so frames stream strictly to `owner.event_tx` and
    /// clean up automatically when `owner.conn_id` disconnects.
    pub fn register_viewer(&self, viewer_id: String, owner: ViewerOwner) {
        self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(viewer_id, owner);
    }

    /// Unregisters one viewer session by ID. Returns `true` if it was active.
    pub fn unregister_viewer(&self, viewer_id: &str) -> bool {
        self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(viewer_id).is_some()
    }

    /// Sends one viewer event (e.g. `HostEvent::BrowserViewerFrame`) strictly to the client
    /// connection that owns `viewer_id` without blocking on slow receivers.
    pub fn send_viewer_frame(&self, viewer_id: &str, event: HostEvent) -> bool {
        let tx = {
            let guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.get(viewer_id).map(|owner| owner.event_tx.clone())
        };
        tx.is_some_and(|sender| sender.try_send(event).is_ok())
    }

    /// Returns the number of active viewer sessions currently owned by `conn_id`.
    pub fn active_viewer_count(&self, conn_id: u64) -> usize {
        self.viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|owner| owner.conn_id == conn_id)
            .count()
    }

    /// Invoked by `server.rs` in the client disconnect cleanup path (right beside pane detach
    /// cleanup) so any interactive viewer owned by `conn_id` tears down promptly when the owning
    /// window/SSH session drops.
    pub fn on_client_disconnect(&self, conn_id: u64) -> Vec<String> {
        #[cfg(all(test, unix))]
        {
            self.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(conn_id);
        }
        let mut viewers = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed: Vec<String> =
            viewers.iter().filter(|(_, owner)| owner.conn_id == conn_id).map(|(id, _)| id.clone()).collect();
        for id in &removed {
            viewers.remove(id);
        }
        removed
    }

    #[cfg(all(test, unix))]
    pub(crate) fn observed_disconnects(&self) -> Vec<u64> {
        self.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn last_viewer_owner(&self) -> Option<ViewerOwner> {
        self.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Handles owner-only `HostRequest::BrowserAuth*` and `HostRequest::BrowserViewer*` requests
    /// delegated from `server.rs`. For `BrowserViewerStart` / `BrowserViewerInput` /
    /// `BrowserViewerStop`, `server.rs` always supplies `viewer_owner = Some(ViewerOwner { conn_id,
    /// event_tx })`.
    pub(crate) fn handle_host_request(
        &self,
        req: HostRequest,
        _board: Option<&Arc<BoardRuntime>>,
        _identity: &HostIdentity,
        _env: &Env,
        viewer_owner: Option<ViewerOwner>,
    ) -> HostResponse {
        match req {
            HostRequest::BrowserViewerStart { .. }
            | HostRequest::BrowserViewerInput { .. }
            | HostRequest::BrowserViewerStop { .. } => {
                #[cfg(all(test, unix))]
                if let Some(owner) = viewer_owner.as_ref() {
                    *self.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(owner.clone());
                }
                let _ = viewer_owner;
                let probe = self.engine.probe();
                let message = probe
                    .detail
                    .unwrap_or_else(|| "CF4 managed browser adapter is not configured on this host".to_owned());
                HostResponse::Error { code: "browser-unavailable".to_owned(), message }
            }
            HostRequest::BrowserAuthStatus { .. }
            | HostRequest::BrowserAuthOpen { .. }
            | HostRequest::BrowserAuthResume { .. }
            | HostRequest::BrowserAuthStop { .. }
            | HostRequest::BrowserAuthClear { .. } => {
                let probe = self.engine.probe();
                let message = probe
                    .detail
                    .unwrap_or_else(|| "CF4 managed browser adapter is not configured on this host".to_owned());
                HostResponse::Error { code: "browser-unavailable".to_owned(), message }
            }
            _ => HostResponse::Error {
                code: HostErrorCode::InvalidFrame.as_str().to_owned(),
                message: "unexpected request routed to browser service".to_owned(),
            },
        }
    }

    /// Handles `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` delegated from
    /// [`BoardRuntime::handle_browser_call`] off `self.turn` on the shared `BrowserService`.
    pub(crate) fn handle_board_call(
        &self,
        caller: &Caller,
        _project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        if matches!(caller, Caller::Member(member) if member.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel is read-only and cannot invoke browser tools".to_owned()));
        }
        match call {
            BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. } => {
                let probe = self.engine.probe();
                let detail = probe
                    .detail
                    .unwrap_or_else(|| "CF4 Browser Use adapter is not configured on this host yet".to_owned());
                Err(BoardError::Refused(detail))
            }
            _ => Err(BoardError::Refused("unexpected call routed to browser handler".to_owned())),
        }
    }
}

impl BoardRuntime {
    /// Delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` to the host's single
    /// shared [`BrowserService`]. Invoked completely outside `self.turn` so slow browser actions
    /// never block `Stop` or concurrent board calls.
    pub(crate) fn handle_browser_call(
        &self,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        self.browser().handle_board_call(caller, project, call)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use cf_proto::{BrowserAction, BrowserTarget};

    use super::*;

    struct CountingEngine {
        probes: AtomicUsize,
    }

    impl BrowserEngine for CountingEngine {
        fn probe(&self) -> BrowserEngineProbe {
            let n = self.probes.fetch_add(1, Ordering::SeqCst) + 1;
            BrowserEngineProbe {
                available: false,
                engine_name: "counting-stub".to_owned(),
                browser_version: None,
                detail: Some(format!("counting-engine-probe-{n}")),
            }
        }

        fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
            Err(BrowserEngineError::Unavailable("counting stub".to_owned()))
        }
    }

    #[tokio::test]
    async fn shared_browser_service_owner_scoped_viewer_frames_and_disconnect_cleanup() {
        use crate::client::HostClient;
        use crate::server::HostServer;
        use crate::BoardConfig;

        let engine = Arc::new(CountingEngine { probes: AtomicUsize::new(0) });
        let shared_browser = Arc::new(BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>));

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let work_dir = tmp.path().join("demo-repo");
        std::fs::create_dir_all(&work_dir).unwrap();
        let cfg = BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        let server = Arc::new(HostServer::new(&sock).with_browser(Arc::clone(&shared_browser)).with_board(cfg));
        assert!(Arc::ptr_eq(&server.browser(), &shared_browser));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Seed a project in the ledger via BoardCall::ProjectStart or directly through client?
        // Easier: connect two owner clients over Unix IPC.
        let (owner_client, _) = HostClient::connect(&sock, "desktop-owner").await.unwrap();
        let (other_client, _) = HostClient::connect(&sock, "desktop-other").await.unwrap();
        let mut owner_events = owner_client.subscribe();
        let mut other_events = other_client.subscribe();

        // 1. Seed a project directly via ledger so BoardCall::BrowserRun reaches handle_browser_call.
        {
            let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
            ledger.project_add("demo", "Demo", &work_dir.to_string_lossy(), 1).unwrap();
        }

        // 2. HostRequest::BrowserAuthStatus hits the shared CountingEngine (probe #1).
        let auth = owner_client.request(HostRequest::BrowserAuthStatus { project_slug: "demo".into() }).await.unwrap();
        assert!(
            matches!(auth, HostResponse::Error { ref message, .. } if message == "counting-engine-probe-1"),
            "{auth:?}"
        );

        // 3. BoardCall::BrowserRun hits the EXACT SAME shared BrowserService / CountingEngine (probe #2)!
        let board_res = owner_client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(board_res, HostResponse::Error { ref message, .. } if message == "counting-engine-probe-2"),
            "{board_res:?}"
        );
        assert_eq!(engine.probes.load(Ordering::SeqCst), 2);

        // 4. BrowserViewerStart supplies owner-scoped ViewerOwner { conn_id, event_tx } to BrowserService.
        let _ = owner_client
            .request(HostRequest::BrowserViewerStart { project_slug: "demo".into(), cols: Some(800), rows: Some(600) })
            .await
            .unwrap();
        let owner = shared_browser.last_viewer_owner().expect("server must pass ViewerOwner on BrowserViewerStart");
        let owner_conn_id = owner.conn_id;
        shared_browser.register_viewer("viewer-1".to_owned(), owner);
        assert_eq!(shared_browser.active_viewer_count(owner_conn_id), 1);

        // 5. Sending a BrowserViewerFrame delivers strictly to owner_client, never to other_client!
        let frame = HostEvent::BrowserViewerFrame {
            viewer_id: "viewer-1".to_owned(),
            seq: 1,
            width: 800,
            height: 600,
            mime: "image/jpeg".to_owned(),
            data_base64: "AAAA".to_owned(),
        };
        assert!(shared_browser.send_viewer_frame("viewer-1", frame.clone()));
        let got = tokio::time::timeout(Duration::from_secs(2), owner_events.recv()).await.unwrap().unwrap();
        assert_eq!(got, frame);
        let leaked = tokio::time::timeout(Duration::from_millis(80), other_events.recv()).await;
        assert!(leaked.is_err(), "viewer frame must NEVER leak to non-owning client");

        // 6. Disconnecting owner_client invokes browser.on_client_disconnect(owner_conn_id) and removes viewer-1.
        drop(owner_events);
        drop(owner_client);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while shared_browser.active_viewer_count(owner_conn_id) > 0 {
            assert!(tokio::time::Instant::now() < deadline, "on_client_disconnect did not clean up viewer");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shared_browser.observed_disconnects().contains(&owner_conn_id));

        drop(other_events);
        drop(other_client);
        let _ = shutdown.send(true);
        let _ = run_task.await;
    }
}
