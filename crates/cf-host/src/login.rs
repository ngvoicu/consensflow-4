//! The environment of the person's login shell, which the window starts the host with, as
//! ConsensFlow 3's app starts its daemon (`app/src-tauri/src/daemon_command.rs`): an app the
//! Finder opens has the PATH `/usr/bin:/bin:/usr/sbin:/sbin` and little else, and a team
//! member's terminal needs the non-secret folders and locale settings from the user's shell
//! (`PATH`, `LANG`, `LC_*`, proxy/cert settings, XDG and toolchain directories).
//!
//! Only an explicit non-secret allowlist ([`ALLOWED`]) is requested from the login shell so
//! credentials exported in shell rc files (`*_API_KEY`, `*_TOKEN`, `*_SECRET`, etc.) are never
//! read into application memory or forwarded. If `-ilc` fails or times out, `-lc` for `PATH`
//! alone is used as fallback. No shell is asked on Windows.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

use cf_base::env::Env;

/// Explicit non-secret variables requested from the user's login shell.
/// Credentials and arbitrary user exports are never printed or read into memory.
const ALLOWED: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_COLLATE",
    "COLORTERM",
    "TZ",
    "EDITOR",
    "VISUAL",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "PI_CODING_AGENT_DIR",
    "PI_CODING_AGENT_SESSION_DIR",
    "SSH_AUTH_SOCK",
    "HOMEBREW_PREFIX",
    "HOMEBREW_CELLAR",
    "HOMEBREW_REPOSITORY",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOBIN",
    "VOLTA_HOME",
    "NVM_DIR",
    "BUN_INSTALL",
    "PNPM_HOME",
    "PYENV_ROOT",
    "UV_CACHE_DIR",
    "MISE_DATA_DIR",
    "ASDF_DATA_DIR",
];

/// How long the login shell has to answer. One answers in well under a second on a machine at
/// rest; ConsensFlow 3 found one on the owner's Mac, at load 17 from builds, that had not in
/// five seconds, and gave it thirty.
pub const LIMIT: Duration = Duration::from_secs(30);

/// What the login shell gave the host, and what is to be said when it gave nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Login {
    /// The variables the host is started with, over the window's own.
    pub given: Vec<(OsString, OsString)>,
    /// That a login shell was asked and gave no PATH within the limit; none when it did, or
    /// when none was asked.
    pub unanswered: Option<String>,
}

/// Asks the login shell `SHELL` of `env` for its environment, within `limit`.
pub fn environment(env: &Env, limit: Duration) -> Login {
    let Some(shell) = env.path("SHELL").filter(|_| !cfg!(windows)) else {
        return Login::default();
    };
    let (path, whole) = std::thread::scope(|both| {
        let path = both.spawn(|| login_path(&shell, limit));
        let whole = interactive_environment(&shell, limit);
        (path.join().ok().flatten(), whole)
    });
    let whole = whole.unwrap_or_default();
    let mut given: Vec<(OsString, OsString)> = whole
        .into_iter()
        .filter(|(name, _)| is_allowed(name) && !not_taken(name) && !kept_from_the_window(env, name))
        .collect();
    if !given.iter().any(|(name, _)| name == "PATH") {
        if let Some(path) = path {
            given = vec![(OsString::from("PATH"), path)];
        }
    }
    let unanswered = given.is_empty().then(|| {
        format!(
            "the login shell {} gave no PATH within {} s; the host runs on the window's PATH, with \
             the system's folders of programs after it",
            shell.display(),
            limit.as_secs_f32()
        )
    });
    Login { given, unanswered }
}

/// Requests only the explicit non-secret allowlist (`ALLOWED`) from the interactive login shell
/// (`-ilc`), never dumping `env -0` or reading arbitrary secret variables into memory.
fn interactive_environment(shell: &Path, limit: Duration) -> Option<Vec<(OsString, OsString)>> {
    let marker = marker("env");
    let names = ALLOWED.join(" ");
    let script = format!(
        "printf '{marker}'; \
         for k in {names}; do \
           eval \"cf4_set=\\${{$k+x}}\"; \
           if [ -n \"$cf4_set\" ]; then \
             eval \"cf4_val=\\$$k\"; \
             printf '%s=%s\\0' \"$k\" \"$cf4_val\"; \
           fi; \
         done; \
         printf '{marker}'"
    );
    let printed = asked(shell, &["-ilc", &script], &marker, limit)?;
    let vars: Vec<(OsString, OsString)> = printed.split(|&byte| byte == 0).filter_map(variable).collect();
    vars.iter().any(|(name, _)| name == "PATH").then_some(vars)
}

fn is_allowed(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    ALLOWED.contains(&&*text)
}

/// The PATH of the shell asked as a login shell (`-lc`).
fn login_path(shell: &Path, limit: Duration) -> Option<OsString> {
    let marker = marker("path");
    let printed = asked(shell, &["-lc", &format!("printf '{marker}%s{marker}' \"$PATH\"")], &marker, limit)?;
    (!printed.is_empty()).then(|| os(&printed))
}

/// What `shell` printed between two `marker`s, when it ended well within `limit`.
fn asked(shell: &Path, args: &[&str], marker: &str, limit: Duration) -> Option<Vec<u8>> {
    let done = cf_process::Program::new(shell).args(args.iter().copied()).printed_within(limit).ok()??;
    if !done.success() {
        return None;
    }
    let marker = marker.as_bytes();
    let first = find(&done.stdout, marker)? + marker.len();
    let second = find(&done.stdout[first..], marker)?;
    Some(done.stdout[first..first + second].to_vec())
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|window| window == what)
}

/// A marker no login file prints, for what is read of `what`.
fn marker(what: &str) -> String {
    use std::hash::BuildHasher as _;
    format!("<consensflow4-{what}-{:016x}>", std::hash::RandomState::new().hash_one(std::process::id()))
}

/// A `NAME=value` of `env -0`'s; none for an entry with no name.
fn variable(entry: &[u8]) -> Option<(OsString, OsString)> {
    let equals = entry.iter().position(|&byte| byte == b'=')?;
    (equals > 0).then(|| (os(&entry[..equals]), os(&entry[equals + 1..])))
}

#[cfg(unix)]
fn os(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt as _;
    OsString::from_vec(bytes.to_vec())
}

#[cfg(not(unix))]
fn os(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

/// Whether `name` is a harness's home the window was started with, which the shell does not
/// replace.
fn kept_from_the_window(env: &Env, name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    HOMES.contains(&&*name) && env.os(&name).is_some_and(|value| !value.is_empty())
}

/// The harnesses' homes, which a window started with its own (a test's, a live run's) keeps
/// over what the shell says; where the window has none, the shell's is taken.
const HOMES: [&str; 2] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME"];

/// The variables of the shell's environment the host is not given: where the shell was and
/// how deep, the last command it ran, the terminal it was asked in, which is no team member's;
/// ConsensFlow's own (`CONSENSFLOW_*`, `CONSENSFLOW4_*`, `CF_*`, `CF4_*`), so that an rc's home
/// never replaces the one the window was started with; a harness session's own marks; and the
/// dynamic loader's, on purpose: a library an rc injects is not given to every agent started.
fn not_taken(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    matches!(&*text, "PWD" | "OLDPWD" | "SHLVL" | "_")
        || ["TERM", "CONSENSFLOW_", "CONSENSFLOW4_", "CF_", "CF4_", "DYLD_", "LD_"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
        || cf_panes::session_variables::is_session_variable(name)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A stand-in login shell: it sets what `rc` says, prints what a login file may print
    /// when asked as a terminal's, and runs the command it was asked.
    fn shell(dir: &Path, rc: &str) -> std::path::PathBuf {
        let at = dir.join("zsh");
        std::fs::write(
            &at,
            format!("#!/bin/sh\n{rc}\ncase \"$1\" in -ilc) echo 'Now using node v22';; esac\nexec /bin/sh -c \"$2\"\n"),
        )
        .unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        at
    }

    fn given(login: &Login, name: &str) -> Option<String> {
        login.given.iter().find(|(n, _)| n == name).map(|(_, v)| v.to_string_lossy().into_owned())
    }

    #[test]
    fn the_host_is_given_only_allowlisted_non_secret_login_shell_variables() {
        let dir = tempfile::tempdir().unwrap();
        let sh = shell(
            dir.path(),
            "export PATH=/rc/bin:/usr/bin:/bin LANG=en_US.UTF-8 HTTP_PROXY=http://proxy.local:8080 \
             ANTHROPIC_API_KEY=sk-ant-secret123 OPENAI_API_KEY=sk-openai-secret456 FROM_RC=yes \
             CONSENSFLOW4_HOME=/rc/home CF4_SOCKET=/rc/sock PWD=/rc CLAUDECODE=1 \
             DYLD_INSERT_LIBRARIES=/rc/lib CLAUDE_CONFIG_DIR=/rc/claude CODEX_HOME=/rc/codex",
        );
        // The window was started with a Claude Code home of its own, and no Codex one.
        let env = Env::from_pairs([("SHELL", sh.as_os_str()), ("CLAUDE_CONFIG_DIR", OsStr::new("/app/claude"))]);
        let login = environment(&env, Duration::from_secs(10));
        assert_eq!(given(&login, "PATH").as_deref(), Some("/rc/bin:/usr/bin:/bin"));
        assert_eq!(given(&login, "LANG").as_deref(), Some("en_US.UTF-8"));
        assert_eq!(given(&login, "HTTP_PROXY").as_deref(), Some("http://proxy.local:8080"));
        assert_eq!(given(&login, "CODEX_HOME").as_deref(), Some("/rc/codex"));
        for not in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "FROM_RC",
            "CONSENSFLOW4_HOME",
            "CF4_SOCKET",
            "PWD",
            "CLAUDECODE",
            "DYLD_INSERT_LIBRARIES",
            "CLAUDE_CONFIG_DIR",
        ] {
            assert_eq!(given(&login, not), None, "{not}");
        }
        assert_eq!(login.unanswered, None);
    }

    #[test]
    fn a_shell_whose_rc_fails_gives_its_login_path_alone() {
        let dir = tempfile::tempdir().unwrap();
        let sh =
            shell(dir.path(), "export PATH=/login/bin:/usr/bin:/bin FROM_RC=yes\ncase \"$1\" in -ilc) exit 1;; esac");
        let login = environment(&Env::from_pairs([("SHELL", sh.as_os_str())]), Duration::from_secs(10));
        assert_eq!(login.given, vec![(OsString::from("PATH"), OsString::from("/login/bin:/usr/bin:/bin"))]);
    }

    #[test]
    fn a_shell_that_does_not_answer_in_time_gives_nothing_and_that_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let sh = shell(dir.path(), "sleep 30");
        let began = std::time::Instant::now();
        let login = environment(&Env::from_pairs([("SHELL", sh.as_os_str())]), Duration::from_millis(400));
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        assert!(login.given.is_empty());
        let said = login.unanswered.unwrap();
        assert!(said.contains("gave no PATH within") && said.contains("zsh"), "{said}");
    }

    #[test]
    fn no_shell_is_asked_where_none_is_named() {
        assert_eq!(environment(&Env::from_pairs([("PATH", "/usr/bin")]), Duration::from_secs(1)), Login::default());
    }
}
