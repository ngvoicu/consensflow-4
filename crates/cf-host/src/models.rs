//! The models each harness lists, read from it when asked (a dialog opening, `cf4 models`), and
//! the check of a team member's model and effort against such a read, as ConsensFlow 3 does it:
//!
//! - **One read per harness at a time.** An ask shares a read only when that read began after the
//!   ask was made, so no one is answered with a list older than their asking; a Refresh always
//!   reads for itself.
//! - **Each read has a name** (`<this host's nonce>.<harness>.<count>`), and the last eight of each harness
//!   are kept: a pick names the read it was made from, and is checked against it, or against a
//!   new read when that one is no longer kept. Nothing is accepted unchecked: a pick no read
//!   lists is refused, and says why.
//! - **A failed read lists no model and says why**; a list read before is never put in its place.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_harness::models::{Ended, ModelRead, Step};
use cf_proto::models::ModelListing;

/// How many reads of each harness are kept, for picks made from them to be checked.
const KEPT_READS: usize = 8;
/// How long a read waits for a line before time passing is told to its exchange: well under Pi's
/// 250 ms between asks.
const TICK: Duration = Duration::from_millis(100);
/// How long a program that closed its output is given to end by itself.
const EXIT_WAIT: Duration = Duration::from_secs(2);

/// Every harness's reads.
pub struct ModelReads {
    /// Names this host's reads apart from another host's, or this one's before a restart.
    nonce: String,
    harnesses: Mutex<HashMap<String, Arc<HarnessReads>>>,
}

#[derive(Default)]
struct HarnessReads {
    /// Held for the whole of a read.
    one_at_a_time: Mutex<()>,
    state: Mutex<ReadsState>,
}

#[derive(Default)]
struct ReadsState {
    /// How many reads have begun.
    begun: u64,
    /// The last read's number and what it listed.
    last: Option<(u64, ModelListing)>,
    /// The last reads, by name.
    kept: VecDeque<(String, ModelListing)>,
}

impl Default for ModelReads {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelReads {
    pub fn new() -> Self {
        let nonce: String = uuid::Uuid::new_v4().simple().to_string().chars().take(16).collect();
        Self { nonce, harnesses: Mutex::new(HashMap::new()) }
    }

    fn of(&self, harness: &str) -> Arc<HarnessReads> {
        let mut all = self.harnesses.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(harness.to_owned()).or_default())
    }

    /// What `harness` lists now: shared with a read that began after this ask, else read by
    /// `run`, which a Refresh always does. With the read's name, where it listed a model.
    pub fn read(
        &self,
        harness: &str,
        refresh: bool,
        run: impl FnOnce() -> ModelListing,
    ) -> (ModelListing, Option<String>) {
        let reads = self.of(harness);
        let asked = reads.state.lock().unwrap_or_else(PoisonError::into_inner).begun;
        let _mine = reads.one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
        let number = {
            let mut state = reads.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let (false, Some((number, listing))) = (refresh, &state.last) {
                if *number > asked {
                    let named = (!listing.models.is_empty()).then(|| self.name(harness, *number));
                    return (listing.clone(), named);
                }
            }
            state.begun += 1;
            state.begun
        };
        let listing = run();
        let mut state = reads.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.last = Some((number, listing.clone()));
        if listing.models.is_empty() {
            return (listing, None);
        }
        let name = self.name(harness, number);
        state.kept.push_back((name.clone(), listing.clone()));
        while state.kept.len() > KEPT_READS {
            state.kept.pop_front();
        }
        (listing, Some(name))
    }

    fn name(&self, harness: &str, number: u64) -> String {
        format!("{}.{harness}.{number}", self.nonce)
    }

    /// The read named `name` of `harness`, while it is kept.
    pub fn kept(&self, harness: &str, name: &str) -> Option<ModelListing> {
        let reads = self.of(harness);
        let state = reads.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.kept.iter().find(|(kept, _)| kept == name).map(|(_, listing)| listing.clone())
    }
}

/// What a team member's model and effort are, once checked against a read: what its launch
/// passes, the effort, and the model as the list names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub launch: String,
    pub effort: Option<String>,
    pub name: String,
}

/// `model` at `effort`, as `listing` lists them: the model by what `--model` takes for it
/// (`provider/id` for Pi), an effort its model lists, or none for the harness's own.
pub fn check(harness: &str, listing: &ModelListing, model: &str, effort: Option<&str>) -> Result<Checked, String> {
    let Some(listed) = listing.model(model) else {
        return Err(match &listing.freshness {
            cf_proto::Freshness::Stale { why } if listing.models.is_empty() => {
                format!("{harness}'s models could not be read, so {model} cannot be checked: {why}")
            }
            _ => format!("{harness} lists no model {model}; pick one it lists (cf4 models {harness})"),
        });
    };
    if listed.disabled {
        return Err(format!("{harness} lists {model} and will not run it"));
    }
    if let Some(effort) = effort {
        if !listed.efforts.iter().any(|listed| listed == effort) {
            return Err(if listed.efforts.is_empty() {
                format!("{harness}'s {model} has no choice of effort; give none")
            } else {
                format!("{harness}'s {model} takes the effort {}; not {effort}", listed.efforts.join(", "))
            });
        }
    }
    Ok(Checked { launch: listed.launch_model(effort), effort: effort.map(str::to_owned), name: listed.model() })
}

/// Runs one read: the harness's program found where programs are, started for the read,
/// spoken to as its exchange says, within its bound; then ended, with whatever it started.
/// `wall_ms` is the time of day, for when the list was read.
pub fn run(env: &Env, read: ModelRead, wall_ms: i64) -> ModelListing {
    let ModelRead { program, args, env: added, cwd, pre_dirs, pre_steps, post_read_files, bound_ms, how, mut exchange } =
        read;
    let path = match crate::found::program(env, &program).map(|p| cf_harness::resolve_executable(&program, p)) {
        Some(Ok(path)) => path,
        Some(Err(why)) => return ModelListing::failed(why),
        None => return ModelListing::failed(format!("{program} is not found where programs are")),
    };
    for folder in &pre_dirs {
        if let Err(why) = std::fs::create_dir_all(folder) {
            return ModelListing::failed(format!("{} could not be made: {why}", folder.display()));
        }
    }
    let with = |args: &[String]| {
        let mut started = crate::quota::program_at(env, &path).args(args);
        if let Some(dir) = &cwd {
            started = started.cwd(dir);
        }
        for (name, value) in &added {
            started = started.env(name, value);
        }
        started
    };
    // Optional pre-steps (e.g. a Refresh catalog update), each with its own bound.
    for (step_args, bound) in &pre_steps {
        if let Err(err) = with(step_args).ended_within(Duration::from_millis(*bound)) {
            tracing::debug!(program = %program, error = %err, "model listing pre-step failed");
        }
    }
    let mut talk = match with(&args).converse() {
        Ok(talk) => talk,
        Err(why) => return ModelListing::failed(format!("{how} could not be started: {why}")),
    };
    let began = Instant::now();
    let bound = Duration::from_millis(bound_ms);
    let since = |began: Instant| u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut refused = None;
    let mut steps = vec![Ok(Step::Write(exchange.start()))];
    // How the talk ended: the exchange was done, the program closed its output (or its input),
    // or the bound ran out. The exchange is asked for its listing however it ended.
    let mut closed = false;
    'talk: loop {
        for step in steps.drain(..) {
            match step {
                Ok(Step::Write(lines)) => {
                    for line in lines {
                        if talk.say(&line).is_err() {
                            closed = true;
                            break 'talk;
                        }
                    }
                }
                Ok(Step::Read) => {}
                Ok(Step::Done) => break 'talk,
                Err(why) => {
                    refused = Some(why);
                    break 'talk;
                }
            }
        }
        let left = bound.saturating_sub(began.elapsed());
        if left.is_zero() {
            break;
        }
        match talk.hear(left.min(TICK)) {
            cf_process::Heard::Line(line) => steps.push(exchange.line(&line, since(began))),
            cf_process::Heard::Nothing => steps.push(exchange.tick(since(began))),
            cf_process::Heard::Ended => {
                closed = true;
                break;
            }
        }
    }
    // A program that closed its output is let end by itself, so that its own exit code is heard.
    if closed {
        talk.finished_within(EXIT_WAIT);
    }
    let spoken = talk.end();
    if let Some(why) = refused {
        return ModelListing::failed(why);
    }
    let ended = Ended {
        at: wall_ms,
        code: spoken.code,
        stderr: spoken.errors,
        by_itself: spoken.by_itself,
        post_read: post_read_files.into_iter().map(|file| std::fs::read_to_string(file).ok()).collect(),
    };
    exchange.listing(&ended).unwrap_or_else(ModelListing::failed)
}

/// When a harness's spent quota resets, as its own command says it ([`cf_harness::QuotaResetProbe`]):
/// its program found where programs are, run with none of a harness session's own variables,
/// within `bound`; what it printed read by the adapter. None where it is not found, does not
/// end in time or well, or says nothing of it (`A11-16`).
pub fn quota_reset(
    env: &Env,
    program: &str,
    probe: cf_harness::QuotaResetProbe,
    model: Option<&str>,
    now_ms: u64,
    bound: Duration,
) -> Option<u64> {
    let path = crate::found::program(env, program).map(|p| cf_harness::resolve_executable(program, p))?.ok()?;
    let started = crate::quota::program_at(env, &path).args(probe.args);
    let finished = match started.printed_within(bound) {
        Ok(Some(finished)) if finished.success() => finished,
        Ok(Some(_)) | Ok(None) | Err(_) => {
            tracing::debug!(program, "quota reset probe said nothing");
            return None;
        }
    };
    (probe.parse)(&String::from_utf8_lossy(&finished.stdout), model, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_proto::ModelChoice;

    fn listed(ids: &[&str]) -> ModelListing {
        ModelListing::read(ids.iter().map(|id| ModelChoice::new(*id, *id)).collect(), 1, "a test")
    }

    #[test]
    fn an_ask_shares_only_a_read_that_began_after_it_and_a_refresh_reads_for_itself() {
        let reads = ModelReads::new();
        let mut count = 0;
        let mut read = |reads: &ModelReads, refresh: bool| {
            reads.read("pi", refresh, || {
                count += 1;
                listed(&["a"])
            })
        };
        let (_, first) = read(&reads, false);
        // The first read began before this ask: it is not shared.
        let (_, second) = read(&reads, false);
        assert_ne!(first, second);
        let (_, third) = read(&reads, true);
        assert_ne!(second, third);
        assert_eq!(count, 3);
        // Each is kept by its name, the last eight, and names differ across harnesses.
        let (_, codex_first) = reads.read("codex", false, || listed(&["a"]));
        assert_ne!(first, codex_first);
        assert!(reads.kept("pi", first.as_deref().unwrap()).is_some());
        assert!(reads.kept("codex", first.as_deref().unwrap()).is_none());
    }

    #[test]
    fn asks_made_while_a_read_runs_share_the_one_read_after_it() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Barrier;
        let reads = Arc::new(ModelReads::new());
        let runs = Arc::new(AtomicU32::new(0));
        let entered = Arc::new(Barrier::new(2));
        let go_on = Arc::new(Barrier::new(2));
        // A read under way, held until the other asks are made.
        let first = {
            let (reads, runs, entered, go_on) =
                (Arc::clone(&reads), Arc::clone(&runs), Arc::clone(&entered), Arc::clone(&go_on));
            std::thread::spawn(move || {
                reads.read("pi", false, || {
                    runs.fetch_add(1, Ordering::SeqCst);
                    entered.wait();
                    go_on.wait();
                    listed(&["old"])
                })
            })
        };
        entered.wait();
        let later: Vec<_> = (0..3)
            .map(|_| {
                let (reads, runs) = (Arc::clone(&reads), Arc::clone(&runs));
                std::thread::spawn(move || {
                    reads.read("pi", false, || {
                        runs.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        listed(&["new"])
                    })
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(100));
        go_on.wait();
        assert_eq!(first.join().unwrap().0.models[0].id, "old");
        let answers: Vec<_> = later.into_iter().map(|ask| ask.join().unwrap()).collect();
        // None of the asks made during the first read was answered with it, and they shared one.
        assert!(answers.iter().all(|(listing, _)| listing.models[0].id == "new"));
        assert!(answers.iter().all(|(_, name)| name == &answers[0].1));
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_read_has_no_name_and_is_never_replaced_by_an_older_list() {
        let reads = ModelReads::new();
        let (_, named) = reads.read("agy", false, || listed(&["a"]));
        assert!(named.is_some());
        let (listing, named) = reads.read("agy", true, || ModelListing::failed("Please sign in"));
        assert!(listing.models.is_empty() && named.is_none());
    }

    #[cfg(unix)]
    fn lines(text: &str, at: i64) -> Result<ModelListing, String> {
        if text.trim().is_empty() {
            return Err("it lists no model".to_owned());
        }
        Ok(ModelListing::read(text.lines().map(|line| ModelChoice::new(line, line)).collect(), at, "sh"))
    }

    /// A read of `sh -c script`, its whole output a model a line.
    #[cfg(unix)]
    fn sh_read(script: &str, bound_ms: u64) -> ModelRead {
        ModelRead {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms,
            how: "lister",
            exchange: Box::new(cf_harness::models::Whole::new(1 << 16, "lister", lines)),
        }
    }

    #[cfg(unix)]
    fn env() -> Env {
        Env::from_pairs([("PATH", std::ffi::OsString::from("/usr/bin:/bin"))])
    }

    /// The harness's own quota command, run off the turn within its bound: what it printed is
    /// read by the adapter's parser; a failure, a hang past the bound or a program not found say
    /// nothing, and the board's default cooldown stands.
    #[cfg(unix)]
    #[test]
    fn a_quota_reset_probe_reads_what_its_program_printed_and_nothing_on_failure_or_hang() {
        use std::os::unix::fs::PermissionsExt as _;
        fn parse(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64> {
            let at: u64 = stdout.trim().parse().ok()?;
            (model == Some("gemini-3") && at > now_ms).then_some(at)
        }
        let probe = cf_harness::QuotaResetProbe { args: &["usage", "--json"], parse };
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        // It is handed the probe's arguments.
        write("says", "[ \"$1 $2\" = 'usage --json' ] && echo 5000");
        write("fails", "echo 5000; exit 3");
        write("hangs", "sleep 5; echo 5000");
        let path = format!("{}:/usr/bin:/bin", tmp.path().display());
        let env = Env::from_pairs([("PATH", std::ffi::OsString::from(path))]);
        let bound = Duration::from_millis(1_500);
        assert_eq!(quota_reset(&env, "says", probe, Some("gemini-3"), 10, bound), Some(5000));
        assert_eq!(quota_reset(&env, "says", probe, Some("claude"), 10, bound), None);
        assert_eq!(quota_reset(&env, "fails", probe, Some("gemini-3"), 10, bound), None);
        let began = Instant::now();
        assert_eq!(quota_reset(&env, "hangs", probe, Some("gemini-3"), 10, Duration::from_millis(300)), None);
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        assert_eq!(quota_reset(&env, "no-such-program-here", probe, Some("gemini-3"), 10, bound), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_runs_its_program_to_a_listing_and_hears_its_code_after_its_output_closes() {
        // Its output closes a moment before it ends: its code is still heard, and the list read.
        let listing = run(&env(), sh_read("printf 'a\\nb\\n'; exec 1>&-; sleep 0.3; exit 0", 10_000), 7);
        assert_eq!(listing.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(listing.read_at, Some(7));
        // Ended failing: its own words, as it said them (`BFR-09`).
        let refused = run(
            &env(),
            sh_read(
                "echo 'Not logged in: token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789' >&2; exit 2",
                10_000,
            ),
            1,
        );
        let cf_proto::Freshness::Stale { why } = &refused.freshness else { panic!("{refused:?}") };
        assert_eq!(why, "lister: Not logged in: token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_given_up_on_at_its_bound_is_asked_for_its_listing_and_lists_none() {
        let began = Instant::now();
        let listing = run(&env(), sh_read("printf 'a\\n'; sleep 30", 500), 1);
        assert!(began.elapsed() < Duration::from_secs(10), "it was waited for to its end");
        assert!(listing.models.is_empty(), "half a list is no list: {listing:?}");
        assert_eq!(
            listing.freshness,
            cf_proto::Freshness::Stale { why: "lister did not answer within 30 s".to_owned() }
        );
        // A program that is not there says so.
        let mut missing = sh_read("", 500);
        missing.program = "no-such-lister".to_owned();
        assert!(run(&env(), missing, 1).models.is_empty());
    }

    #[cfg(unix)]
    fn host_only_env_var() -> Option<&'static str> {
        let host = Env::from_process();
        ["CARGO_PKG_NAME", "CARGO_MANIFEST_DIR", "TMPDIR", "USER", "LOGNAME"]
            .into_iter()
            .find(|name| host.text(name).is_some())
    }

    #[cfg(unix)]
    #[test]
    fn a_read_uses_login_shell_env_strips_session_and_cf4_vars_and_applies_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let login_home = tmp.path().join("login-home");
        let login_codex = tmp.path().join("login-codex");
        let login_grok = tmp.path().join("login-grok");
        let login_pi = tmp.path().join("login-pi");
        let login_claude = tmp.path().join("login-claude");
        let override_claude = tmp.path().join("override-claude");
        let pre_out = tmp.path().join("pre-step-env");
        let host_var = host_only_env_var().unwrap_or("CF4_UNSET_HOST_SENTINEL");

        let env = Env::from_pairs([
            ("PATH", std::ffi::OsString::from("/usr/bin:/bin")),
            ("HOME", login_home.clone().into_os_string()),
            ("CODEX_HOME", login_codex.clone().into_os_string()),
            ("GROK_HOME", login_grok.clone().into_os_string()),
            ("PI_CODING_AGENT_DIR", login_pi.clone().into_os_string()),
            ("CLAUDE_CONFIG_DIR", login_claude.clone().into_os_string()),
            ("CF4_MEMBER", std::ffi::OsString::from("w5")),
            ("CF4_SOCKET", std::ffi::OsString::from("/tmp/cf4.sock")),
            ("cf4_lower", std::ffi::OsString::from("secret")),
            ("CLAUDECODE", std::ffi::OsString::from("1")),
            ("CODEX_THREAD_ID", std::ffi::OsString::from("thread-123")),
        ]);

        let script = format!(
            "printf 'CODEX_HOME=%s\\n' \"$CODEX_HOME\"\n\
             printf 'HOME=%s\\n' \"$HOME\"\n\
             printf 'GROK_HOME=%s\\n' \"$GROK_HOME\"\n\
             printf 'PI_CODING_AGENT_DIR=%s\\n' \"$PI_CODING_AGENT_DIR\"\n\
             printf 'CLAUDE_CONFIG_DIR=%s\\n' \"$CLAUDE_CONFIG_DIR\"\n\
             printf 'ADDED_ONLY=%s\\n' \"$ADDED_ONLY\"\n\
             printf 'PWD=%s\\n' \"$(pwd -P)\"\n\
             printf 'STRIPPED=%s\\n' \"${{CF4_MEMBER:-}}${{CF4_SOCKET:-}}${{cf4_lower:-}}${{CLAUDECODE:-}}${{CODEX_THREAD_ID:-}}\"\n\
             printf 'HOST_LEAK=%s\\n' \"${{{host_var}:-}}\"\n"
        );
        let mut read = sh_read(&script, 10_000);
        read.cwd = Some(work.clone());
        read.env = vec![
            ("CLAUDE_CONFIG_DIR".to_owned(), override_claude.to_string_lossy().into_owned()),
            ("ADDED_ONLY".to_owned(), "from-read".to_owned()),
        ];
        read.pre_steps = vec![(
            vec![
                "-c".to_owned(),
                format!(
                    "printf '%s|%s|%s|%s' \"$CODEX_HOME\" \"$CLAUDE_CONFIG_DIR\" \
                     \"${{CF4_MEMBER:-}}${{CF4_SOCKET:-}}${{cf4_lower:-}}${{CLAUDECODE:-}}${{CODEX_THREAD_ID:-}}\" \
                     \"${{{host_var}:-}}\" > '{}'",
                    pre_out.display()
                ),
            ],
            5_000,
        )];

        let listing = run(&env, read, 9);
        let got: Vec<&str> = listing.models.iter().map(|m| m.id.as_str()).collect();
        let canonical_work = std::fs::canonicalize(&work).unwrap();
        assert_eq!(
            got,
            vec![
                format!("CODEX_HOME={}", login_codex.display()),
                format!("HOME={}", login_home.display()),
                format!("GROK_HOME={}", login_grok.display()),
                format!("PI_CODING_AGENT_DIR={}", login_pi.display()),
                format!("CLAUDE_CONFIG_DIR={}", override_claude.display()),
                "ADDED_ONLY=from-read".to_owned(),
                format!("PWD={}", canonical_work.display()),
                "STRIPPED=".to_owned(),
                "HOST_LEAK=".to_owned(),
            ]
        );
        assert_eq!(
            std::fs::read_to_string(&pre_out).unwrap(),
            format!("{}|{}||", login_codex.display(), override_claude.display())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_quota_reset_probe_uses_login_shell_env_and_strips_session_and_cf4_vars() {
        use std::os::unix::fs::PermissionsExt as _;

        fn parse(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64> {
            let at: u64 = stdout.trim().parse().ok()?;
            (model == Some("gemini-3") && at > now_ms).then_some(at)
        }

        let tmp = tempfile::tempdir().unwrap();
        let login_home = tmp.path().join("login-home");
        let login_codex = tmp.path().join("login-codex");
        let login_grok = tmp.path().join("login-grok");
        let login_pi = tmp.path().join("login-pi");
        let observed = tmp.path().join("observed-env");
        let host_var = host_only_env_var().unwrap_or("CF4_UNSET_HOST_SENTINEL");

        let script_path = tmp.path().join("quota-probe");
        std::fs::write(
            &script_path,
            format!(
                "#!/bin/sh\n\
                 {{\n\
                   printf 'CODEX_HOME=%s\\n' \"$CODEX_HOME\"\n\
                   printf 'HOME=%s\\n' \"$HOME\"\n\
                   printf 'GROK_HOME=%s\\n' \"$GROK_HOME\"\n\
                   printf 'PI_CODING_AGENT_DIR=%s\\n' \"$PI_CODING_AGENT_DIR\"\n\
                   printf 'STRIPPED=%s\\n' \"${{CF4_MEMBER:-}}${{CF4_SOCKET:-}}${{cf4_lower:-}}${{CLAUDECODE:-}}${{CODEX_THREAD_ID:-}}\"\n\
                   printf 'HOST_LEAK=%s\\n' \"${{{host_var}:-}}\"\n\
                 }} > '{}'\n\
                 echo 5000\n",
                observed.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path = format!("{}:/usr/bin:/bin", tmp.path().display());
        let env = Env::from_pairs([
            ("PATH", std::ffi::OsString::from(path)),
            ("HOME", login_home.clone().into_os_string()),
            ("CODEX_HOME", login_codex.clone().into_os_string()),
            ("GROK_HOME", login_grok.clone().into_os_string()),
            ("PI_CODING_AGENT_DIR", login_pi.clone().into_os_string()),
            ("CF4_MEMBER", std::ffi::OsString::from("w5")),
            ("CF4_SOCKET", std::ffi::OsString::from("/tmp/cf4.sock")),
            ("cf4_lower", std::ffi::OsString::from("secret")),
            ("CLAUDECODE", std::ffi::OsString::from("1")),
            ("CODEX_THREAD_ID", std::ffi::OsString::from("thread-123")),
        ]);
        let probe = cf_harness::QuotaResetProbe { args: &["usage", "--json"], parse };
        assert_eq!(
            quota_reset(&env, "quota-probe", probe, Some("gemini-3"), 10, Duration::from_millis(1_500)),
            Some(5000)
        );
        let lines: Vec<String> = std::fs::read_to_string(&observed).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(
            lines,
            vec![
                format!("CODEX_HOME={}", login_codex.display()),
                format!("HOME={}", login_home.display()),
                format!("GROK_HOME={}", login_grok.display()),
                format!("PI_CODING_AGENT_DIR={}", login_pi.display()),
                "STRIPPED=".to_owned(),
                "HOST_LEAK=".to_owned(),
            ]
        );
    }

    #[test]
    fn a_pick_is_checked_against_the_list_and_its_efforts() {
        let mut devin = ModelChoice::new("swe-2", "SWE 2");
        devin.efforts = vec!["low".to_owned(), "high".to_owned()];
        devin.launch_ids.insert("low".to_owned(), "swe-2-low".to_owned());
        let mut off = ModelChoice::new("fable", "Fable");
        off.disabled = true;
        let listing = ModelListing::read(vec![devin, off, ModelChoice::new("plain", "Plain")], 1, "t");
        assert_eq!(
            check("devin", &listing, "swe-2", Some("low")),
            Ok(Checked { launch: "swe-2-low".to_owned(), effort: Some("low".to_owned()), name: "swe-2".to_owned() })
        );
        // The harness's own effort where none is given.
        assert_eq!(check("devin", &listing, "swe-2", None).unwrap().launch, "swe-2");
        assert!(check("devin", &listing, "swe-2", Some("max")).unwrap_err().contains("takes the effort low, high"));
        assert!(check("devin", &listing, "plain", Some("low")).unwrap_err().contains("no choice of effort"));
        assert!(check("devin", &listing, "fable", None).unwrap_err().contains("will not run it"));
        assert!(check("devin", &listing, "gone", None).unwrap_err().contains("lists no model gone"));
        let failed = ModelListing::failed("Not logged in");
        assert!(check("devin", &failed, "swe-2", None).unwrap_err().contains("could not be read"));
    }
}
