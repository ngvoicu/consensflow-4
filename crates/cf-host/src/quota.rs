//! Per-host quota measurements and private Claude Code hook files.
//! Only the engine predicate runs inside routing. It never calls the ledger or starts a process.
use super::*;
use crate::capabilities::ProbeTempDir;
use cf_harness::claude::quota::{
    claude_quota_probe_args, parse_stream_json_quota, ClaudeQuotaProbe, CLAUDE_QUOTA_PROBE_SETTINGS,
};
use cf_harness::codex::usage::CodexQuotaProbe;
use cf_harness::quota::{BillingMode, QuotaSourceReading, QuotaSupport, CAPABILITY_MATRIX};
use cf_harness::record::{Refusal, Refused as Kind};
use cf_harness::OwnRead;
use cf_proto::{
    HostRequest, HostResponse, QuotaCapabilityView, QuotaFreshness, QuotaReadingStatus, QuotaSourceView,
    QuotaStatusView, QuotaSupportKind, QuotaThresholdRule, QuotaWindowView,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

const SIDECAR_LIMIT: u64 = 8192;
const STATUS: &str = "CF4_QUOTA_SIDECAR";
const FAILURE: &str = "CF4_STOP_FAILURE_SIDECAR";
const PROFILE: &str = "CF4_CLAUDE_SCOPE_KEY";
pub(super) const HOOK_ENV: [&str; 4] = [STATUS, FAILURE, PROFILE, cf_harness::claude::USER_STATUSLINE_CMD];
const DEFAULT: &str = "claude:sub:default";
const TTL: u64 = 15 * 60_000;
const POLL: u64 = 5 * 60_000;
const CLAUDE_QUOTA_PROBE_BOUND: Duration = Duration::from_secs(25);
const CANNOT_REFRESH: &str = "This quota source cannot be refreshed.";
const CHECK_FAILED: &str = "Could not check Claude Code usage.";
const NO_MEASUREMENT: &str = "No verified usage measurement";
const CLAUDE_HINT: &str = "Live usage updates after Claude turns, or click Check usage for an on-demand reading.";

fn profile_hash(path: &std::ffi::OsStr) -> String {
    format!("{:x}", Sha256::digest(path.as_encoded_bytes()))[..16].to_owned()
}

fn claude_scope(key: &str) -> bool {
    key == DEFAULT
        || key.strip_prefix("claude:sub:").is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

// The hook and probe both need raw pipes and launch-time containment. Reap
// descendants even on an early return or when the leader exits before EOF.
struct ContainedChild {
    child: Child,
    #[cfg(windows)]
    root: cf_process::tree::Root,
}

impl ContainedChild {
    fn spawn(mut command: Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let child = cf_process::while_starting(|| command.spawn())?;
        #[cfg(windows)]
        {
            let Some(root) = cf_process::tree::known_contained(child.id()) else {
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::other("Could not contain child"));
            };
            let process = Self { child, root };
            if !cf_process::tree::resume_suspended(process.child.id()) {
                return Err(std::io::Error::other("Could not resume child"));
            }
            Ok(process)
        }
        #[cfg(unix)]
        Ok(Self { child })
    }
}

impl Drop for ContainedChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        stop_status_group(&mut self.child);
        #[cfg(windows)]
        finish_status_job(&self.root);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[allow(clippy::disallowed_methods, reason = "need raw pipes and launch-time containment together")]
fn status_shell(cmd: &str) -> std::io::Result<ContainedChild> {
    #[cfg(unix)]
    let mut command = {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", cmd]);
        shell
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt as _;
        let env = Env::from_process();
        let mut shell = Command::new(env.path("COMSPEC").unwrap_or_else(|| PathBuf::from("cmd.exe")));
        shell.args(["/D", "/S", "/C"]).raw_arg(format!(r#""{cmd}""#));
        shell
    };
    for key in HOOK_ENV {
        command.env_remove(key);
    }
    command.stdin(Stdio::piped());
    ContainedChild::spawn(command)
}

#[cfg(unix)]
fn stop_status_group(child: &mut std::process::Child) {
    use rustix::process::{kill_process_group, test_kill_process_group, Pid, Signal};
    let Some(group) = Pid::from_raw(child.id() as i32) else { return };
    for signal in [Signal::TERM, Signal::KILL] {
        if kill_process_group(group, signal).is_err() {
            break;
        }
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            let _ = child.try_wait();
            if test_kill_process_group(group).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Keep the command's input and output byte-exact. Read both pipes concurrently so a
/// command that never consumes its input cannot block the hook's timeout.
pub fn forward_status_line(cmd: &str, input: Vec<u8>, out: &mut dyn Write) {
    let Ok(mut process) = status_shell(cmd) else { return };
    let child = &mut process.child;
    let deadline = Instant::now() + Duration::from_secs(3);
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n) = stdout.read(&mut chunk) {
                if n == 0 || tx.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
    } else {
        drop(tx);
    }
    let mut drain = false;
    let interval = Duration::from_millis(20);
    while Instant::now() < deadline {
        match rx.recv_timeout(interval) {
            Ok(bytes) => {
                if out.write_all(&bytes).is_err() {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(interval),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            drain = true;
            break;
        }
    }
    drop(process);
    // The shell can exit with its final output still in the pipe.
    if drain {
        while let Ok(bytes) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if out.write_all(&bytes).is_err() {
                break;
            }
        }
    }
}

#[cfg(windows)]
fn finish_status_job(root: &cf_process::tree::Root) {
    if let cf_process::tree::Ending::Under(done) = cf_process::tree::end(root) {
        let _ = done.join();
    }
    cf_process::tree::forget_terminal(root);
}

fn write_sidecar(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let tmp = path.with_file_name(format!(".{}.tmp", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.write(true).create_new(true).open(&tmp)?;
    let result =
        serde_json::to_writer(file, value).map_err(std::io::Error::other).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn read_sidecar<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > SIDECAR_LIMIT {
        return None;
    }
    serde_json::from_reader(std::fs::File::open(path).ok()?.take(SIDECAR_LIMIT)).ok()
}

#[derive(Serialize, Deserialize)]
struct ClaudeSidecarWindow {
    #[serde(flatten)]
    window: QuotaWindowView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_at_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct ClaudeStatus {
    scope_key: String,
    label: String,
    profile_label: Option<String>,
    billing_mode: String,
    windows: Vec<ClaudeSidecarWindow>,
    observed_at_ms: u64,
}

pub fn save_status_line(env: &Env, mut reading: QuotaSourceReading) {
    let Some(path) = env.path(STATUS) else { return };
    if reading.scope_key == DEFAULT {
        if let Some(key) = env.text(PROFILE).filter(|k| claude_scope(k)) {
            reading.scope_key = key.to_owned();
        }
    }
    let at = reading.observed_at_ms;
    let mut merged: Vec<ClaudeSidecarWindow> = Vec::new();
    let mut observed_at_ms = at;
    if let Some(prev) = read_sidecar::<ClaudeStatus>(&path)
        .filter(|prev| prev.scope_key == reading.scope_key && prev.billing_mode == "subscription")
    {
        observed_at_ms = observed_at_ms.max(prev.observed_at_ms);
        for mut entry in prev.windows {
            if matches!(entry.window.id.as_str(), "five_hour" | "seven_day") {
                entry.observed_at_ms = Some(entry.observed_at_ms.unwrap_or(prev.observed_at_ms));
                merged.push(entry);
            }
        }
    }
    for window in windows(reading.windows) {
        if let Some(existing) = merged.iter_mut().find(|entry| entry.window.id == window.id) {
            if existing.observed_at_ms.is_none_or(|prior| at >= prior) {
                existing.window = window;
                existing.observed_at_ms = Some(at);
            }
        } else {
            merged.push(ClaudeSidecarWindow { window, observed_at_ms: Some(at) });
        }
    }
    let _ = write_sidecar(
        &path,
        &ClaudeStatus {
            scope_key: reading.scope_key,
            label: reading.label,
            profile_label: reading.profile_label,
            billing_mode: "subscription".into(),
            windows: merged,
            observed_at_ms,
        },
    );
}

#[derive(Serialize, Deserialize)]
struct StopFailure {
    refused: String,
    resets_at_ms: Option<u64>,
    at_ms: Option<u64>,
    said_redacted_or_heading: String,
}

pub fn save_stop_failure(env: &Env, refusal: Refusal) {
    let Some(path) = env.path(FAILURE) else { return };
    let refused = match refusal.refused {
        Kind::Credits => "credits",
        Kind::Usage => "usage",
        Kind::Rate => "rate",
        Kind::ModelUnavailable => "modelUnavailable",
    };
    let _ = write_sidecar(
        &path,
        &StopFailure {
            refused: refused.into(),
            resets_at_ms: refusal.resets_at_ms,
            at_ms: refusal.at_ms,
            said_redacted_or_heading: refusal.said,
        },
    );
}

fn stop_failure(dir: &Path, since: u64, now: u64) -> Option<Refusal> {
    let event: StopFailure = read_sidecar(&dir.join("stop-failure.json"))?;
    if !(since..=now).contains(&event.at_ms?) {
        return None;
    }
    let refused = match event.refused.as_str() {
        "credits" => Kind::Credits,
        "usage" => Kind::Usage,
        "rate" => Kind::Rate,
        "modelUnavailable" => Kind::ModelUnavailable,
        _ => return None,
    };
    // Never trust a diagnostic string from a writable launch folder.
    let said = match (refused, event.said_redacted_or_heading.as_str()) {
        (
            Kind::Usage,
            title @ ("You've hit your account limit"
            | "You've hit your Opus limit"
            | "You've hit your Sonnet limit"
            | "You've hit your Fable limit"
            | "You've hit your Haiku limit"
            | "You've hit your usage limit for this model"),
        ) => title,
        (Kind::Usage, _) => "Usage limit reached",
        (Kind::Rate, _) => "Rate limit",
        (Kind::Credits, _) => "Billing error",
        (Kind::ModelUnavailable, _) => "Model unavailable",
    };
    Some(Refusal { refused, said: said.into(), at_ms: event.at_ms, resets_at_ms: event.resets_at_ms })
}

fn capabilities() -> Vec<QuotaCapabilityView> {
    let harnesses = cf_harness::all_meta();
    CAPABILITY_MATRIX
        .iter()
        .map(|spec| QuotaCapabilityView {
            harness: spec.harness.into(),
            display_name: harnesses
                .iter()
                .find(|h| h.id == spec.harness)
                .map_or(spec.harness, |h| h.display_name)
                .into(),
            support: match spec.support {
                QuotaSupport::ActivePoll => QuotaSupportKind::ActivePoll,
                QuotaSupport::PassiveLive => QuotaSupportKind::PassiveLive,
                QuotaSupport::Unsupported => QuotaSupportKind::Unsupported,
            },
            source: spec.source.into(),
            account_modes: spec.account_modes.into(),
            windows: spec.windows.into(),
            freshness_rule: spec.freshness.into(),
        })
        .collect()
}

fn windows(windows: Vec<cf_harness::quota::QuotaWindow>) -> Vec<QuotaWindowView> {
    windows
        .into_iter()
        .map(|w| QuotaWindowView {
            id: w.id,
            label: w.label,
            used_pct: w.used_pct,
            resets_at_ms: w.resets_at_ms,
            window_minutes: w.window_minutes,
        })
        .collect()
}

fn unknown(harness: &str, scope: &str) -> QuotaSourceView {
    let passive = harness == "claude";
    let label = match harness {
        "codex" => "Codex",
        "claude" => "Claude Code",
        _ => "Antigravity",
    };
    QuotaSourceView {
        scope_key: scope.into(),
        harness: harness.into(),
        provider: harness.into(),
        label: label.into(),
        profile_label: None,
        billing_mode: "unknown".into(),
        support: if passive { QuotaSupportKind::PassiveLive } else { QuotaSupportKind::ActivePoll },
        status: QuotaReadingStatus::Unknown,
        freshness: QuotaFreshness::Unknown,
        used_pct: None,
        windows: vec![],
        next_reset_ms: None,
        observed_at_ms: None,
        threshold: QuotaThresholdRule {
            scope_key: scope.into(),
            enabled: false,
            threshold_pct: if passive { 90 } else { 80 },
        },
        at_threshold: false,
        detail: Some(NO_MEASUREMENT.into()),
        can_refresh: !passive,
    }
}

fn billing(mode: BillingMode) -> &'static str {
    match mode {
        BillingMode::Subscription => "subscription",
        BillingMode::ApiKey => "apiKey",
        BillingMode::Unknown => "unknown",
    }
}

fn measured(reading: QuotaSourceReading) -> QuotaSourceView {
    QuotaSourceView {
        provider: reading.provider.into(),
        label: reading.label,
        profile_label: reading.profile_label,
        billing_mode: billing(reading.billing_mode).into(),
        windows: windows(reading.windows),
        observed_at_ms: Some(reading.observed_at_ms),
        detail: reading.detail,
        ..unknown(reading.harness, &reading.scope_key)
    }
}

fn claude_reading(dir: &Path, now: u64) -> Option<(QuotaSourceView, WindowTimes)> {
    let status: ClaudeStatus = read_sidecar(&dir.join("statusline-quota.json"))?;
    if now.saturating_sub(status.observed_at_ms) >= TTL {
        return None;
    }
    claude_source(status, now)
}

fn claude_source(status: ClaudeStatus, now: u64) -> Option<(QuotaSourceView, WindowTimes)> {
    if !claude_scope(&status.scope_key)
        || status.billing_mode != "subscription"
        || status.observed_at_ms > now
        || !(1..=2).contains(&status.windows.len())
    {
        return None;
    }
    let mut source = unknown("claude", &status.scope_key);
    source.billing_mode = status.billing_mode;
    source.detail = None;
    if status.scope_key != DEFAULT {
        source.profile_label = Some(format!("Profile {}", &status.scope_key[11..17]));
    }
    let mut times = WindowTimes::new();
    for entry in status.windows {
        let mut window = entry.window;
        let window_at = entry.observed_at_ms.unwrap_or(status.observed_at_ms);
        if window_at > now || !(0.0..=100.0).contains(&window.used_pct) {
            return None;
        }
        let (label, minutes) = match window.id.as_str() {
            "five_hour" => ("5 hours", 300),
            "seven_day" => ("7 days", 10080),
            _ => return None,
        };
        window.label = label.into();
        window.window_minutes = Some(minutes);
        times.insert(window.id.clone(), window_at);
        source.windows.push(window);
    }
    source.observed_at_ms = Some(*times.values().max()?);
    Some((source, times))
}

type WindowTimes = HashMap<String, u64>;

fn fresh(window: &QuotaWindowView, observed: u64, now: u64) -> bool {
    window.resets_at_ms.is_none_or(|reset| reset > now)
        && (now.saturating_sub(observed) < TTL || (window.id == "confirmed" && window.resets_at_ms.is_some()))
}

fn unexpired_measurement(window: &QuotaWindowView, now: u64) -> bool {
    window.id != "confirmed" && window.resets_at_ms.is_none_or(|reset| reset > now)
}

fn evaluate_windows(source: &mut QuotaSourceView, now: u64, times: Option<&WindowTimes>) {
    if source.windows.is_empty() || source.billing_mode == "apiKey" {
        source.used_pct = None;
        source.next_reset_ms = None;
        source.status = QuotaReadingStatus::Unknown;
        source.freshness = QuotaFreshness::Unknown;
        source.at_threshold = false;
        return;
    }
    let valid = source.windows.iter().filter(|w| {
        let observed = times.and_then(|t| t.get(&w.id).copied()).or(source.observed_at_ms);
        observed.is_some_and(|at| fresh(w, at, now))
    });
    let exhausted = valid.clone().any(|w| w.id == "confirmed");
    let used = valid.clone().map(|w| w.used_pct).reduce(f64::max);
    let stale = source.windows.iter().filter(|w| unexpired_measurement(w, now));
    source.used_pct = used.or_else(|| stale.clone().map(|w| w.used_pct).reduce(f64::max));
    let resets = |w: &QuotaWindowView| w.resets_at_ms.filter(|_| Some(w.used_pct) == source.used_pct);
    source.next_reset_ms = if used.is_some() { valid.filter_map(resets).min() } else { stale.filter_map(resets).min() };
    source.status = QuotaReadingStatus::Measured;
    source.freshness = if used.is_some() { QuotaFreshness::Fresh } else { QuotaFreshness::Stale };
    source.at_threshold = used
        .is_some_and(|pct| exhausted || (source.threshold.enabled && pct >= f64::from(source.threshold.threshold_pct)));
}

fn probe_env(env: &Env) -> impl Iterator<Item = (&std::ffi::OsStr, &std::ffi::OsStr)> {
    env.iter().filter(|(key, _)| {
        !cf_panes::session_variables::is_session_variable(key)
            && !key.to_string_lossy().to_ascii_uppercase().starts_with("CF4_")
            && !key.eq_ignore_ascii_case("PATH")
    })
}

fn program(env: &Env, name: &str) -> Option<cf_process::Program> {
    let path = cf_harness::resolve_executable(name, crate::found::program(env, name)?).ok()?;
    Some(program_at(env, &path))
}

/// A harness's program at `path`, with none of a harness session's own variables, as a probe runs it.
pub(crate) fn program_at(env: &Env, path: &Path) -> cf_process::Program {
    let mut command = cf_process::Program::new(path).clear_env();
    for (key, value) in probe_env(env) {
        command = command.env(key, value);
    }
    command.env("PATH", crate::found::programs_path(env))
}

const PROBE_LINE_LIMIT: usize = 256 * 1024;
const PROBE_OUTPUT_LIMIT: usize = 1024 * 1024;

type ProbeLine = (String, u64);

fn read_probe_lines(
    stdout: impl Read,
    clock: &dyn cf_base::time::Clock,
    tx: &mpsc::SyncSender<Result<ProbeLine, &'static str>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stdout);
    let mut remaining = PROBE_OUTPUT_LIMIT;
    loop {
        let mut line = Vec::new();
        // One sentinel byte detects either overflow without allocating an unbounded line.
        let limit = PROBE_LINE_LIMIT.min(remaining);
        let n = (&mut reader).take(limit as u64 + 1).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        if n > limit {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        remaining -= n;
        let at_ms = clock.now_ms();
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let line = String::from_utf8(line).map_err(|_| std::io::ErrorKind::InvalidData)?;
        if tx.send(Ok((line, at_ms))).is_err() {
            return Ok(());
        }
    }
}

fn probe_output(
    mut process: ContainedChild,
    clock: Arc<dyn cf_base::time::Clock>,
    bound: Duration,
) -> Result<(Vec<ProbeLine>, i32), &'static str> {
    let deadline = Instant::now() + bound;
    let stdout = process.child.stdout.take().ok_or(CHECK_FAILED)?;
    let (tx, rx) = mpsc::sync_channel(16);
    std::thread::Builder::new()
        .name("claude-quota".into())
        .spawn(move || {
            if read_probe_lines(stdout, clock.as_ref(), &tx).is_err() {
                let _ = tx.send(Err(CHECK_FAILED));
            }
        })
        .map_err(|_| CHECK_FAILED)?;

    let mut lines = Vec::new();
    let code = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CHECK_FAILED);
        }
        if let Some(status) = process.child.try_wait().map_err(|_| CHECK_FAILED)? {
            break status.code().ok_or(CHECK_FAILED)?;
        }
        let interval = remaining.min(Duration::from_millis(20));
        match rx.recv_timeout(interval) {
            Ok(line) => lines.push(line?),
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(interval),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    // A descendant may hold a copy of stdout. End the group/job before draining
    // the final bytes, and never wait indefinitely for the reader to join.
    drop(process);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => lines.push(line?),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok((lines, code)),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(CHECK_FAILED),
        }
    }
}

#[allow(clippy::disallowed_methods, reason = "need raw pipes and launch-time containment together")]
fn claude_probe(
    env: &Env,
    scope: &str,
    clock: Arc<dyn cf_base::time::Clock>,
) -> Result<ClaudeQuotaProbe, &'static str> {
    let binary = crate::found::program(env, "claude")
        .and_then(|path| cf_harness::resolve_executable("claude", path).ok())
        .ok_or("Claude Code executable unavailable.")?;
    let temp = ProbeTempDir::new("claude-quota").map_err(|_| CHECK_FAILED)?;
    let settings = temp.path().join("settings.json");
    crate::launch_files::write_file(&settings, CLAUDE_QUOTA_PROBE_SETTINGS).map_err(|_| CHECK_FAILED)?;
    let mut command = Command::new(binary);
    command
        .current_dir(temp.path())
        .args(claude_quota_probe_args(&settings))
        .env_clear()
        .envs(probe_env(env))
        .env("PATH", crate::found::programs_path(env))
        .stdin(Stdio::null());
    let process = ContainedChild::spawn(command).map_err(|_| CHECK_FAILED)?;
    let (lines, code) = probe_output(process, clock, CLAUDE_QUOTA_PROBE_BOUND)?;
    let probe = parse_stream_json_quota(&lines, scope);
    // Claude exits nonzero for authoritative refusals and authentication errors too.
    match probe {
        ClaudeQuotaProbe::Subscription { ref confirmed_exhaustions, ref reading, .. }
            if confirmed_exhaustions.is_empty() && code != 0 && reading.recovery_allowed =>
        {
            Err(CHECK_FAILED)
        }
        _ => Ok(probe),
    }
}

fn codex(env: &Env, clock: &dyn cf_base::time::Clock) -> Option<CodexQuotaProbe> {
    use cf_harness::models::{Ended, Step};
    let mut read = cf_harness::codex::usage::quota_read();
    let deadline = Instant::now() + Duration::from_millis(read.bound_ms);
    let mut talk = program(env, &read.program)?.args(read.args).converse().ok()?;
    let mut step = Step::Write(read.exchange.start());
    while Instant::now() < deadline {
        match step {
            Step::Write(lines) => {
                if lines.iter().any(|line| talk.say(line).is_err()) {
                    break;
                }
            }
            Step::Read => {}
            Step::Done => break,
        }
        let cf_process::Heard::Line(line) = talk.hear(deadline.saturating_duration_since(Instant::now())) else {
            break;
        };
        let Ok(next) = read.exchange.line(&line) else { break };
        step = next;
    }
    let spoken = talk.end();
    let now = clock.now_ms();
    let ended = Ended {
        at: i64::try_from(now).unwrap_or(i64::MAX),
        by_itself: spoken.by_itself,
        code: spoken.code,
        stderr: String::new(),
        post_read: vec![],
    };
    read.exchange.finish(&ended, now).ok()
}

struct Poll {
    rows: Vec<QuotaSourceView>,
    verified: bool,
    agy_resets: HashMap<&'static str, u64>,
    no_recovery: HashSet<String>,
}

impl Poll {
    fn missing(harness: &str) -> Self {
        Self {
            rows: vec![unknown(harness, &format!("{harness}:unknown"))],
            verified: false,
            agy_resets: HashMap::new(),
            no_recovery: HashSet::new(),
        }
    }

    fn codex(probe: Option<CodexQuotaProbe>) -> Self {
        let mut result = Self::missing("codex");
        match probe {
            Some(CodexQuotaProbe::Subscription(rows)) => {
                result.no_recovery =
                    rows.iter().filter(|row| !row.recovery_allowed).map(|row| row.scope_key.clone()).collect();
                result.rows = rows.into_iter().map(measured).collect();
            }
            Some(CodexQuotaProbe::SubscriptionLimitsUnavailable { scope_key, profile_label }) => {
                let mut identity = unknown("codex", &scope_key);
                identity.billing_mode = "subscription".into();
                identity.profile_label = profile_label;
                result.no_recovery.insert(scope_key);
                result.rows = vec![identity];
            }
            Some(CodexQuotaProbe::NonSubscription { billing_mode, detail }) => {
                result.rows[0].billing_mode = billing(billing_mode).into();
                result.rows[0].detail = Some(detail.into());
            }
            Some(CodexQuotaProbe::Unauthenticated) => result.rows[0].detail = Some("Signed out".into()),
            Some(CodexQuotaProbe::Unknown) | None => return result,
        }
        result.verified = true;
        result
    }
}

fn agy(env: &Env, clock: &dyn cf_base::time::Clock) -> Option<Poll> {
    let probe = cf_harness::Agy.quota_reset_probe()?;
    let done = program(env, "agy")?.args(probe.args.iter().copied()).printed_within(QUOTA_PROBE_BOUND).ok()??;
    if !done.success() {
        return None;
    }
    let raw = std::str::from_utf8(&done.stdout).ok()?;
    let now = clock.now_ms();
    let mut readings = cf_harness::agy::usage::parse_usage_snapshot(raw, now)?;
    // Preserve the adapter's exact-zero test independently of rounded display percentages.
    let mut agy_resets = HashMap::new();
    for model in ["gemini", "claude"] {
        if let Some(at) = (probe.parse)(raw, Some(model), now) {
            agy_resets.insert(cf_harness::agy::usage::family_scope_key(Some(model))?, at);
        }
    }
    if let Some(dir) = env.path("ANTIGRAVITY_APP_DATA_DIR").or_else(|| env.path("AGY_CONFIG_DIR")) {
        let profile = profile_hash(dir.as_os_str());
        for reading in &mut readings {
            reading.scope_key.push_str(&format!(":{profile}"));
            reading.profile_label = Some(format!("Profile {}", &profile[..6]));
        }
    }
    Some(Poll {
        rows: readings.into_iter().map(measured).collect(),
        verified: true,
        agy_resets,
        no_recovery: HashSet::new(),
    })
}

fn poll(harness: &str, env: &Env, clock: &dyn cf_base::time::Clock) -> Poll {
    if harness == "codex" {
        Poll::codex(codex(env, clock))
    } else {
        agy(env, clock).unwrap_or_else(|| Poll::missing(harness))
    }
}

fn codex_account(scope: &str) -> Option<&str> {
    let identity = scope.strip_prefix("codex:sub:")?.split(':').next()?;
    Some(&scope[.."codex:sub:".len() + identity.len()])
}

fn confirmed(source: &QuotaSourceView) -> bool {
    source.windows.first().is_some_and(|w| w.id == "confirmed")
}

fn has_override(member: &Member) -> bool {
    member.args.iter().any(|arg| {
        let flag = arg.split('=').next().unwrap_or_default();
        matches!(
            flag,
            "-p" | "--profile"
                | "--config-dir"
                | "--api-key"
                | "--provider"
                | "--settings"
                | "--setting-sources"
                | "--oss"
                | "--local-provider"
        ) || (member.harness == "codex" && arg.starts_with("-p"))
            || ["OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_HOME"].iter().any(|key| arg.contains(key))
            || arg.contains("model_provider")
            || arg.contains("base_url")
    })
}

// Only the matching settled observation may be applied after the grant commits.
struct QuotaObservation {
    at_ms: Option<u64>,
    reset: Option<u64>,
    scope: Option<String>,
}

#[derive(Default)]
struct State {
    sources: BTreeMap<String, QuotaSourceView>,
    last_published: Vec<QuotaSourceView>,
    // Merged sidecars can outlive sign-out and the first reading after sign-in.
    claude_cutoffs: HashMap<String, u64>,
    // Track successful recoveries so delayed refusals cannot rearm a cleared hold.
    last_recovery: HashMap<String, u64>,
    rules: Vec<QuotaThresholdRule>,
    // Identify custom launches without retaining the member's arguments or environment.
    profiles: HashMap<i64, (u64, Option<String>)>,
    project_profiles: HashMap<i64, Option<String>>,
    codex_custom: bool,
    // The protocol reports a source timestamp. Internally each measured window and
    // the separate confirmation marker have independent observation times.
    window_times: HashMap<String, WindowTimes>,
    agy_resets: HashMap<&'static str, u64>,
    // Launch identity is independent from the files used for the next assignment.
    launches: HashMap<PaneKey, Option<String>>,
    observations: HashMap<PaneKey, QuotaObservation>,
    held_scopes: HashMap<i64, String>,
    last_poll: HashMap<String, (Instant, u64)>,
    host_claude_profile: Option<String>,
    last_claude_check: Option<(String, Instant, Result<(), &'static str>)>,
    cache_dirty: bool,
}

impl State {
    fn claude_cache(&self, now: u64) -> Vec<ClaudeStatus> {
        let mut entries = Vec::new();
        for row in self
            .sources
            .values()
            .filter(|row| row.harness == "claude" && row.billing_mode == "subscription" && claude_scope(&row.scope_key))
        {
            let Some(times) = self.window_times.get(&row.scope_key) else { continue };
            let windows: Vec<_> = row
                .windows
                .iter()
                .filter(|w| matches!(w.id.as_str(), "five_hour" | "seven_day") && unexpired_measurement(w, now))
                .filter_map(|w| {
                    Some(ClaudeSidecarWindow { window: w.clone(), observed_at_ms: Some(*times.get(&w.id)?) })
                })
                .collect();
            let Some(observed_at_ms) = windows.iter().filter_map(|w| w.observed_at_ms).max() else { continue };
            entries.push(ClaudeStatus {
                scope_key: row.scope_key.clone(),
                label: "Claude Code".into(),
                profile_label: None,
                billing_mode: "subscription".into(),
                windows,
                observed_at_ms,
            });
        }
        // Keep the most recent profiles within read_sidecar's 8 KiB limit,
        // including the array delimiters and commas.
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.observed_at_ms));
        let mut bytes = 1;
        entries
            .into_iter()
            .take_while(|entry| {
                bytes += serde_json::to_vec(entry).map_or(SIDECAR_LIMIT, |value| value.len() as u64 + 1);
                bytes <= SIDECAR_LIMIT
            })
            .collect()
    }

    fn apply_claude_probe(
        &mut self,
        scope: &str,
        probe: ClaudeQuotaProbe,
        probe_started_ms: u64,
        now: u64,
    ) -> Result<(), &'static str> {
        let latest_live = self.window_times.get(scope).and_then(|times| times.values().max().copied());
        let cutoff = self.claude_cutoffs.get(scope).copied();
        let recovered = self.last_recovery.get(scope).copied();
        let superseded = |at| {
            latest_live.is_some_and(|t| t > at) || cutoff.is_some_and(|c| c > at) || recovered.is_some_and(|r| r >= at)
        };
        match probe {
            ClaudeQuotaProbe::Subscription { reading, window_times, confirmed_exhaustions } => {
                let allow = reading.recovery_allowed;
                self.insert_with(measured(*reading), Some(window_times), allow);
                if let Some(rejection) = confirmed_exhaustions
                    .into_iter()
                    .filter(|r| !superseded(r.at_ms) && r.resets_at_ms.is_none_or(|reset| reset > now))
                    .max_by_key(|r| (r.resets_at_ms, r.at_ms))
                {
                    self.confirm("claude", scope, rejection.resets_at_ms, rejection.at_ms);
                }
            }
            ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms, at_ms } => {
                if !superseded(probe_started_ms) && resets_at_ms.is_none_or(|reset| reset > now) {
                    self.confirm("claude", scope, resets_at_ms, at_ms);
                }
            }
            ClaudeQuotaProbe::NonSubscription { billing_mode, detail } => {
                if !superseded(probe_started_ms) {
                    self.clear_claude(scope, billing_mode, detail, now);
                }
            }
            ClaudeQuotaProbe::Unauthenticated => {
                if !superseded(probe_started_ms) {
                    self.clear_claude(scope, BillingMode::Unknown, "Signed out", now);
                }
            }
            ClaudeQuotaProbe::NoUsageReported => return Err("Claude Code did not report usage windows."),
            ClaudeQuotaProbe::Failed => return Err(CHECK_FAILED),
        }
        Ok(())
    }

    fn clear_claude(&mut self, scope: &str, mode: BillingMode, detail: &str, now: u64) {
        let cutoff = self.claude_cutoffs.entry(scope.into()).or_default();
        *cutoff = (*cutoff).max(now);
        let mut row = unknown("claude", scope);
        row.billing_mode = billing(mode).into();
        row.detail = Some(detail.into());
        row.observed_at_ms = Some(now);
        self.window_times.remove(scope);
        self.sources.insert(scope.into(), row);
        self.cache_dirty = true;
    }

    fn ingest_claude(&mut self, key: PaneKey, reading: (QuotaSourceView, WindowTimes)) {
        let (row, times) = reading;
        if self.launches.get(&key).and_then(Option::as_ref) != Some(&row.scope_key) {
            return;
        }
        // insert_with filters every window, even on repeated reads of a merged sidecar.
        self.insert_with(row, Some(times), true);
    }

    #[cfg(test)]
    fn insert(&mut self, row: QuotaSourceView) {
        self.insert_with(row, None, true);
    }

    fn insert_with(&mut self, mut row: QuotaSourceView, explicit_times: Option<WindowTimes>, recovery_allowed: bool) {
        let key = row.scope_key.clone();
        let Some(at) = row.observed_at_ms else {
            self.sources.entry(key).or_insert(row);
            return;
        };
        let observed = |id: &str| explicit_times.as_ref().and_then(|map| map.get(id).copied()).unwrap_or(at);
        if let Some(cutoff) = self.claude_cutoffs.get(&key) {
            row.windows.retain(|w| observed(&w.id) > *cutoff);
            if row.windows.is_empty() {
                return;
            }
        }
        let times = self.window_times.entry(key.clone()).or_default();
        let incoming = std::mem::take(&mut row.windows);
        let source = self.sources.entry(key).or_insert_with(|| unknown(row.harness.as_str(), &row.scope_key));
        if source.observed_at_ms.is_none_or(|old| at >= old) {
            row.windows = std::mem::take(&mut source.windows);
            *source = row;
        }
        let mut recovery = false;
        for window in incoming {
            let window_at = observed(&window.id);
            if times.get(&window.id).is_some_and(|prior| *prior >= window_at) {
                continue;
            }
            recovery |= recovery_allowed
                && fresh(&window, window_at, at)
                && window.used_pct < 100.0
                && times.get("confirmed").is_some_and(|start| *start < window_at);
            self.cache_dirty |= source.harness == "claude";
            times.insert(window.id.clone(), window_at);
            if let Some(prior) = source.windows.iter_mut().find(|old| old.id == window.id) {
                *prior = window;
            } else {
                source.windows.push(window);
            }
        }
        // A new reading can clear a refusal only if it affirmatively allows recovery and no
        // other still-valid window reports exhaustion. Omitted windows retain their clocks.
        if recovery
            && !source.windows.iter().any(|w| w.id != "confirmed" && w.used_pct >= 100.0 && fresh(w, times[&w.id], at))
        {
            times.remove("confirmed");
            source.windows.retain(|w| w.id != "confirmed");
        }
        source.observed_at_ms = times.values().max().copied();
        source.detail = None;
    }

    fn confirm(&mut self, harness: &str, scope: &str, resets_at_ms: Option<u64>, now: u64) {
        if harness == "claude" && claude_scope(scope) {
            self.sources.entry(scope.into()).or_insert_with(|| unknown("claude", scope)).billing_mode =
                "subscription".into();
        }
        let Some(source) = self.sources.get_mut(scope) else { return };
        if source.harness != harness || source.billing_mode == "apiKey" {
            return;
        }
        source.windows.retain(|w| w.id != "confirmed");
        source.windows.insert(
            0,
            QuotaWindowView {
                id: "confirmed".into(),
                label: "Confirmed exhaustion".into(),
                used_pct: 100.0,
                resets_at_ms,
                window_minutes: None,
            },
        );
        self.window_times.entry(scope.into()).or_default().insert("confirmed".into(), now);
        source.observed_at_ms = source.observed_at_ms.max(Some(now));
        source.detail = None;
    }

    fn remove_confirmation(&mut self, scope: &str, now: u64) {
        let recovered = self.last_recovery.entry(scope.into()).or_default();
        *recovered = (*recovered).max(now);
        let Some(source) = self.sources.get_mut(scope) else { return };
        let Some(times) = self.window_times.get_mut(scope) else { return };
        times.remove("confirmed");
        source.windows.retain(|w| w.id != "confirmed");
        source.observed_at_ms = times.values().max().copied();
    }

    fn replace_poll(&mut self, harness: &str, result: Poll, finished: Instant, now: u64) {
        let Poll { rows, verified, agy_resets, no_recovery } = result;
        if harness == "agy" {
            self.agy_resets = agy_resets;
        }
        if verified {
            // Account identity may be known even when account/rateLimits/read failed.
            // Retain every bucket on that same account with its original expiry.
            let account = rows.first().and_then(|row| codex_account(&row.scope_key));
            self.sources.retain(|key, old| {
                old.harness != harness
                    || match account {
                        Some(account) => codex_account(key) == Some(account),
                        None => rows.iter().any(|row| row.scope_key == *key && !row.windows.is_empty()),
                    }
            });
        }
        if verified || !self.sources.values().any(|r| r.harness == harness) {
            for row in rows {
                let recovery_allowed = !no_recovery.contains(&row.scope_key);
                self.insert_with(row, None, recovery_allowed);
            }
        }
        self.last_poll.insert(harness.into(), (finished, now));
    }

    fn source_for(&self, harness: &str, model: Option<&str>, profile: &str) -> Option<&QuotaSourceView> {
        match harness {
            "agy" => {
                let key = cf_harness::agy::usage::family_scope_key(model)?;
                self.sources.values().find(|r| {
                    r.harness == "agy"
                        && (r.scope_key == key || r.scope_key.strip_prefix(key).is_some_and(|s| s.starts_with(':')))
                })
            }
            "codex" => {
                let buckets = self.sources.values().filter(|s| {
                    s.billing_mode == "subscription"
                        && codex_account(&s.scope_key).is_some_and(|id| profile.is_empty() || profile == id)
                });
                let primary = buckets.clone().find(|s| s.scope_key.matches(':').count() == 2);
                // Match a whole limit ID. Versioned GPT models can carry a distinct
                // codex-<family> suffix (e.g. gpt-5.3-codex-spark). Never guess from a label.
                let Some(model) = model else { return primary };
                let find = |id: &str| {
                    buckets
                        .clone()
                        .find(|s| s.scope_key.split(':').nth(3).is_some_and(|limit| limit.eq_ignore_ascii_case(id)))
                };
                find(model)
                    .or_else(|| {
                        let (version, family) = model.strip_prefix("gpt-")?.split_once("-codex-")?;
                        if !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
                            return None;
                        }
                        find(&format!("codex-{family}")).or_else(|| find(family))
                    })
                    .or(primary)
            }
            "claude" => self.sources.get(profile),
            _ => None,
        }
    }
}

pub struct QuotaService {
    state: Mutex<State>,
    clock: Arc<dyn cf_base::time::Clock>,
    cache_path: Option<PathBuf>,
    codex_override: bool,
    changed: broadcast::Sender<QuotaStatusView>,
    // Separate locks so a delayed Codex exchange never holds up a Claude status line.
    codex: Mutex<()>,
    agy: Mutex<()>,
    claude: Mutex<()>,
}

impl QuotaService {
    pub(super) fn new(
        env: &Env,
        clock: Arc<dyn cf_base::time::Clock>,
        rules: Vec<QuotaThresholdRule>,
        cache_path: Option<PathBuf>,
    ) -> Self {
        let state = State {
            rules,
            codex_custom: codex_custom(&codex_settings(env)),
            host_claude_profile: ClaudeLayers::read(env, None, &[]).profile,
            ..Default::default()
        };
        let service = Self {
            state: Mutex::new(state),
            clock,
            cache_path,
            codex_override: ["OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_HOME"].iter().any(|key| env.os(key).is_some()),
            changed: broadcast::channel(16).0,
            codex: Mutex::new(()),
            agy: Mutex::new(()),
            claude: Mutex::new(()),
        };
        if let Some(entries) = service.cache_path.as_deref().and_then(read_sidecar::<Vec<ClaudeStatus>>) {
            let now = service.clock.now_ms();
            service.update(false, |state| {
                for mut entry in entries {
                    entry.windows.retain(|w| {
                        unexpired_measurement(&w.window, now) && w.observed_at_ms.unwrap_or(entry.observed_at_ms) <= now
                    });
                    if let Some((row, times)) = claude_source(entry, now) {
                        state.insert_with(row, Some(times), false);
                    }
                }
                state.cache_dirty = false;
            });
        }
        service
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn project_profile(&self, env: &Env, project: &Project) {
        let profile = ClaudeLayers::read(env, Some(Path::new(&project.dir)), &[]).profile;
        self.state().project_profiles.insert(project.id, profile);
    }

    fn profile(&self, state: &State, member: &Member) -> Option<String> {
        if member.harness == "codex" && (self.codex_override || state.codex_custom) {
            return None;
        }
        if member.harness == "claude" {
            if let Some((fingerprint, scope)) = state.profiles.get(&member.id) {
                if *fingerprint == args_hash(member) {
                    return scope.clone();
                }
            }
            if has_override(member) {
                return None;
            }
            return state.project_profiles.get(&member.project_id).unwrap_or(&state.host_claude_profile).clone();
        }
        (!has_override(member)).then(String::new)
    }

    pub(super) fn register_launch(&self, key: PaneKey, member: &Member, own: &OwnRead, claude: Option<String>) {
        let mut state = self.state();
        state.observations.remove(&key);
        let scope = match member.harness.as_str() {
            "claude" => {
                state.profiles.insert(member.id, (args_hash(member), claude.clone()));
                claude
            }
            "codex" => {
                state.codex_custom = codex_custom(own);
                self.profile(&state, member)
                    .and_then(|_| state.sources.keys().find_map(|s| codex_account(s).map(str::to_owned)))
            }
            _ => {
                state.launches.remove(&key);
                return;
            }
        };
        state.launches.insert(key, scope);
    }

    pub(super) fn reserved(&self, member: &Member, model: Option<&str>) -> bool {
        if !matches!(member.harness.as_str(), "codex" | "agy" | "claude") {
            return false;
        }
        let state = self.state();
        let Some(profile) = self.profile(&state, member) else { return false };
        let Some(source) = state.source_for(&member.harness, model, &profile) else { return false };
        if !source.at_threshold {
            return false;
        }
        // Even while a refresh is waiting for its subprocess, an expired sample stops reserving.
        let mut current = source.clone();
        evaluate_windows(&mut current, self.clock.now_ms(), state.window_times.get(&source.scope_key));
        current.at_threshold
    }

    fn snapshot(&self, state: &State) -> QuotaStatusView {
        let now = self.clock.now_ms();
        let sources = state
            .sources
            .values()
            .cloned()
            .map(|mut row| {
                let times = state.window_times.get(&row.scope_key);
                evaluate_windows(&mut row, now, times);
                // Only show the windows that contributed to this reading.
                if row.freshness == QuotaFreshness::Stale {
                    row.windows.retain(|w| unexpired_measurement(w, now));
                } else if let Some(times) = times.filter(|_| row.freshness == QuotaFreshness::Fresh) {
                    row.windows.retain(|w| times.get(&w.id).is_some_and(|at| fresh(w, *at, now)));
                }
                if let Some(times) = times {
                    row.observed_at_ms = row.windows.iter().filter_map(|w| times.get(&w.id)).max().copied();
                }
                row
            })
            .collect();
        QuotaStatusView { sources, capabilities: capabilities(), updated_at_ms: now }
    }

    /// The caller holds the board turn. Return whether any reservation was released.
    fn update(&self, force: bool, change: impl FnOnce(&mut State)) -> (QuotaStatusView, bool) {
        let mut state = self.state();
        let reserved: Vec<_> =
            state.sources.values().filter(|row| row.at_threshold).map(|row| row.scope_key.clone()).collect();
        change(&mut state);
        let now = self.clock.now_ms();
        let State { sources, rules, window_times, host_claude_profile, .. } = &mut *state;
        window_times.retain(|key, _| sources.contains_key(key));
        for row in sources.values_mut() {
            if let Some(rule) = rules.iter().find(|r| r.scope_key == row.scope_key) {
                row.threshold = rule.clone();
            }
            evaluate_windows(row, now, window_times.get(&row.scope_key));
            if row.harness == "claude" {
                row.can_refresh = host_claude_profile.as_ref() == Some(&row.scope_key);
                if row.status == QuotaReadingStatus::Unknown
                    && matches!(row.detail.as_deref(), Some(NO_MEASUREMENT | CLAUDE_HINT))
                {
                    row.detail = Some(if row.can_refresh { CLAUDE_HINT } else { NO_MEASUREMENT }.into());
                }
            }
        }
        let freed = reserved.iter().any(|key| !sources.get(key).is_some_and(|s| s.at_threshold));
        let view = self.snapshot(&state);
        let changed = state.last_published != view.sources;
        if force || changed {
            state.last_published = view.sources.clone();
            let _ = self.changed.send(view.clone());
        }
        if std::mem::take(&mut state.cache_dirty) {
            if let Some(path) = &self.cache_path {
                let entries = state.claude_cache(now);
                // The board turn serializes writes. Routing need not wait for disk I/O.
                drop(state);
                let _ = write_sidecar(path, &entries);
            }
        }
        (view, freed)
    }

    #[cfg(test)]
    fn record_confirmed_exhaustion(
        &self,
        harness: &str,
        model: Option<&str>,
        profile_scope: &str,
        resets_at_ms: Option<u64>,
        now_ms: u64,
    ) -> bool {
        if resets_at_ms.is_some_and(|at| at <= now_ms) {
            return false;
        }
        self.update(false, |state| {
            let scope = if harness == "claude" && claude_scope(profile_scope) {
                profile_scope.to_owned()
            } else {
                let Some(row) = state.source_for(harness, model, "") else { return };
                row.scope_key.clone()
            };
            state.confirm(harness, &scope, resets_at_ms, now_ms);
        })
        .1
    }
}

fn args_hash(member: &Member) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    member.args.hash(&mut hash);
    hash.finish()
}

const CLAUDE_AUTH: [&str; 7] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

fn read_settings(path: &Path) -> OwnRead {
    if path.metadata().is_ok_and(|meta| !meta.is_file()) {
        OwnRead::Unread
    } else {
        OwnRead::of(Some(path))
    }
}

fn codex_settings(env: &Env) -> OwnRead {
    crate::history::Folders::of(env)
        .and_then(|folders| cf_harness::Codex.own_settings(&folders.host_env(), &[]))
        .map_or(OwnRead::None, |path| read_settings(&path))
}

// Codex uses a top-level provider setting. A provider definition in a later
// [model_providers.*] table does not select it. Treat ambiguous selections as isolated.
fn codex_custom(own: &OwnRead) -> bool {
    let text = match own {
        OwnRead::None => return false,
        OwnRead::Unread => return true,
        OwnRead::Read(text) => text,
    };
    for line in text.lines().map(str::trim).take_while(|line| !line.starts_with('[')) {
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim().trim_matches(['"', '\'']) {
            "model_provider" => {
                let value = value.split('#').next().unwrap_or_default().trim();
                if !matches!(value, "\"openai\"" | "'openai'") {
                    return true;
                }
            }
            "profile" | "openai_base_url" => return true,
            _ => {}
        }
    }
    false
}

fn setting_sources(args: &[String]) -> Option<[bool; 3]> {
    let mut args = args.iter().map(String::as_str).take_while(|arg| *arg != "--");
    let mut selection = None;
    while let Some(arg) = args.next() {
        let list = if arg == "--setting-sources" {
            args.next()?
        } else if let Some(value) = arg.strip_prefix("--setting-sources=") {
            value
        } else {
            continue;
        };
        if selection.is_some() {
            return None;
        }
        let mut enabled = [false; 3];
        for source in list.split(',') {
            let index = match source {
                "user" => 0,
                "project" => 1,
                "local" => 2,
                _ => return None,
            };
            enabled[index] = true;
        }
        selection = Some(enabled);
    }
    Some(selection.unwrap_or([true; 3]))
}

/// Only the highest-priority status line goes to the adapter. Never merge project files
/// into the board's copy of --settings. Any alternate auth layer opts out of sharing.
pub(super) struct ClaudeLayers {
    pub(super) status: OwnRead,
    profile: Option<String>,
    valid_sources: bool,
}

impl ClaudeLayers {
    pub(super) fn read(env: &Env, cwd: Option<&Path>, args: &[String]) -> Self {
        let Some(enabled) = setting_sources(args) else {
            return Self { status: OwnRead::Unread, profile: None, valid_sources: false };
        };
        let user = crate::history::Folders::of(env).and_then(|f| cf_harness::Claude.global_settings(&f.host_env()));
        let mut layers = Self {
            status: OwnRead::None,
            valid_sources: true,
            profile: (!CLAUDE_AUTH.iter().any(|key| env.os(key).is_some())).then(|| {
                env.path("CLAUDE_CONFIG_DIR")
                    .map_or_else(|| DEFAULT.to_owned(), |path| format!("claude:sub:{}", profile_hash(path.as_os_str())))
            }),
        };
        let project = cwd.map(|path| path.join(".claude"));
        for file in
            [user, project.as_ref().map(|p| p.join("settings.json")), project.map(|p| p.join("settings.local.json"))]
                .into_iter()
                .zip(enabled)
                .filter_map(|(path, on)| path.filter(|_| on))
        {
            let read = read_settings(&file);
            let Some(settings) = cf_harness::session_role::own_object(read.as_own(), true) else {
                layers.profile = None;
                layers.status = OwnRead::Unread;
                continue;
            };
            layers.apply(&settings);
            if settings.contains_key("statusLine") {
                layers.status = read;
            }
        }
        layers
    }

    fn assignment(env: &Env, cwd: &Path, args: &[String]) -> Option<String> {
        let mut layers = Self::read(env, Some(cwd), args);
        let flags = cf_harness::Claude.pick_flags();
        let (options, _) = cf_harness::pick::take_out(&flags, &flags.merged, args);
        if let Some(value) = options.last().and_then(|opt| opt.value.as_ref()) {
            let settings = if value.trim_start().starts_with('{') {
                serde_json::from_str(value).ok()?
            } else {
                let OwnRead::Read(text) = read_settings(&cwd.join(value)) else { return None };
                serde_json::from_str(&text).ok()?
            };
            layers.apply(&settings);
        }
        layers.profile
    }

    fn apply(&mut self, settings: &serde_json::Map<String, serde_json::Value>) {
        if ["apiKeyHelper", "awsAuthRefresh", "awsCredentialExport", "gcpAuthRefresh"]
            .iter()
            .any(|key| settings.contains_key(*key))
        {
            self.profile = None;
        }
        if let Some(env) = settings.get("env") {
            if CLAUDE_AUTH.iter().any(|key| env.get(key).is_some()) {
                self.profile = None;
            }
            self.apply_path(|key| env.get(key).and_then(serde_json::Value::as_str));
        }
    }

    fn apply_path<'a>(&mut self, get: impl Fn(&str) -> Option<&'a str>) {
        if let Some(dir) = get("CLAUDE_CONFIG_DIR").or_else(|| get("HOME")).filter(|s| !s.is_empty()) {
            if self.profile.is_some() {
                self.profile = Some(format!("claude:sub:{}", profile_hash(dir.as_ref())));
            }
        }
    }
}

impl BoardRuntime {
    pub(super) fn configure_claude_quota(
        &self,
        spec: &mut cf_harness::LaunchSpec,
        dir: &Path,
        mut layers: ClaudeLayers,
    ) -> Option<String> {
        if !layers.valid_sources {
            // Unread prevents implicit wrapping. An explicit --settings command takes
            // precedence in the adapter, so restore that command verbatim as well.
            if let Some(index) = spec.env.iter().position(|(key, _)| key == cf_harness::claude::USER_STATUSLINE_CMD) {
                let (_, original) = spec.env.remove(index);
                if let Some(file) = spec.files.iter_mut().find(|f| f.path == dir.join("settings.json")) {
                    if let Ok(mut settings) = serde_json::from_str::<serde_json::Value>(&file.contents) {
                        settings["statusLine"]["command"] = original.into();
                        file.contents = settings.to_string();
                    }
                }
            }
        }
        let get = |name: &str| spec.env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        if CLAUDE_AUTH.iter().any(|key| get(key).is_some()) {
            layers.profile = None;
        }
        layers.apply_path(get);
        // Claude's adapter has already resolved inline/file --settings into this file.
        if let Some(settings) = spec
            .files
            .iter()
            .find(|file| file.path == dir.join("settings.json"))
            .and_then(|file| serde_json::from_str(&file.contents).ok())
        {
            layers.apply(&settings);
        } else {
            layers.profile = None;
        }
        let profile = layers.profile.clone().unwrap_or_default();
        spec.env.extend([
            (PROFILE.into(), profile),
            (STATUS.into(), dir.join("statusline-quota.json").to_string_lossy().into_owned()),
            (FAILURE.into(), dir.join("stop-failure.json").to_string_lossy().into_owned()),
        ]);
        layers.profile
    }

    pub(super) fn claude_failure(&self, key: PaneKey, since: Option<EpochMs>) -> Option<Refusal> {
        let (dir, launched, pane_id) = {
            let slots = self.slots();
            let live = slots.get(&key)?.live.as_ref()?;
            if live.started_on.0 != "claude" {
                return None;
            }
            (live.launch_dir.clone(), live.launched_at_ms, live.pane_id.clone())
        };
        // A short-lived task may have exited before the next monitor tick. Read its final
        // sample before a committed refusal detaches the pane and removes the launch folder.
        if let Some(row) = claude_reading(&dir, self.board.now()) {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.slots().get(&key).and_then(|s| s.live.as_ref()).is_some_and(|l| l.pane_id == pane_id) {
                let (_, freed) = self.quota.update(false, |state| state.ingest_claude(key, row));
                if freed {
                    self.quota_released();
                }
            }
        }
        stop_failure(&dir, since.unwrap_or(launched).max(launched).as_u64(), self.board.now())
    }

    pub(super) fn observe_codex_quota(
        &self,
        key: PaneKey,
        model: Option<&str>,
        limit: Option<&str>,
        refusal: &Refusal,
    ) {
        let mut state = self.quota.state();
        let account = state.launches.get(&key).and_then(|s| s.as_deref()).unwrap_or_default();
        let scope = limit
            .and_then(|id| {
                if id.eq_ignore_ascii_case("codex") {
                    state.source_for("codex", None, account)
                } else {
                    state
                        .source_for("codex", Some(id), account)
                        .filter(|source| source.scope_key.matches(':').count() == 3)
                }
            })
            .or_else(|| state.source_for("codex", model, account))
            .map(|row| row.scope_key.clone());
        state.observations.insert(key, QuotaObservation { at_ms: refusal.at_ms, reset: refusal.resets_at_ms, scope });
    }

    pub(super) fn observe_agy_quota(&self, key: PaneKey, model: Option<&str>, refusal: &mut Refusal) {
        self.quota.state().observations.remove(&key);
        let Some(model) = model else { return };
        let Some(family) = cf_harness::agy::usage::family_scope_key(Some(model)) else { return };
        let needs_probe = refusal.resets_at_ms.is_none()
            || self
                .quota
                .state()
                .source_for("agy", Some(model), "")
                .is_none_or(|row| row.freshness != QuotaFreshness::Fresh);
        if needs_probe {
            self.refresh_quota("agy", Instant::now(), true);
        }
        let mut state = self.quota.state();
        if refusal.resets_at_ms.is_none() {
            refusal.resets_at_ms = state.agy_resets.get(family).copied().filter(|at| *at > self.board.now());
        }
        let scope = state
            .source_for("agy", Some(model), "")
            .filter(|row| row.freshness == QuotaFreshness::Fresh)
            .map(|row| row.scope_key.clone());
        state.observations.insert(key, QuotaObservation { at_ms: refusal.at_ms, reset: refusal.resets_at_ms, scope });
    }

    pub(super) fn quota_refused(&self, key: PaneKey, member: &Member, scope: QuotaScope, observed: &Refusal) {
        let now = self.board.now();
        if observed.refused != Kind::Usage || observed.resets_at_ms.is_some_and(|at| at <= now) {
            return;
        }
        let (_, freed) = self.quota.update(false, |state| {
            let evidence = state.observations.remove(&key);
            let Some(profile) = state.launches.get(&key).cloned().unwrap_or_else(|| self.quota.profile(state, member))
            else {
                return;
            };
            let target = match (member.harness.as_str(), scope, evidence) {
                ("claude", QuotaScope::Account, _) if claude_scope(&profile) => profile.clone(),
                ("codex" | "agy", _, Some(evidence)) => {
                    if evidence.at_ms != observed.at_ms || evidence.reset != observed.resets_at_ms {
                        return;
                    }
                    let Some(scope) = evidence.scope else { return };
                    scope
                }
                ("codex", QuotaScope::Bucket | QuotaScope::Account, None) => {
                    let Some(row) = state.source_for("codex", self.runs_on(member).model.as_deref(), &profile) else {
                        return;
                    };
                    row.scope_key.clone()
                }
                _ => return,
            };
            if member.harness == "codex" && !profile.is_empty() && codex_account(&target) != Some(profile.as_str()) {
                return;
            }
            if member.harness != "claude" && !state.sources.contains_key(&target) {
                return;
            }
            let refused_at = observed.at_ms.unwrap_or(now);
            if member.harness == "claude" && state.claude_cutoffs.get(&target).is_some_and(|c| *c >= refused_at) {
                return;
            }
            if state.last_recovery.get(&target).is_some_and(|r| *r >= refused_at) {
                return;
            }
            state.confirm(&member.harness, &target, observed.resets_at_ms, now);
            state.held_scopes.insert(member.id, target);
        });
        if freed {
            self.quota_released();
        }
    }

    #[cfg(test)]
    pub(super) fn quota_retry_succeeded(&self, id: i64) {
        self.quota_retry_succeeded_for(PaneKey::own(id));
    }

    pub(super) fn quota_retry_succeeded_for(&self, key: PaneKey) {
        let Some(member) = self.member_running(key) else { return };
        let (_, freed) = self.quota.update(false, |state| {
            // Release shared exhaustion only when the successful attempt itself ran on the
            // matching verified account/profile; an isolated API/local retry never clears peers.
            let actual_profile = match state.launches.get(&key) {
                Some(Some(registered)) => registered.clone(),
                Some(None) => {
                    state.held_scopes.remove(&key.member);
                    return;
                }
                None => match self.quota.profile(state, &member) {
                    Some(profile) => profile,
                    None => {
                        state.held_scopes.remove(&key.member);
                        return;
                    }
                },
            };
            let scope = state.held_scopes.remove(&key.member).or_else(|| {
                let runs = self.runs_on(&member);
                state
                    .source_for(&member.harness, runs.model.as_deref(), &actual_profile)
                    .map(|row| row.scope_key.clone())
            });
            let Some(scope) = scope else { return };
            let matches_actual = match member.harness.as_str() {
                "claude" => scope == actual_profile,
                "codex" => actual_profile.is_empty() || codex_account(&scope) == Some(actual_profile.as_str()),
                _ => true,
            };
            if matches_actual {
                state.remove_confirmation(&scope, self.board.now());
            }
        });
        if freed {
            self.quota_released();
        }
    }

    fn quota_released(&self) {
        if self.is_closing() {
            return;
        }
        for project in self.board.ledger().projects().unwrap_or_default() {
            if !project.archived && !self.is_paused(project.id) {
                warn_err("quota_dispatch", self.board.dispatch_all_free_slots(project.id));
                self.touched(&project);
            }
        }
        self.wake.notify_one();
    }

    fn quota_members(&self) -> Vec<Member> {
        let ledger = self.board.ledger();
        ledger
            .projects()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !p.archived)
            .flat_map(|p| ledger.members(p.id).unwrap_or_default())
            .filter(|m| matches!(m.harness.as_str(), "codex" | "agy" | "claude"))
            .collect()
    }

    fn sample_claude_sidecars(&self, now: u64) -> Vec<(PaneKey, String, (QuotaSourceView, WindowTimes))> {
        let launches: Vec<_> = self
            .slots()
            .iter()
            .filter_map(|(key, slot)| {
                let live = slot.live.as_ref()?;
                (live.started_on.0 == "claude").then(|| (*key, live.pane_id.clone(), live.launch_dir.clone()))
            })
            .collect();
        launches.into_iter().filter_map(|(key, pane, dir)| Some((key, pane, claude_reading(&dir, now)?))).collect()
    }

    fn live_claude_sidecars(
        &self,
        readings: Vec<(PaneKey, String, (QuotaSourceView, WindowTimes))>,
    ) -> Vec<(PaneKey, (QuotaSourceView, WindowTimes))> {
        let slots = self.slots();
        readings
            .into_iter()
            .filter_map(|(key, pane, reading)| {
                slots
                    .get(&key)
                    .and_then(|slot| slot.live.as_ref())
                    .is_some_and(|live| live.pane_id == pane)
                    .then_some((key, reading))
            })
            .collect()
    }

    fn quota_status(&self, members: &[Member]) -> QuotaStatusView {
        // A held member may never get another launch. Refresh its next assignment's
        // settings here, outside both the turn and the quota lock.
        let host_claude_profile = ClaudeLayers::read(&self.cfg.env, None, &[]).profile;
        let codex_custom =
            members.iter().any(|m| m.harness == "codex").then(|| codex_custom(&codex_settings(&self.cfg.env)));
        let projects = self.board.ledger().projects().unwrap_or_default();
        let profiles: Vec<_> = members
            .iter()
            .filter(|m| m.harness == "claude")
            .filter_map(|member| {
                let project = projects.iter().find(|p| p.id == member.project_id)?;
                let profile = ClaudeLayers::assignment(&self.cfg.env, Path::new(&project.dir), &member.args);
                Some((member.id, (args_hash(member), profile)))
            })
            .collect();
        let sampled = self.sample_claude_sidecars(self.board.now());
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let readings = self.live_claude_sidecars(sampled);
        let previously_held: Vec<_> = members.iter().filter(|m| self.board.is_quota_reserved(m)).collect();
        let live_keys: HashSet<_> =
            self.slots().iter().filter_map(|(key, slot)| slot.live.as_ref().map(|_| *key)).collect();
        let (view, freed) = self.quota.update(false, |state| {
            state.host_claude_profile = host_claude_profile;
            state.profiles.extend(profiles);
            if let Some(custom) = codex_custom {
                state.codex_custom = custom;
            }
            state.launches.retain(|key, _| live_keys.contains(key));
            for (key, reading) in readings {
                state.ingest_claude(key, reading);
            }
            let mut profiles: HashSet<_> = state.launches.values().flatten().cloned().collect();
            for member in members {
                let name = &member.harness;
                if name == "claude" {
                    if let Some(profile) = self.quota.profile(state, member) {
                        state.sources.entry(profile.clone()).or_insert_with(|| unknown(name, &profile));
                        profiles.insert(profile);
                    }
                } else if !state.sources.values().any(|row| row.harness == *name) {
                    let key = format!("{name}:unknown");
                    state.sources.insert(key.clone(), unknown(name, &key));
                }
            }
            // Drop old placeholders and expired profiles when a member signs into a new account.
            state.sources.retain(|key, row| {
                row.harness != "claude" || profiles.contains(key) || (confirmed(row) && row.at_threshold)
            });
        });
        if freed || previously_held.into_iter().any(|member| !self.board.is_quota_reserved(member)) {
            self.quota_released();
        }
        view
    }

    fn refresh_quota(&self, harness: &str, requested: Instant, manual: bool) {
        let lock = if harness == "codex" { &self.quota.codex } else { &self.quota.agy };
        let _probe = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = self.board.now();
        {
            let state = self.quota.state();
            if let Some(&(finished, at)) = state.last_poll.get(harness) {
                let reset = state.sources.values().any(|s| {
                    s.harness == harness
                        && s.windows.iter().any(|w| w.resets_at_ms.is_some_and(|reset| reset > at && reset <= now))
                });
                if finished >= requested || (!manual && !reset && now.saturating_sub(at) < POLL) {
                    return;
                }
            }
        }
        let rows = poll(harness, &self.cfg.env, self.quota.clock.as_ref());
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing() {
            return;
        }
        let (_, freed) = self.quota.update(true, |s| s.replace_poll(harness, rows, Instant::now(), self.board.now()));
        if freed {
            self.quota_released();
        }
    }

    fn refresh_claude_quota(&self, scope: &str, requested: Instant) -> Result<(), &'static str> {
        let _probe = self.quota.claude.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let host_profile = || ClaudeLayers::read(&self.cfg.env, None, &[]).profile;
        if self.is_closing() || host_profile().as_deref() != Some(scope) {
            return Err(CANNOT_REFRESH);
        }
        {
            let state = self.quota.state();
            if !state.sources.get(scope).is_some_and(|s| s.can_refresh) {
                return Err(CANNOT_REFRESH);
            }
            if let Some((key, finished, result)) = &state.last_claude_check {
                if key == scope && *finished >= requested {
                    return *result;
                }
            }
        }
        let probe_started_ms = self.board.now();
        let probe = claude_probe(&self.cfg.env, scope, self.quota.clock.clone());
        let sampled = self.sample_claude_sidecars(self.board.now());
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing() || host_profile().as_deref() != Some(scope) {
            return Err(CANNOT_REFRESH);
        }
        let readings = self.live_claude_sidecars(sampled);
        let mut result = Err(CANNOT_REFRESH);
        let (_, freed) = self.quota.update(true, |state| {
            let eligible = state.sources.get(scope).is_some_and(|row| row.can_refresh);
            for (key, reading) in readings {
                state.ingest_claude(key, reading);
            }
            if eligible {
                result = probe
                    .and_then(|outcome| state.apply_claude_probe(scope, outcome, probe_started_ms, self.board.now()));
                state.last_claude_check = Some((scope.into(), Instant::now(), result));
            }
        });
        if freed {
            self.quota_released();
        }
        result
    }

    fn quota_tick(&self, manual: bool, key: Option<&str>) -> Result<QuotaStatusView, &'static str> {
        let requested = Instant::now();
        let members = self.quota_members();
        let view = self.quota_status(&members);
        if let Some(scope) = key {
            let source = view.sources.iter().find(|r| r.scope_key == scope && r.can_refresh).ok_or(CANNOT_REFRESH)?;
            if source.harness == "claude" {
                if !manual {
                    return Err(CANNOT_REFRESH);
                }
                self.refresh_claude_quota(scope, requested)?;
            } else {
                self.refresh_quota(&source.harness, requested, true);
            }
        } else {
            for name in ["codex", "agy"] {
                if members.iter().any(|m| m.harness == name) {
                    self.refresh_quota(name, requested, manual);
                }
            }
        }
        if manual && key.is_none() && !members.iter().any(|m| matches!(m.harness.as_str(), "codex" | "agy")) {
            let _ = self.quota.changed.send(view.clone());
        }
        Ok(self.current_quota())
    }

    pub(crate) async fn monitor_quota(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|done| *done) => break,
                _ = tick.tick() => {}
            }
            let runtime = self.clone();
            let _ = tokio::task::spawn_blocking(move || runtime.quota_tick(false, None)).await;
        }
    }

    pub(crate) fn subscribe_quota(&self) -> broadcast::Receiver<QuotaStatusView> {
        self.quota.changed.subscribe()
    }

    pub(crate) fn current_quota(&self) -> QuotaStatusView {
        self.quota.snapshot(&self.quota.state())
    }

    fn set_quota_threshold(&self, rule: QuotaThresholdRule) -> Result<QuotaStatusView, &'static str> {
        cf_proto::validate_quota_threshold(&rule.scope_key, rule.threshold_pct)?;
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if rule.scope_key.ends_with(":unknown")
            || self.quota.state().sources.get(&rule.scope_key).is_none_or(|r| r.billing_mode == "apiKey")
        {
            return Err("Unknown or unsupported quota scope.");
        }
        let rules = self.board.ledger().quota_threshold_set(&rule).map_err(|_| "Could not save quota settings.")?;
        let (view, freed) = self.quota.update(true, |state| state.rules = rules);
        if freed {
            self.quota_released();
        }
        Ok(view)
    }

    pub(crate) fn quota_request(&self, req: HostRequest) -> HostResponse {
        let result = match req {
            HostRequest::QuotaStatusGet => Ok(self.quota_status(&self.quota_members())),
            HostRequest::QuotaThresholdSet { scope_key, enabled, threshold_pct } => {
                self.set_quota_threshold(QuotaThresholdRule { scope_key, enabled, threshold_pct })
            }
            HostRequest::QuotaRefresh { scope_key } => self.quota_tick(true, scope_key.as_deref()),
            _ => Err("Invalid quota request."),
        };
        match result {
            Ok(view) => HostResponse::QuotaStatus { view },
            Err(message) => HostResponse::Error {
                code: cf_proto::HostErrorCode::InvalidFrame.as_str().into(),
                message: message.into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{block_on, dummy_live_pane, make_runtime_with, member_on, project_of};
    use super::*;
    use cf_base::time::ManualClock;
    use cf_proto::{TaskState, Tier};

    const NOW: u64 = 10_000;

    fn evaluate(source: &mut QuotaSourceView, now: u64) {
        evaluate_windows(source, now, None);
    }

    fn runtime(tmp: &Path) -> Arc<BoardRuntime> {
        make_runtime_with(tmp, Arc::new(ManualClock::at(NOW)), cf_harness::all())
    }
    fn sample(harness: &str, scope: &str, pct: f64) -> QuotaSourceView {
        let mut row = unknown(harness, scope);
        row.observed_at_ms = Some(NOW);
        row.billing_mode = "subscription".into();
        row.windows = vec![QuotaWindowView {
            id: "primary".into(),
            label: "Primary".into(),
            used_pct: pct,
            resets_at_ms: None,
            window_minutes: None,
        }];
        row
    }

    /// Windows calls it `Path`. A probe has the board's own, and no second one beside it.
    #[test]
    fn a_probe_is_given_no_path_but_the_boards_however_it_is_spelled() {
        let env = Env::from_pairs([("Path", "/theirs"), ("PATH", "/usr/bin"), ("PATHEXT", ".EXE"), ("HOME", "/me")]);
        let names: Vec<_> = probe_env(&env).map(|(name, _)| name).collect();
        assert_eq!(names, ["HOME", "PATHEXT"]);
    }

    #[test]
    fn both_boundaries_are_inclusive_only_for_fresh_measured_sources() {
        assert_eq!(capabilities().len(), 7);
        for (harness, bound) in [("claude", 90), ("codex", 80), ("agy", 80)] {
            for delta in [-0.01, 0.0, 0.01] {
                let mut row = sample(harness, "scope", f64::from(bound) + delta);
                assert_eq!(row.threshold.threshold_pct, bound);
                evaluate(&mut row, NOW);
                assert!(!row.at_threshold);
                row.threshold.enabled = true;
                evaluate(&mut row, NOW);
                assert_eq!(row.at_threshold, delta >= 0.0);
                row.billing_mode = "apiKey".into();
                evaluate(&mut row, NOW);
                assert!(!row.at_threshold);
                row.billing_mode = "subscription".into();
                evaluate(&mut row, NOW + TTL);
                assert_eq!(row.freshness, QuotaFreshness::Stale);
                assert!(!row.at_threshold);
            }
        }
        let mut row = sample("claude", DEFAULT, 1.0);
        row.threshold.enabled = true;
        row.windows.push(QuotaWindowView {
            id: "seven_day".into(),
            label: "7 days".into(),
            used_pct: 97.0,
            resets_at_ms: Some(NOW + 1),
            window_minutes: Some(10080),
        });
        evaluate(&mut row, NOW);
        assert!(row.at_threshold);
        assert_eq!(row.used_pct, Some(97.0));
        evaluate(&mut row, NOW + 1);
        assert_eq!(row.freshness, QuotaFreshness::Fresh);
        assert_eq!(row.used_pct, Some(1.0));
        assert!(!row.at_threshold);
    }

    #[tokio::test]
    async fn account_exhaustion_and_retry_are_shared_only_with_the_verified_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let p2 = project_of(&rt, tmp.path(), "two");
        let first = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "claude", Some("opus"));
        let other = member_on(&rt, &p2, "t1", MemberRole::Tester, "claude", Some("sonnet"));
        let mut isolated = member_on(&rt, &p2, "w1", MemberRole::Worker, "claude", None);
        isolated.args.push("--settings=custom".into());
        let refusal = Refusal {
            refused: Kind::Usage,
            said: "You've hit your weekly limit".into(),
            at_ms: Some(NOW),
            resets_at_ms: Some(NOW + TTL * 2),
        };
        rt.quota_refused(PaneKey::own(first.id), &first, QuotaScope::Model("Opus"), &refusal);
        assert!(!rt.board.is_quota_reserved(&other));
        rt.quota_refused(PaneKey::own(first.id), &first, QuotaScope::Account, &refusal);
        assert!(rt.board.is_quota_reserved(&other));
        assert!(rt.board.is_quota_reserved(&first));
        assert!(!rt.board.is_quota_reserved(&isolated));
        let mut source = rt.current_quota().sources.remove(0);
        assert_eq!(source.used_pct, Some(100.0));
        evaluate(&mut source, NOW + TTL);
        assert!(source.at_threshold);
        evaluate(&mut source, NOW + TTL * 2);
        assert!(!source.at_threshold);
        rt.quota_retry_succeeded(other.id);
        assert!(!rt.board.is_quota_reserved(&first));
        rt.quota_refused(PaneKey::own(first.id), &first, QuotaScope::Account, &refusal);
        let mut fresh = sample("claude", DEFAULT, 42.0);
        fresh.observed_at_ms = Some(NOW + 1);
        rt.quota.update(false, |s| s.insert(fresh));
        assert!(!rt.board.is_quota_reserved(&other));
    }

    #[tokio::test]
    async fn owner_release_dispatches_once_across_projects_with_only_eligible_seats() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let ledger = rt.board.ledger();
        rt.quota.update(false, |s| s.insert(sample("claude", DEFAULT, 90.0)));
        let set = |enabled| {
            rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled, threshold_pct: 90 })
                .unwrap()
        };
        assert!(set(true).sources[0].at_threshold);
        let mut cases = vec![];
        for name in ["ready", "also-ready", "paused", "archived", "stopped", "blocked"] {
            let p = project_of(&rt, tmp.path(), name);
            let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "pi", None);
            let task = rt
                .board
                .task_new_routed(
                    &Caller::Member(chief.clone()),
                    &p,
                    "Build",
                    "Build it",
                    MemberRole::Worker,
                    Tier::Standard,
                )
                .unwrap();
            assert_eq!(task.state, TaskState::Lined);
            assert!(rt.view(&p, &Caller::Member(chief)).unwrap().tasks[0].slot_wait.is_none());
            assert!(matches!(
                rt.view(&p, &Caller::Person).unwrap().tasks[0].slot_wait,
                Some(cf_proto::SlotWait::QuotaThreshold { .. })
            ));
            match name {
                "stopped" => ledger.member_set_stopped(worker.id, true).unwrap(),
                "paused" => rt.set_paused(p.id, true),
                "archived" => ledger.project_set_archived(p.id, Some(NOW)).unwrap(),
                "blocked" => {
                    block_on(ledger, PaneKey::own(worker.id));
                }
                _ => {}
            }
            cases.push((name, task.id, worker.id));
        }
        assert!(!set(false).sources[0].at_threshold);
        set(false);
        for (name, task, id) in cases {
            let ready = name.ends_with("ready");
            assert_eq!(ledger.unread_for_member(id).unwrap().len(), usize::from(ready), "{name}");
            assert_eq!(
                ledger.task(task).unwrap().unwrap().state,
                if ready { TaskState::Queued } else { TaskState::Lined },
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn claude_launch_profiles_do_not_share_private_settings_or_api_budgets() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let launch = |name: &str, settings: &str| {
            let mut member = member_on(&rt, &p, name, MemberRole::Worker, "claude", None);
            let cwd = tmp.path().join(name);
            let dir = cwd.join("launch");
            member.args = vec!["--settings".into(), settings.into()];
            let spec = claude_launch(&rt, &member, &cwd);
            let env = Env::from_pairs(spec.env);
            assert_eq!(env.path(STATUS), Some(dir.join("statusline-quota.json")));
            assert_eq!(env.path(FAILURE), Some(dir.join("stop-failure.json")));
            (member, env.text(PROFILE).unwrap_or_default().to_owned())
        };
        let (one, profile) = launch("w1", r#"{"env":{"CLAUDE_CONFIG_DIR":"/private-a"}}"#);
        let (same, _) = launch("w2", r#"{"env":{"CLAUDE_CONFIG_DIR":"/private-a"}}"#);
        let (other, second) = launch("w3", r#"{"env":{"HOME":"/private-b"}}"#);
        let (api, api_profile) =
            launch("w4", r#"{"env":{"CLAUDE_CONFIG_DIR":"/private-a","ANTHROPIC_API_KEY":"private!"}}"#);
        assert!(api_profile.is_empty());
        assert_eq!(rt.quota.state().profiles[&api.id].1, None);
        assert!(claude_scope(&profile) && profile != DEFAULT && second != DEFAULT && profile != second);
        rt.quota.record_confirmed_exhaustion("claude", None, &profile, None, NOW);
        assert!(rt.board.is_quota_reserved(&one));
        assert!(rt.board.is_quota_reserved(&same));
        assert!(!rt.board.is_quota_reserved(&other));
        assert!(!rt.board.is_quota_reserved(&api));
        assert!(!serde_json::to_string(&rt.current_quota()).unwrap().contains("private"));
    }

    #[tokio::test]
    async fn claude_sidecars_are_scoped_to_the_launch_and_the_current_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "test");
        let member = member_on(&rt, &p, "counsel", MemberRole::Counsel, "claude", None);
        let key = PaneKey::own(member.id);
        let mut live = dummy_live_pane("pane", "grant", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        live.started_on.0 = "claude".into();
        live.launched_at_ms = EpochMs::from_raw(1);
        live.launch_dir = tmp.path().into();
        rt.slots().entry(key).or_default().live = Some(live);
        let env = Env::from_pairs([
            (STATUS, tmp.path().join("statusline-quota.json")),
            (FAILURE, tmp.path().join("stop-failure.json")),
        ]);
        let reading = cf_harness::claude::quota::parse_status_line_quota(
            br#"{"rate_limits":{"seven_day":{"used_percentage":93}},"prompt":"private!"}"#,
            NOW,
        )
        .unwrap();
        rt.quota.state().launches.insert(key, Some(DEFAULT.into()));
        save_status_line(&env, reading);
        let view = rt.quota_status(&[member]);
        assert_eq!(view.sources[0].used_pct, Some(93.0));
        assert!(view.sources[0].can_refresh);
        assert_eq!(runtime(tmp.path()).current_quota().sources[0].used_pct, Some(93.0));
        assert!(!serde_json::to_string(&view).unwrap().contains("private!"));
        save_stop_failure(
            &env,
            Refusal {
                refused: Kind::Usage,
                said: "You've hit your account limit".into(),
                at_ms: Some(NOW - 1),
                resets_at_ms: Some(NOW + 40),
            },
        );
        let observed = rt.settled_refusal_of(key, Some(EpochMs::from_raw(1))).unwrap();
        assert_eq!(observed.resets_at_ms, Some(NOW + 40));
        assert!(rt.settled_refusal_of(key, Some(EpochMs::from_raw(NOW))).is_none());
    }

    #[tokio::test]
    async fn repeated_merged_sidecars_cannot_restore_previous_login_or_its_cached_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let project = project_of(&rt, tmp.path(), "one");
        let member = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None);
        let key = PaneKey::own(member.id);
        rt.quota.state().launches.insert(key, Some(DEFAULT.into()));
        let env = Env::from_pairs([(STATUS, tmp.path().join("statusline-quota.json"))]);
        let write = |bytes: &[u8]| {
            save_status_line(&env, cf_harness::claude::quota::parse_status_line_quota(bytes, rt.board.now()).unwrap())
        };
        let ingest = || {
            let reading = claude_reading(tmp.path(), rt.board.now()).unwrap();
            rt.quota.update(false, |state| state.ingest_claude(key, reading)).0.sources.remove(0)
        };
        write(br#"{"rate_limits":{"seven_day":{"used_percentage":99}}}"#);
        ingest();
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();
        assert!(rt.board.is_quota_reserved(&member));
        clock.advance(1);
        rt.quota.update(false, |state| state.clear_claude(DEFAULT, BillingMode::Unknown, "Signed out", rt.board.now()));
        assert!(!rt.board.is_quota_reserved(&member));
        clock.advance(1);
        write(br#"{"rate_limits":{"five_hour":{"used_percentage":10}}}"#);
        assert_eq!(claude_reading(tmp.path(), rt.board.now()).unwrap().0.windows.len(), 2);
        for _ in 0..3 {
            let row = ingest();
            assert_eq!(row.used_pct, Some(10.0));
            assert_eq!(row.windows.len(), 1);
            assert!(!rt.board.is_quota_reserved(&member));
            clock.advance(1);
        }
        let cached = make_runtime_with(tmp.path(), clock, cf_harness::all()).current_quota().sources.remove(0);
        assert_eq!(cached.windows.len(), 1);
        assert_eq!(cached.windows[0].id, "five_hour");
    }

    fn account_event(id: &str, used: f64, status: &str, at: u64) -> ProbeLine {
        let frame = serde_json::json!({"type":"rate_limit_event","rate_limit_info":{
            "rateLimitType":id, "utilization":used, "status":status
        }});
        (frame.to_string(), at)
    }

    #[test]
    fn probe_cutoffs_apply_per_window_even_after_subscription_returns() {
        let mut state = State::default();
        state.clear_claude(DEFAULT, BillingMode::ApiKey, "API key billing", 20);
        state.clear_claude(DEFAULT, BillingMode::Unknown, "Signed out", 18);
        let lines = [account_event("seven_day", 0.99, "allowed", 20), account_event("five_hour", 0.1, "allowed", 21)];
        for _ in 0..2 {
            state.apply_claude_probe(DEFAULT, parse_stream_json_quota(&lines, DEFAULT), 15, 25).unwrap();
            assert_eq!(state.window_times[DEFAULT], WindowTimes::from([("five_hour".into(), 21)]));
        }
    }

    #[test]
    fn delayed_probe_results_cannot_clear_or_confirm_over_newer_live_evidence() {
        let mut state = State::default();
        let mut live = sample("claude", DEFAULT, 30.0);
        live.windows[0].id = "five_hour".into();
        state.insert(live.clone());
        let start = NOW - 10;
        let done = NOW + 100;
        let rejected = [account_event("five_hour", 1.0, "rejected", NOW - 1)];
        for probe in [
            parse_stream_json_quota(&rejected, DEFAULT),
            ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms: None, at_ms: NOW + 1 },
            ClaudeQuotaProbe::Unauthenticated,
            ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, detail: "API key billing" },
        ] {
            state.apply_claude_probe(DEFAULT, probe, start, done).unwrap();
            assert_eq!(state.sources[DEFAULT].windows, live.windows);
            assert_eq!(state.window_times[DEFAULT]["five_hour"], NOW);
        }
        state.confirm("claude", DEFAULT, None, NOW + 10);
        // A later frame for another window was superseded by a live sample.
        // Its timestamp must not be used to recover via the older weekly frame.
        live.observed_at_ms = Some(NOW + 30);
        state.insert_with(live, None, false);
        let lines = [
            account_event("seven_day", 0.2, "allowed", NOW + 10),
            account_event("five_hour", 0.1, "allowed", NOW + 20),
        ];
        state.apply_claude_probe(DEFAULT, parse_stream_json_quota(&lines, DEFAULT), start, done).unwrap();
        assert_eq!(state.window_times[DEFAULT]["seven_day"], NOW + 10);
        assert_eq!(state.window_times[DEFAULT]["confirmed"], NOW + 10);
        let allowed = [account_event("seven_day", 0.25, "allowed", NOW + 31)];
        state.apply_claude_probe(DEFAULT, parse_stream_json_quota(&allowed, DEFAULT), start, done).unwrap();
        assert!(!confirmed(&state.sources[DEFAULT]));
        let rejected = [account_event("five_hour", 1.0, "rejected", NOW + 40)];
        state.apply_claude_probe(DEFAULT, parse_stream_json_quota(&rejected, DEFAULT), start, done).unwrap();
        assert_eq!(state.window_times[DEFAULT]["confirmed"], NOW + 40);
        state.clear_claude(DEFAULT, BillingMode::Unknown, "Signed out", NOW + 50);
        state.apply_claude_probe(DEFAULT, parse_stream_json_quota(&rejected, DEFAULT), start, done).unwrap();
        let refusal = ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms: None, at_ms: NOW + 60 };
        state.apply_claude_probe(DEFAULT, refusal, start, done).unwrap();
        assert!(state.sources[DEFAULT].windows.is_empty());
    }

    #[tokio::test]
    async fn expired_secondary_stale_window_is_broadcast_even_when_max_usage_is_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let reading = cf_harness::claude::quota::parse_status_line_quota(
            br#"{"rate_limits":{"seven_day":{"used_percentage":90,"resets_at":2000},"five_hour":{"used_percentage":20,"resets_at":911}}}"#,
            NOW,
        ).unwrap();
        rt.quota.update(false, |s| s.insert(measured(reading)));
        clock.advance(TTL);
        let before = rt.quota.update(false, |_| {}).0.sources.remove(0);
        assert_eq!((before.freshness, before.used_pct, before.windows.len()), (QuotaFreshness::Stale, Some(90.0), 2));
        let mut changes = rt.subscribe_quota();
        clock.advance(999);
        rt.quota.update(false, |_| {});
        assert!(changes.try_recv().is_err());
        clock.advance(1);
        rt.quota.update(false, |_| {});
        let after = changes.try_recv().unwrap().sources.remove(0);
        assert_eq!((after.freshness, after.used_pct, after.windows.len()), (QuotaFreshness::Stale, Some(90.0), 1));
        assert_eq!(after.windows[0].id, "seven_day");
        rt.quota.update(false, |_| {});
        assert!(changes.try_recv().is_err());
    }

    #[test]
    fn probe_reader_stamps_lines_as_received_and_caps_line_and_total_bytes() {
        #[derive(Debug)]
        struct CountingClock(ManualClock);
        impl cf_base::time::Clock for CountingClock {
            fn now_ms(&self) -> u64 {
                self.0.advance(1);
                self.0.now_ms()
            }
        }
        let clock = CountingClock(ManualClock::at(0));
        let (tx, rx) = mpsc::sync_channel(16);
        read_probe_lines(&b"first\nsecond\n"[..], &clock, &tx).unwrap();
        assert_eq!(rx.recv().unwrap().unwrap(), ("first\n".into(), 1));
        assert_eq!(rx.recv().unwrap().unwrap(), ("second\n".into(), 2));
        let mut line = vec![b'x'; PROBE_LINE_LIMIT + 1];
        assert!(read_probe_lines(line.as_slice(), &clock, &tx).is_err());
        line.truncate(PROBE_LINE_LIMIT);
        line[PROBE_LINE_LIMIT - 1] = b'\n';
        let mut output = line.repeat(PROBE_OUTPUT_LIMIT / PROBE_LINE_LIMIT);
        assert!(read_probe_lines(output.as_slice(), &clock, &tx).is_ok());
        output.push(b'x');
        assert!(read_probe_lines(output.as_slice(), &clock, &tx).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn probe_cleans_up_inherited_pipes_after_exit_or_timeout() {
        for wait in ["", "; wait"] {
            let script = format!("trap '' TERM; /bin/sleep 10 & echo $!{wait}");
            let process = status_shell(&script).unwrap();
            assert!(process.child.stderr.is_none());
            let start = Instant::now();
            let output = probe_output(process, Arc::new(ManualClock::at(NOW)), Duration::from_secs(1));
            if wait.is_empty() {
                let (lines, code) = output.unwrap();
                assert_eq!(code, 0);
                let pid: u32 = lines[0].0.trim().parse().unwrap();
                assert!(cf_process::tree::known(pid).is_none());
            } else {
                assert_eq!(output.unwrap_err(), CHECK_FAILED);
            }
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_probe_reads_settings_file_and_ends_background_job() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("claude.cmd");
        std::fs::write(&script, r#"@echo off
if not "%~8"=="--settings" exit /b 4
copy /y "%~9" "%HOME%\received-settings" >nul || exit /b 5
start "" /b "%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Start-Sleep -Seconds 10"
echo {"type":"result","is_error":false}
"#).unwrap();
        let mut env = Env::from_pairs([("HOME", tmp.path()), ("PATH", tmp.path())]);
        let system = Env::from_process();
        for key in ["SystemRoot", "COMSPEC"] {
            env.set(key, system.os(key).unwrap());
        }
        assert_eq!(crate::found::program(&env, "claude").unwrap(), script);
        let start = Instant::now();
        let result = claude_probe(&env, DEFAULT, Arc::new(ManualClock::at(NOW))).unwrap();
        assert_eq!(result, ClaudeQuotaProbe::NoUsageReported);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(std::fs::read_to_string(tmp.path().join("received-settings")).unwrap(), CLAUDE_QUOTA_PROBE_SETTINGS);
    }

    #[cfg(unix)]
    fn with_claude(tmp: &Path) -> (Arc<BoardRuntime>, Arc<ManualClock>, Member) {
        use std::os::unix::fs::PermissionsExt as _;
        let clock = Arc::new(ManualClock::at(NOW));
        let mut rt = make_runtime_with(tmp, clock.clone(), cf_harness::all());
        let env = &mut Arc::get_mut(&mut rt).unwrap().cfg.env;
        env.set("PATH", tmp);
        env.set("CF4_PRIVATE", "private");
        env.set("CLAUDECODE", "private");
        let path = tmp.join("claude");
        std::fs::write(
            &path,
            r#"#!/bin/sh
echo "$PWD" >> "$HOME/calls"
[ -z "$CF4_PRIVATE$CLAUDECODE" ] || exit 3
[ "$(/bin/ls -A)" = settings.json ] || exit 4
[ "$8" = --settings ] && [ "$9" -ef settings.json ] || exit 6
/bin/cat "$9" > "$HOME/received-settings"
read -r ignored && exit 5
printf '%s\n' "$@" > "$HOME/args"
. "$HOME/probe"
"#,
        )
        .unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = project_of(&rt, tmp, "one");
        let member = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        (rt, clock, member)
    }

    #[cfg(unix)]
    const ALLOWED: &str = r#"
echo '{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"utilization":0.25,"resetsAt":2000},"seven_day":{"utilization":0.5,"resetsAt":5000}},"usageScopes":"private"}}'
echo '{"type":"result","is_error":false,"result":"private"}'
"#;

    #[cfg(unix)]
    const REJECTED: &str = r#"
echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"status":"rejected","resetsAt":20}}}}'
echo '{"type":"result","is_error":true,"result":"private"}'
exit 1
"#;

    #[cfg(unix)]
    fn check_usage(rt: &BoardRuntime) -> QuotaSourceView {
        let reply = rt.quota_request(HostRequest::QuotaRefresh { scope_key: Some(DEFAULT.into()) });
        let HostResponse::QuotaStatus { mut view } = reply else { panic!("refresh failed: {reply:?}") };
        view.sources.remove(0)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_only_runs_for_targeted_checks_and_releases_peers_on_reset_or_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, clock, member) = with_claude(tmp.path());
        let p = project_of(&rt, tmp.path(), "two");
        let peer = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", None);
        let probe = tmp.path().join("probe");
        std::fs::write(&probe, ALLOWED).unwrap();
        let first = rt.quota_tick(false, None).unwrap().sources.remove(0);
        assert!(first.can_refresh);
        assert_eq!(first.detail.as_deref(), Some(CLAUDE_HINT));
        let mut changes = rt.subscribe_quota();
        assert!(matches!(
            rt.quota_request(HostRequest::QuotaRefresh { scope_key: None }),
            HostResponse::QuotaStatus { .. }
        ));
        assert_eq!(changes.try_recv().unwrap().sources[0], first);
        assert_eq!(rt.quota_tick(false, Some(DEFAULT)).unwrap_err(), CANNOT_REFRESH);
        assert!(!tmp.path().join("calls").exists());

        let row = check_usage(&rt);
        assert_eq!(row.used_pct, Some(50.0));
        assert!(row.can_refresh);
        assert_eq!(row.windows.len(), 2);
        let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
        let settings = Path::new(args.lines().nth(8).unwrap());
        assert_eq!(settings.file_name().unwrap(), "settings.json");
        assert_eq!(args.lines().collect::<Vec<_>>(), claude_quota_probe_args(settings));
        assert_eq!(std::fs::read_to_string(tmp.path().join("received-settings")).unwrap(), CLAUDE_QUOTA_PROBE_SETTINGS);
        assert!(!args.contains(CLAUDE_QUOTA_PROBE_SETTINGS));
        let calls = std::fs::read_to_string(tmp.path().join("calls")).unwrap();
        assert!(calls.trim().contains("cf4-claude-quota-"));
        assert!(!Path::new(calls.trim()).exists());
        assert!(!rt.board.is_quota_reserved(&member));

        clock.advance(1);
        std::fs::write(&probe, REJECTED).unwrap();
        let row = check_usage(&rt);
        assert_eq!((row.used_pct, row.next_reset_ms), (Some(100.0), Some(20000)));
        assert!(confirmed(&row) && rt.board.is_quota_reserved(&member) && rt.board.is_quota_reserved(&peer));
        clock.advance(1);
        std::fs::write(&probe, ALLOWED).unwrap();
        assert!(!confirmed(&check_usage(&rt)));
        assert!(!rt.board.is_quota_reserved(&peer));
        clock.advance(1);
        std::fs::write(&probe, REJECTED).unwrap();
        assert!(confirmed(&check_usage(&rt)));
        clock.advance(20000 - rt.board.now() - 1);
        assert!(rt.board.is_quota_reserved(&peer));
        clock.advance(1);
        assert!(!rt.board.is_quota_reserved(&peer));
        let row = rt.quota_tick(false, None).unwrap().sources.remove(0);
        assert_eq!(row.used_pct, Some(50.0));
        assert_eq!(std::fs::read_to_string(tmp.path().join("calls")).unwrap().lines().count(), 4);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_rejects_custom_profiles_and_discards_results_when_host_profile_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, _, member) = with_claude(tmp.path());
        let settings = r#"{"env":{"CLAUDE_CONFIG_DIR":"/private-profile"}}"#;
        rt.board
            .ledger()
            .member_change(member.id, "claude", None, None, None, &["--settings".into(), settings.into()])
            .unwrap();
        let row = rt.quota_tick(false, None).unwrap().sources.remove(0);
        assert_ne!(row.scope_key, DEFAULT);
        assert!(!row.can_refresh);
        assert_eq!(row.detail.as_deref(), Some(NO_MEASUREMENT));
        assert_eq!(rt.quota_tick(true, Some(&row.scope_key)).unwrap_err(), CANNOT_REFRESH);
        assert!(!tmp.path().join("calls").exists());

        rt.board.ledger().member_change(member.id, "claude", None, None, None, &[]).unwrap();
        std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        std::fs::write(
            tmp.path().join("probe"),
            format!(
                r#"echo '{settings}' > "$HOME/.claude/settings.json"
{ALLOWED}"#
            ),
        )
        .unwrap();
        assert_eq!(rt.quota_tick(true, Some(DEFAULT)).unwrap_err(), CANNOT_REFRESH);
        assert!(rt.current_quota().sources[0].windows.is_empty());
        let changed = rt.quota_tick(false, None).unwrap().sources.remove(0);
        assert_eq!(changed.scope_key, row.scope_key);
        assert!(changed.can_refresh);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_coalesces_checks_and_keeps_measurements_on_failure_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, clock, member) = with_claude(tmp.path());
        let probe = tmp.path().join("probe");
        std::fs::write(&probe, REJECTED).unwrap();
        rt.quota_tick(false, None).unwrap();
        let requested = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| rt.refresh_claude_quota(DEFAULT, requested).unwrap());
            }
        });
        assert_eq!(std::fs::read_to_string(tmp.path().join("calls")).unwrap().lines().count(), 1);
        let prior = rt.current_quota().sources.remove(0);
        for (script, message) in [
            (
                r#"echo '{"type":"result","is_error":false,"result":"private"}'"#,
                "Claude Code did not report usage windows.",
            ),
            ("echo private >&2; exit 1", CHECK_FAILED),
        ] {
            clock.advance(1);
            std::fs::write(&probe, script).unwrap();
            assert_eq!(rt.quota_tick(true, Some(DEFAULT)).unwrap_err(), message);
            assert_eq!(rt.current_quota().sources[0], prior);
            assert!(rt.board.is_quota_reserved(&member));
        }
        for (script, detail) in [
            (r#"echo '{"type":"result","is_error":true,"api_error":"authentication_failed"}'; exit 1"#, "Signed out"),
            (r#"echo '{"type":"system","subtype":"init","apiKeySource":"project"}'"#, "API key billing"),
        ] {
            clock.advance(1);
            std::fs::write(&probe, REJECTED).unwrap();
            assert!(confirmed(&check_usage(&rt)));
            clock.advance(1);
            std::fs::write(&probe, script).unwrap();
            let row = check_usage(&rt);
            assert_eq!(row.detail.as_deref(), Some(detail));
            assert_eq!(row.status, QuotaReadingStatus::Unknown);
            assert!(row.windows.is_empty());
            assert!(!rt.board.is_quota_reserved(&member));
            assert!(runtime(tmp.path()).current_quota().sources.is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_cache_keeps_original_window_times_and_never_restores_a_confirmation() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let (rt, clock, _) = with_claude(tmp.path());
        let probe = tmp.path().join("probe");
        std::fs::write(&probe, ALLOWED).unwrap();
        check_usage(&rt);
        clock.advance(1000);
        std::fs::write(&probe, REJECTED.replace("20", "2000")).unwrap();
        assert!(confirmed(&check_usage(&rt)));
        let path = tmp.path().join("claude-quota-cache.json");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let cache = std::fs::read_to_string(path).unwrap();
        assert!(cache.len() as u64 <= SIDECAR_LIMIT && !cache.contains("confirmed") && !cache.contains("private"));
        drop(rt);
        let reload = || make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let fresh = reload().current_quota().sources.remove(0);
        assert_eq!(fresh.freshness, QuotaFreshness::Fresh);
        assert_eq!(fresh.windows.len(), 2);
        assert!(!confirmed(&fresh) && !fresh.at_threshold);
        clock.advance(TTL - 1000);
        let mixed = reload().current_quota().sources.remove(0);
        assert_eq!(mixed.windows.len(), 1);
        assert_eq!(mixed.windows[0].id, "five_hour");
        clock.advance(1000);
        let rt = reload();
        let stale = rt
            .set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap()
            .sources
            .remove(0);
        assert_eq!(
            (stale.freshness, stale.used_pct, stale.next_reset_ms),
            (QuotaFreshness::Stale, Some(100.0), Some(2000000))
        );
        assert!(!stale.at_threshold);
        clock.advance(2000000 - rt.board.now());
        let remaining = rt.current_quota().sources.remove(0);
        assert_eq!(remaining.windows.len(), 1);
        assert_eq!(remaining.used_pct, Some(50.0));
        assert_eq!(remaining.observed_at_ms, Some(NOW));
        clock.advance(5000000 - rt.board.now());
        let expired = rt.current_quota().sources.remove(0);
        assert!(expired.windows.is_empty() && expired.used_pct.is_none() && expired.next_reset_ms.is_none());
        assert!(reload().current_quota().sources.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quota_ipc_only_the_person_can_get_set_refresh_or_subscribe() {
        use crate::server::{serve_client_for_test, CallerPrincipal};
        use crate::{HelloOptions, HostSession};
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let project = project_of(&rt, tmp.path(), "one");
        member_on(&rt, &project, "chief", MemberRole::Chief, "claude", None);
        let socket = tmp.path().join("sock");
        let mut listener = crate::wire::Listener::bind(&socket).unwrap();
        let mut opts = HelloOptions::local("test");
        opts.subscribe_events = true;
        let client = tokio::spawn(HostSession::connect_local(socket, opts));
        let (stream, pid) = listener.accept().await.unwrap();
        let server = tokio::spawn(serve_client_for_test(
            stream,
            CallerPrincipal::LocalPeer { pid },
            Some(rt.clone()),
            rt.desktop.clone(),
            "host",
            "boot",
        ));
        let (client, _) = client.await.unwrap().unwrap();
        let get = HostRequest::QuotaStatusGet;
        let set = HostRequest::QuotaThresholdSet { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 };
        let refresh = HostRequest::QuotaRefresh { scope_key: None };
        let mut events = client.subscribe();
        for req in [get.clone(), set.clone(), refresh.clone()] {
            assert!(crate::server::persons_alone(&req));
            let HostResponse::QuotaStatus { view } = client.request(req).await.unwrap() else { panic!() };
            assert_eq!(view.sources.len(), 1);
        }
        let next = async {
            while let Ok(event) = events.recv().await {
                if matches!(event,cf_proto::HostEvent::QuotaChanged{view} if view.sources[0].threshold.enabled) {
                    return;
                }
            }
            panic!()
        };
        tokio::time::timeout(Duration::from_secs(2), next).await.unwrap();
        assert_eq!(rt.board.ledger().quota_thresholds().unwrap().len(), 1);
        let invalid = HostRequest::QuotaThresholdSet { scope_key: "private!".into(), enabled: true, threshold_pct: 90 };
        assert!(matches!(client.request(invalid).await.unwrap(), HostResponse::Error { .. }));
        assert_eq!(rt.board.ledger().quota_thresholds().unwrap().len(), 1);
        while events.try_recv().is_ok() {}
        let _ = client
            .request(HostRequest::Board {
                member: Some("invalid".into()),
                project: None,
                session: None,
                op_id: None,
                call: BoardCall::Inbox,
            })
            .await
            .unwrap();
        for req in [get, set, refresh] {
            assert!(matches!(client.request(req).await.unwrap(),HostResponse::Error{code,..} if code == "not-allowed"));
        }
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: false, threshold_pct: 90 })
            .unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), events.recv()).await.is_err());
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_refreshes_and_post_reset_ticks_coalesce_per_host() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let mut rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        Arc::get_mut(&mut rt).unwrap().cfg.env.set("PATH", tmp.path());
        let agy = tmp.path().join("agy");
        std::fs::write(&agy,r#"#!/bin/sh
echo read >> "$HOME/polls"
echo '{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","remaining_fraction":0.2,"reset_time":"1970-01-01T00:00:11Z"}]}]}}}'
"#).unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        let count = || std::fs::read_to_string(tmp.path().join("polls")).unwrap().lines().count();
        let p = project_of(&rt, tmp.path(), "one");
        let second = project_of(&rt, tmp.path(), "two");
        let member = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "agy", Some("gemini"));
        let other = member_on(&rt, &second, "counsel2", MemberRole::Counsel, "agy", Some("opus"));
        let requested = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| rt.refresh_quota("agy", requested, true));
            }
        });
        assert_eq!(count(), 1);
        let rule = QuotaThresholdRule { scope_key: "agy:gemini".into(), enabled: true, threshold_pct: 80 };
        rt.set_quota_threshold(rule).unwrap();
        assert!(rt.board.is_quota_reserved(&member));
        assert!(!rt.board.is_quota_reserved(&other));
        rt.quota_tick(false, None).unwrap();
        assert_eq!(count(), 1);
        clock.advance(1000);
        assert!(!rt.board.is_quota_reserved(&member));
        rt.quota_tick(false, None).unwrap();
        rt.quota_tick(false, None).unwrap();
        assert_eq!(count(), 2);
        clock.advance(POLL);
        rt.quota_tick(false, None).unwrap();
        assert_eq!(count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn official_probes_use_only_the_scratch_programs_and_never_expose_raw_replies() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("HOME", tmp.path()), ("PATH", tmp.path())]);
        let clock = ManualClock::at(NOW);
        let install = |name: &str, script: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        install(
            "codex",
            r#"
[ "$1" = app-server ] || exit 1
read -r init
echo '{"id":1,"result":{}}'
read -r ready
read -r account
echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"private@example.com"}}}'
read -r limits
echo '{"id":3,"result":{"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":81}},"spark":{"primary":{"usedPercent":45}}}}}'
"#,
        );
        let rows = poll("codex", &env, &clock).rows;
        assert_eq!(rows.len(), 2);
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
        let mut state = State::default();
        for row in rows {
            state.insert(row);
        }
        assert_eq!(state.source_for("codex", Some("spark"), "").unwrap().windows[0].used_pct, 45.0);
        assert_eq!(state.source_for("codex", None, "").unwrap().windows[0].used_pct, 81.0);
        install(
            "codex",
            r#"
read -r init
echo '{"id":1,"result":{}}'
read -r ready
read -r account
echo '{"id":2,"result":{"account":{"type":"apiKey","key":"private!"}}}'
"#,
        );
        let row = poll("codex", &env, &clock).rows.remove(0);
        assert_eq!(row.billing_mode, "apiKey");
        assert!(row.can_refresh && row.used_pct.is_none() && !row.at_threshold);
        install(
            "agy",
            r#"[ "$*" = "usage --json" ] || exit 1
echo '{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","remaining_fraction":0.2},{"bucket_id":"3p-weekly","remaining_fraction":0.1}]}]}}}'"#,
        );
        for row in poll("agy", &env, &clock).rows {
            state.insert(row);
        }
        assert_eq!(state.source_for("agy", Some("gemini"), "").unwrap().scope_key, "agy:gemini");
        assert_eq!(state.source_for("agy", Some("opus"), "").unwrap().scope_key, "agy:3p");
        assert!(state.source_for("agy", None, "").is_none());
        for name in ["agy", "codex"] {
            install(name, "echo 'private!' >&2; exit 1");
            let row = poll(name, &env, &clock).rows.remove(0);
            assert_eq!(row.status, QuotaReadingStatus::Unknown);
            assert_eq!(row.used_pct, None);
            assert!(!serde_json::to_string(&row).unwrap().contains("private!"));
        }
    }
    #[tokio::test]
    async fn r1_codex_refusal_on_measured_scope_reserves_sibling() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let p2 = project_of(&rt, tmp.path(), "two");
        let first = member_on(&rt, &p, "counsel", MemberRole::Counsel, "codex", None);
        let other = member_on(&rt, &p2, "w1", MemberRole::Worker, "codex", None);
        rt.quota.update(false, |s| s.insert(sample("codex", "codex:sub:0123456789abcdef", 97.0)));
        let refusal = cf_harness::Codex
            .record_refusal(include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl"))
            .unwrap();
        let scope = rt.refused(PaneKey::own(first.id), &refusal, rt.wall_now()).scope;
        assert_eq!(refusal.refused, Kind::Usage);
        rt.quota_refused(PaneKey::own(first.id), &first, scope, &refusal);
        assert!(
            rt.board.is_quota_reserved(&other),
            "scope {scope:?}, reset {:?}, snapshot {:?}",
            refusal.resets_at_ms,
            rt.current_quota().sources
        );
    }
    #[test]
    fn r1_already_reset_is_stale() {
        let mut row = sample("claude", DEFAULT, 99.0);
        row.windows[0].resets_at_ms = Some(NOW - 1);
        row.threshold.enabled = true;
        evaluate(&mut row, NOW);
        assert_eq!(row.freshness, QuotaFreshness::Stale);
        assert!(!row.at_threshold, "already expired window was classified as {:?}", row.freshness);
    }
    #[test]
    fn r1_reset_does_not_release_weekly() {
        let mut row = sample("claude", DEFAULT, 99.0);
        row.windows[0].resets_at_ms = Some(NOW + 100);
        row.threshold.enabled = true;
        row.windows.push(QuotaWindowView {
            id: "seven_day".into(),
            label: "Week".into(),
            used_pct: 96.0,
            resets_at_ms: Some(NOW + 86400000),
            window_minutes: Some(10080),
        });
        evaluate(&mut row, NOW);
        assert!(row.at_threshold);
        evaluate(&mut row, NOW + 100);
        assert_eq!(row.used_pct, Some(96.0));
        assert_eq!(row.freshness, QuotaFreshness::Fresh);
        assert!(row.at_threshold, "lost active 96% weekly reservation when 99% shorter window expired");
    }
    #[test]
    fn r1_agy_exact_zero_only() {
        let probe = cf_harness::Agy.quota_reset_probe().unwrap();
        let sample = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","remaining_fraction":0.000001,"reset_time":"2026-12-08T11:00:00Z"}]}]}}}"#;
        assert_eq!((probe.parse)(sample, Some("gemini-3"), NOW), None);
    }
    #[test]
    fn r1_agy_expired_reset_does_not_rearm() {
        let sample = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","reset_time":"1970-01-01T00:00:09Z"}]}]}}}"#;
        let mut row = measured(cf_harness::agy::usage::parse_usage_snapshot(sample, NOW).unwrap().remove(0));
        row.threshold.enabled = true;
        evaluate(&mut row, NOW);
        assert!(!row.at_threshold, "expired bucket rearmed {:?}", row.windows);
    }
    #[tokio::test]
    async fn r1_claude_api_key_helper_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let first = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let mut other = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", None);
        other.args = vec!["--settings".into(), r#"{"apiKeyHelper":"/usr/bin/true"}"#.into()];
        claude_launch(&rt, &other, tmp.path());
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, None, NOW);
        assert!(rt.board.is_quota_reserved(&first));
        assert!(!rt.board.is_quota_reserved(&other), "apiKeyHelper shares default");
    }
    #[tokio::test]
    async fn r1_no_saving_placeholder_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let row = rt.quota_status(&[m]).sources.remove(0);
        assert!(rt
            .set_quota_threshold(QuotaThresholdRule { scope_key: row.scope_key, enabled: true, threshold_pct: 80 })
            .is_err());
        let mut api = sample("codex", "codex:api", 99.0);
        api.billing_mode = "apiKey".into();
        rt.quota.update(false, |state| state.insert(api));
        assert!(rt
            .set_quota_threshold(QuotaThresholdRule { scope_key: "codex:api".into(), enabled: true, threshold_pct: 80 })
            .is_err());
        assert!(rt.board.ledger().quota_thresholds().unwrap().is_empty());
    }
    #[cfg(unix)]
    #[test]
    fn r1_statusline_grandchild_reaped() {
        let mut out = Vec::new();
        forward_status_line("/bin/sleep 8 & echo $!", Vec::new(), &mut out);
        let pid = String::from_utf8(out).unwrap().trim().parse::<u32>().unwrap();
        let live = cf_process::tree::known(pid).is_some();
        if live {
            let _ = cf_process::Program::new("/bin/kill").args(["-TERM", &pid.to_string()]).output();
        }
        assert!(!live, "child {pid} survived wrapper timeout");
    }
    #[tokio::test]
    async fn r2_oss_is_local_not_chatgpt() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let mut m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        m.args = vec!["--oss".into(), "--local-provider".into(), "ollama".into()];
        let scope = "codex:sub:0123456789abcdef";
        rt.quota.update(false, |s| s.insert(sample("codex", scope, 90.0)));
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: scope.into(), enabled: true, threshold_pct: 80 })
            .unwrap();
        assert!(!rt.board.is_quota_reserved(&m), "ChatGPT limits applied to local ollama");
    }
    #[test]
    fn r2_agy_decimal_at_boundary() {
        let sample = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","remaining_fraction":0.8}]}]}}}"#;
        let mut row = measured(cf_harness::agy::usage::parse_usage_snapshot(sample, NOW).unwrap().remove(0));
        row.threshold.enabled = true;
        row.threshold.threshold_pct = 20;
        evaluate(&mut row, NOW);
        assert!(row.at_threshold, "20% equality missed, used {:?}", row.used_pct);
    }
    #[tokio::test]
    async fn r2_credential_source_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let scope = "codex:sub:0123456789abcdef";
        rt.quota.update(false, |s| s.insert(sample("codex", scope, 90.0)));
        rt.quota.record_confirmed_exhaustion("codex", None, DEFAULT, Some(NOW + 7_200_000), NOW + 1);
        let apply =
            |probe| rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(probe), Instant::now(), NOW + 2));
        for failure in [None, Some(CodexQuotaProbe::Unknown)] {
            apply(failure);
            assert!(rt.board.is_quota_reserved(&m));
        }
        for changed in [
            CodexQuotaProbe::NonSubscription { billing_mode: BillingMode::Unknown, detail: "Cloud provider billing" },
            CodexQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, detail: "API key" },
            CodexQuotaProbe::Unauthenticated,
        ] {
            apply(Some(changed));
            assert!(!rt.board.is_quota_reserved(&m), "ChatGPT hold carried over to a different account");
            rt.quota.update(false, |s| s.insert(sample("codex", scope, 90.0)));
            rt.quota.record_confirmed_exhaustion("codex", None, DEFAULT, Some(NOW + 7_200_000), NOW + 1);
            assert!(rt.board.is_quota_reserved(&m));
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn r2_agy_usage_before_monitor() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let mut rt = runtime(tmp.path());
        Arc::get_mut(&mut rt).unwrap().cfg.env.set("PATH", tmp.path());
        let agy = tmp.path().join("agy");
        std::fs::write(&agy,r#"#!/bin/sh
echo read >> "$HOME/polls"
echo '{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"bucket_id":"gemini-5h","remaining_fraction":0.0,"reset_time":"1970-01-01T00:01:00Z"},{"bucket_id":"3p-weekly","reset_time":"1970-01-01T00:02:00Z"}]}]}}}'
"#).unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        let p = project_of(&rt, tmp.path(), "one");
        let first = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "agy", Some("gemini-3"));
        let peer = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", Some("gemini-3"));
        let reason =
            rt.settled_failure_of(PaneKey::own(first.id), None, Some("Individual quota reached.")).unwrap().0.unwrap();
        assert_eq!(reason.resets_at_ms, Some(60000));
        rt.quota_refused(
            PaneKey::own(first.id),
            &first,
            rt.refused(PaneKey::own(first.id), &reason, rt.wall_now()).scope,
            &reason,
        );
        assert!(rt.board.is_quota_reserved(&peer), "verified usage probe data lost before first poll");
        let third = member_on(&rt, &p, "w2", MemberRole::Worker, "agy", Some("opus"));
        let unknown = member_on(&rt, &p, "w3", MemberRole::Worker, "agy", Some("future-family"));
        assert!(!rt.board.is_quota_reserved(&third));
        assert!(!rt.board.is_quota_reserved(&unknown));
        rt.quota_tick(false, None).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("polls")).unwrap(), "read\n");
        rt.quota_retry_succeeded(first.id);
        let mut switched = reason.clone();
        switched.resets_at_ms = None;
        let key = PaneKey::own(first.id);
        let transcript = include_str!("../../cf-harness/tests/fixtures/records/agy.jsonl");
        rt.observe_quota(key, &cf_harness::Agy, Some(transcript), &first, &mut switched);
        assert_eq!(switched.resets_at_ms, Some(120000));
        rt.quota_refused(key, &first, QuotaScope::Bucket, &switched);
        assert!(rt.board.is_quota_reserved(&third));
        assert!(!rt.board.is_quota_reserved(&peer));
        rt.quota_retry_succeeded(first.id);
        assert!(!rt.board.is_quota_reserved(&third));
        let unknown_key = PaneKey::own(unknown.id);
        let refusal = rt.settled_failure_of(unknown_key, None, Some("Individual quota reached.")).unwrap().0.unwrap();
        assert_eq!(refusal.resets_at_ms, None);
        rt.quota_refused(unknown_key, &unknown, QuotaScope::Bucket, &refusal);
        assert!(!rt.board.is_quota_reserved(&third) && !rt.board.is_quota_reserved(&peer));
    }
    #[tokio::test]
    async fn r2_claude_status_from_another_profile_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let other = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", None);
        rt.quota_status(std::slice::from_ref(&other));
        let a = "claude:sub:aaaaaaaaaaaaaaaa";
        rt.quota.update(false, |s| {
            s.launches.insert(PaneKey::own(m.id), Some(a.into()));
            s.ingest_claude(PaneKey::own(m.id), (sample("claude", DEFAULT, 95.0), WindowTimes::new()));
        });
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();
        assert!(!rt.board.is_quota_reserved(&other), "status from custom scope accepted on default");
        assert_eq!(rt.quota.state().launches[&PaneKey::own(m.id)].as_deref(), Some(a));
    }

    #[tokio::test]
    async fn malformed_quota_rules_disable_only_thresholds_and_stay_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&db).unwrap());
        let conn = rusqlite::Connection::open(&db).unwrap();
        for raw in [
            "broken",
            r#"[{"scopeKey":"claude:sub:default","enabled":true,"thresholdPct":90},{"scopeKey":"claude:sub:default","enabled":true,"thresholdPct":80}]"#,
        ] {
            conn.execute("INSERT OR REPLACE INTO app_settings VALUES ('quota_thresholds', ?1)", [raw]).unwrap();
            let (rt, _) = super::super::tests::file_runtime_at(tmp.path(), Arc::new(ManualClock::at(NOW)));
            rt.quota.update(false, |state| state.insert(sample("claude", DEFAULT, 99.0)));
            assert!(!rt.current_quota().sources[0].at_threshold);
            assert!(rt
                .set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
                .is_err());
            let saved: String = conn
                .query_row("SELECT value FROM app_settings WHERE key='quota_thresholds'", [], |row| row.get(0))
                .unwrap();
            assert_eq!(saved, raw);
        }
    }

    #[tokio::test]
    async fn codex_specific_and_unresolved_models_reserve_only_the_bucket_they_use() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let default = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let spark = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", Some("gpt-5.3-codex-spark"));
        let unresolved = member_on(&rt, &p, "w3", MemberRole::Worker, "codex", Some("new-model"));
        let primary = "codex:sub:0123456789abcdef";
        rt.quota.update(false, |state| {
            state.insert(sample("codex", primary, 91.0));
            state.insert(sample("codex", &format!("{primary}:codex-spark"), 52.0));
        });
        let threshold = |enabled| {
            rt.set_quota_threshold(QuotaThresholdRule { scope_key: primary.into(), enabled, threshold_pct: 80 })
                .unwrap()
        };
        threshold(true);
        assert!(rt.board.is_quota_reserved(&default) && rt.board.is_quota_reserved(&unresolved));
        assert!(!rt.board.is_quota_reserved(&spark));
        threshold(false);
        let refusal = Refusal { refused: Kind::Usage, at_ms: Some(NOW), resets_at_ms: None, said: String::new() };
        for args in [
            vec!["--oss"],
            vec!["--local-provider=ollama"],
            vec!["-p", "work"],
            vec!["--profile=user"],
            vec!["-c", "model_provider='third'"],
            vec!["--config=base_url='private'"],
            vec!["--provider", "other"],
        ] {
            let mut custom = default.clone();
            custom.args = args.into_iter().map(String::from).collect();
            rt.quota_refused(PaneKey::own(custom.id), &custom, QuotaScope::Bucket, &refusal);
            assert!(!rt.board.is_quota_reserved(&default));
        }
        rt.quota_refused(PaneKey::own(unresolved.id), &unresolved, QuotaScope::Bucket, &refusal);
        assert!(rt.board.is_quota_reserved(&default));
        assert!(!rt.board.is_quota_reserved(&spark));
        rt.quota.update(false, |state| state.replace_poll("codex", Poll::missing("codex"), Instant::now(), NOW));
        assert!(rt.board.is_quota_reserved(&default));
        assert!(!rt.board.is_quota_reserved(&spark));
        rt.quota_refused(PaneKey::own(spark.id), &spark, QuotaScope::Bucket, &refusal);
        assert!(rt.board.is_quota_reserved(&spark));
        rt.quota_retry_succeeded(spark.id);
        assert!(rt.board.is_quota_reserved(&default));
        assert!(!rt.board.is_quota_reserved(&spark));
        for key in ["OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_HOME"] {
            let service =
                QuotaService::new(&Env::from_pairs([(key, "custom")]), Arc::new(ManualClock::at(NOW)), vec![], None);
            assert_eq!(service.profile(&service.state(), &default), None);
        }
    }

    #[tokio::test]
    async fn weekly_measurement_survives_short_confirmation_until_original_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let member = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let mut row = sample("claude", DEFAULT, 96.0);
        row.windows[0].resets_at_ms = Some(NOW + 2 * TTL);
        row.threshold.enabled = true;
        rt.quota.update(false, |state| state.insert(row));
        clock.advance(10);
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, Some(NOW + 100), NOW + 10);
        clock.advance(90);
        assert!(rt.board.is_quota_reserved(&member));
        let (view, freed) = rt.quota.update(false, |_| {});
        assert!(!freed);
        assert_eq!(view.sources[0].used_pct, Some(96.0));
        clock.advance(TTL - 100);
        assert!(!rt.board.is_quota_reserved(&member));
        assert!(rt.quota.update(false, |_| {}).1);
        assert!(!rt.quota.update(false, |_| {}).1);
    }

    fn claude_launch(rt: &BoardRuntime, member: &Member, cwd: &Path) -> cf_harness::LaunchSpec {
        let dir = cwd.join("launch");
        let layers = ClaudeLayers::read(&rt.cfg.env, Some(cwd), &member.args);
        let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
        let own = OwnRead::of(
            cf_harness::Claude.own_settings(&folders.host_env(), &member.args).map(|p| cwd.join(p)).as_deref(),
        );
        let mut spec = cf_harness::Claude.launch(&MemberLaunch {
            conversation: None,
            model: None,
            effort: None,
            args: &member.args,
            cwd,
            launch_dir: &dir,
            cf4: &rt.cfg.cf4,
            agent_env: &[],
            mcp: None,
            role_brief: "",
            board_only_ask: false,
            own_settings: own.as_own(),
            global_settings: layers.status.as_own(),
            via_batch_shim: false,
            pre_turn: false,
            native_memory_enabled: false,
            role_boot: None,
            waiting: None,
        });
        let profile = rt.configure_claude_quota(&mut spec, &dir, layers);
        rt.quota.register_launch(PaneKey::own(member.id), member, &own, profile);
        spec
    }

    #[tokio::test]
    async fn claude_user_project_local_and_explicit_settings_preserve_status_line_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let mut member = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let cwd = Path::new(&p.dir);
        let settings =
            |name: &str| serde_json::json!({"statusLine":{"type":"command","command":name,"padding":2}}).to_string();
        let check = |m: &Member, expected: Option<&str>| {
            let spec = claude_launch(&rt, m, cwd);
            let env = Env::from_pairs(spec.env);
            assert_eq!(env.text(cf_harness::claude::USER_STATUSLINE_CMD), expected);
            let file = spec.files.iter().find(|f| f.path == cwd.join("launch/settings.json")).unwrap();
            let generated: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
            if expected.is_some() {
                assert!(generated["statusLine"]["command"].as_str().unwrap().contains("session-role --status-line"));
                assert_eq!(generated["statusLine"]["padding"], 2);
            } else {
                assert!(generated.get("statusLine").is_none());
            }
        };
        let local = cwd.join(".claude/settings.local.json");
        for (file, cmd) in [
            (tmp.path().join(".claude/settings.json"), "user"),
            (cwd.join(".claude/settings.json"), "project"),
            (local.clone(), "local"),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, settings(cmd)).unwrap();
            check(&member, Some(cmd));
        }
        for unsupported in
            ["invalid", r#"{"statusLine":{"type":"unknown"}}"#, r#"{"statusLine":{"type":"command","args":[]}}"#]
        {
            std::fs::write(&local, unsupported).unwrap();
            check(&member, None);
        }
        std::fs::write(&local, settings("local")).unwrap();
        member.args = vec!["--settings".into(), settings("inline")];
        check(&member, Some("inline"));
        std::fs::write(cwd.join("my.json"), settings("file")).unwrap();
        member.args = vec!["--settings=my.json".into()];
        check(&member, Some("file"));
    }

    #[tokio::test]
    async fn claude_alternate_auth_in_any_layer_excludes_the_member_from_reservations() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let mut member = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let cwd = Path::new(&p.dir);
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, None, NOW);
        assert!(rt.board.is_quota_reserved(&member));
        for (file, key) in [
            (tmp.path().join(".claude/settings.json"), "apiKeyHelper"),
            (cwd.join(".claude/settings.json"), "awsAuthRefresh"),
            (cwd.join(".claude/settings.local.json"), "awsCredentialExport"),
            (cwd.join("explicit.json"), "gcpAuthRefresh"),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, serde_json::json!({key:"private"}).to_string()).unwrap();
            if key == "gcpAuthRefresh" {
                member.args = vec!["--settings".into(), "explicit.json".into()];
            }
            rt.quota.state().profiles.remove(&member.id);
            rt.quota.project_profile(&rt.cfg.env, &p);
            assert!(!rt.board.is_quota_reserved(&member), "{key} before launch");
            claude_launch(&rt, &member, cwd);
            assert_eq!(rt.quota.state().profiles[&member.id].1, None, "{key}");
            assert!(!rt.board.is_quota_reserved(&member), "{key} after launch");
            std::fs::remove_file(file).unwrap();
        }
        for key in CLAUDE_AUTH {
            member.args = vec!["--settings".into(), serde_json::json!({"env":{key:"private"}}).to_string()];
            claude_launch(&rt, &member, cwd);
            assert_eq!(rt.quota.state().profiles[&member.id].1, None, "{key}");
        }
        let custom = tmp.path().join("custom");
        std::fs::create_dir_all(&custom).unwrap();
        let env = Env::from_pairs([("HOME", tmp.path()), ("CLAUDE_CONFIG_DIR", &custom)]);
        std::fs::write(custom.join("settings.json"), r#"{"env":{"CLAUDE_CODE_USE_FOUNDRY":"1"}}"#).unwrap();
        assert_eq!(ClaudeLayers::read(&env, Some(cwd), &[]).profile, None);
    }

    #[cfg(unix)]
    #[test]
    fn status_line_timeout_and_broken_output_end_the_whole_group() {
        struct Broken(Vec<u8>);
        impl Write for Broken {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0.extend_from_slice(data);
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cmd = "trap '' TERM; /bin/sleep 8 & echo $!; wait";
        for broken in [true, false] {
            let now = Instant::now();
            let mut out = Broken(Vec::new());
            if broken {
                forward_status_line(cmd, Vec::new(), &mut out);
            } else {
                forward_status_line(cmd, vec![0; 128 * 1024], &mut out.0);
            }
            let pid = String::from_utf8(out.0).unwrap().trim().parse::<u32>().unwrap();
            assert!(cf_process::tree::known(pid).is_none());
            assert!(now.elapsed() < Duration::from_secs(if broken { 2 } else { 5 }));
        }
    }

    #[cfg(windows)]
    #[test]
    fn status_line_uses_cmd_syntax_on_windows() {
        let mut output = Vec::new();
        forward_status_line("echo %COMSPEC%", Vec::new(), &mut output);
        assert!(String::from_utf8(output).unwrap().trim().to_ascii_lowercase().ends_with("cmd.exe"));
    }
    const R3_PRIMARY: &str = "codex:sub:0123456789abcdef";

    #[tokio::test]
    async fn r3_codex_switch_from_primary_to_spark() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "codex", Some("gpt-6"));
        let peer = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", Some("gpt-5.3-codex-spark"));
        let other = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", Some("gpt-6"));
        rt.quota.update(false, |s| {
            s.insert(sample("codex", R3_PRIMARY, 70.0));
            s.insert(sample("codex", &format!("{R3_PRIMARY}:codex-spark"), 97.0));
        });
        let log = include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl");
        let mut lines: Vec<_> = log.lines().collect();
        lines.insert(1, r#"{"type":"turn_context","timestamp":"2026-12-01T15:59:58.500Z","payload":{"model":"gpt-5.3-codex-spark"}}"#);
        let rollout = lines
            .join("\n")
            .replace(r#""rate_limits":{"primary""#, r#""rate_limits":{"limit_id":"codex-spark","primary""#);
        assert_eq!(cf_harness::Codex.record_last_used(&rollout).unwrap().model, peer.model.clone().unwrap());
        rt.board.ledger().conversation_set(m.id, None, "codex", "t-one", 1).unwrap();
        let day = tmp.path().join(".codex/sessions/2026/12/01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-01T15-59-58-t-one.jsonl"), rollout).unwrap();
        let key = PaneKey::own(m.id);
        let reason = rt.settled_failure_of(key, None, None).unwrap().0.unwrap();
        assert_eq!(reason.refused, Kind::Usage);
        rt.quota_refused(key, &m, rt.refused(PaneKey::own(m.id), &reason, rt.wall_now()).scope, &reason);
        assert_eq!(
            (rt.board.is_quota_reserved(&peer), rt.board.is_quota_reserved(&other)),
            (true, false),
            "expected (Spark, primary)"
        );
        rt.quota_retry_succeeded(m.id);
        assert!(!rt.board.is_quota_reserved(&peer));
        for record in [
            lines.join("\n"),
            log.replace(r#""rate_limits":{"primary""#, r#""rate_limits":{"limit_id":"codex-spark","primary""#),
        ] {
            let mut observed = cf_harness::Codex.record_refusal(&record).unwrap();
            rt.observe_quota(key, &cf_harness::Codex, Some(&record), &m, &mut observed);
            rt.quota_refused(key, &m, QuotaScope::Bucket, &observed);
            assert!(rt.board.is_quota_reserved(&peer));
            assert!(!rt.board.is_quota_reserved(&other));
            rt.quota_retry_succeeded(m.id);
            assert!(!rt.board.is_quota_reserved(&peer));
        }
    }

    #[tokio::test]
    async fn r3_codex_second_refusal_after_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "codex", None);
        let peer = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        rt.quota.update(false, |s| s.insert(sample("codex", R3_PRIMARY, 97.0)));
        let reason = cf_harness::Codex
            .record_refusal(include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl"))
            .unwrap();
        let refuse = |member: &Member| rt.quota_refused(PaneKey::own(member.id), member, QuotaScope::Bucket, &reason);
        refuse(&m);
        assert!(rt.board.is_quota_reserved(&peer));
        clock.advance(5000);
        rt.quota_retry_succeeded(m.id);
        assert!(!rt.board.is_quota_reserved(&peer));
        clock.advance(5000);
        refuse(&peer);
        assert!(rt.board.is_quota_reserved(&m), "second refusal silently dropped despite verified identity");
    }

    #[tokio::test]
    async fn r3_retry_respects_fresh_weekly_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let mut weekly = sample("claude", DEFAULT, 96.0);
        weekly.windows[0].id = "seven_day".into();
        weekly.windows[0].resets_at_ms = Some(NOW + 2 * TTL);
        rt.quota.update(false, |s| s.insert(weekly));
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();
        assert!(rt.board.is_quota_reserved(&m));
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "pi", None);
        let task = rt
            .board
            .task_new_routed(&Caller::Member(chief), &p, "Build", "Implement", MemberRole::Worker, Tier::Standard)
            .unwrap();
        assert_eq!(task.state, TaskState::Lined);
        clock.advance(50);
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, Some(NOW + 1000), NOW + 50);
        clock.advance(500);
        rt.quota_retry_succeeded(m.id);
        assert!(rt.board.is_quota_reserved(&m), "successful retry cleared still-valid weekly threshold");
        let ledger = rt.board.ledger();
        assert_eq!(ledger.task(task.id).unwrap().unwrap().state, TaskState::Lined);
        assert!(ledger.unread_for_member(m.id).unwrap().is_empty());
        clock.advance(TTL - 550);
        rt.quota_tick(false, None).unwrap();
        rt.quota_tick(false, None).unwrap();
        assert_eq!(ledger.task(task.id).unwrap().unwrap().state, TaskState::Queued);
        assert_eq!(ledger.unread_for_member(m.id).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn r3_claude_setting_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let mut m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let cwd = Path::new(&p.dir);
        for (root, cmd) in [(tmp.path(), "user-command"), (cwd, "excluded-project-command")] {
            std::fs::create_dir_all(root.join(".claude")).unwrap();
            std::fs::write(
                root.join(".claude/settings.json"),
                serde_json::json!({"statusLine":{"type":"command","command":cmd}}).to_string(),
            )
            .unwrap();
        }
        m.args = vec!["--setting-sources".into(), "user".into()];
        let spec = claude_launch(&rt, &m, cwd);
        assert!(spec.args.windows(2).any(|p| p == ["--setting-sources", "user"]));
        let env = Env::from_pairs(spec.env);
        assert_eq!(env.text(cf_harness::claude::USER_STATUSLINE_CMD), Some("user-command"));
        std::fs::write(
            cwd.join(".claude/settings.local.json"),
            r#"{"apiKeyHelper":"inert","statusLine":{"type":"command","command":"local"}}"#,
        )
        .unwrap();
        for (selection, expected, isolated) in [
            ("user,project", "excluded-project-command", false),
            ("user", "user-command", false),
            ("local", "local", true),
        ] {
            m.args = vec![format!("--setting-sources={selection}")];
            let spec = claude_launch(&rt, &m, cwd);
            let env = Env::from_pairs(spec.env);
            assert_eq!(env.text(cf_harness::claude::USER_STATUSLINE_CMD), Some(expected));
            assert_eq!(env.text(PROFILE).is_none(), isolated);
            rt.quota_status(std::slice::from_ref(&m));
            assert_eq!(rt.quota.state().profiles[&m.id].1.is_none(), isolated);
        }
        for arg in
            ["--setting-sources", "--setting-sources=", "--setting-sources=project,invalid", "--setting-sources=user,"]
        {
            m.args = vec![arg.into()];
            let spec = claude_launch(&rt, &m, cwd);
            let env = Env::from_pairs(spec.env);
            assert!(env.text(cf_harness::claude::USER_STATUSLINE_CMD).is_none());
            assert!(env.text(PROFILE).is_none());
            assert!(spec.files.iter().all(|f| !f.contents.contains("session-role --status-line")));
        }
        m.args = vec![
            "--setting-sources=invalid".into(),
            "--settings".into(),
            r#"{"statusLine":{"type":"command","command":"explicit"}}"#.into(),
        ];
        let spec = claude_launch(&rt, &m, cwd);
        assert!(spec.files.iter().all(|f| !f.contents.contains("session-role --status-line")));
        assert!(spec.files.iter().any(|f| f.contents.contains("explicit")));
        assert!(Env::from_pairs(spec.env).text(cf_harness::claude::USER_STATUSLINE_CMD).is_none());
    }

    #[tokio::test]
    async fn r3_claude_auth_change() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let mut m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let cwd = Path::new(&p.dir);
        std::fs::create_dir_all(cwd).unwrap();
        let path = cwd.join("work.json");
        std::fs::write(&path, "{}").unwrap();
        m.args = vec!["--settings".into(), "work.json".into()];
        claude_launch(&rt, &m, cwd);
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, None, NOW);
        assert!(rt.board.is_quota_reserved(&m));
        std::fs::write(&path, r#"{"apiKeyHelper":"do-not-run"}"#).unwrap();
        rt.board.ledger().member_change(m.id, "claude", None, None, None, &m.args).unwrap();
        rt.quota_status(&rt.quota_members());
        assert!(!rt.board.is_quota_reserved(&m), "next assignment still uses previous file's profile");
    }

    #[tokio::test]
    async fn r3_codex_transport_on_switched_account() {
        use cf_harness::codex::usage::{parse_codex_quota, quota_read};
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let probed = parse_codex_quota(
            &serde_json::json!({"account":{"type":"chatgpt","email":"a@example.invalid"}}),
            &serde_json::json!({"rateLimits":{"primary":{"usedPercent":97}}}),
            NOW,
        );
        rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(Some(probed)), Instant::now(), NOW));
        rt.quota.record_confirmed_exhaustion("codex", None, "", Some(NOW + 2 * TTL), NOW + 1);
        assert!(rt.board.is_quota_reserved(&m));
        let previous = rt.current_quota().sources[0].scope_key.clone();
        rt.quota.register_launch(PaneKey::own(m.id), &m, &OwnRead::None, None);
        let same = CodexQuotaProbe::SubscriptionLimitsUnavailable { scope_key: previous.clone(), profile_label: None };
        rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(Some(same)), Instant::now(), NOW + 1));
        assert!(rt.board.is_quota_reserved(&m));
        let mut exchange = quota_read().exchange;
        exchange.start();
        exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
        exchange.line(r#"{"id":2,"result":{"account":{"type":"chatgpt","email":"b@example.invalid"}}}"#).unwrap();
        assert!(exchange.line(r#"{"id":3,"error":{"message":"unavailable"}}"#).is_err());
        let probe = exchange.finish(&cf_harness::models::Ended::default(), NOW + 2).ok();
        rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(probe), Instant::now(), NOW + 2));
        assert!(
            !rt.board.is_quota_reserved(&m),
            "verified switch to B still inherits hold for A when only limits fail"
        );
        let current = rt.current_quota().sources.remove(0);
        assert_ne!(current.scope_key, previous);
        assert_eq!(current.used_pct, None);
        let reason = Refusal { refused: Kind::Usage, at_ms: Some(NOW), resets_at_ms: None, said: String::new() };
        rt.quota_refused(PaneKey::own(m.id), &m, QuotaScope::Bucket, &reason);
        assert!(!rt.board.is_quota_reserved(&m), "old pane attributed to new account");
        let next = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", None);
        rt.quota.register_launch(PaneKey::own(next.id), &next, &OwnRead::None, None);
        rt.quota_refused(PaneKey::own(next.id), &next, QuotaScope::Bucket, &reason);
        assert!(rt.board.is_quota_reserved(&m), "new verified account could not hold an unmeasured bucket");
    }

    #[tokio::test]
    async fn r4_partial_status_after_short_reset() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let spec = claude_launch(&rt, &m, Path::new(&p.dir));
        let env = Env::from_pairs(spec.env);
        std::fs::create_dir_all(env.path(STATUS).unwrap().parent().unwrap()).unwrap();
        let key = PaneKey::own(m.id);
        let mut live = dummy_live_pane("pane", "grant", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        live.started_on.0 = "claude".into();
        live.launched_at_ms = EpochMs::from_raw(1);
        live.launch_dir = env.path(STATUS).unwrap().parent().unwrap().into();
        rt.slots().entry(key).or_default().live = Some(live);
        let ingest = |input: &[u8]| {
            save_status_line(&env, cf_harness::claude::quota::parse_status_line_quota(input, rt.board.now()).unwrap());
            rt.quota_status(std::slice::from_ref(&m)).sources.remove(0)
        };
        let row=ingest(br#"{"rate_limits":{"seven_day":{"used_percentage":96,"resets_at":86400},"five_hour":{"used_percentage":99,"resets_at":11}}}"#);
        assert_eq!(row.used_pct, Some(99.0));
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();
        clock.advance(1000);
        assert!(rt.board.is_quota_reserved(&m));
        let newer = ingest(br#"{"rate_limits":{"five_hour":{"used_percentage":99,"resets_at":11}}}"#);
        assert_eq!(
            (newer.used_pct, rt.board.is_quota_reserved(&m)),
            (Some(96.0), true),
            "a newer already-reset 5h-only sample erased the fresh weekly reading"
        );
        assert_eq!(newer.observed_at_ms, Some(NOW));
        assert_eq!(newer.windows.len(), 1);
        assert_eq!(newer.windows[0].id, "seven_day");
        clock.advance(TTL - 1001);
        let fresh = ingest(br#"{"rate_limits":{"five_hour":{"used_percentage":35}}}"#);
        assert_eq!(fresh.used_pct, Some(96.0));
        clock.advance(1);
        assert!(!rt.board.is_quota_reserved(&m), "omitted weekly window inherited a later TTL");
        let (view, freed) = rt.quota.update(false, |_| {});
        assert!(freed);
        assert_eq!(view.sources[0].used_pct, Some(35.0));
        assert_eq!(view.sources[0].windows.len(), 1);
        assert_eq!(view.sources[0].windows[0].id, "five_hour");
        assert!(!rt.quota.update(false, |_| {}).1);
    }

    #[tokio::test]
    async fn r4_codex_second_refusal_newer_incident() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(1_796_140_800_000));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let peer = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", None);
        let mut initial = sample("codex", R3_PRIMARY, 97.0);
        initial.observed_at_ms = Some(rt.board.now());
        rt.quota.update(false, |state| state.insert(initial));
        let log = include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl");
        let refuse = |member: &Member, log: &str| {
            let observed = cf_harness::Codex.record_refusal(log).unwrap();
            assert_eq!(observed.at_ms, Some(rt.board.now()));
            rt.quota_refused(
                PaneKey::own(member.id),
                member,
                rt.refused(PaneKey::own(member.id), &observed, rt.wall_now()).scope,
                &observed,
            );
        };
        refuse(&m, log);
        assert!(rt.board.is_quota_reserved(&peer));
        clock.advance(5000);
        rt.quota_retry_succeeded(m.id);
        assert!(!rt.board.is_quota_reserved(&peer));
        clock.advance(5000);
        refuse(&peer, &log.replace("16:00:00.000", "16:00:10.000"));
        assert!(rt.board.is_quota_reserved(&m), "second, newer event dropped after recovery");
    }

    #[tokio::test]
    async fn r4_claude_member_settings_change_without_arg_change() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let cwd = Path::new(&p.dir);
        let path = cwd.join("work.json");
        std::fs::write(&path, "{}").unwrap();
        rt.board
            .ledger()
            .member_change(m.id, "claude", None, None, None, &["--settings".into(), "work.json".into()])
            .unwrap();
        let m = rt.board.ledger().member(m.id).unwrap().unwrap();
        claude_launch(&rt, &m, cwd);
        rt.quota.record_confirmed_exhaustion("claude", None, DEFAULT, None, rt.board.now());
        assert!(rt.board.is_quota_reserved(&m));
        std::fs::write(&path, r#"{"apiKeyHelper":"do-not-run"}"#).unwrap();
        rt.quota_tick(false, None).unwrap();
        let before = rt.board.is_quota_reserved(&m);
        claude_launch(&rt, &m, cwd);
        let after = rt.board.is_quota_reserved(&m);
        assert_eq!((before, after), (false, false), "file changed to API route, before and after the next launch");
        std::fs::write(&path, "{}").unwrap();
        rt.quota_tick(false, None).unwrap();
        assert!(rt.board.is_quota_reserved(&m), "returning to the original profile should restore the active hold");
    }

    #[tokio::test]
    async fn r5_codex_user_config_provider_change() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
        let config = cf_harness::Codex.own_settings(&folders.host_env(), &m.args).unwrap();
        assert_eq!(config, tmp.path().join(".codex/config.toml"));
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        rt.quota.update(false, |state| state.insert(sample("codex", R3_PRIMARY, 97.0)));
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: R3_PRIMARY.into(), enabled: true, threshold_pct: 80 })
            .unwrap();
        assert!(rt.board.is_quota_reserved(&m));
        std::fs::write(&config, "model_provider = \"ollama\"\n").unwrap();
        let settings = OwnRead::of(Some(&config));
        assert!(matches!(settings.as_own(), cf_harness::OwnSettings::Read("model_provider = \"ollama\"\n")));
        rt.quota_status(&rt.quota_members());
        assert!(
            !rt.board.is_quota_reserved(&m),
            "ChatGPT threshold still applied after changing user config to local provider"
        );
        std::fs::write(&config, "model_provider = 'openai'").unwrap();
        rt.quota_status(&rt.quota_members());
        assert!(rt.board.is_quota_reserved(&m));
    }

    #[tokio::test]
    async fn live_claude_panes_keep_their_own_scope_when_assignment_settings_change() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let project = project_of(&rt, tmp.path(), "one");
        let mut m = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None);
        let peer = member_on(&rt, &project, "w2", MemberRole::Worker, "claude", None);
        m.args = vec!["--settings=work.json".into()];
        let cwd = Path::new(&project.dir);
        let file = cwd.join("work.json");
        std::fs::write(&file, "{}").unwrap();
        let spec = claude_launch(&rt, &m, cwd);
        let env = Env::from_pairs(spec.env);
        let dir = env.path(STATUS).unwrap().parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let key = PaneKey::own(m.id);
        let mut live = dummy_live_pane("pane", "grant", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        live.started_on.0 = "claude".into();
        live.launch_dir = dir;
        rt.slots().entry(key).or_default().live = Some(live);
        let other = PaneKey { member: m.id, task: Some(9) };
        let other_scope = "claude:sub:aaaaaaaaaaaaaaaa";
        rt.quota.register_launch(other, &m, &OwnRead::None, Some(other_scope.into()));
        let mut second = dummy_live_pane("second", "grant2", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        second.started_on.0 = "claude".into();
        second.launch_dir = tmp.path().join("second");
        rt.slots().entry(other).or_default().live = Some(second);
        std::fs::write(&file, r#"{"apiKeyHelper":"never-run"}"#).unwrap();
        save_status_line(
            &env,
            cf_harness::claude::quota::parse_status_line_quota(
                br#"{"rate_limits":{"seven_day":{"used_percentage":94}}}"#,
                NOW,
            )
            .unwrap(),
        );
        rt.quota_status(&[m.clone(), peer.clone()]);
        let state = rt.quota.state();
        assert_eq!(state.launches[&key].as_deref(), Some(DEFAULT));
        assert_eq!(state.launches[&other].as_deref(), Some(other_scope));
        assert_eq!(state.sources[DEFAULT].used_pct, Some(94.0));
        drop(state);
        let refusal = Refusal { refused: Kind::Usage, at_ms: Some(NOW), resets_at_ms: None, said: String::new() };
        rt.quota_refused(key, &m, QuotaScope::Account, &refusal);
        assert!(rt.board.is_quota_reserved(&peer));
        assert!(!rt.board.is_quota_reserved(&m));
        rt.quota_retry_succeeded(m.id);
        assert!(!rt.board.is_quota_reserved(&peer));
        rt.quota_refused(other, &m, QuotaScope::Account, &refusal);
        assert!(!rt.board.is_quota_reserved(&peer));
        assert!(rt.quota.state().sources[other_scope].at_threshold);
    }

    #[test]
    fn codex_provider_selection_is_distinct_from_provider_definitions() {
        for text in ["model_provider = 'ollama'", r#""model_provider"="other" # custom"#, "profile = 'work'"] {
            assert!(codex_custom(&OwnRead::Read(text.into())));
        }
        for text in [
            "# model_provider = 'local'",
            "model_provider = 'openai' # default",
            "[profiles.local]\nmodel_provider = 'ollama'",
        ] {
            assert!(!codex_custom(&OwnRead::Read(text.into())));
        }
        assert!(codex_custom(&OwnRead::Unread));
    }

    #[tokio::test]
    async fn v42_retry_on_different_billing_must_not_release_old_account() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let project = project_of(&rt, tmp.path(), "one");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "pi", None);
        let counsel = member_on(&rt, &project, "counsel1", MemberRole::Counsel, "claude", None);
        let peer = member_on(&rt, &project, "w1", MemberRole::Worker, "claude", None);
        let ledger = rt.board.ledger();
        let cwd = Path::new(&project.dir);
        let file = cwd.join("work.json");
        std::fs::write(&file, "{}").unwrap();
        ledger.member_change(counsel.id, "claude", None, None, None, &["--settings=work.json".into()]).unwrap();
        let counsel = ledger.member(counsel.id).unwrap().unwrap();
        let key = PaneKey::own(counsel.id);
        claude_launch(&rt, &counsel, cwd);
        assert_eq!(rt.quota.state().launches[&key].as_deref(), Some(DEFAULT));
        let refusal = Refusal {
            refused: Kind::Usage,
            said: "You've hit your weekly limit".into(),
            at_ms: Some(NOW),
            resets_at_ms: Some(NOW + 2 * TTL),
        };
        assert_eq!(rt.refused(PaneKey::own(counsel.id), &refusal, rt.wall_now()).scope, QuotaScope::Account);
        let evidence = cf_ledger::BlockEvidence {
            kind: cf_ledger::RefusalKind::Usage,
            heading: &refusal.said,
            at_ms: NOW,
            provider_reset_ms: refusal.resets_at_ms,
        };
        ledger.member_refused(&counsel, None, &evidence, NOW).unwrap();
        rt.quota_refused(key, &counsel, QuotaScope::Account, &refusal);
        assert!(rt.board.is_quota_reserved(&peer));
        let task = rt
            .board
            .task_new_routed(&Caller::Member(chief), &project, "Build", "Implement", MemberRole::Worker, Tier::Standard)
            .unwrap();
        assert_eq!(task.state, TaskState::Lined);
        std::fs::write(&file, r#"{"apiKeyHelper":"inert"}"#).unwrap();
        rt.quota_status(&rt.quota_members());
        assert!(!rt.board.is_quota_reserved(&counsel));
        assert!(rt.board.is_quota_reserved(&peer));
        let block = ledger.member_block(counsel.id).unwrap().unwrap();
        assert!(rt.retry_eligible(&counsel, &block).unwrap());
        let attempt = ledger.member_retry_claim(block.key(), cf_ledger::RetryTrigger::Manual, NOW).unwrap();
        assert!(rt.retry_member(&attempt).is_ok());
        claude_launch(&rt, &counsel, cwd);
        assert_eq!(rt.quota.state().launches[&key], None);
        assert!(rt.settle_retry(&attempt, true));
        assert!(ledger.member_block(counsel.id).unwrap().is_none());
        assert_eq!(
            (
                rt.board.is_quota_reserved(&peer),
                ledger.task(task.id).unwrap().unwrap().state,
                ledger.unread_for_member(peer.id).unwrap().len(),
            ),
            (true, TaskState::Lined, 0),
            "an isolated API retry released an untouched subscription peer"
        );
    }

    #[tokio::test]
    async fn v42_measured_to_verified_null_limits() {
        use cf_harness::codex::usage::{parse_codex_quota, quota_read};
        let tmp = tempfile::tempdir().unwrap();
        let rt = runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let probed = parse_codex_quota(
            &serde_json::json!({"account":{"type":"chatgpt","email":"a@example.invalid"}}),
            &serde_json::json!({"rateLimits":{"primary":{"usedPercent":97}}}),
            NOW,
        );
        rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(Some(probed)), Instant::now(), NOW));
        rt.quota.record_confirmed_exhaustion("codex", None, "", Some(NOW + 2 * TTL), NOW + 1);
        assert!(rt.board.is_quota_reserved(&m));
        let mut exchange = quota_read().exchange;
        exchange.start();
        exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
        exchange.line(r#"{"id":2,"result":{"account":{"type":"chatgpt","email":"b@example.invalid","planType":"plus","workspaceName":null},"userId":"user-b","requiresOpenaiAuth":true}}"#).unwrap();
        exchange.line(r#"{"id":3,"result":{"ordinaryUsageAllowed":null,"rateLimits":{"limitId":"codex","limitName":null,"normalModelSlug":null,"primary":null,"secondary":null,"credits":null,"individualLimit":null,"spendControlReached":null,"planType":"plus","rateLimitReachedType":null},"rateLimitsByLimitId":null,"rateLimitResetCredits":null,"accountId":null,"rateLimitUpsell":null}}"#).unwrap();
        let probe = exchange.finish(&cf_harness::models::Ended::default(), NOW + 2).unwrap();
        rt.quota.update(false, |s| s.replace_poll("codex", Poll::codex(Some(probe.clone())), Instant::now(), NOW + 2));
        assert!(!rt.board.is_quota_reserved(&m), "verified B account still inherits A's hold {probe:?}");
    }

    #[tokio::test]
    async fn v42_primary_limit_id_on_spark_member() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(1_796_140_800_000));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "codex", Some("gpt-5.3-codex-spark"));
        let peer = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", Some("gpt-5.3-codex-spark"));
        let other = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", Some("gpt-6"));
        rt.quota.update(false, |s| {
            let mut primary = sample("codex", R3_PRIMARY, 70.0);
            primary.observed_at_ms = Some(rt.board.now());
            s.insert(primary);
            let mut spark = sample("codex", &format!("{R3_PRIMARY}:codex-spark"), 70.0);
            spark.observed_at_ms = Some(rt.board.now());
            s.insert(spark);
        });
        let log = include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl");
        let rollout = log.replace(r#""rate_limits":{"primary""#, r#""rate_limits":{"limit_id":"codex","primary""#);
        assert!(cf_harness::Codex.record_last_used(&rollout).is_none());
        rt.board.ledger().conversation_set(m.id, None, "codex", "t-one", 1).unwrap();
        let day = tmp.path().join(".codex/sessions/2026/12/01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-01T15-59-58-t-one.jsonl"), rollout).unwrap();
        let key = PaneKey::own(m.id);
        rt.quota.register_launch(key, &m, &OwnRead::None, None);
        let reason = rt.settled_failure_of(key, None, None).unwrap().0.unwrap();
        assert_eq!(reason.refused, Kind::Usage);
        assert_eq!(reason.at_ms, Some(rt.board.now()));
        rt.quota_refused(key, &m, rt.refused(PaneKey::own(m.id), &reason, rt.wall_now()).scope, &reason);
        assert_eq!(
            (rt.board.is_quota_reserved(&peer), rt.board.is_quota_reserved(&other)),
            (false, true),
            "explicit primary refusal incorrectly allocated (Spark, primary)"
        );
    }

    #[tokio::test]
    async fn v42_explicit_usage_denied_is_not_recovery() {
        use cf_harness::codex::usage::parse_codex_quota;
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(1_796_140_800_000));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None);
        let peer = member_on(&rt, &p, "w2", MemberRole::Worker, "codex", None);
        let account = serde_json::json!({"account":{"type":"chatgpt","email":"a@example.invalid","planType":"plus","workspaceName":null},"userId":"user-a","requiresOpenaiAuth":true});
        let poll = |allowed: Option<bool>| {
            let limits = serde_json::json!({"ordinaryUsageAllowed":allowed,"rateLimits":{"limitId":"codex","limitName":null,"normalModelSlug":null,"primary":{"usedPercent":91,"windowDurationMins":300,"resetsAt":1796144400},"secondary":null,"credits":null,"individualLimit":null,"spendControlReached":null,"planType":"plus","rateLimitReachedType":null},"rateLimitsByLimitId":null,"rateLimitResetCredits":null,"accountId":null,"rateLimitUpsell":null});
            let probe = parse_codex_quota(&account, &limits, rt.board.now());
            rt.quota
                .update(false, |s| s.replace_poll("codex", Poll::codex(Some(probe)), Instant::now(), rt.board.now()));
        };
        poll(Some(true));
        assert!(!rt.board.is_quota_reserved(&peer));
        let key = PaneKey::own(m.id);
        rt.quota.register_launch(key, &m, &OwnRead::None, None);
        let reason = cf_harness::Codex
            .record_refusal(include_str!("../../cf-harness/tests/fixtures/records/quota/codex.jsonl"))
            .unwrap();
        assert_eq!(reason.at_ms, Some(rt.board.now()));
        assert!(reason.resets_at_ms.unwrap() > rt.board.now() + 5000);
        rt.quota_refused(key, &m, QuotaScope::Bucket, &reason);
        assert!(rt.board.is_quota_reserved(&peer));
        clock.advance(5000);
        poll(Some(false));
        assert!(rt.board.is_quota_reserved(&peer), "Codex ordinaryUsageAllowed=false released an active usage refusal");
        clock.advance(1000);
        poll(None);
        assert!(rt.board.is_quota_reserved(&peer), "Codex ordinaryUsageAllowed=null inferred recovery");
        clock.advance(1000);
        poll(Some(true));
        assert!(!rt.board.is_quota_reserved(&peer), "Codex ordinaryUsageAllowed=true should release confirmed refusal");
    }

    #[tokio::test]
    async fn v42_partial_status_between_host_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let spec = claude_launch(&rt, &m, Path::new(&p.dir));
        let env = Env::from_pairs(spec.env);
        std::fs::create_dir_all(env.path(STATUS).unwrap().parent().unwrap()).unwrap();
        let key = PaneKey::own(m.id);
        let mut live = dummy_live_pane("pane", "grant", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        live.started_on.0 = "claude".into();
        live.launched_at_ms = EpochMs::from_raw(1);
        live.launch_dir = env.path(STATUS).unwrap().parent().unwrap().into();
        rt.slots().entry(key).or_default().live = Some(live);
        let write = |input: &[u8]| {
            save_status_line(&env, cf_harness::claude::quota::parse_status_line_quota(input, rt.board.now()).unwrap());
        };
        write(br#"{"rate_limits":{"seven_day":{"used_percentage":89,"resets_at":86400},"five_hour":{"used_percentage":99,"resets_at":20}}}"#);
        rt.quota_tick(false, None).unwrap();
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();
        assert!(rt.board.is_quota_reserved(&m));
        clock.advance(3000);
        write(br#"{"rate_limits":{"seven_day":{"used_percentage":96,"resets_at":86400},"five_hour":{"used_percentage":99,"resets_at":20}}}"#);
        clock.advance(6000);
        write(br#"{"rate_limits":{"five_hour":{"used_percentage":99,"resets_at":20}}}"#);
        clock.advance(1000);
        let row = rt.quota_tick(false, None).unwrap().sources.remove(0);
        assert_eq!(
            (row.used_pct, row.observed_at_ms, rt.board.is_quota_reserved(&m)),
            (Some(96.0), Some(NOW + 3000), true),
            "two hook deliveries between normal host ticks"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn t2144_sidecar_written_during_claude_probe_survives_late_sign_out() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let mut rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        Arc::get_mut(&mut rt).unwrap().cfg.env.set("PATH", tmp.path());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let peer = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", None);
        let spec = claude_launch(&rt, &m, Path::new(&p.dir));
        let env = Env::from_pairs(spec.env);
        let sidecar = env.path(STATUS).unwrap();
        std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        let key = PaneKey::own(m.id);
        let mut live = dummy_live_pane("pane", "grant", Telling::new(Way::Typed { enter_after_ms: 1 }, 0, 0));
        live.started_on.0 = "claude".into();
        live.launch_dir = sidecar.parent().unwrap().into();
        rt.slots().entry(key).or_default().live = Some(live);
        rt.quota_status(&[m.clone(), peer.clone()]);
        rt.set_quota_threshold(QuotaThresholdRule { scope_key: DEFAULT.into(), enabled: true, threshold_pct: 90 })
            .unwrap();

        let claude = tmp.path().join("claude");
        let started = tmp.path().join("probe.started");
        let go = tmp.path().join("probe.go");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\n: > '{}'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\nprintf '{{\"type\":\"assistant\",\"error\":\"authentication_failed\"}}\\n{{\"type\":\"result\",\"is_error\":true,\"api_error_status\":401}}\\n'\nexit 1\n",
                started.to_string_lossy().replace('\'', "'\\''"),
                go.to_string_lossy().replace('\'', "'\\''"),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700)).unwrap();

        let rt_probe = rt.clone();
        let probe_handle = std::thread::spawn(move || rt_probe.quota_tick(true, Some(DEFAULT)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !started.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started.exists(), "fake claude probe did not start");
        clock.advance(50);
        save_status_line(
            &env,
            cf_harness::claude::quota::parse_status_line_quota(
                br#"{"rate_limits":{"seven_day":{"used_percentage":95,"resets_at":86400}}}"#,
                rt.board.now(),
            )
            .unwrap(),
        );
        std::fs::write(&go, "").unwrap();

        let view = probe_handle.join().unwrap().unwrap();
        assert_eq!(view.sources[0].billing_mode, "subscription");
        assert_eq!(view.sources[0].used_pct, Some(95.0));
        assert!(rt.board.is_quota_reserved(&peer), "late 401 probe cut off live sidecar written mid-probe");
    }

    #[tokio::test]
    async fn t2144_delayed_refusal_respects_sign_out_cutoff_and_recovery_and_surviving_exhaustion() {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = make_runtime_with(tmp.path(), clock.clone(), cf_harness::all());
        let p = project_of(&rt, tmp.path(), "one");
        let m = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", None);
        let peer = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", None);
        let key = PaneKey::own(m.id);
        claude_launch(&rt, &m, Path::new(&p.dir));

        // 1. Delayed pre-sign-out StopFailure must not relabel cleared row or hold peers.
        rt.quota.update(false, |s| s.clear_claude(DEFAULT, BillingMode::Unknown, "Signed out", NOW + 100));
        let pre_signout = Refusal {
            refused: Kind::Usage,
            said: "You've hit your weekly limit".into(),
            at_ms: Some(NOW + 50),
            resets_at_ms: Some(NOW + 86_400_000),
        };
        clock.advance(200);
        rt.quota_refused(key, &m, QuotaScope::Account, &pre_signout);
        assert!(!rt.board.is_quota_reserved(&peer));
        assert_eq!(rt.current_quota().sources[0].billing_mode, "unknown");

        // 2. Delayed refusal from before a successful retry must not rearm a cleared hold.
        let fresh_refusal = Refusal {
            refused: Kind::Usage,
            said: "You've hit your weekly limit".into(),
            at_ms: Some(NOW + 250),
            resets_at_ms: Some(NOW + 86_400_000),
        };
        clock.advance(50);
        rt.quota_refused(key, &m, QuotaScope::Account, &fresh_refusal);
        assert!(rt.board.is_quota_reserved(&peer));
        clock.advance(50);
        rt.quota_retry_succeeded(m.id);
        assert!(!rt.board.is_quota_reserved(&peer));
        clock.advance(50);
        rt.quota_refused(key, &m, QuotaScope::Account, &fresh_refusal);
        assert!(!rt.board.is_quota_reserved(&peer), "delayed refusal rearmed hold after successful retry");

        // 3. Probe with superseded weekly refusal (t1) + newer 5h refusal (t3) still confirms via t3.
        let t1 = NOW + 400;
        let t2 = NOW + 450;
        let t3 = NOW + 500;
        clock.advance(150);
        rt.quota.update(false, |s| {
            let mut live_weekly = sample("claude", DEFAULT, 40.0);
            live_weekly.observed_at_ms = Some(t2);
            live_weekly.windows[0].id = "seven_day".into();
            live_weekly.windows[0].resets_at_ms = Some(NOW + 86_400_000);
            s.insert_with(live_weekly, Some(HashMap::from([("seven_day".into(), t2)])), true);
            let lines = [
                (
                    format!(
                        r#"{{"type":"rate_limit_event","rate_limit_info":{{"rateLimitType":"seven_day","status":"rejected","resetsAt":{}}}}}"#,
                        (NOW + 86_400_000) / 1000
                    ),
                    t1,
                ),
                (
                    format!(
                        r#"{{"type":"rate_limit_event","rate_limit_info":{{"rateLimitType":"five_hour","status":"rejected","resetsAt":{}}}}}"#,
                        (NOW + 3_600_000) / 1000
                    ),
                    t3,
                ),
            ];
            let probe = parse_stream_json_quota(&lines, DEFAULT);
            s.apply_claude_probe(DEFAULT, probe, t1, t3).unwrap();
        });
        assert!(rt.board.is_quota_reserved(&peer), "surviving 5h refusal at t3 should confirm hold");
    }
}
