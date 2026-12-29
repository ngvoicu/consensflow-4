//! Content-free per-harness readiness probing and interactive login command lookup (`RM-08`).
//!
//! Strictly obeys Hard Rule #5: NEVER reads, copies, stores, or prints any API key, OAuth token,
//! cookie, or credential file content. Checks only binary presence and OS session context (e.g.
//! headless boot daemon / Session 0). Whether a harness is signed in is not guessed from files on
//! disk: a harness that waits to be signed in says so itself (OSC 7501 `Blocked(Auth)`), and
//! "Log in" is always there to use.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_proto::HarnessReadiness;

use crate::found::program as find_program;

/// Non-secret readiness probe result for one harness on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessProbe {
    pub installed: bool,
    pub version: Option<String>,
    pub readiness: HarnessReadiness,
    pub detail: Option<String>,
}

/// Interactive login program + arguments for a harness ([`cf_harness::HarnessMeta::login_args`]),
/// launched inside a private ephemeral PTY excluded from board history and logs (`RM-08`).
pub fn login_command_for(harness_id: &str) -> Option<(&'static str, &'static [&'static str])> {
    let meta = cf_harness::by_id(harness_id)?.meta();
    Some((meta.program, meta.login_args))
}

/// Detects whether this host appears to be running in a headless boot context where OS
/// keychains or GUI login sessions are unavailable (e.g. Windows Session 0 or macOS LaunchDaemon
/// with no interactive Aqua session).
fn is_headless_boot_session(env: &Env) -> bool {
    if env.text("CF4_RUN_MODE") == Some("boot") {
        #[cfg(target_os = "macos")]
        {
            return env.text("DISPLAY").is_none() && env.text("TERM_PROGRAM").is_none();
        }
        #[cfg(windows)]
        {
            return env.text("SESSIONNAME").is_some_and(|s| s.eq_ignore_ascii_case("services"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            return false;
        }
    }
    false
}

/// Fast, non-blocking, strictly content-free readiness probe for `BoardCall::Harnesses` (`RM-08`):
/// not installed, or installed where no interactive user can sign in, or installed (whether it is
/// signed in is the harness's own to say, as it runs).
pub fn probe_harness(env: &Env, program: &str) -> HarnessProbe {
    if find_program(env, program).is_none() {
        return HarnessProbe {
            installed: false,
            version: None,
            readiness: HarnessReadiness::Unknown,
            detail: Some("not installed".to_owned()),
        };
    }
    if is_headless_boot_session(env) {
        return HarnessProbe {
            installed: true,
            version: None,
            readiness: HarnessReadiness::NeedsLoggedInUser,
            detail: Some("running in unattended boot mode without an interactive user session".to_owned()),
        };
    }
    HarnessProbe { installed: true, version: None, readiness: HarnessReadiness::Unknown, detail: None }
}

/// How long a program may take to say its version: past it, a launch goes on without.
const VERSION_BOUND: Duration = Duration::from_secs(2);
/// How long what a program said is good for. The file at its path may only start another (a link,
/// npm's shim), and says nothing of when that one changes.
const VERSION_KEPT: Duration = Duration::from_secs(60);

/// The last answers to `--version`, each with when it was given.
static VERSIONS: Mutex<Vec<(PathBuf, Instant, String)>> = Mutex::new(Vec::new());

/// What the program at `path` prints for `--version`. None where it fails or takes too long, which
/// is not kept: the next launch asks again.
pub(crate) fn version_said(env: &Env, path: &Path) -> Option<String> {
    let versions = || VERSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let kept = versions().iter().find(|(of, at, _)| of == path && at.elapsed() < VERSION_KEPT).cloned();
    if let Some((_, _, said)) = kept {
        return Some(said);
    }
    let done = crate::quota::program_at(env, path).arg("--version").printed_within(VERSION_BOUND).ok()??;
    let said = done.success().then(|| String::from_utf8_lossy(&done.stdout).trim().to_owned())?;
    let mut versions = versions();
    versions.retain(|(of, at, _)| of != path && at.elapsed() < VERSION_KEPT);
    versions.push((path.to_owned(), Instant::now(), said.clone()));
    Some(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked once while its answer is kept; asked again where it failed or gave none.
    #[cfg(unix)]
    #[test]
    fn a_programs_version_is_kept_and_a_failure_is_not() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("PATH", "/usr/bin:/bin")]);
        let program = tmp.path().join("claude");
        let says = |script: &str| {
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        assert_eq!(version_said(&env, &program), None, "no such program");
        says("echo '2.1.318 (Claude Code)'; exit 1");
        assert_eq!(version_said(&env, &program), None, "it failed");
        says("[ \"$1\" = --version ] && echo '2.1.357 (Claude Code)'");
        assert_eq!(version_said(&env, &program).as_deref(), Some("2.1.357 (Claude Code)"));
        says("exit 1");
        assert_eq!(version_said(&env, &program).as_deref(), Some("2.1.357 (Claude Code)"), "kept");
    }

    #[test]
    fn login_commands_come_from_each_harness_and_none_for_an_unknown_one() {
        assert_eq!(login_command_for("claude"), Some(("claude", &["auth", "login"][..])));
        assert_eq!(login_command_for("codex"), Some(("codex", &["login"][..])));
        assert_eq!(login_command_for("muse"), Some(("muse", &["login"][..])));
        assert_eq!(login_command_for("grok"), Some(("grok", &["login"][..])));
        assert_eq!(
            login_command_for("devin"),
            Some(("devin", &["--process-model", "in-process", "auth", "login"][..]))
        );
        // Pi's `auth login` asks for a provider, and agy has no command: each signs in from its
        // own screen.
        assert_eq!(login_command_for("pi"), Some(("pi", &[][..])));
        assert_eq!(login_command_for("agy"), Some(("agy", &[][..])));
        assert!(login_command_for("unknown").is_none());
    }

    #[test]
    fn an_installed_harness_is_neither_ready_nor_needing_login_by_what_is_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let env =
            Env::from_pairs([("PATH", bin_dir.clone().into_os_string()), ("HOME", home.clone().into_os_string())]);
        let missing = probe_harness(&env, "codex");
        assert!(!missing.installed);
        assert_eq!(missing.readiness, HarnessReadiness::Unknown);
        assert_eq!(missing.detail.as_deref(), Some("not installed"));

        let fake_codex = bin_dir.join(if cfg!(windows) { "codex.exe" } else { "codex" });
        std::fs::write(&fake_codex, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let installed = probe_harness(&env, "codex");
        assert!(installed.installed);
        assert_eq!((installed.readiness, installed.detail), (HarnessReadiness::Unknown, None));
        // A credentials file on disk changes nothing: it is not looked for.
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex").join("auth.json"), "{}").unwrap();
        assert_eq!(probe_harness(&env, "codex").readiness, HarnessReadiness::Unknown);
    }
}
