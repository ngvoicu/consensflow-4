//! Layer 3 — On-demand host-private browser diagnostics (`BCU-08`, `m-4533`, `eval-bcu-04`).
//!
//! Enforces:
//! - Strictly enum-allowlisted [`BrowserDiagnosticKind`] (`LighthousePerformanceSeo`,
//!   `InternalTraceMetrics`).
//! - Strict `http://` / `https://` URL validation BEFORE spawning any process (rejecting
//!   `file://`, `chrome://`, `javascript:`, `data:`, etc.).
//! - Suspension during host-wide `BrowserAuthState::AwaitingLogin`, protected across
//!   `engine.start_in_env` by [`StartGate`] reservation fences so a concurrent `BrowserAuthOpen`
//!   never lets a late-starting diagnostic execute during sign-in.
//! - Standing authenticated profiles are NEVER exposed to diagnostics (always runs inside a fresh
//!   ephemeral `BrowserLaunchMode::Disposable` session).
//! - Verified child process-tree teardown on EVERY exit path; if `close()` returns `CleanupPending`
//!   or `Err`, the session handle is RETAINED in [`ActiveDiagnosticRegistry`] for retry and the
//!   teardown failure is explicitly surfaced (`ok: false` + warning in `issues`).

use std::sync::Arc;

use cf_base::env::Env;
use cf_engine::BoardError;
use cf_proto::{BrowserAuthState, BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserTarget};

use super::process::{ActiveDiagnosticRegistry, StartReservation};
use super::sanitize::{sanitize_diagnostic_result, sanitize_error_message, validate_http_url};
use super::{
    BrowserEngine, BrowserEngineError, BrowserLaunchMode, BrowserLaunchRequest, BrowserShutdownState,
    OwnedBrowserSession,
};

/// Bounded shutdown deadline for ephemeral diagnostic children.
pub const DIAG_CLOSE_DEADLINE_MS: u64 = 4_000;

/// Drop guard guaranteeing every spawned diagnostic session is closed on every exit path,
/// unregistering from `registry` ONLY when teardown confirms `Closed | AlreadyClosed` (retaining
/// unclosed handles on `CleanupPending` / error so subsequent `Stop`/`Clear` retries!).
struct DiagnosticSessionGuard<'a> {
    registry: &'a ActiveDiagnosticRegistry,
    project_incarnation: u64,
    reg_id: String,
    session: Arc<dyn OwnedBrowserSession>,
    finished: bool,
}

impl<'a> DiagnosticSessionGuard<'a> {
    fn finish(mut self) -> Result<(), String> {
        self.finished = true;
        match self.session.close(DIAG_CLOSE_DEADLINE_MS) {
            Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed) => {
                self.registry.unregister(&self.reg_id);
                Ok(())
            }
            Ok(BrowserShutdownState::CleanupPending { detail }) => Err(detail),
            Err(BrowserEngineError::SessionClosed(_)) => {
                self.registry.unregister(&self.reg_id);
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }
}

impl Drop for DiagnosticSessionGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            match self.session.close(DIAG_CLOSE_DEADLINE_MS) {
                Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed)
                | Err(BrowserEngineError::SessionClosed(_)) => {
                    self.registry.unregister(&self.reg_id);
                }
                Ok(BrowserShutdownState::CleanupPending { detail }) => {
                    tracing::warn!(
                        project_incarnation = self.project_incarnation,
                        %detail,
                        "diagnostic child cleanup pending on drop; handle retained"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        project_incarnation = self.project_incarnation,
                        error = %err,
                        "diagnostic child close failed on drop; handle retained"
                    );
                }
            }
        }
    }
}

/// Validates inputs, enforces host-wide `AwaitingLogin` & isolated-only boundaries with a
/// caller-bound [`StartReservation`] acquired BEFORE probe/live validation, runs one allowlisted
/// diagnostic operation inside an ephemeral disposable session, verifies child teardown, and
/// retains any unclosed handle on `CleanupPending`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_diagnostic<F, L>(
    engine: &dyn BrowserEngine,
    registry: &ActiveDiagnosticRegistry,
    reservation: StartReservation,
    live_check: L,
    env: &Env,
    project_incarnation: u64,
    auth_state_fn: F,
    member_id: Option<i64>,
    task_id: Option<i64>,
    target: BrowserTarget,
    kind: BrowserDiagnosticKind,
    url: Option<&str>,
    fallback_isolated_url: Option<&str>,
) -> Result<BrowserDiagnosticResult, BoardError>
where
    F: Fn() -> BrowserAuthState,
    L: Fn() -> bool,
{
    // 1. Strict host-wide suspension during owner manual sign-in (`eval-bcu-04b`, `m-4556`, `m-5229`).
    if auth_state_fn() == BrowserAuthState::AwaitingLogin {
        return Err(BoardError::Refused(
            "browser diagnostics are suspended on this host while the CF4 browser is open for manual sign-in"
                .to_owned(),
        ));
    }

    // 2. Standing authenticated profiles are NEVER handed to Layer 3 diagnostics (`m-4533`).
    if target == BrowserTarget::Authenticated {
        return Err(BoardError::Refused(
            "browser diagnostics never run against standing authenticated profiles; use target 'isolated' with an http:// or https:// URL"
                .to_owned(),
        ));
    }

    // 3. Strictly validate `http://` or `https://` URL before spawning any child process.
    let raw_url = url
        .or(fallback_isolated_url)
        .ok_or_else(|| BoardError::Refused("browser diagnostic requires an http:// or https:// URL".to_owned()))?;
    let validated_url = validate_http_url(raw_url).map_err(BoardError::Refused)?;

    // 4. Exhaustive allowlist check over `BrowserDiagnosticKind` (compile-time guarantee that any
    //    future variant must be explicitly audited before running diagnostics).
    match kind {
        BrowserDiagnosticKind::LighthousePerformanceSeo | BrowserDiagnosticKind::InternalTraceMetrics => {}
    }
    let allowed_kind = kind;

    // 5. Revalidate pre-acquired `StartReservation`, live run ownership, and `AwaitingLogin`
    //    BEFORE launching any diagnostic child process (`T-1639` #3).
    if !reservation.is_valid() || !live_check() {
        return Err(BoardError::Refused(
            "browser diagnostic was cancelled because the run was stopped before launch".to_owned(),
        ));
    }
    if auth_state_fn() == BrowserAuthState::AwaitingLogin {
        return Err(BoardError::Refused(
            "browser diagnostics are suspended on this host while the CF4 browser is open for manual sign-in"
                .to_owned(),
        ));
    }

    let launch = BrowserLaunchRequest {
        mode: BrowserLaunchMode::Disposable,
        session_key: format!("diag-p{project_incarnation}-{}", uuid::Uuid::new_v4().simple()),
        profile_dir: None,
        url: Some(validated_url.clone()),
    };
    let session: Arc<dyn OwnedBrowserSession> =
        Arc::from(engine.start_in_env(launch, env, None).map_err(map_engine_error_to_board)?);

    // Publish into `registry` BEFORE checking the final `StartGate` fence and BEFORE dropping
    // `reservation` so any concurrent `BrowserAuthOpen`/`Stop`/`Clear` post-drain re-sweep ALWAYS
    // observes either an already-closed session or a live/retained handle in `registry`.
    let reg_id = registry.register(project_incarnation, member_id, task_id, Arc::clone(&session));
    if !reservation.is_valid() || !live_check() || auth_state_fn() == BrowserAuthState::AwaitingLogin {
        match session.close(DIAG_CLOSE_DEADLINE_MS) {
            Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed)
            | Err(BrowserEngineError::SessionClosed(_)) => {
                registry.unregister(&reg_id);
            }
            Ok(BrowserShutdownState::CleanupPending { .. }) | Err(_) => {
                // Keep registered in `registry` so post-drain re-sweep catches CleanupPending!
            }
        }
        drop(reservation);
        return Err(BoardError::Refused(
            "browser diagnostic was cancelled because this host entered manual sign-in or the run was stopped while starting"
                .to_owned(),
        ));
    }

    // Now tracked in `registry` and confirmed valid; drop `reservation` so drain waiters unblock.
    drop(reservation);

    let guard = DiagnosticSessionGuard {
        registry,
        project_incarnation,
        reg_id,
        session: Arc::clone(&session),
        finished: false,
    };

    let diag_res = session.diagnose(allowed_kind, Some(&validated_url));
    let close_res = guard.finish();

    match diag_res {
        Ok(mut result) => {
            result.kind = allowed_kind;
            if result.url.is_none() {
                result.url = Some(validated_url);
            }
            if let Err(detail) = close_res {
                tracing::warn!(project_incarnation, %detail, "diagnostic child teardown incomplete");
                result.ok = false;
                result.issues.push(format!("diagnostic child teardown incomplete (cleanup pending): {detail}"));
            }
            Ok(sanitize_diagnostic_result(result))
        }
        Err(err) => {
            let base = sanitize_error_message(&err.to_string());
            if let Err(detail) = close_res {
                tracing::warn!(project_incarnation, %detail, "diagnostic child teardown incomplete after error");
                Err(BoardError::Refused(sanitize_error_message(&format!(
                    "{base}; diagnostic child teardown incomplete (cleanup pending): {detail}"
                ))))
            } else {
                Err(BoardError::Refused(base))
            }
        }
    }
}

fn map_engine_error_to_board(err: BrowserEngineError) -> BoardError {
    let msg = sanitize_error_message(&err.to_string());
    BoardError::Refused(msg)
}
