//! The window's update checker and installer state (`UPD-11`): one [`UpdateManager`] per window,
//! which looks at the signed feed of the chosen channel, offers what it finds, downloads a pinned
//! file into `<cf_home>/app/updates/`, and hands it to the installer.
//!
//! Every network call goes through a [`FeedTransport`], so the whole machine is tested without a
//! network. The state sits behind a `std::sync::Mutex` that is never held across an `.await`, and
//! that a panic elsewhere cannot leave unusable (a poisoned lock is taken back as it is).
//!
//! Once the installed app has been replaced (or the installer launched), the manager is
//! `swapped` for good: it checks, downloads and installs nothing more, and only says
//! [`POST_SWAP_MESSAGE`].

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cf_base::time::{Clock, SystemClock};
use cf_host::desktop_feed::{
    evaluate_feed, verify_feed_envelope_bytes, Channel, DesktopOs, EvaluateFeedInput, FeedDecision, FeedTarget,
    FeedTargetKind, HostCompatibility, ProtocolRange, DEFAULT_FEED_BASE_URL, DEFAULT_RELEASE_DOWNLOAD_PREFIX,
    MAX_FEED_BYTES,
};
use cf_host::release::{
    build_https_client, build_https_client_with_extra_root_pem, http_download_verified_to_file,
    http_get_bytes_conditional, sha256_file, ConditionalGetOutcome, HttpsClient, ReleaseError, TrustedKey,
    DEFAULT_TRUSTED_KEYS, DOWNLOAD_TIMEOUT, FEED_TIMEOUT, MAX_ARCHIVE_BYTES, MAX_RETRY_AFTER_SECS,
};
use serde::Serialize;

use super::floor::current_os_version;
use super::install_kind::InstallKind;
use super::prefs::{load_prefs, save_runtime_metadata_if_clean, LoadedPrefs};

/// What the window says once the app has been replaced, whatever happens after.
pub const POST_SWAP_MESSAGE: &str = "Update installed; please quit and reopen ConsensFlow 4.";
/// How often the window looks for an update by itself, before jitter.
#[cfg(test)]
pub const QUIET_POLL_INTERVAL: Duration = Duration::from_secs(6 * 3600);
/// The wait after the first `429`; it doubles with each one after.
const FIRST_RATE_LIMIT_BACKOFF_SECS: u64 = 60;
/// The longest wait after `429`s, before jitter.
const MAX_RATE_LIMIT_BACKOFF_SECS: u64 = 6 * 3600;
/// Least time between two download progress snapshots.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);
/// Longest downloaded file name kept under `app/updates/`.
const MAX_ASSET_NAME_BYTES: usize = 255;

// ---------------------------------------------------------------------------------------------
// What the pages see
// ---------------------------------------------------------------------------------------------

/// A one-time notice about macOS Local Network access (`super::local_network`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalNetworkNotice {
    pub version: String,
    pub title: String,
    pub body: String,
    pub settings_url: String,
    pub manual_path: String,
}

/// Why a newer release is not offered for this machine: its OS is older than the release needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsTooOldInfo {
    pub required_os: String,
    pub current_os: String,
}

/// [`HostCompatibility`], as the pages read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum HostCompatibilityView {
    Compatible { negotiated: u32 },
    RequiresHostRestart { running_min: u32, running_max: u32, update_min: u32, update_max: u32 },
    Unknown,
}

impl From<HostCompatibility> for HostCompatibilityView {
    fn from(value: HostCompatibility) -> Self {
        match value {
            HostCompatibility::Compatible { negotiated } => Self::Compatible { negotiated },
            HostCompatibility::RequiresHostRestart { running_min, running_max, update_min, update_max } => {
                Self::RequiresHostRestart { running_min, running_max, update_min, update_max }
            }
            HostCompatibility::Unknown => Self::Unknown,
        }
    }
}

/// Where the update stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UpdatePhase {
    /// Nothing to offer; `up_to_date_version` is the feed's latest once a check has said so.
    Idle {
        up_to_date_version: Option<String>,
    },
    /// The selected channel (`stable`) has not published its first release feed yet (HTTP 404).
    NoReleaseYet,
    Checking,
    /// A newer release. `in_app` when it can be downloaded and installed here; otherwise
    /// `manual_reason` or `os_too_old` says why not.
    Available {
        version: String,
        pub_date: String,
        notes: String,
        page_url: String,
        target_size: Option<u64>,
        in_app: bool,
        manual_reason: Option<String>,
        os_too_old: Option<OsTooOldInfo>,
        host_compatibility: HostCompatibilityView,
    },
    Downloading {
        version: String,
        pub_date: String,
        notes: String,
        page_url: String,
        received_bytes: u64,
        total_bytes: u64,
        host_compatibility: HostCompatibilityView,
    },
    /// A downloaded file whose size and SHA-256 match the signed feed. `install_error` is set when
    /// an install failed before anything was replaced: the file is kept for another try.
    Ready {
        version: String,
        pub_date: String,
        notes: String,
        page_url: String,
        file_path: PathBuf,
        file_size: u64,
        sha256: String,
        host_compatibility: HostCompatibilityView,
        install_error: Option<String>,
    },
    Installing {
        version: String,
        message: String,
    },
    /// The app has been replaced (or its installer launched); only a restart is left.
    Swapped {
        version: String,
        message: String,
    },
    Error {
        message: String,
        page_url: Option<String>,
    },
}

/// Everything the pages show about updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSnapshot {
    pub install_kind: InstallKind,
    pub current_version: String,
    pub channel: Channel,
    /// Set while `updates.json` could not be read; it is left on disk until the person chooses.
    pub preference_problem: Option<String>,
    pub polling_enabled: bool,
    /// Whether the pages check by themselves on a timer (10 s after start, then about every
    /// 6 h). Never in a `test-door` build, where a test asks for every check itself.
    pub auto_poll: bool,
    pub in_app_supported: bool,
    pub local_network_notice: Option<LocalNetworkNotice>,
    pub last_checked_ms: Option<u64>,
    pub backoff_until_ms: Option<u64>,
    /// Sticky once the app has been replaced.
    pub swapped: bool,
    pub phase: UpdatePhase,
}

/// Called with a fresh snapshot whenever one changes (`UPD-12` emits `updates://changed`).
pub type UpdateListener = Arc<dyn Fn(UpdateSnapshot) + Send + Sync>;

// ---------------------------------------------------------------------------------------------
// The network, behind a trait
// ---------------------------------------------------------------------------------------------

/// A boxed, sendable future, so [`FeedTransport`] can sit behind a `dyn`.
pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ReleaseError>> + Send + 'a>>;
/// Told the bytes received so far of a download.
pub type DownloadProgress<'a> = Box<dyn FnMut(u64) + Send + 'a>;

/// How the manager reaches the feed and the release files.
pub trait FeedTransport: Send + Sync {
    /// A conditional GET of a feed document of at most [`MAX_FEED_BYTES`].
    fn get_feed<'a>(
        &'a self,
        url: &'a str,
        if_none_match: Option<&'a str>,
    ) -> TransportFuture<'a, ConditionalGetOutcome>;

    /// Streams `url` into `dest` through `<dest>.part`, keeping it only when it is exactly
    /// `expected_size` bytes with SHA-256 `expected_sha256`; the `.part` never outlives a failure.
    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        expected_size: u64,
        expected_sha256: &'a str,
        on_progress: DownloadProgress<'a>,
    ) -> TransportFuture<'a, ()>;
}

/// The real transport: `cf_host::release`'s `ring`-TLS, HTTPS-only clients.
pub struct HttpsFeedTransport {
    feed: HttpsClient,
    download: HttpsClient,
}

impl HttpsFeedTransport {
    /// Builds the feed and download clients, trusting `extra_root_pem` too when given (loopback
    /// HTTPS fixtures in tests).
    pub fn new(extra_root_pem: Option<&[u8]>) -> Result<Self, ReleaseError> {
        let client = |timeout| match extra_root_pem {
            Some(pem) => build_https_client_with_extra_root_pem(timeout, pem),
            None => build_https_client(timeout),
        };
        Ok(Self { feed: client(FEED_TIMEOUT)?, download: client(DOWNLOAD_TIMEOUT)? })
    }
}

impl FeedTransport for HttpsFeedTransport {
    fn get_feed<'a>(
        &'a self,
        url: &'a str,
        if_none_match: Option<&'a str>,
    ) -> TransportFuture<'a, ConditionalGetOutcome> {
        Box::pin(http_get_bytes_conditional(&self.feed, url, if_none_match, MAX_FEED_BYTES))
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        expected_size: u64,
        expected_sha256: &'a str,
        mut on_progress: DownloadProgress<'a>,
    ) -> TransportFuture<'a, ()> {
        Box::pin(http_download_verified_to_file(
            &self.download,
            url,
            dest,
            expected_size,
            expected_sha256,
            MAX_ARCHIVE_BYTES,
            move |received, _| on_progress(received),
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------------------------

/// What the manager is told about the running app.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub cf_home: PathBuf,
    pub current_version: String,
    pub install_kind: InstallKind,
    /// The running OS version; `None` is never taken as new enough.
    pub current_os: Option<String>,
    pub feed_base_url: String,
    pub release_download_prefix: String,
    /// The keys a feed may be signed with: [`DEFAULT_TRUSTED_KEYS`] unless a test says otherwise.
    pub trusted_keys: Vec<TrustedKey>,
    /// One more trusted root certificate (PEM), for loopback HTTPS fixtures only.
    pub extra_root_pem: Option<Vec<u8>>,
    /// The feed's `targets` key for this build (`darwin-arm64`, `windows-x64`, ...).
    pub target_name: Option<String>,
    /// The desktop OS this build runs on; `None` where there is no desktop update.
    pub desktop_os: Option<DesktopOs>,
}

impl UpdaterConfig {
    /// The running app's configuration with every default: the published feeds, the release
    /// download prefix, the built-in keys, and this machine's OS version and target.
    pub fn new(cf_home: PathBuf, current_version: impl Into<String>, install_kind: InstallKind) -> Self {
        let target_name = install_kind.target_name().map(str::to_owned);
        let desktop_os = if cfg!(target_os = "macos") {
            Some(DesktopOs::Macos)
        } else if cfg!(windows) {
            Some(DesktopOs::Windows)
        } else {
            None
        };
        Self {
            cf_home,
            current_version: current_version.into(),
            install_kind,
            current_os: current_os_version(),
            feed_base_url: DEFAULT_FEED_BASE_URL.to_owned(),
            release_download_prefix: DEFAULT_RELEASE_DOWNLOAD_PREFIX.to_owned(),
            trusted_keys: DEFAULT_TRUSTED_KEYS.to_vec(),
            extra_root_pem: None,
            target_name,
            desktop_os,
        }
    }

    fn feed_url(&self, channel: Channel) -> String {
        format!("{}/{}", self.feed_base_url.trim_end_matches('/'), channel.feed_filename())
    }

    fn updates_dir(&self) -> PathBuf {
        self.cf_home.join("app").join("updates")
    }
}

// ---------------------------------------------------------------------------------------------
// Timing
// ---------------------------------------------------------------------------------------------

/// A small, well-mixed pseudo-random number from `seed` (SplitMix64).
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// `base` moved by up to ±10%, picked from `seed`: so windows opened together do not all poll
/// the feed at the same moment.
#[cfg(test)]
pub fn next_poll_delay_with_jitter(base: Duration, seed: u64) -> Duration {
    let base_ms = duration_ms(base);
    let spread = base_ms / 10;
    let offset = mix(seed) % spread.saturating_mul(2).saturating_add(1);
    Duration::from_millis(base_ms.saturating_sub(spread).saturating_add(offset))
}

/// How long to stay away after the `consecutive`-th `429` in a row: 60 s doubling to at most
/// 6 h, or the server's `Retry-After` (capped at a day) when longer, plus up to 20% jitter.
pub fn rate_limit_backoff(consecutive: u32, retry_after_secs: Option<u64>, seed: u64) -> Duration {
    let doublings = consecutive.max(1) - 1;
    let exponential = 2u64
        .checked_pow(doublings)
        .and_then(|factor| FIRST_RATE_LIMIT_BACKOFF_SECS.checked_mul(factor))
        .map_or(MAX_RATE_LIMIT_BACKOFF_SECS, |secs| secs.min(MAX_RATE_LIMIT_BACKOFF_SECS));
    let base_ms = exponential.max(retry_after_secs.unwrap_or(0).min(MAX_RETRY_AFTER_SECS)).saturating_mul(1000);
    let jitter_ms = mix(seed) % (base_ms / 5 + 1);
    Duration::from_millis(base_ms + jitter_ms)
}

/// "about 2 minutes", for a wait.
fn human_wait(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    match minutes {
        1 => "about a minute".to_owned(),
        m if m < 120 => format!("about {m} minutes"),
        m => format!("about {} hours", m.div_ceil(60)),
    }
}

// ---------------------------------------------------------------------------------------------
// The manager
// ---------------------------------------------------------------------------------------------

/// What the installer is handed by [`UpdateManager::begin_install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTicket {
    pub version: String,
    pub kind: FeedTargetKind,
    pub file_path: PathBuf,
    pub file_size: u64,
    pub sha256: String,
}

/// Given to an installer run by [`UpdateManager::install_with`]: `mark` it the moment the app has
/// been replaced (or its installer launched), so no later failure can be offered as a retry.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "marked by the Windows installer of UPD-16b"))]
pub struct SwapMarker {
    manager: UpdateManager,
    version: String,
}

impl SwapMarker {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "called by the Windows installer of UPD-16b"))]
    pub fn mark(&self) {
        self.manager.mark_swapped(self.version.clone());
    }
}

/// The installable release behind `Available { in_app: true }`, `Downloading` and `Ready`.
#[derive(Debug, Clone)]
struct Offer {
    version: String,
    pub_date: String,
    notes: String,
    page_url: String,
    target: FeedTarget,
    host_compatibility: HostCompatibilityView,
}

struct Inner {
    prefs: LoadedPrefs,
    phase: UpdatePhase,
    offer: Option<Offer>,
    /// The `Ready` phase an install started from, to return to when it fails before the swap.
    ready_before_install: Option<UpdatePhase>,
    /// A check is out on the network.
    checking: bool,
    /// A full feed has been read since the window started (or the channel changed); until then
    /// no `If-None-Match` is sent, or a `304` could hide an update the window never saw.
    feed_seen: bool,
    /// Moved on by every channel change, so a check that started before one is ignored.
    channel_epoch: u64,
    last_progress_emit: Option<Instant>,
    /// The macOS Local Network notice, until it is dismissed or its settings opened.
    local_network_notice: Option<LocalNetworkNotice>,
}

struct Shared {
    config: UpdaterConfig,
    transport: Arc<dyn FeedTransport>,
    clock: Arc<dyn Clock>,
    state: Mutex<Inner>,
    swapped: AtomicBool,
    listener: Mutex<Option<UpdateListener>>,
}

/// The update state machine. Cheap to clone: every clone is the same manager.
#[derive(Clone)]
pub struct UpdateManager {
    shared: Arc<Shared>,
}

/// A check under way, as it was when it started.
struct CheckPlan {
    force: bool,
    url: String,
    channel: Channel,
    etag: Option<String>,
    previous: UpdatePhase,
    epoch: u64,
}

/// What a check brought back from the network.
enum Fetched {
    NotModified,
    NoStableYet,
    RateLimited(Option<u64>),
    Decided {
        decision: FeedDecision,
        etag: Option<String>,
    },
    /// The network failed; nothing was read.
    Unreachable(String),
    /// Something was read and refused: a bad signature, an invalid feed, a second move.
    Refused(String),
}

struct DownloadJob {
    offer: Offer,
    dir: PathBuf,
    dest: PathBuf,
}

impl UpdateManager {
    /// A manager reaching the feed through `transport`, with `<cf_home>/app/updates.json` loaded
    /// (never written by loading).
    pub fn new(config: UpdaterConfig, transport: Arc<dyn FeedTransport>) -> Self {
        Self::with_clock(config, transport, Arc::new(SystemClock))
    }

    /// A manager on the real HTTPS transport.
    pub fn with_https(config: UpdaterConfig) -> Result<Self, String> {
        let transport = HttpsFeedTransport::new(config.extra_root_pem.as_deref()).map_err(|e| e.to_string())?;
        Ok(Self::new(config, Arc::new(transport)))
    }

    fn with_clock(config: UpdaterConfig, transport: Arc<dyn FeedTransport>, clock: Arc<dyn Clock>) -> Self {
        let prefs = load_prefs(&config.cf_home, &config.current_version);
        let inner = Inner {
            prefs,
            phase: UpdatePhase::Idle { up_to_date_version: None },
            offer: None,
            ready_before_install: None,
            checking: false,
            feed_seen: false,
            channel_epoch: 0,
            last_progress_emit: None,
            local_network_notice: None,
        };
        Self {
            shared: Arc::new(Shared {
                config,
                transport,
                clock,
                state: Mutex::new(inner),
                swapped: AtomicBool::new(false),
                listener: Mutex::new(None),
            }),
        }
    }

    /// Calls `listener` with every snapshot that changes from now on.
    pub fn set_listener(&self, listener: UpdateListener) {
        *self.shared.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        let inner = self.lock();
        self.snapshot_of(&inner)
    }

    pub fn is_swapped(&self) -> bool {
        self.shared.swapped.load(Ordering::SeqCst)
    }

    /// What the window was told about the running app.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "read by the Mac installer; Windows' is UPD-16b"))]
    pub fn config(&self) -> &UpdaterConfig {
        &self.shared.config
    }

    // -----------------------------------------------------------------------------------------
    // The Local Network notice
    // -----------------------------------------------------------------------------------------

    /// The version the Local Network notice was last seen for, as `updates.json` says.
    pub fn local_network_notice_seen_version(&self) -> Option<String> {
        self.lock().prefs.prefs.local_network_notice_seen_version.clone()
    }

    /// Shows `notice` (or none) in every snapshot from now on.
    pub fn set_local_network_notice(&self, notice: Option<LocalNetworkNotice>) -> UpdateSnapshot {
        let ((), snapshot) = self.update(|inner| inner.local_network_notice = notice);
        snapshot
    }

    /// The person has seen the notice: it is cleared, and remembered in `updates.json` as seen
    /// for the running version (unless that file has a problem the person has not answered:
    /// then only this window forgets it).
    pub fn dismiss_local_network_notice(&self) -> Result<UpdateSnapshot, String> {
        let version = self.shared.config.current_version.clone();
        let (saved, snapshot) = self.update(|inner| {
            inner.local_network_notice = None;
            if inner.prefs.prefs.local_network_notice_seen_version.as_deref() == Some(version.as_str()) {
                return Ok(());
            }
            inner.prefs.prefs.local_network_notice_seen_version = Some(version);
            save_runtime_metadata_if_clean(&mut inner.prefs)
        });
        saved.map(|()| snapshot).map_err(|why| format!("The notice could not be remembered as seen: {why}"))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn snapshot_of(&self, inner: &Inner) -> UpdateSnapshot {
        let config = &self.shared.config;
        UpdateSnapshot {
            install_kind: config.install_kind.clone(),
            current_version: config.current_version.clone(),
            channel: inner.prefs.prefs.channel,
            preference_problem: inner.prefs.problem.clone(),
            polling_enabled: config.install_kind.polling_enabled(),
            auto_poll: config.install_kind.polling_enabled() && cfg!(not(feature = "test-door")),
            in_app_supported: config.install_kind.in_app_install_supported(),
            local_network_notice: inner.local_network_notice.clone(),
            last_checked_ms: inner.prefs.prefs.last_checked_ms,
            backoff_until_ms: inner.prefs.prefs.backoff_until_ms,
            swapped: self.is_swapped(),
            phase: inner.phase.clone(),
        }
    }

    /// Hands `snapshot` to the listener, with no lock of the manager's held.
    fn emit(&self, snapshot: UpdateSnapshot) -> UpdateSnapshot {
        let listener = self.shared.listener.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(listener) = listener {
            listener(snapshot.clone());
        }
        snapshot
    }

    /// Changes the state under the lock, then tells the listener.
    fn update<T>(&self, change: impl FnOnce(&mut Inner) -> T) -> (T, UpdateSnapshot) {
        let (out, snapshot) = {
            let mut inner = self.lock();
            let out = change(&mut inner);
            (out, self.snapshot_of(&inner))
        };
        (out, self.emit(snapshot))
    }

    // -----------------------------------------------------------------------------------------
    // Checking
    // -----------------------------------------------------------------------------------------

    /// Looks at the channel's feed. `force` is the person asking: it ignores any backoff, sends
    /// no `ETag`, and shows a failure. A quiet poll (`force: false`) stays quiet unless a feed
    /// was read and refused. Returns the state afterwards; makes no network call at all for an
    /// install that does not poll, after the swap, or while a download or install is running.
    pub async fn check(&self, force: bool, running_host_protocol: Option<ProtocolRange>) -> UpdateSnapshot {
        let Some((plan, started)) = self.begin_check(force) else {
            return self.snapshot();
        };
        if let Some(snapshot) = started {
            self.emit(snapshot);
        }
        let fetched = self.fetch_feed(&plan, running_host_protocol).await;
        self.finish_check(plan, fetched)
    }

    fn begin_check(&self, force: bool) -> Option<(CheckPlan, Option<UpdateSnapshot>)> {
        if !self.shared.config.install_kind.polling_enabled() || self.is_swapped() {
            return None;
        }
        let now = self.shared.clock.now_ms();
        let mut inner = self.lock();
        let busy = matches!(
            inner.phase,
            UpdatePhase::Downloading { .. } | UpdatePhase::Installing { .. } | UpdatePhase::Swapped { .. }
        );
        if busy || inner.checking {
            return None;
        }
        if !force && inner.prefs.prefs.backoff_until_ms.is_some_and(|until| now < until) {
            return None;
        }
        let channel = inner.prefs.prefs.channel;
        let etag = if !force && inner.feed_seen { inner.prefs.prefs.etag.clone() } else { None };
        let previous = inner.phase.clone();
        inner.checking = true;
        let shows_checking =
            matches!(previous, UpdatePhase::Idle { .. } | UpdatePhase::NoReleaseYet | UpdatePhase::Error { .. });
        if shows_checking {
            inner.phase = UpdatePhase::Checking;
        }
        let plan = CheckPlan {
            force,
            url: self.shared.config.feed_url(channel),
            channel,
            etag,
            previous,
            epoch: inner.channel_epoch,
        };
        let started = shows_checking.then(|| self.snapshot_of(&inner));
        Some((plan, started))
    }

    /// The network half of a check, with no lock held: the feed, and at most one `movedTo` hop.
    async fn fetch_feed(&self, plan: &CheckPlan, running: Option<ProtocolRange>) -> Fetched {
        let transport = &self.shared.transport;
        let (bytes, etag) = match transport.get_feed(&plan.url, plan.etag.as_deref()).await {
            Err(ReleaseError::Download { detail, .. })
                if plan.channel == Channel::Stable && detail.starts_with("HTTP 404") =>
            {
                return Fetched::NoStableYet;
            }
            Err(e) => return Fetched::Unreachable(e.to_string()),
            Ok(ConditionalGetOutcome::NotModified) => return Fetched::NotModified,
            Ok(ConditionalGetOutcome::RateLimited { retry_after_secs }) => {
                return Fetched::RateLimited(retry_after_secs);
            }
            Ok(ConditionalGetOutcome::Ok { bytes, etag }) => (bytes, etag),
        };
        let decision = match self.verify_and_evaluate(&bytes, plan.channel, running) {
            Ok(decision) => decision,
            Err(refused) => return Fetched::Refused(refused),
        };
        let FeedDecision::Moved { url } = decision else {
            return Fetched::Decided { decision, etag };
        };
        // The new place is asked afresh: the old place's ETag means nothing there.
        let bytes = match transport.get_feed(&url, None).await {
            Err(e) => return Fetched::Unreachable(e.to_string()),
            Ok(ConditionalGetOutcome::RateLimited { retry_after_secs }) => {
                return Fetched::RateLimited(retry_after_secs);
            }
            Ok(ConditionalGetOutcome::NotModified) => {
                return Fetched::Refused(format!("the moved update feed at {url} answered 304 to a plain request"));
            }
            Ok(ConditionalGetOutcome::Ok { bytes, .. }) => bytes,
        };
        match self.verify_and_evaluate(&bytes, plan.channel, running) {
            Ok(FeedDecision::Moved { .. }) => Fetched::Refused("update feed redirected more than once".to_owned()),
            // Next time the old place is asked again, in full: it may have moved back.
            Ok(decision) => Fetched::Decided { decision, etag: None },
            Err(refused) => Fetched::Refused(refused),
        }
    }

    fn verify_and_evaluate(
        &self,
        bytes: &[u8],
        channel: Channel,
        running: Option<ProtocolRange>,
    ) -> Result<FeedDecision, String> {
        let config = &self.shared.config;
        let feed = verify_feed_envelope_bytes(bytes, channel, &config.trusted_keys).map_err(|e| e.to_string())?;
        let Some(os) = config.desktop_os else {
            return Err("ConsensFlow 4 updates are offered for macOS and Windows only".to_owned());
        };
        let input = EvaluateFeedInput {
            feed: &feed,
            current_version: &config.current_version,
            target_name: config.target_name.as_deref().unwrap_or(""),
            os,
            current_os: config.current_os.as_deref(),
            in_app_supported: config.install_kind.in_app_install_supported(),
            running_host_protocol: running,
            release_download_prefix: &config.release_download_prefix,
        };
        evaluate_feed(&input).map_err(|e| e.to_string())
    }

    fn finish_check(&self, plan: CheckPlan, fetched: Fetched) -> UpdateSnapshot {
        let now = self.shared.clock.now_ms();
        let swapped = self.is_swapped();
        let ((), snapshot) = self.update(|inner| {
            inner.checking = false;
            if swapped || inner.channel_epoch != plan.epoch {
                // Swapped meanwhile, or the person moved to another channel: this answer is stale.
                return;
            }
            let restore = |inner: &mut Inner| {
                if inner.phase == UpdatePhase::Checking {
                    inner.phase = match &plan.previous {
                        UpdatePhase::Checking => UpdatePhase::Idle { up_to_date_version: None },
                        previous => previous.clone(),
                    };
                }
            };
            match fetched {
                Fetched::NotModified => {
                    inner.prefs.prefs.last_checked_ms = Some(now);
                    persist_quietly(&mut inner.prefs);
                    restore(inner);
                }
                Fetched::NoStableYet => {
                    inner.prefs.prefs.etag = None;
                    inner.prefs.prefs.last_checked_ms = Some(now);
                    persist_quietly(&mut inner.prefs);
                    inner.feed_seen = false;
                    inner.phase = UpdatePhase::NoReleaseYet;
                }
                Fetched::RateLimited(retry_after) => {
                    let consecutive = inner.prefs.prefs.consecutive_429s.unwrap_or(0).saturating_add(1);
                    let wait = rate_limit_backoff(consecutive, retry_after, now ^ u64::from(consecutive));
                    inner.prefs.prefs.consecutive_429s = Some(consecutive);
                    inner.prefs.prefs.backoff_until_ms = Some(now.saturating_add(duration_ms(wait)));
                    inner.prefs.prefs.last_checked_ms = Some(now);
                    persist_quietly(&mut inner.prefs);
                    restore(inner);
                    if plan.force {
                        inner.phase = UpdatePhase::Error {
                            message: format!(
                                "The update server is busy. ConsensFlow will look again in {}.",
                                human_wait(wait)
                            ),
                            page_url: None,
                        };
                    }
                }
                Fetched::Unreachable(detail) => {
                    restore(inner);
                    if plan.force {
                        inner.phase = UpdatePhase::Error {
                            message: format!("Could not check for updates: {detail}"),
                            page_url: None,
                        };
                    }
                }
                Fetched::Refused(detail) => {
                    inner.prefs.prefs.etag = None;
                    inner.feed_seen = false;
                    if plan.force || inner.phase == UpdatePhase::Checking {
                        inner.phase = UpdatePhase::Error {
                            message: format!("The update feed was refused: {detail}"),
                            page_url: None,
                        };
                    }
                }
                Fetched::Decided { decision, etag } => {
                    inner.prefs.prefs.etag = etag;
                    inner.prefs.prefs.consecutive_429s = None;
                    inner.prefs.prefs.backoff_until_ms = None;
                    inner.prefs.prefs.last_checked_ms = Some(now);
                    persist_quietly(&mut inner.prefs);
                    inner.feed_seen = true;
                    apply_decision(inner, decision);
                }
            }
        });
        snapshot
    }

    // -----------------------------------------------------------------------------------------
    // Channel
    // -----------------------------------------------------------------------------------------

    /// The person chose `channel` (alpha or stable): saved over whatever `updates.json` held,
    /// which clears any `preferenceProblem`. Moving to another channel forgets the old one's
    /// ETag, backoff, offer and partial downloads. Refused while downloading or installing.
    pub fn set_channel(&self, channel: Channel) -> Result<UpdateSnapshot, String> {
        if self.is_swapped() {
            return Err(POST_SWAP_MESSAGE.to_owned());
        }
        let updates_dir = self.shared.config.updates_dir();
        let (result, snapshot) = self.update(|inner| {
            if matches!(inner.phase, UpdatePhase::Downloading { .. } | UpdatePhase::Installing { .. }) {
                return Err("Wait for the update under way to finish before changing channel.".to_owned());
            }
            let changed = inner.prefs.prefs.channel != channel;
            inner.prefs.set_channel(channel)?;
            if changed {
                inner.channel_epoch = inner.channel_epoch.wrapping_add(1);
                inner.feed_seen = false;
                inner.offer = None;
                inner.ready_before_install = None;
                inner.phase = UpdatePhase::Idle { up_to_date_version: None };
                remove_partial_downloads(&updates_dir);
            }
            Ok(())
        });
        result.map(|()| snapshot)
    }

    /// The person kept the channel shown after a `preferenceProblem`: it is saved, which
    /// replaces the unreadable file and clears the problem.
    pub fn keep_channel(&self) -> Result<UpdateSnapshot, String> {
        let (result, snapshot) = self.update(|inner| inner.prefs.keep_channel());
        result.map(|()| snapshot)
    }

    // -----------------------------------------------------------------------------------------
    // Download
    // -----------------------------------------------------------------------------------------

    /// Downloads the offered file into `<cf_home>/app/updates/`, checked against the signed
    /// size and SHA-256, then `Ready`. A file already there that matches is used as it is. A
    /// second call while downloading (or once ready) changes nothing. `Err` only when there is
    /// nothing to download; a failed download ends in the `Error` phase.
    pub async fn download(&self) -> Result<UpdateSnapshot, String> {
        let Some(job) = self.begin_download()? else {
            return Ok(self.snapshot());
        };
        let result = self.run_download(&job).await;
        let ((), snapshot) = self.update(|inner| {
            let offer = &job.offer;
            let downloading_this =
                matches!(&inner.phase, UpdatePhase::Downloading { version, .. } if *version == offer.version);
            if !downloading_this {
                return;
            }
            inner.phase = match result {
                Ok(()) => UpdatePhase::Ready {
                    version: offer.version.clone(),
                    pub_date: offer.pub_date.clone(),
                    notes: offer.notes.clone(),
                    page_url: offer.page_url.clone(),
                    file_path: job.dest.clone(),
                    file_size: offer.target.size,
                    sha256: offer.target.sha256.clone(),
                    host_compatibility: offer.host_compatibility,
                    install_error: None,
                },
                Err(detail) => UpdatePhase::Error {
                    message: format!("The update could not be downloaded: {detail}"),
                    page_url: Some(offer.page_url.clone()),
                },
            };
        });
        Ok(snapshot)
    }

    fn begin_download(&self) -> Result<Option<DownloadJob>, String> {
        if self.is_swapped() {
            return Err(POST_SWAP_MESSAGE.to_owned());
        }
        let updates_dir = self.shared.config.updates_dir();
        let (job, snapshot) = {
            let mut inner = self.lock();
            match &inner.phase {
                UpdatePhase::Downloading { .. } | UpdatePhase::Ready { .. } => return Ok(None),
                UpdatePhase::Available { in_app: true, .. } => {}
                _ => return Err("There is no update to download.".to_owned()),
            }
            let Some(offer) = inner.offer.clone() else {
                return Err("There is no update to download.".to_owned());
            };
            let file_name = safe_asset_file_name(&offer.target.url)?;
            inner.phase = UpdatePhase::Downloading {
                version: offer.version.clone(),
                pub_date: offer.pub_date.clone(),
                notes: offer.notes.clone(),
                page_url: offer.page_url.clone(),
                received_bytes: 0,
                total_bytes: offer.target.size,
                host_compatibility: offer.host_compatibility,
            };
            inner.last_progress_emit = None;
            let job = DownloadJob { dest: updates_dir.join(file_name), dir: updates_dir, offer };
            (job, self.snapshot_of(&inner))
        };
        self.emit(snapshot);
        Ok(Some(job))
    }

    async fn run_download(&self, job: &DownloadJob) -> Result<(), String> {
        create_private_dir(&job.dir).map_err(|e| format!("could not create {}: {e}", job.dir.display()))?;
        prune_stale_downloads(&job.dir, &job.dest);
        let target = &job.offer.target;
        let (dest, size, sha) = (job.dest.clone(), target.size, target.sha256.clone());
        let already_there = tokio::task::spawn_blocking(move || file_matches(&dest, size, &sha))
            .await
            .map_err(|e| format!("could not check the file already downloaded: {e}"))?;
        if already_there {
            self.progress(&job.offer.version, target.size, target.size);
            return Ok(());
        }
        let manager = self.clone();
        let version = job.offer.version.clone();
        let total = target.size;
        let on_progress: DownloadProgress<'_> = Box::new(move |received| manager.progress(&version, received, total));
        self.shared
            .transport
            .download(&target.url, &job.dest, target.size, &target.sha256, on_progress)
            .await
            .map_err(|e| e.to_string())
    }

    /// Records download progress, telling the listener at most every 100 ms (and at the end).
    fn progress(&self, version: &str, received: u64, total: u64) {
        let snapshot = {
            let mut inner = self.lock();
            let UpdatePhase::Downloading { version: v, received_bytes, .. } = &mut inner.phase else {
                return;
            };
            if v != version {
                return;
            }
            *received_bytes = received;
            let due = inner.last_progress_emit.is_none_or(|at| at.elapsed() >= PROGRESS_EMIT_INTERVAL);
            if !due && received < total {
                return;
            }
            inner.last_progress_emit = Some(Instant::now());
            self.snapshot_of(&inner)
        };
        self.emit(snapshot);
    }

    // -----------------------------------------------------------------------------------------
    // Install
    // -----------------------------------------------------------------------------------------

    /// `Ready` to `Installing`, once the verified file is still there at its exact size.
    pub fn begin_install(&self) -> Result<InstallTicket, String> {
        if self.is_swapped() {
            return Err(POST_SWAP_MESSAGE.to_owned());
        }
        let (result, _) = self.update(|inner| {
            let UpdatePhase::Ready { version, file_path, file_size, sha256, page_url, .. } = &inner.phase else {
                return Err("No verified update is ready to install.".to_owned());
            };
            let Some(kind) = inner.offer.as_ref().map(|offer| offer.target.kind) else {
                return Err("No verified update is ready to install.".to_owned());
            };
            let present = std::fs::symlink_metadata(file_path).is_ok_and(|m| m.is_file() && m.len() == *file_size);
            if !present {
                let message = "The downloaded update is missing or has changed. Check for updates again.";
                inner.phase = UpdatePhase::Error { message: message.to_owned(), page_url: Some(page_url.clone()) };
                inner.offer = None;
                return Err(message.to_owned());
            }
            let ticket = InstallTicket {
                version: version.clone(),
                kind,
                file_path: file_path.clone(),
                file_size: *file_size,
                sha256: sha256.clone(),
            };
            inner.ready_before_install = Some(inner.phase.clone());
            inner.phase = UpdatePhase::Installing {
                version: ticket.version.clone(),
                message: format!("Installing ConsensFlow {}…", ticket.version),
            };
            Ok(ticket)
        });
        result
    }

    /// The install failed. Before the swap the verified file is kept and the window is `Ready`
    /// again with `install_error`, to retry without downloading; after it, only a restart is left.
    pub fn finish_install_pre_swap_error(&self, error: String) -> UpdateSnapshot {
        let swapped = self.is_swapped();
        let ((), snapshot) = self.update(|inner| {
            let ready = inner.ready_before_install.take();
            if swapped {
                let version = match (&inner.phase, &ready) {
                    (UpdatePhase::Swapped { version, .. } | UpdatePhase::Installing { version, .. }, _) => {
                        version.clone()
                    }
                    (_, Some(UpdatePhase::Ready { version, .. })) => version.clone(),
                    _ => String::new(),
                };
                inner.phase = UpdatePhase::Swapped { version, message: POST_SWAP_MESSAGE.to_owned() };
                return;
            }
            if !matches!(inner.phase, UpdatePhase::Installing { .. }) {
                return;
            }
            if let Some(UpdatePhase::Ready {
                version,
                pub_date,
                notes,
                page_url,
                file_path,
                file_size,
                sha256,
                host_compatibility,
                ..
            }) = ready
            {
                inner.phase = UpdatePhase::Ready {
                    version,
                    pub_date,
                    notes,
                    page_url,
                    file_path,
                    file_size,
                    sha256,
                    host_compatibility,
                    install_error: Some(error),
                };
            } else {
                inner.phase = UpdatePhase::Error { message: error, page_url: None };
            }
        });
        snapshot
    }

    /// The app has been replaced (or its installer launched): from now on nothing more is
    /// checked, downloaded or installed.
    pub fn mark_swapped(&self, version: String) -> UpdateSnapshot {
        self.shared.swapped.store(true, Ordering::SeqCst);
        let ((), snapshot) = self.update(|inner| {
            inner.ready_before_install = None;
            inner.phase = UpdatePhase::Swapped { version, message: POST_SWAP_MESSAGE.to_owned() };
        });
        snapshot
    }

    /// Runs an installer on the `Ready` file: [`Self::begin_install`], an optional fresh SHA-256
    /// of the file, then `install`, which calls [`SwapMarker::mark`] the moment the app is
    /// replaced. `Ok(())` ends `Swapped`; an error or a panic before the mark ends `Ready` with
    /// `install_error` and the file kept; after the mark, `Swapped`. Blocking: run it off the
    /// async runtime's threads.
    pub fn install_with<F>(&self, verify_sha256: bool, install: F) -> Result<UpdateSnapshot, String>
    where
        F: FnOnce(&InstallTicket, &SwapMarker) -> Result<(), String>,
    {
        let ticket = self.begin_install()?;
        if verify_sha256 {
            let actual = sha256_file(&ticket.file_path).map_err(|e| e.to_string());
            if actual.as_deref() != Ok(ticket.sha256.as_str()) {
                let _ = std::fs::remove_file(&ticket.file_path);
                let ((), snapshot) = self.update(|inner| {
                    let page_url = match inner.ready_before_install.take() {
                        Some(UpdatePhase::Ready { page_url, .. }) => Some(page_url),
                        _ => None,
                    };
                    inner.offer = None;
                    inner.phase = UpdatePhase::Error {
                        message: "The downloaded update failed its checksum and was removed. Check for updates again."
                            .to_owned(),
                        page_url,
                    };
                });
                return Ok(snapshot);
            }
        }
        let marker = SwapMarker { manager: self.clone(), version: ticket.version.clone() };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install(&ticket, &marker)));
        Ok(match outcome {
            Ok(Ok(())) if self.is_swapped() => self.snapshot(),
            Ok(Ok(())) => self.mark_swapped(ticket.version),
            Ok(Err(error)) => self.finish_install_pre_swap_error(error),
            Err(panic) => {
                let detail = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "no message".to_owned());
                self.finish_install_pre_swap_error(format!("the installer stopped unexpectedly: {detail}"))
            }
        })
    }

    #[cfg(test)]
    fn poison_state_for_test(&self) {
        let manager = self.clone();
        let _ = std::thread::spawn(move || {
            let _guard = manager.shared.state.lock();
            panic!("poisoning the update state on purpose");
        })
        .join();
    }
}

/// Saves the checker's memory unless `updates.json` has a problem (then it stays untouched).
/// A failed save is not worth interrupting a check for: it is tried again next time.
fn persist_quietly(prefs: &mut LoadedPrefs) {
    let _ = save_runtime_metadata_if_clean(prefs);
}

/// Turns a verified feed's decision into the phase, keeping a `Ready` file of the same release.
fn apply_decision(inner: &mut Inner, decision: FeedDecision) {
    let mid_flight = matches!(
        inner.phase,
        UpdatePhase::Downloading { .. } | UpdatePhase::Installing { .. } | UpdatePhase::Swapped { .. }
    );
    if mid_flight {
        // A download started while this check was out; it carries on.
        return;
    }
    match decision {
        FeedDecision::Moved { .. } => {
            inner.phase = UpdatePhase::Error {
                message: "The update feed was refused: update feed redirected more than once".to_owned(),
                page_url: None,
            };
        }
        FeedDecision::UpToDate { latest } => {
            inner.offer = None;
            inner.phase = UpdatePhase::Idle { up_to_date_version: Some(latest) };
        }
        FeedDecision::OsTooOld { version, required_os, current_os, page_url, notes, pub_date } => {
            inner.offer = None;
            inner.phase = UpdatePhase::Available {
                version,
                pub_date,
                notes,
                page_url,
                target_size: None,
                in_app: false,
                manual_reason: None,
                os_too_old: Some(OsTooOldInfo { required_os, current_os }),
                host_compatibility: HostCompatibilityView::Unknown,
            };
        }
        FeedDecision::ManualDownloadOnly { version, page_url, notes, pub_date, host_compatibility, reason } => {
            inner.offer = None;
            inner.phase = UpdatePhase::Available {
                version,
                pub_date,
                notes,
                page_url,
                target_size: None,
                in_app: false,
                manual_reason: Some(reason),
                os_too_old: None,
                host_compatibility: host_compatibility.into(),
            };
        }
        FeedDecision::Installable { version, target, page_url, notes, pub_date, host_compatibility } => {
            let offer =
                Offer { version, pub_date, notes, page_url, target, host_compatibility: host_compatibility.into() };
            let same_ready = matches!(
                &inner.phase,
                UpdatePhase::Ready { version, sha256, .. } if *version == offer.version && *sha256 == offer.target.sha256
            );
            if !same_ready {
                inner.phase = UpdatePhase::Available {
                    version: offer.version.clone(),
                    pub_date: offer.pub_date.clone(),
                    notes: offer.notes.clone(),
                    page_url: offer.page_url.clone(),
                    target_size: Some(offer.target.size),
                    in_app: true,
                    manual_reason: None,
                    os_too_old: None,
                    host_compatibility: offer.host_compatibility,
                };
            }
            inner.offer = Some(offer);
        }
    }
}

/// The last path segment of a release download URL, when it is a plain file name.
fn safe_asset_file_name(url: &str) -> Result<String, String> {
    let name = url.rsplit('/').next().unwrap_or("");
    let plain = !name.is_empty()
        && name.len() <= MAX_ASSET_NAME_BYTES
        && !name.starts_with('.')
        && !name.ends_with(".part")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if plain {
        Ok(name.to_owned())
    } else {
        Err(format!("The update's file name is not usable: {url}"))
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Whether `path` is a regular file of exactly `size` bytes with SHA-256 `sha256`.
fn file_matches(path: &Path, size: u64, sha256: &str) -> bool {
    let regular = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == size);
    regular && sha256_file(path).is_ok_and(|actual| actual.eq_ignore_ascii_case(sha256.trim()))
}

/// Removes older downloads beside `keep`: never `keep` itself, a `.part`, or a folder.
fn prune_stale_downloads(dir: &Path, keep: &Path) {
    remove_entries(dir, |path, name| path != keep && !name.ends_with(".part"));
}

/// Removes the `.part` files a download left behind.
fn remove_partial_downloads(dir: &Path) {
    remove_entries(dir, |_, name| name.ends_with(".part"));
}

fn remove_entries(dir: &Path, wanted: impl Fn(&Path, &str) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let is_file_or_link = entry.file_type().is_ok_and(|t| t.is_file() || t.is_symlink());
        if is_file_or_link && wanted(&path, &name.to_string_lossy()) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::atomic::AtomicUsize;

    use base64_free::encode_b64;
    use cf_base::time::ManualClock;
    use cf_host::desktop_feed::{sign_feed_envelope, DesktopFeed, MinimumSystem, FEED_KIND, FEED_SCHEMA_VERSION};
    use cf_host::release::{generate_ed25519_keypair, sha256_hex};

    use super::super::prefs::prefs_path;
    use super::*;

    const CURRENT: &str = "4.0.0-alpha.6";
    const NEXT: &str = "4.0.0-alpha.7";
    const TARGET: &str = "darwin-arm64";
    const T0: u64 = 1_800_000_000_000;

    /// Base64 without a dependency of its own: the tests need it for one public key.
    mod base64_free {
        const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

        pub fn encode_b64(bytes: &[u8]) -> String {
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
                let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
                for i in 0..4 {
                    if i <= chunk.len() {
                        out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
                    } else {
                        out.push('=');
                    }
                }
            }
            out
        }
    }

    fn run<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
    }

    fn scratch_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("cf4-update-manager-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    struct Signer {
        pkcs8: Vec<u8>,
        keys: Vec<TrustedKey>,
    }

    impl Signer {
        fn new() -> Self {
            let (pkcs8, public) = generate_ed25519_keypair().unwrap();
            // Leaked once per test: `TrustedKey` holds `&'static str`, as the built-in keys are.
            let public_key_b64: &'static str = encode_b64(&public).leak();
            Self { pkcs8, keys: vec![TrustedKey { id: "k1", public_key_b64 }] }
        }

        fn sign(&self, feed: &DesktopFeed) -> Vec<u8> {
            serde_json::to_vec(&sign_feed_envelope(feed, "k1", &self.pkcs8).unwrap()).unwrap()
        }
    }

    fn asset_name(version: &str) -> String {
        format!("ConsensFlow_{version}_aarch64.app.tar.gz")
    }

    fn asset_url(version: &str) -> String {
        format!("{DEFAULT_RELEASE_DOWNLOAD_PREFIX}/v{version}/{}", asset_name(version))
    }

    fn payload(version: &str) -> Vec<u8> {
        format!("the {version} app, packed").into_bytes().repeat(200)
    }

    fn feed(channel: Channel, version: &str) -> DesktopFeed {
        let bytes = payload(version);
        let mut targets = BTreeMap::new();
        targets.insert(
            TARGET.to_owned(),
            FeedTarget {
                kind: FeedTargetKind::MacosAppTarGz,
                url: asset_url(version),
                sha256: sha256_hex(&bytes),
                size: bytes.len() as u64,
            },
        );
        DesktopFeed {
            schema: FEED_SCHEMA_VERSION,
            kind: FEED_KIND.to_owned(),
            channel,
            version: version.to_owned(),
            pub_date: "2026-12-07T10:00:00Z".to_owned(),
            notes: "Fixes.".to_owned(),
            protocol: ProtocolRange { min: 1, max: 2 },
            minimum_system: MinimumSystem::default(),
            moved_to: None,
            targets,
        }
    }

    fn moved(channel: Channel, to: &str) -> DesktopFeed {
        let mut f = feed(channel, NEXT);
        f.moved_to = Some(to.to_owned());
        f
    }

    fn ok(bytes: Vec<u8>, etag: Option<&str>) -> Result<ConditionalGetOutcome, ReleaseError> {
        Ok(ConditionalGetOutcome::Ok { bytes, etag: etag.map(str::to_owned) })
    }

    /// A network that answers from a script and remembers what it was asked.
    #[derive(Default)]
    struct FakeTransport {
        feeds: Mutex<VecDeque<Result<ConditionalGetOutcome, ReleaseError>>>,
        feed_calls: Mutex<Vec<(String, Option<String>)>>,
        files: Mutex<BTreeMap<String, Vec<u8>>>,
        download_calls: AtomicUsize,
    }

    impl FakeTransport {
        fn answer(&self, response: Result<ConditionalGetOutcome, ReleaseError>) {
            self.feeds.lock().unwrap().push_back(response);
        }

        fn serve_file(&self, url: &str, bytes: Vec<u8>) {
            self.files.lock().unwrap().insert(url.to_owned(), bytes);
        }

        fn feed_calls(&self) -> Vec<(String, Option<String>)> {
            self.feed_calls.lock().unwrap().clone()
        }

        fn downloads(&self) -> usize {
            self.download_calls.load(Ordering::SeqCst)
        }
    }

    impl FeedTransport for FakeTransport {
        fn get_feed<'a>(
            &'a self,
            url: &'a str,
            if_none_match: Option<&'a str>,
        ) -> TransportFuture<'a, ConditionalGetOutcome> {
            self.feed_calls.lock().unwrap().push((url.to_owned(), if_none_match.map(str::to_owned)));
            let next = self.feeds.lock().unwrap().pop_front();
            Box::pin(async move {
                next.unwrap_or_else(|| {
                    Err(ReleaseError::Download { url: url.to_owned(), detail: "no answer scripted".to_owned() })
                })
            })
        }

        fn download<'a>(
            &'a self,
            url: &'a str,
            dest: &'a Path,
            expected_size: u64,
            expected_sha256: &'a str,
            mut on_progress: DownloadProgress<'a>,
        ) -> TransportFuture<'a, ()> {
            self.download_calls.fetch_add(1, Ordering::SeqCst);
            let served = self.files.lock().unwrap().get(url).cloned();
            Box::pin(async move {
                let bytes = served.ok_or_else(|| ReleaseError::Download {
                    url: url.to_owned(),
                    detail: "HTTP 404 Not Found".to_owned(),
                })?;
                let part = dest.with_file_name(format!("{}.part", dest.file_name().unwrap().to_string_lossy()));
                let mut written = Vec::new();
                for chunk in bytes.chunks(7) {
                    written.extend_from_slice(chunk);
                    on_progress(written.len() as u64);
                }
                std::fs::write(&part, &written)?;
                if written.len() as u64 != expected_size {
                    std::fs::remove_file(&part)?;
                    return Err(ReleaseError::SizeMismatch {
                        what: url.to_owned(),
                        expected: expected_size,
                        actual: written.len() as u64,
                    });
                }
                let actual = sha256_hex(&written);
                if actual != expected_sha256 {
                    std::fs::remove_file(&part)?;
                    return Err(ReleaseError::DigestMismatch {
                        what: url.to_owned(),
                        expected: expected_sha256.to_owned(),
                        actual,
                    });
                }
                std::fs::rename(&part, dest)?;
                Ok(())
            })
        }
    }

    struct Rig {
        home: PathBuf,
        signer: Signer,
        net: Arc<FakeTransport>,
        clock: Arc<ManualClock>,
        manager: UpdateManager,
        seen: Arc<Mutex<Vec<UpdateSnapshot>>>,
    }

    fn mac_app() -> InstallKind {
        InstallKind::MacAppWritable { bundle_path: PathBuf::from("/Applications/ConsensFlow 4.app") }
    }

    fn config(home: &Path, kind: InstallKind, signer: &Signer) -> UpdaterConfig {
        UpdaterConfig {
            current_os: Some("15.1".to_owned()),
            trusted_keys: signer.keys.clone(),
            target_name: Some(TARGET.to_owned()),
            desktop_os: Some(DesktopOs::Macos),
            ..UpdaterConfig::new(home.to_path_buf(), CURRENT, kind)
        }
    }

    impl Rig {
        fn new(test: &str) -> Self {
            Self::with(test, mac_app(), |_| {})
        }

        fn with(test: &str, kind: InstallKind, tweak: impl FnOnce(&mut UpdaterConfig)) -> Self {
            let home = scratch_home(test);
            let signer = Signer::new();
            let mut cfg = config(&home, kind, &signer);
            tweak(&mut cfg);
            let net = Arc::new(FakeTransport::default());
            let clock = Arc::new(ManualClock::at(T0));
            let manager = UpdateManager::with_clock(cfg, net.clone(), clock.clone());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let sink = seen.clone();
            manager.set_listener(Arc::new(move |snap| sink.lock().unwrap().push(snap)));
            Self { home, signer, net, clock, manager, seen }
        }

        /// Another window's worth of manager on the same `<cf_home>` and network.
        fn reopen(&self) -> UpdateManager {
            let cfg = config(&self.home, mac_app(), &self.signer);
            UpdateManager::with_clock(cfg, self.net.clone(), self.clock.clone())
        }

        fn answer_feed(&self, f: &DesktopFeed, etag: Option<&str>) {
            self.net.answer(ok(self.signer.sign(f), etag));
        }

        fn check(&self, force: bool) -> UpdateSnapshot {
            run(self.manager.check(force, Some(ProtocolRange { min: 2, max: 3 })))
        }

        fn to_available(&self) -> UpdateSnapshot {
            self.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"e1\""));
            let snap = self.check(true);
            assert!(matches!(snap.phase, UpdatePhase::Available { in_app: true, .. }), "{:?}", snap.phase);
            snap
        }

        fn to_ready(&self) -> PathBuf {
            self.to_available();
            self.net.serve_file(&asset_url(NEXT), payload(NEXT));
            let snap = run(self.manager.download()).unwrap();
            let UpdatePhase::Ready { file_path, .. } = snap.phase else { panic!("not ready: {:?}", snap.phase) };
            file_path
        }

        fn prefs_bytes(&self) -> Option<Vec<u8>> {
            std::fs::read(prefs_path(&self.home)).ok()
        }

        fn updates_dir(&self) -> PathBuf {
            self.home.join("app").join("updates")
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    // ---- no network where there is no polling ----

    #[test]
    fn store_and_dev_builds_make_no_network_call_at_all() {
        for (name, kind) in [
            ("store", InstallKind::WinMsixStore { package_full_name: Some("CF4_1.0.0.0_x64__abc".into()) }),
            ("dev", InstallKind::DevOrCandidate { reason: "debug build".into() }),
        ] {
            let rig = Rig::with(name, kind, |_| {});
            rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
            for force in [false, true] {
                let snap = rig.check(force);
                assert_eq!(snap.phase, UpdatePhase::Idle { up_to_date_version: None });
                assert!(!snap.polling_enabled && !snap.in_app_supported);
            }
            assert!(run(rig.manager.download()).is_err());
            assert!(rig.manager.begin_install().is_err());
            assert!(rig.net.feed_calls().is_empty(), "{name}: {:?}", rig.net.feed_calls());
            assert_eq!(rig.net.downloads(), 0);
            assert!(rig.prefs_bytes().is_none(), "{name} wrote updates.json");
        }
    }

    // ---- what a signed feed decides ----

    #[test]
    fn an_installable_release_is_offered_in_the_shape_the_pages_read() {
        let rig = Rig::new("installable");
        let snap = rig.to_available();
        let UpdatePhase::Available { version, target_size, host_compatibility, page_url, .. } = &snap.phase else {
            unreachable!()
        };
        assert_eq!(version, NEXT);
        assert_eq!(*target_size, Some(payload(NEXT).len() as u64));
        assert_eq!(*host_compatibility, HostCompatibilityView::Compatible { negotiated: 2 });
        assert_eq!(page_url, &format!("https://github.com/ngvoicu/consensflow-4/releases/tag/v{NEXT}"));
        assert_eq!(
            rig.net.feed_calls(),
            vec![(format!("{DEFAULT_FEED_BASE_URL}/alpha.json"), None)],
            "a forced check sends no ETag"
        );

        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json["installKind"]["kind"], "macAppWritable");
        assert_eq!(json["currentVersion"], CURRENT);
        assert_eq!(json["channel"], "alpha");
        assert_eq!(json["preferenceProblem"], serde_json::Value::Null);
        assert_eq!(json["pollingEnabled"], true);
        assert_eq!(json["autoPoll"], cfg!(not(feature = "test-door")));
        assert_eq!(json["inAppSupported"], true);
        assert_eq!(json["localNetworkNotice"], serde_json::Value::Null);
        assert_eq!(json["lastCheckedMs"], T0);
        assert_eq!(json["backoffUntilMs"], serde_json::Value::Null);
        assert_eq!(json["swapped"], false);
        assert_eq!(json["phase"]["kind"], "available");
        assert_eq!(json["phase"]["inApp"], true);
        assert_eq!(json["phase"]["pubDate"], "2026-12-07T10:00:00Z");
        assert_eq!(json["phase"]["targetSize"], payload(NEXT).len());
        assert_eq!(json["phase"]["hostCompatibility"], serde_json::json!({"kind": "compatible", "negotiated": 2}));

        // The ETag and the time are remembered on disk.
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["etag"], "\"e1\"");
        assert_eq!(saved["lastCheckedMs"], T0);
        // Checking, then Available, were told.
        let kinds: Vec<_> = rig.seen.lock().unwrap().iter().map(|s| s.phase.clone()).collect();
        assert_eq!(kinds.first(), Some(&UpdatePhase::Checking));
    }

    #[test]
    fn manual_only_os_too_old_and_up_to_date_are_told_apart() {
        // No file for this machine in the release.
        let rig = Rig::new("manual-target");
        let mut f = feed(Channel::Alpha, NEXT);
        f.targets.clear();
        rig.answer_feed(&f, None);
        let snap = rig.check(true);
        assert!(
            matches!(&snap.phase, UpdatePhase::Available { in_app: false, manual_reason: Some(r), os_too_old: None, target_size: None, .. } if r.contains(TARGET)),
            "{:?}",
            snap.phase
        );
        assert!(run(rig.manager.download()).is_err(), "a manual release was downloaded");

        // A copy that cannot replace itself.
        let rig = Rig::with(
            "manual-readonly",
            InstallKind::MacAppReadOnlyOrTranslocated { bundle_path: None, reason: "translocated".into() },
            |_| {},
        );
        rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
        let snap = rig.check(false);
        assert!(matches!(&snap.phase, UpdatePhase::Available { in_app: false, manual_reason: Some(_), .. }));
        assert!(!snap.in_app_supported && snap.polling_enabled);

        // An OS older than the release needs, and an OS that could not be read.
        for (name, os) in [("os-old", Some("10.15.7")), ("os-unknown", None)] {
            let rig = Rig::with(name, mac_app(), |c| c.current_os = os.map(str::to_owned));
            rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
            let snap = rig.check(true);
            let UpdatePhase::Available { in_app: false, os_too_old: Some(info), .. } = &snap.phase else {
                panic!("{name}: {:?}", snap.phase)
            };
            assert_eq!(info.required_os, "11.0");
            assert_eq!(info.current_os, os.unwrap_or("unknown"));
            let json = serde_json::to_value(&snap).unwrap();
            assert_eq!(json["phase"]["osTooOld"]["requiredOs"], "11.0");
        }

        // Nothing newer.
        let rig = Rig::new("up-to-date");
        rig.answer_feed(&feed(Channel::Alpha, CURRENT), None);
        let snap = rig.check(true);
        assert_eq!(snap.phase, UpdatePhase::Idle { up_to_date_version: Some(CURRENT.to_owned()) });
        assert_eq!(serde_json::to_value(&snap.phase).unwrap()["upToDateVersion"], CURRENT);
    }

    #[test]
    fn a_tampered_or_foreign_feed_is_refused_even_by_a_quiet_poll() {
        let rig = Rig::new("tampered");
        let mut bytes = rig.signer.sign(&feed(Channel::Alpha, NEXT));
        let at = bytes.windows(6).position(|w| w == b"Fixes.").unwrap();
        bytes[at] = b'f';
        rig.net.answer(ok(bytes, Some("\"bad\"")));
        let snap = rig.check(false);
        assert!(
            matches!(&snap.phase, UpdatePhase::Error { message, .. } if message.contains("refused")),
            "{:?}",
            snap.phase
        );

        // Signed by a key this build does not trust.
        let stranger = Signer::new();
        rig.net.answer(ok(stranger.sign(&feed(Channel::Alpha, NEXT)), None));
        let snap = rig.check(true);
        assert!(matches!(snap.phase, UpdatePhase::Error { .. }), "{:?}", snap.phase);

        // A stable feed served where the alpha one should be.
        rig.answer_feed(&feed(Channel::Stable, "4.0.0"), None);
        let snap = rig.check(true);
        assert!(matches!(snap.phase, UpdatePhase::Error { .. }), "{:?}", snap.phase);
        assert_eq!(rig.manager.lock().prefs.prefs.etag, None, "a refused feed's ETag was kept");
    }

    #[test]
    fn a_network_failure_is_quiet_for_a_poll_and_shown_for_a_click() {
        let rig = Rig::new("unreachable");
        rig.net.answer(Err(ReleaseError::Download { url: "u".into(), detail: "connection refused".into() }));
        assert_eq!(rig.check(false).phase, UpdatePhase::Idle { up_to_date_version: None });
        rig.net.answer(Err(ReleaseError::Download { url: "u".into(), detail: "connection refused".into() }));
        let snap = rig.check(true);
        assert!(
            matches!(&snap.phase, UpdatePhase::Error { message, .. } if message.contains("connection refused")),
            "{:?}",
            snap.phase
        );
    }

    // ---- ETag, 304, corrupt preferences ----

    #[test]
    fn not_modified_keeps_the_offer_and_records_the_time() {
        let rig = Rig::new("not-modified");
        let offered = rig.to_available().phase;
        rig.clock.advance(60_000);
        rig.net.answer(Ok(ConditionalGetOutcome::NotModified));
        let snap = rig.check(false);
        assert_eq!(snap.phase, offered);
        assert_eq!(snap.last_checked_ms, Some(T0 + 60_000));
        assert_eq!(rig.net.feed_calls()[1].1.as_deref(), Some("\"e1\""), "the quiet poll sent no ETag");
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["lastCheckedMs"], T0 + 60_000);

        // A forced check asks in full.
        rig.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"e2\""));
        rig.check(true);
        assert_eq!(rig.net.feed_calls()[2].1, None);

        // A window opened later has seen no feed yet: it asks in full too, despite the saved ETag,
        // so a 304 cannot hide an update it never saw.
        let later = rig.reopen();
        rig.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"e2\""));
        let snap = run(later.check(false, None));
        assert!(matches!(snap.phase, UpdatePhase::Available { .. }));
        assert_eq!(rig.net.feed_calls()[3].1, None);
    }

    #[test]
    fn a_corrupt_preferences_file_survives_every_quiet_check() {
        let rig = Rig::new("corrupt");
        std::fs::create_dir_all(prefs_path(&rig.home).parent().unwrap()).unwrap();
        std::fs::write(prefs_path(&rig.home), b"{ not json").unwrap();
        let manager = rig.reopen();
        assert!(manager.snapshot().preference_problem.is_some());

        rig.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"e1\""));
        let snap = run(manager.check(false, None));
        assert!(matches!(snap.phase, UpdatePhase::Available { .. }));
        rig.clock.advance(1000);
        rig.net.answer(Ok(ConditionalGetOutcome::NotModified));
        let snap = run(manager.check(false, None));
        assert_eq!(snap.last_checked_ms, Some(T0 + 1000), "the time is kept in memory");
        rig.clock.advance(1000);
        rig.net.answer(Ok(ConditionalGetOutcome::RateLimited { retry_after_secs: Some(30) }));
        run(manager.check(false, None));
        assert_eq!(rig.prefs_bytes().unwrap(), b"{ not json", "a quiet check rewrote the corrupt file");
        assert!(manager.snapshot().preference_problem.is_some());

        // Keeping the channel shown writes a good file and clears the problem.
        let snap = manager.keep_channel().unwrap();
        assert_eq!(snap.preference_problem, None);
        assert_eq!(snap.channel, Channel::Alpha);
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["channel"], "alpha");
        assert_eq!(saved["schema"], 1);
    }

    #[test]
    fn the_local_network_notice_is_shown_until_dismissed_and_remembered_per_version() {
        let rig = Rig::new("ln-notice");
        assert_eq!(rig.manager.local_network_notice_seen_version(), None);
        let notice = super::super::local_network::local_network_notice_for(Some(15), true, CURRENT, None);
        assert!(notice.is_some());
        let snap = rig.manager.set_local_network_notice(notice.clone());
        assert_eq!(snap.local_network_notice, notice);
        assert_eq!(rig.seen.lock().unwrap().last().unwrap().local_network_notice, notice, "the change was emitted");

        let snap = rig.manager.dismiss_local_network_notice().unwrap();
        assert_eq!(snap.local_network_notice, None);
        assert_eq!(rig.manager.snapshot().local_network_notice, None);
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["localNetworkNoticeSeenVersion"], CURRENT);
        // The next window reads it as seen for this version.
        let later = rig.reopen();
        assert_eq!(later.local_network_notice_seen_version().as_deref(), Some(CURRENT));
    }

    #[test]
    fn dismissing_the_notice_leaves_a_corrupt_preferences_file_alone() {
        let rig = Rig::new("ln-notice-corrupt");
        std::fs::create_dir_all(prefs_path(&rig.home).parent().unwrap()).unwrap();
        std::fs::write(prefs_path(&rig.home), b"{ not json").unwrap();
        let manager = rig.reopen();
        manager.set_local_network_notice(super::super::local_network::local_network_notice_for(
            Some(26),
            true,
            CURRENT,
            None,
        ));
        let snap = manager.dismiss_local_network_notice().unwrap();
        assert_eq!(snap.local_network_notice, None);
        assert_eq!(rig.prefs_bytes().unwrap(), b"{ not json");
    }

    #[test]
    fn choosing_a_channel_resolves_a_problem_and_forgets_the_old_channel() {
        let rig = Rig::new("set-channel");
        std::fs::create_dir_all(prefs_path(&rig.home).parent().unwrap()).unwrap();
        std::fs::write(prefs_path(&rig.home), br#"{"schema":99}"#).unwrap();
        let manager = rig.reopen();
        assert!(manager.snapshot().preference_problem.is_some());
        rig.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"alpha-etag\""));
        run(manager.check(true, None));
        std::fs::create_dir_all(rig.updates_dir()).unwrap();
        let partial = rig.updates_dir().join(format!("{}.part", asset_name(NEXT)));
        std::fs::write(&partial, b"half").unwrap();

        assert!(manager.set_channel(Channel::Canary).is_err());
        let snap = manager.set_channel(Channel::Stable).unwrap();
        assert_eq!(snap.channel, Channel::Stable);
        assert_eq!(snap.preference_problem, None);
        assert_eq!(snap.phase, UpdatePhase::Idle { up_to_date_version: None });
        assert!(!partial.exists(), "the old channel's partial download was kept");
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["channel"], "stable");
        assert_eq!(saved.get("etag"), None);

        // The stable feed is what is asked for next, with no ETag from alpha.
        rig.answer_feed(&feed(Channel::Stable, "4.0.0"), None);
        let snap = run(manager.check(false, None));
        assert!(matches!(&snap.phase, UpdatePhase::Available { version, .. } if version == "4.0.0"));
        let (url, etag) = rig.net.feed_calls().last().cloned().unwrap();
        assert_eq!(url, format!("{DEFAULT_FEED_BASE_URL}/stable.json"));
        assert_eq!(etag, None);
        assert!(rig.seen.lock().unwrap().is_empty(), "the reopened manager has its own listener");
    }

    #[test]
    fn a_check_out_when_the_channel_changes_is_ignored() {
        let rig = Rig::new("stale-check");
        let (plan, _) = rig.manager.begin_check(true).unwrap();
        rig.manager.set_channel(Channel::Stable).unwrap();
        let decision = FeedDecision::UpToDate { latest: CURRENT.to_owned() };
        let snap = rig.manager.finish_check(plan, Fetched::Decided { decision, etag: Some("\"x\"".into()) });
        assert_eq!(snap.phase, UpdatePhase::Idle { up_to_date_version: None });
        assert_eq!(snap.channel, Channel::Stable);
        assert_eq!(rig.manager.lock().prefs.prefs.etag, None);
        assert!(!rig.manager.lock().checking);
    }

    // ---- 429 and backoff ----

    #[test]
    fn rate_limits_back_off_quietly_and_a_click_still_checks() {
        let rig = Rig::new("rate-limited");
        rig.net.answer(Ok(ConditionalGetOutcome::RateLimited { retry_after_secs: Some(120) }));
        let snap = rig.check(false);
        assert_eq!(snap.phase, UpdatePhase::Idle { up_to_date_version: None }, "a quiet poll showed the 429");
        let until = snap.backoff_until_ms.unwrap();
        assert!((T0 + 120_000..=T0 + 144_000).contains(&until), "{}", until - T0);
        let saved: serde_json::Value = serde_json::from_slice(&rig.prefs_bytes().unwrap()).unwrap();
        assert_eq!(saved["backoffUntilMs"], until);
        assert_eq!(saved["consecutive429s"], 1);

        // Quiet polls wait it out, without asking.
        rig.clock.advance(100_000);
        rig.check(false);
        assert_eq!(rig.net.feed_calls().len(), 1);

        // A click asks anyway, and says why it got nothing.
        rig.net.answer(Ok(ConditionalGetOutcome::RateLimited { retry_after_secs: None }));
        let snap = rig.check(true);
        assert_eq!(rig.net.feed_calls().len(), 2);
        assert!(
            matches!(&snap.phase, UpdatePhase::Error { message, .. } if message.contains("busy")),
            "{:?}",
            snap.phase
        );
        let now = T0 + 100_000;
        let until = snap.backoff_until_ms.unwrap();
        assert!((now + 120_000..=now + 144_000).contains(&until), "second 429 doubles: {}", until - now);
        assert_eq!(rig.manager.lock().prefs.prefs.consecutive_429s, Some(2));

        // Once it has passed, a quiet poll asks again, and a good answer clears the backoff.
        rig.clock.advance(200_000);
        rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
        let snap = rig.check(false);
        assert!(matches!(snap.phase, UpdatePhase::Available { .. }), "{:?}", snap.phase);
        assert_eq!(snap.backoff_until_ms, None);
        assert_eq!(rig.manager.lock().prefs.prefs.consecutive_429s, None);
    }

    #[test]
    fn backoff_doubles_to_a_cap_with_bounded_jitter() {
        let secs = |n, retry, seed| rate_limit_backoff(n, retry, seed).as_millis() as u64;
        for seed in 0..200u64 {
            for (n, base) in [
                (0, 60),
                (1, 60),
                (2, 120),
                (3, 240),
                (9, 15_360),
                (10, 6 * 3600),
                (64, 6 * 3600),
                (u32::MAX, 6 * 3600),
            ] {
                let got = secs(n, None, seed);
                assert!((base * 1000..=base * 1200).contains(&got), "n={n} seed={seed}: {got}");
            }
            let got = secs(1, Some(600), seed);
            assert!((600_000..=720_000).contains(&got), "{got}");
            let got = secs(1, Some(u64::MAX), seed);
            assert!((86_400_000..=103_680_000).contains(&got), "{got}");
        }
        let distinct: std::collections::BTreeSet<_> = (0..50).map(|s| secs(1, None, s)).collect();
        assert!(distinct.len() > 10, "no jitter: {distinct:?}");
    }

    #[test]
    fn the_poll_interval_moves_by_at_most_ten_percent() {
        let base = QUIET_POLL_INTERVAL;
        let low = base.mul_f64(0.9);
        let high = base.mul_f64(1.1);
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..1000 {
            let d = next_poll_delay_with_jitter(base, seed);
            assert!(d >= low && d <= high, "{d:?}");
            seen.insert(d);
        }
        assert!(seen.len() > 100);
        assert_eq!(next_poll_delay_with_jitter(Duration::ZERO, 7), Duration::ZERO);
    }

    // ---- movedTo ----

    #[test]
    fn a_feed_may_move_once() {
        let rig = Rig::new("moved-once");
        let new_home = "https://example.org/cf4/feeds/alpha.json";
        rig.answer_feed(&moved(Channel::Alpha, new_home), Some("\"old\""));
        rig.answer_feed(&feed(Channel::Alpha, NEXT), Some("\"new\""));
        let snap = rig.check(false);
        assert!(matches!(snap.phase, UpdatePhase::Available { .. }), "{:?}", snap.phase);
        let calls = rig.net.feed_calls();
        assert_eq!(calls[1], (new_home.to_owned(), None));
        assert_eq!(rig.manager.lock().prefs.prefs.etag, None, "the moved feed's ETag belongs to another URL");
    }

    #[test]
    fn a_feed_that_moves_twice_is_refused() {
        let rig = Rig::new("moved-twice");
        rig.answer_feed(&moved(Channel::Alpha, "https://example.org/a.json"), None);
        rig.answer_feed(&moved(Channel::Alpha, "https://example.org/b.json"), None);
        rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
        let snap = rig.check(true);
        assert!(
            matches!(&snap.phase, UpdatePhase::Error { message, .. } if message.contains("update feed redirected more than once")),
            "{:?}",
            snap.phase
        );
        assert_eq!(rig.net.feed_calls().len(), 2, "a third place was asked");

        // The new place must be signed by a trusted key too.
        let rig = Rig::new("moved-unsigned");
        rig.answer_feed(&moved(Channel::Alpha, "https://example.org/a.json"), None);
        rig.net.answer(ok(Signer::new().sign(&feed(Channel::Alpha, NEXT)), None));
        assert!(matches!(rig.check(true).phase, UpdatePhase::Error { .. }));
    }

    // ---- download ----

    #[test]
    fn a_download_is_verified_kept_under_cf_home_and_reported_sparingly() {
        let rig = Rig::new("download");
        std::fs::create_dir_all(rig.updates_dir()).unwrap();
        let stale = rig.updates_dir().join(asset_name("4.0.0-alpha.5"));
        let other_part = rig.updates_dir().join("ConsensFlow_4.0.0-alpha.5_aarch64.app.tar.gz.part");
        std::fs::write(&stale, b"old").unwrap();
        std::fs::write(&other_part, b"old part").unwrap();
        rig.seen.lock().unwrap().clear();

        let path = rig.to_ready();
        assert_eq!(path, rig.updates_dir().join(asset_name(NEXT)));
        assert_eq!(std::fs::read(&path).unwrap(), payload(NEXT));
        assert!(!rig.updates_dir().join(format!("{}.part", asset_name(NEXT))).exists());
        assert!(!stale.exists(), "an older download was kept");
        assert!(other_part.exists(), "a .part file was pruned");
        assert_eq!(rig.net.downloads(), 1);

        let snap = rig.manager.snapshot();
        let UpdatePhase::Ready { file_size, sha256, install_error, .. } = &snap.phase else { unreachable!() };
        assert_eq!(*file_size, payload(NEXT).len() as u64);
        assert_eq!(*sha256, sha256_hex(&payload(NEXT)));
        assert_eq!(*install_error, None);
        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json["phase"]["kind"], "ready");
        assert!(json["phase"]["filePath"].as_str().unwrap().ends_with(&asset_name(NEXT)));

        // 1000 chunks arrived; only a handful of progress snapshots were sent.
        let seen = rig.seen.lock().unwrap().clone();
        let progress: Vec<u64> = seen
            .iter()
            .filter_map(|s| match s.phase {
                UpdatePhase::Downloading { received_bytes, .. } => Some(received_bytes),
                _ => None,
            })
            .collect();
        assert!(progress.len() >= 2 && progress.len() < 20, "{} progress snapshots", progress.len());
        assert_eq!(progress.first(), Some(&0));
        assert_eq!(progress.last(), Some(&(payload(NEXT).len() as u64)));
        assert!(matches!(seen.last().unwrap().phase, UpdatePhase::Ready { .. }));

        // Downloading again changes nothing.
        let again = run(rig.manager.download()).unwrap();
        assert!(matches!(again.phase, UpdatePhase::Ready { .. }));
        assert_eq!(rig.net.downloads(), 1);
    }

    #[test]
    fn a_file_already_downloaded_and_verified_is_used_again() {
        let rig = Rig::new("reuse");
        let path = rig.to_ready();
        let later = rig.reopen();
        rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
        run(later.check(true, None));
        let snap = run(later.download()).unwrap();
        assert!(matches!(&snap.phase, UpdatePhase::Ready { file_path, .. } if *file_path == path));
        assert_eq!(rig.net.downloads(), 1, "the verified file was downloaded again");

        // A file of the right name but other bytes is replaced.
        std::fs::write(&path, payload("4.0.0-alpha.0").get(..payload(NEXT).len()).unwrap_or(b"x")).unwrap();
        let third = rig.reopen();
        rig.answer_feed(&feed(Channel::Alpha, NEXT), None);
        run(third.check(true, None));
        assert!(matches!(run(third.download()).unwrap().phase, UpdatePhase::Ready { .. }));
        assert_eq!(rig.net.downloads(), 2);
        assert_eq!(std::fs::read(&path).unwrap(), payload(NEXT));
    }

    #[test]
    fn a_second_click_while_downloading_starts_nothing() {
        let rig = Rig::new("double-click");
        rig.to_available();
        let job = rig.manager.begin_download().unwrap();
        assert!(job.is_some());
        let snap = run(rig.manager.download()).unwrap();
        assert!(matches!(snap.phase, UpdatePhase::Downloading { received_bytes: 0, .. }));
        assert_eq!(rig.net.downloads(), 0);
        assert!(rig.manager.set_channel(Channel::Stable).is_err(), "the channel changed mid-download");
        assert_eq!(rig.check(true).phase, snap.phase, "a check ran mid-download");
        assert_eq!(rig.net.feed_calls().len(), 1);
    }

    #[test]
    fn a_download_that_does_not_match_the_feed_ends_in_error_and_leaves_nothing() {
        for (name, served) in [("digest", payload("4.0.0-alpha.8")), ("size", payload(NEXT)[1..].to_vec())] {
            let rig = Rig::new(name);
            rig.to_available();
            rig.net.serve_file(&asset_url(NEXT), served);
            let snap = run(rig.manager.download()).unwrap();
            let UpdatePhase::Error { message, page_url } = &snap.phase else { panic!("{name}: {:?}", snap.phase) };
            assert!(message.contains("could not be downloaded"), "{message}");
            assert!(page_url.as_deref().is_some_and(|u| u.ends_with(NEXT)));
            let left: Vec<_> = std::fs::read_dir(rig.updates_dir()).unwrap().flatten().map(|e| e.file_name()).collect();
            assert!(left.is_empty(), "{name}: {left:?}");
        }
    }

    // ---- install ----

    #[test]
    fn an_install_failure_or_panic_before_the_swap_keeps_the_file_ready() {
        let rig = Rig::new("pre-swap");
        let path = rig.to_ready();

        let snap = rig
            .manager
            .install_with(true, |ticket, _| {
                assert_eq!(ticket.kind, FeedTargetKind::MacosAppTarGz);
                assert_eq!(ticket.file_path, path);
                Err("the disk is full".to_owned())
            })
            .unwrap();
        assert!(
            matches!(&snap.phase, UpdatePhase::Ready { install_error: Some(e), .. } if e == "the disk is full"),
            "{:?}",
            snap.phase
        );
        assert!(path.exists());

        let snap = rig.manager.install_with(false, |_, _| panic!("the installer fell over")).unwrap();
        assert!(
            matches!(&snap.phase, UpdatePhase::Ready { install_error: Some(e), .. } if e.contains("the installer fell over")),
            "{:?}",
            snap.phase
        );
        assert!(path.exists() && !snap.swapped);

        // By hand: begin, then fail.
        let ticket = rig.manager.begin_install().unwrap();
        assert!(matches!(rig.manager.snapshot().phase, UpdatePhase::Installing { .. }));
        assert!(rig.manager.begin_install().is_err(), "two installs at once");
        let snap = rig.manager.finish_install_pre_swap_error("cancelled".to_owned());
        assert!(
            matches!(&snap.phase, UpdatePhase::Ready { install_error: Some(e), file_path, .. } if e == "cancelled" && *file_path == ticket.file_path)
        );
    }

    #[test]
    fn a_ready_file_that_vanished_or_changed_is_not_installed() {
        let rig = Rig::new("vanished");
        let path = rig.to_ready();
        std::fs::write(&path, b"short").unwrap();
        assert!(rig.manager.begin_install().is_err());
        assert!(matches!(rig.manager.snapshot().phase, UpdatePhase::Error { .. }));

        let rig = Rig::new("rehash");
        let path = rig.to_ready();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let ran = AtomicBool::new(false);
        let snap = rig
            .manager
            .install_with(true, |_, _| {
                ran.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        assert!(!ran.load(Ordering::SeqCst), "a file failing its checksum reached the installer");
        assert!(matches!(snap.phase, UpdatePhase::Error { .. }));
        assert!(!path.exists());
    }

    #[test]
    fn after_the_swap_only_a_restart_is_left() {
        let rig = Rig::new("post-swap");
        let path = rig.to_ready();
        let snap = rig
            .manager
            .install_with(true, |_, swap| {
                swap.mark();
                Err("could not relaunch".to_owned())
            })
            .unwrap();
        assert_eq!(
            snap.phase,
            UpdatePhase::Swapped { version: NEXT.to_owned(), message: POST_SWAP_MESSAGE.to_owned() }
        );
        assert!(snap.swapped && rig.manager.is_swapped());
        assert!(path.exists());
        assert_eq!(serde_json::to_value(&snap).unwrap()["phase"]["kind"], "swapped");

        let calls = rig.net.feed_calls().len();
        rig.answer_feed(&feed(Channel::Alpha, "4.0.0-alpha.8"), None);
        assert!(matches!(rig.check(true).phase, UpdatePhase::Swapped { .. }));
        assert!(matches!(rig.check(false).phase, UpdatePhase::Swapped { .. }));
        assert_eq!(rig.net.feed_calls().len(), calls, "checked after the swap");
        assert_eq!(run(rig.manager.download()).unwrap_err(), POST_SWAP_MESSAGE);
        assert_eq!(rig.manager.begin_install().unwrap_err(), POST_SWAP_MESSAGE);
        assert_eq!(rig.manager.set_channel(Channel::Stable).unwrap_err(), POST_SWAP_MESSAGE);
        let snap = rig.manager.finish_install_pre_swap_error("late failure".to_owned());
        assert!(matches!(&snap.phase, UpdatePhase::Swapped { message, .. } if message == POST_SWAP_MESSAGE));

        // An installer that returns Ok without marking is taken as having swapped.
        let rig = Rig::new("ok-swap");
        rig.to_ready();
        let snap = rig.manager.install_with(false, |_, _| Ok(())).unwrap();
        assert!(snap.swapped && matches!(snap.phase, UpdatePhase::Swapped { .. }));

        // A panic after the mark is still a swap.
        let rig = Rig::new("panic-after-swap");
        rig.to_ready();
        let snap = rig
            .manager
            .install_with(false, |_, swap| {
                swap.mark();
                panic!("relaunch blew up");
            })
            .unwrap();
        assert!(matches!(&snap.phase, UpdatePhase::Swapped { message, .. } if message == POST_SWAP_MESSAGE));
    }

    // ---- robustness ----

    #[test]
    fn a_poisoned_lock_is_taken_back() {
        let rig = Rig::new("poisoned");
        rig.manager.poison_state_for_test();
        assert!(rig.manager.shared.state.is_poisoned());
        assert_eq!(rig.manager.snapshot().phase, UpdatePhase::Idle { up_to_date_version: None });
        let snap = rig.to_available();
        assert!(matches!(snap.phase, UpdatePhase::Available { .. }));
        assert!(rig.manager.keep_channel().is_ok());
    }

    #[test]
    fn asset_names_are_plain_file_names() {
        assert_eq!(safe_asset_file_name(&asset_url(NEXT)).unwrap(), asset_name(NEXT));
        for bad in
            ["https://x/", "https://x/.hidden", "https://x/a b", "https://x/a.part", "https://x/..", "https://x/%2e"]
        {
            assert!(safe_asset_file_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stable_channel_404_reports_no_release_yet_while_alpha_404_is_an_error() {
        let rig = Rig::new("stable-404");
        rig.manager.set_channel(Channel::Stable).unwrap();
        rig.net.answer(Err(ReleaseError::Download {
            url: format!("{DEFAULT_FEED_BASE_URL}/stable.json"),
            detail: "HTTP 404 Not Found".to_owned(),
        }));
        let snap = rig.check(true);
        assert_eq!(snap.phase, UpdatePhase::NoReleaseYet);
        assert_eq!(snap.last_checked_ms, Some(T0));

        rig.manager.set_channel(Channel::Alpha).unwrap();
        rig.net.answer(Err(ReleaseError::Download {
            url: format!("{DEFAULT_FEED_BASE_URL}/alpha.json"),
            detail: "HTTP 404 Not Found".to_owned(),
        }));
        let snap = rig.check(true);
        assert!(matches!(snap.phase, UpdatePhase::Error { .. }), "{:?}", snap.phase);
    }

    #[test]
    fn the_https_transport_builds_on_ring_and_refuses_plain_http() {
        let transport = HttpsFeedTransport::new(None).unwrap();
        let got = run(transport.get_feed("http://127.0.0.1:9/alpha.json", None));
        assert!(matches!(got, Err(ReleaseError::InsecureUrl(_))), "{got:?}");
        assert!(HttpsFeedTransport::new(Some(b"not a pem")).is_err());
    }
}
