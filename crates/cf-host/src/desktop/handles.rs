//! Private bounded opaque handle store for Computer Use (`[BCU-09]`, `eval-bcu-05`, Blocker #12).
//!
//! Every app, window, and element handle exposed on the wire is an unguessable opaque token bound
//! to `(host_id, boot_id, lease_generation, controller_epoch, pid_birth_tag, window_id,
//! app_or_window, snapshot_id, raw_ref)`. Each `InspectWindow` allocates a fresh monotonic
//! `snapshot_id` for `(pid_birth_tag, window_id)` and immediately invalidates all element handles
//! from prior snapshots of that window so reused refs (`@e1`) can never redirect stale handles to
//! new controls. Any stale, superseded, forged, cross-snapshot, cross-epoch, cross-boot,
//! cross-lease, or wrong-kind handle fails closed with [`DesktopErrorCode::StaleTarget`]
//! (`NotDelivered`) without ever passing unvalidated strings to the child engine.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use cf_proto::{DesktopActionDisposition, DesktopErrorCode};

use super::DesktopEngineError;

/// Maximum bound handles retained per engine store (oldest handles evicted FIFO when exceeded).
pub const MAX_BOUND_HANDLES: usize = 4_096;

/// Maximum opaque handle string length accepted before failing closed.
const MAX_OPAQUE_HANDLE_LEN: usize = 128;

/// Maximum length of any single target identity field (`window_id`, `snapshot_id`, raw element
/// `ref`) forwarded to the worker. Over-long tokens fail closed instead of silently truncating.
pub(crate) const MAX_TARGET_FIELD_LEN: usize = 256;

/// Maximum length of a `<pid>:<birth>` process birth tag (over-long tags fail closed instead of
/// truncating into colliding prefixes).
pub(crate) const MAX_PID_BIRTH_TAG_LEN: usize = 64;

/// Kind of desktop target represented by an opaque handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleKind {
    App,
    Window,
    Element,
}

impl HandleKind {
    const fn prefix(self) -> &'static str {
        match self {
            Self::App => "cfapp",
            Self::Window => "cfwin",
            Self::Element => "cfel",
        }
    }
}

/// Authority scope keying the active handle table. Changing any field clears prior handles and
/// active window snapshot bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandleScope {
    pub host_id: String,
    pub boot_id: String,
    pub lease_generation: u64,
    pub controller_epoch: u64,
}

/// Private binding metadata for one minted opaque handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundHandle {
    pub kind: HandleKind,
    pub host_id: String,
    pub boot_id: String,
    pub lease_generation: u64,
    pub controller_epoch: u64,
    pub pid_birth_tag: String,
    pub window_id: String,
    pub app_or_window: String,
    /// Helper-returned non-empty `snapshotId` bound end-to-end and forwarded verbatim via `--snapshot`.
    pub snapshot_id: Option<String>,
    /// Controller-allocated monotonic snapshot generation ensuring a subsequent `InspectWindow`
    /// invalidates earlier element handles even if a helper reuses the same `snapshotId` string.
    pub snapshot_gen: Option<u64>,
    pub raw_ref: String,
}

#[derive(Default)]
struct StoreInner {
    active_scope: Option<HandleScope>,
    entries: HashMap<String, BoundHandle>,
    order: VecDeque<String>,
    /// Per-window active `(monotonic_snapshot_gen, helper_snapshot_id)` keyed by
    /// `(pid_birth_tag, window_id)` strictly inside `active_scope`.
    active_window_snapshots: HashMap<(String, String), (u64, String)>,
    seq: u64,
    snapshot_seq: u64,
}

impl StoreInner {
    fn clear_entries(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.active_window_snapshots.clear();
    }

    fn sync_scope(&mut self, scope: &HandleScope) {
        if self.active_scope.as_ref() != Some(scope) {
            self.clear_entries();
            self.active_scope = Some(scope.clone());
        }
    }
}

/// Validates a non-empty target field forwarded to the child worker (rejecting empty strings,
/// leading/trailing whitespace, over-long tokens, NUL bytes, control chars, or leading `-`
/// flag-injection prefixes).
pub(crate) fn is_safe_target_field(val: &str) -> bool {
    !val.is_empty()
        && val.trim() == val
        && val.len() <= MAX_TARGET_FIELD_LEN
        && !val.starts_with('-')
        && !val.chars().any(|c| c == '\0' || c.is_control())
}

/// Validates a real OS process birth tag of the form `<pid>:<birth>` (`[BCU-09]`, Blocker #12).
///
/// Explicitly refuses bare PID-only fallbacks like `"pid:42"`, zero PIDs, missing birth
/// components (`"42:"` / `"42"`), over-long tags (`> MAX_PID_BIRTH_TAG_LEN`), and unsafe chars.
pub(crate) fn is_valid_pid_birth_tag(val: &str) -> bool {
    if !is_safe_target_field(val) || val.len() > MAX_PID_BIRTH_TAG_LEN {
        return false;
    }
    let Some((pid_part, birth_part)) = val.split_once(':') else {
        return false;
    };
    if pid_part.is_empty()
        || !pid_part.bytes().all(|b| b.is_ascii_digit())
        || !pid_part.parse::<u32>().is_ok_and(|p| p > 0)
    {
        return false;
    }
    !birth_part.is_empty() && birth_part.trim() == birth_part
}

/// Thread-safe, bounded opaque handle table owned privately by a desktop adapter instance.
pub struct HandleStore {
    max_entries: usize,
    inner: Mutex<StoreInner>,
}

impl Default for HandleStore {
    fn default() -> Self {
        Self::new()
    }
}

impl HandleStore {
    pub fn new() -> Self {
        Self::with_capacity(MAX_BOUND_HANDLES)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self { max_entries: max_entries.max(1), inner: Mutex::new(StoreInner::default()) }
    }

    /// Returns `true` when `token` uses one of ConsensFlow's minted opaque handle prefixes.
    pub fn looks_like_opaque_handle(token: &str) -> bool {
        token.starts_with("cfapp_") || token.starts_with("cfwin_") || token.starts_with("cfel_")
    }

    /// Clears every bound handle and active window snapshot (invoked on teardown, cancellation,
    /// timeout, or reset).
    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear_entries();
        guard.active_scope = None;
    }

    /// Drops handles and window snapshots from any previous
    /// `(host_id, boot_id, lease_generation, controller_epoch)`.
    pub fn sync_scope(&self, scope: &HandleScope) {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sync_scope(scope);
    }

    /// Binds the helper's returned non-empty `helper_snapshot_id` alongside a fresh controller
    /// monotonic snapshot generation for `(pid_birth_tag, window_id)` inside `scope`, and
    /// IMMEDIATELY invalidates all element handles from any prior snapshot of that window
    /// (`[BCU-09]`, Blocker #12).
    pub fn begin_window_snapshot(
        &self,
        scope: &HandleScope,
        pid_birth_tag: &str,
        window_id: &str,
        helper_snapshot_id: &str,
    ) -> Result<(u64, String), DesktopEngineError> {
        if scope.host_id.trim().is_empty()
            || scope.boot_id.trim().is_empty()
            || !is_valid_pid_birth_tag(pid_birth_tag)
            || !is_safe_target_field(window_id)
            || !is_safe_target_field(helper_snapshot_id)
        {
            return Err(stale_target_error());
        }

        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sync_scope(scope);

        guard.snapshot_seq = guard.snapshot_seq.saturating_add(1).max(1);
        let snapshot_gen = guard.snapshot_seq;
        let bound_snapshot = (snapshot_gen, helper_snapshot_id.to_owned());
        let win_key = (pid_birth_tag.to_owned(), window_id.to_owned());
        guard.active_window_snapshots.insert(win_key, bound_snapshot.clone());

        // Purge every element handle from earlier snapshots of this exact window so reused refs
        // like `@e1` can never redirect a stale element handle to a newly inspected control.
        guard.entries.retain(|_, h| {
            !(h.kind == HandleKind::Element && h.pid_birth_tag == pid_birth_tag && h.window_id == window_id)
        });
        let entries = &guard.entries;
        let retained_order: VecDeque<String> =
            guard.order.iter().filter(|tok| entries.contains_key(tok.as_str())).cloned().collect();
        guard.order = retained_order;

        Ok(bound_snapshot)
    }

    /// Mints a new opaque handle bound to `scope` and qualified target metadata, returning ONLY
    /// the opaque token (never containing raw vendor refs, file paths, or secret payloads).
    #[allow(clippy::too_many_arguments)]
    pub fn mint(
        &self,
        scope: &HandleScope,
        kind: HandleKind,
        pid_birth_tag: String,
        window_id: String,
        app_or_window: String,
        snapshot: Option<(u64, String)>,
        raw_ref: String,
    ) -> String {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sync_scope(scope);

        while guard.entries.len() >= self.max_entries {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            } else {
                break;
            }
        }

        guard.seq = guard.seq.wrapping_add(1).max(1);
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let token = format!("{}_{:x}_{}", kind.prefix(), guard.seq, &nonce[..8]);
        let (snapshot_gen, snapshot_id) = match snapshot {
            Some((gen, id)) => (Some(gen), Some(id)),
            None => (None, None),
        };

        let bound = BoundHandle {
            kind,
            host_id: scope.host_id.clone(),
            boot_id: scope.boot_id.clone(),
            lease_generation: scope.lease_generation,
            controller_epoch: scope.controller_epoch,
            pid_birth_tag,
            window_id,
            app_or_window,
            snapshot_id,
            snapshot_gen,
            raw_ref,
        };
        guard.entries.insert(token.clone(), bound);
        guard.order.push_back(token.clone());
        token
    }

    /// Resolves an opaque handle strictly within `scope` and `expected_kind`, validating ALL
    /// binding fields: `host_id`, `boot_id`, `lease_generation`, `controller_epoch`,
    /// `pid_birth_tag`, `window_id`, and (for elements) active per-window `snapshot_id`.
    ///
    /// Any stale, superseded, forged, ambiguous, cross-snapshot, cross-epoch, cross-boot,
    /// cross-lease, wrong-kind, or unknown handle fails closed with
    /// [`DesktopErrorCode::StaleTarget`] and [`DesktopActionDisposition::NotDelivered`].
    pub fn resolve(
        &self,
        scope: &HandleScope,
        expected_kind: HandleKind,
        opaque: &str,
    ) -> Result<BoundHandle, DesktopEngineError> {
        let trimmed = opaque.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_OPAQUE_HANDLE_LEN
            || scope.host_id.trim().is_empty()
            || scope.boot_id.trim().is_empty()
        {
            return Err(stale_target_error());
        }

        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.active_scope.as_ref() != Some(scope) {
            // Scope moved to a new lease generation, epoch, host, or boot -> invalidate old handles.
            guard.sync_scope(scope);
            return Err(stale_target_error());
        }

        let Some(bound) = guard.entries.get(trimmed) else {
            return Err(stale_target_error());
        };
        if bound.kind != expected_kind
            || bound.host_id != scope.host_id
            || bound.boot_id != scope.boot_id
            || bound.lease_generation != scope.lease_generation
            || bound.controller_epoch != scope.controller_epoch
            || !is_safe_target_field(&bound.raw_ref)
        {
            return Err(stale_target_error());
        }

        match expected_kind {
            HandleKind::App => {}
            HandleKind::Window => {
                if !is_valid_pid_birth_tag(&bound.pid_birth_tag)
                    || !is_safe_target_field(&bound.window_id)
                    || bound.window_id != bound.raw_ref
                {
                    return Err(stale_target_error());
                }
            }
            HandleKind::Element => {
                if !is_valid_pid_birth_tag(&bound.pid_birth_tag) || !is_safe_target_field(&bound.window_id) {
                    return Err(stale_target_error());
                }
                let Some(snap_gen) = bound.snapshot_gen else {
                    return Err(stale_target_error());
                };
                let Some(snap_id) = bound.snapshot_id.as_deref().filter(|s| is_safe_target_field(s)) else {
                    return Err(stale_target_error());
                };
                let active_snap =
                    guard.active_window_snapshots.get(&(bound.pid_birth_tag.clone(), bound.window_id.clone()));
                if !active_snap.is_some_and(|(active_gen, active_id)| *active_gen == snap_gen && active_id == snap_id) {
                    return Err(stale_target_error());
                }
            }
        }

        Ok(bound.clone())
    }

    /// Number of currently live handles (primarily for unit tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entries.len()
    }
}

fn stale_target_error() -> DesktopEngineError {
    DesktopEngineError::new(
        DesktopErrorCode::StaleTarget,
        DesktopActionDisposition::NotDelivered,
        "Desktop target handle is stale or invalid; list windows or inspect the window again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(host: &str, boot: &str, lease_gen: u64, epoch: u64) -> HandleScope {
        HandleScope {
            host_id: host.to_owned(),
            boot_id: boot.to_owned(),
            lease_generation: lease_gen,
            controller_epoch: epoch,
        }
    }

    #[test]
    fn mint_and_resolve_enforces_scope_kind_bindings_and_never_leaks_raw_refs() {
        let store = HandleStore::new();
        let s1 = scope("host-1", "boot-1", 1, 1);

        let win = store.mint(
            &s1,
            HandleKind::Window,
            "42:100".into(),
            "vendor://secret/path/win-99".into(),
            "Notes".into(),
            None,
            "vendor://secret/path/win-99".into(),
        );
        let snap1 = store.begin_window_snapshot(&s1, "42:100", "vendor://secret/path/win-99", "helper-snap-1").unwrap();
        let el = store.mint(
            &s1,
            HandleKind::Element,
            "42:100".into(),
            "vendor://secret/path/win-99".into(),
            "Notes".into(),
            Some(snap1.clone()),
            "@e14".into(),
        );

        assert!(HandleStore::looks_like_opaque_handle(&win));
        assert!(HandleStore::looks_like_opaque_handle(&el));
        assert!(!win.contains("vendor://"));
        assert!(!win.contains("win-99"));
        assert!(!el.contains("@e14"));

        let resolved_win = store.resolve(&s1, HandleKind::Window, &win).unwrap();
        assert_eq!(resolved_win.raw_ref, "vendor://secret/path/win-99");
        assert_eq!(resolved_win.window_id, "vendor://secret/path/win-99");
        assert_eq!(resolved_win.pid_birth_tag, "42:100");

        let resolved_el = store.resolve(&s1, HandleKind::Element, &el).unwrap();
        assert_eq!(resolved_el.raw_ref, "@e14");
        assert_eq!(resolved_el.window_id, "vendor://secret/path/win-99");
        assert_eq!(resolved_el.pid_birth_tag, "42:100");
        assert_eq!(resolved_el.snapshot_id.as_deref(), Some("helper-snap-1"));
        assert_eq!(resolved_el.snapshot_gen, Some(snap1.0));

        // Wrong kind refused with StaleTarget.
        let wrong_kind = store.resolve(&s1, HandleKind::Window, &el).unwrap_err();
        assert_eq!(wrong_kind.code, DesktopErrorCode::StaleTarget);
        assert_eq!(wrong_kind.disposition, DesktopActionDisposition::NotDelivered);
        assert!(!wrong_kind.message.contains("@e14"));

        // Forged / raw vendor string refused with StaleTarget.
        for bad in ["", "@e14", "cfel_999_deadbeef", "../etc/passwd"] {
            let err = store.resolve(&s1, HandleKind::Element, bad).unwrap_err();
            assert_eq!(err.code, DesktopErrorCode::StaleTarget);
            assert_eq!(err.disposition, DesktopActionDisposition::NotDelivered);
        }

        // Cross-epoch, cross-lease, cross-boot, and cross-host handles all fail closed!
        let cross_epoch = scope("host-1", "boot-1", 1, 2);
        assert_eq!(
            store.resolve(&cross_epoch, HandleKind::Element, &el).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );

        // Switching back to s1 also stays cleared because scope changed.
        assert_eq!(store.resolve(&s1, HandleKind::Element, &el).unwrap_err().code, DesktopErrorCode::StaleTarget);

        let snap2 = store.begin_window_snapshot(&s1, "42:100", "@w1", "helper-snap-2").unwrap();
        let el2 = store.mint(
            &s1,
            HandleKind::Element,
            "42:100".into(),
            "@w1".into(),
            "Notes".into(),
            Some(snap2),
            "@e1".into(),
        );
        assert_eq!(
            store.resolve(&scope("host-1", "boot-2", 1, 1), HandleKind::Element, &el2).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );

        let snap3 = store.begin_window_snapshot(&s1, "42:100", "@w1", "helper-snap-3").unwrap();
        let el3 = store.mint(
            &s1,
            HandleKind::Element,
            "42:100".into(),
            "@w1".into(),
            "Notes".into(),
            Some(snap3),
            "@e2".into(),
        );
        assert_eq!(
            store.resolve(&scope("host-1", "boot-1", 2, 1), HandleKind::Element, &el3).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );
    }

    #[test]
    fn new_snapshot_invalidates_prior_snapshot_handles_even_when_ref_is_reused() {
        let store = HandleStore::new();
        let s1 = scope("host-1", "boot-1", 1, 1);

        // Window 1 snapshot 1 mints `@e1`; Window 2 snapshot 1 mints `@e1`.
        let w1_snap1 = store.begin_window_snapshot(&s1, "100:1", "@win1", "helper-s1").unwrap();
        let w1_el_old = store.mint(
            &s1,
            HandleKind::Element,
            "100:1".into(),
            "@win1".into(),
            "Notes".into(),
            Some(w1_snap1.clone()),
            "@e1".into(),
        );
        let w2_snap1 = store.begin_window_snapshot(&s1, "200:2", "@win2", "helper-w2").unwrap();
        let w2_el = store.mint(
            &s1,
            HandleKind::Element,
            "200:2".into(),
            "@win2".into(),
            "Calc".into(),
            Some(w2_snap1.clone()),
            "@e1".into(),
        );
        assert!(store.resolve(&s1, HandleKind::Element, &w1_el_old).is_ok());
        assert!(store.resolve(&s1, HandleKind::Element, &w2_el).is_ok());

        // Window 1 snapshot 2 runs and REUSES BOTH `@e1` AND helper snapshotId `"helper-s1"` ->
        // allocates distinct monotonic `snapshot_gen` and immediately invalidates `w1_el_old`
        // while leaving Window 2's handle intact!
        let w1_snap2 = store.begin_window_snapshot(&s1, "100:1", "@win1", "helper-s1").unwrap();
        assert_ne!(w1_snap1.0, w1_snap2.0);
        assert_eq!(w1_snap2.1, "helper-s1");
        let w1_el_new = store.mint(
            &s1,
            HandleKind::Element,
            "100:1".into(),
            "@win1".into(),
            "Notes".into(),
            Some(w1_snap2.clone()),
            "@e1".into(),
        );

        let err = store.resolve(&s1, HandleKind::Element, &w1_el_old).unwrap_err();
        assert_eq!(err.code, DesktopErrorCode::StaleTarget);
        assert_eq!(err.disposition, DesktopActionDisposition::NotDelivered);

        let resolved_new = store.resolve(&s1, HandleKind::Element, &w1_el_new).unwrap();
        assert_eq!(resolved_new.snapshot_id.as_deref(), Some("helper-s1"));
        assert_eq!(resolved_new.snapshot_gen, Some(w1_snap2.0));
        assert_eq!(resolved_new.window_id, "@win1");
        assert_eq!(resolved_new.pid_birth_tag, "100:1");

        // Element minted with a mismatched helper snapshotId fails closed!
        let mismatched = store.mint(
            &s1,
            HandleKind::Element,
            "100:1".into(),
            "@win1".into(),
            "Notes".into(),
            Some((w1_snap2.0, "wrong-helper-snap".into())),
            "@e1".into(),
        );
        assert_eq!(
            store.resolve(&s1, HandleKind::Element, &mismatched).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );

        // Unrelated Window 2's handle remains valid!
        let resolved_w2 = store.resolve(&s1, HandleKind::Element, &w2_el).unwrap();
        assert_eq!(resolved_w2.snapshot_id.as_deref(), Some("helper-w2"));
    }

    #[test]
    fn element_or_window_missing_required_bindings_or_flag_injection_fails_closed() {
        let store = HandleStore::new();
        let s1 = scope("host-1", "boot-1", 1, 1);

        // Window without `pid_birth_tag` or with bare `pid:42` fallback fails closed on resolve.
        let bad_win =
            store.mint(&s1, HandleKind::Window, String::new(), "@w1".into(), "App".into(), None, "@w1".into());
        assert_eq!(store.resolve(&s1, HandleKind::Window, &bad_win).unwrap_err().code, DesktopErrorCode::StaleTarget);
        let pid_only_win =
            store.mint(&s1, HandleKind::Window, "pid:42".into(), "@w1".into(), "App".into(), None, "@w1".into());
        assert_eq!(
            store.resolve(&s1, HandleKind::Window, &pid_only_win).unwrap_err().code,
            DesktopErrorCode::StaleTarget
        );
        assert!(store.begin_window_snapshot(&s1, "pid:42", "@w1", "snap-1").is_err());
        assert!(store.begin_window_snapshot(&s1, "1:1", "@w1", "").is_err());

        // Element without active snapshot fails closed.
        let bad_el = store.mint(&s1, HandleKind::Element, "1:1".into(), "@w1".into(), "App".into(), None, "@e1".into());
        assert_eq!(store.resolve(&s1, HandleKind::Element, &bad_el).unwrap_err().code, DesktopErrorCode::StaleTarget);

        // Flag-injection target starting with `-` fails closed.
        let snap = store.begin_window_snapshot(&s1, "1:1", "@w1", "snap-1").unwrap();
        let flag_el = store.mint(
            &s1,
            HandleKind::Element,
            "1:1".into(),
            "@w1".into(),
            "App".into(),
            Some(snap),
            "--malicious".into(),
        );
        assert_eq!(store.resolve(&s1, HandleKind::Element, &flag_el).unwrap_err().code, DesktopErrorCode::StaleTarget);
    }

    #[test]
    fn handle_store_is_bounded_and_clear_invalidates_all() {
        let store = HandleStore::with_capacity(2);
        let s1 = scope("h", "b", 1, 1);
        let snap = store.begin_window_snapshot(&s1, "1:1", "@w1", "snap-1").unwrap();
        let h1 = store.mint(
            &s1,
            HandleKind::Element,
            "1:1".into(),
            "@w1".into(),
            "App".into(),
            Some(snap.clone()),
            "@e1".into(),
        );
        let h2 = store.mint(
            &s1,
            HandleKind::Element,
            "1:1".into(),
            "@w1".into(),
            "App".into(),
            Some(snap.clone()),
            "@e2".into(),
        );
        let h3 =
            store.mint(&s1, HandleKind::Element, "1:1".into(), "@w1".into(), "App".into(), Some(snap), "@e3".into());

        assert_eq!(store.len(), 2);
        assert_eq!(store.resolve(&s1, HandleKind::Element, &h1).unwrap_err().code, DesktopErrorCode::StaleTarget);
        assert!(store.resolve(&s1, HandleKind::Element, &h2).is_ok());
        assert!(store.resolve(&s1, HandleKind::Element, &h3).is_ok());

        store.clear();
        assert_eq!(store.len(), 0);
        assert_eq!(store.resolve(&s1, HandleKind::Element, &h3).unwrap_err().code, DesktopErrorCode::StaleTarget);
    }
}
