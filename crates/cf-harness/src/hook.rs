//! The hooks a launch adds to its harness: each runs this launch's `cf4 session-role`, written as
//! that harness runs a hook's command on that system. What `cf4` answers is
//! [`crate::session_role`]'s.

use std::path::Path;

use serde_json::{json, Value};

use crate::session_role::PERMISSION_HOOK_TIMEOUT_SECS;
use crate::MemberLaunch;

/// The seconds a harness gives a hook that answers at once.
const QUICK_SECONDS: u64 = 5;

/// How a hook's command is written, by what a harness runs it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Syntax {
    Posix,
    /// `cmd.exe`, handed the command as it is written.
    Cmd,
    /// Its words as they are given. `cmd.exe`, as Muse Code on Windows starts it, runs no quoted
    /// word: there each path is given as a variable whose value holds the quotes.
    Bare,
    /// PowerShell, named in the hook (Devin on Windows).
    PowerShell,
    /// None: the program and its words apart, in Claude Code's exec form.
    Exec,
}

/// What a hook runs `cf4 session-role` for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked<'a> {
    /// The member's role, as a session starts; from the file where no host answers.
    Role(&'a Path),
    /// Nothing: the host is told the session alone.
    Quiet,
    /// What changed of the team, as a turn starts (`BCC-05`).
    Turn,
    /// Mark a turn's start silently, or ask how many messages wait between tool calls.
    MidTurn,
    /// Report a prompt left open with background work, or ask agy to go on (`ITR-04`).
    Stop,
    /// Nothing: the host is told why a Claude Code turn failed.
    StopFailure,
    /// Whether a call of the board's tools is a sub-agent's.
    Guard,
    /// An answer to a permission prompt nobody answered (`m-5570`).
    PermissionTimeout,
}

impl Asked<'_> {
    fn switch(self) -> Option<&'static str> {
        match self {
            Asked::Role(_) => None,
            Asked::Quiet => Some("--quiet"),
            Asked::Turn => Some("--turn"),
            Asked::MidTurn => Some("--mid-turn"),
            Asked::Stop => Some("--stop"),
            Asked::StopFailure => Some("--stop-failure"),
            Asked::Guard => Some("--guard"),
            Asked::PermissionTimeout => Some("--permission-timeout"),
        }
    }

    fn seconds(self) -> u64 {
        match self {
            Asked::PermissionTimeout => PERMISSION_HOOK_TIMEOUT_SECS,
            _ => QUICK_SECONDS,
        }
    }
}

/// The hooks a member's terminal has for its turns, each by its event and what it asks: everyone is
/// told between its tool calls that messages wait, and the Chief and Counsel, as a turn starts, what
/// changed of the team.
pub(crate) fn of_turns(member: &MemberLaunch<'_>) -> &'static [(&'static str, Asked<'static>)] {
    const WAITING: (&str, Asked<'static>) = ("PostToolUse", Asked::MidTurn);
    if member.pre_turn {
        &[("UserPromptSubmit", Asked::Turn), WAITING]
    } else {
        &[WAITING]
    }
}

impl Syntax {
    /// The hook's command; none where one of its paths cannot be written for this shell.
    pub(crate) fn command(self, cf4: &Path, asked: Asked<'_>) -> Option<String> {
        let call = if self == Syntax::PowerShell { "& " } else { "" };
        let mut command = format!("{call}{} session-role", self.quoted(cf4)?);
        let word = match asked {
            Asked::Role(file) => Some(self.quoted(file)),
            _ => asked.switch().map(|switch| Some(switch.to_owned())),
        };
        if let Some(word) = word {
            command.push(' ');
            command.push_str(&word?);
        }
        Some(command)
    }

    /// The hook as a group of an event's hooks, for the tools `matcher` matches (all, where it is
    /// empty); none as [`Syntax::command`] is.
    pub(crate) fn group(self, matcher: &str, cf4: &Path, asked: Asked<'_>) -> Option<Value> {
        let mut hook = json!({ "type": "command", "timeout": asked.seconds() });
        if self == Syntax::Exec {
            let word = match asked {
                Asked::Role(file) => Some(file.to_string_lossy().into_owned()),
                _ => asked.switch().map(str::to_owned),
            };
            hook["command"] = cf4.to_string_lossy().into();
            hook["args"] = std::iter::once("session-role".to_owned()).chain(word).collect();
        } else {
            hook["command"] = self.command(cf4, asked)?.into();
        }
        if self == Syntax::PowerShell {
            hook["shell"] = "powershell".into();
        }
        Some(json!({ "matcher": matcher, "hooks": [hook] }))
    }

    /// `path` as one word of a command, in which this shell expands nothing.
    fn quoted(self, path: &Path) -> Option<String> {
        let raw = path.to_string_lossy();
        match self {
            Syntax::Posix => Some(crate::sh_quoted(&raw)),
            // `cmd.exe` reads `"` and `%` even between double quotes.
            Syntax::Cmd => (!raw.contains(['"', '%'])).then(|| format!("\"{raw}\"")),
            Syntax::PowerShell => powershell_literal(&raw),
            Syntax::Bare | Syntax::Exec => Some(raw.into_owned()),
        }
    }
}

/// `raw` as a PowerShell literal. PowerShell ends one at a curly single quote as at a straight one,
/// and takes any of them doubled as itself. None for a path of more than one line.
fn powershell_literal(raw: &str) -> Option<String> {
    if raw.contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut literal = String::from("'");
    for c in raw.chars() {
        literal.push(c);
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            literal.push(c);
        }
    }
    literal.push('\'');
    Some(literal)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "/Applications/ConsensFlow 4.app/it's/cf4";
    const WINDOWS: &str = r"C:\Program Files\ConsensFlow 4\cf4.exe";

    #[test]
    fn each_shell_is_given_the_command_as_it_reads_one() {
        let role = Path::new("/launch/it's/role.md");
        let of = |syntax: Syntax, cf4: &str, asked| syntax.command(Path::new(cf4), asked);
        assert_eq!(
            of(Syntax::Posix, MAC, Asked::Role(role)).as_deref(),
            Some(r"'/Applications/ConsensFlow 4.app/it'\''s/cf4' session-role '/launch/it'\''s/role.md'")
        );
        for (syntax, expected) in [
            (Syntax::Cmd, r#""C:\Program Files\ConsensFlow 4\cf4.exe" session-role"#),
            (Syntax::PowerShell, r"& 'C:\Program Files\ConsensFlow 4\cf4.exe' session-role"),
        ] {
            for (asked, switch) in [
                (Asked::Quiet, "--quiet"),
                (Asked::Turn, "--turn"),
                (Asked::MidTurn, "--mid-turn"),
                (Asked::Stop, "--stop"),
                (Asked::StopFailure, "--stop-failure"),
                (Asked::Guard, "--guard"),
                (Asked::PermissionTimeout, "--permission-timeout"),
            ] {
                assert_eq!(of(syntax, WINDOWS, asked), Some(format!("{expected} {switch}")));
            }
        }
        assert_eq!(
            of(Syntax::Cmd, WINDOWS, Asked::Role(Path::new(r"C:\its launch\role.md"))).as_deref(),
            Some(r#""C:\Program Files\ConsensFlow 4\cf4.exe" session-role "C:\its launch\role.md""#)
        );
        assert_eq!(
            of(Syntax::Bare, "%CF4%", Asked::Role(Path::new("%ROLE%"))).as_deref(),
            Some("%CF4% session-role %ROLE%")
        );
        assert_eq!(
            of(Syntax::PowerShell, "C:\\O'Neil \u{2019}$HOME`%PATH%\\cf4.exe", Asked::Turn).as_deref(),
            Some("& 'C:\\O''Neil \u{2019}\u{2019}$HOME`%PATH%\\cf4.exe' session-role --turn")
        );
    }

    #[test]
    fn a_path_a_shell_would_read_otherwise_than_meant_has_no_hook() {
        let odd = |syntax: Syntax, cf4: &str| {
            let cf4 = Path::new(cf4);
            assert_eq!(syntax.command(cf4, Asked::Turn), None, "{syntax:?} {cf4:?}");
            assert_eq!(syntax.group("", cf4, Asked::Turn), None, "{syntax:?} {cf4:?}");
        };
        for cf4 in [r"C:\bad%PATH%\cf4.exe", "C:\\bad\"quote\\cf4.exe"] {
            odd(Syntax::Cmd, cf4);
        }
        for broken in ["C:\\a\nb\\cf4.exe", "C:\\a\rb\\cf4.exe", "C:\\a\0b\\cf4.exe"] {
            odd(Syntax::PowerShell, broken);
        }
        assert_eq!(Syntax::Cmd.command(Path::new(WINDOWS), Asked::Role(Path::new(r"C:\bad%PATH%\role.md"))), None);
    }

    #[test]
    fn a_group_is_the_hook_for_the_tools_it_is_for() {
        assert_eq!(
            Syntax::Posix.group("^mcp__cf-board__", Path::new("/a b/cf4"), Asked::Guard),
            Some(json!({ "matcher": "^mcp__cf-board__", "hooks": [
                { "type": "command", "command": "'/a b/cf4' session-role --guard", "timeout": 5 }
            ]}))
        );
        assert_eq!(
            Syntax::PowerShell.group("", Path::new(WINDOWS), Asked::MidTurn),
            Some(json!({ "matcher": "", "hooks": [{
                "type": "command",
                "shell": "powershell",
                "command": r"& 'C:\Program Files\ConsensFlow 4\cf4.exe' session-role --mid-turn",
                "timeout": 5,
            }]}))
        );
        // A prompt is answered past the wait `cf4` gives it, never before.
        let prompt = Syntax::Posix.group("", Path::new("/a b/cf4"), Asked::PermissionTimeout).unwrap();
        assert_eq!(prompt["hooks"][0]["timeout"], PERMISSION_HOOK_TIMEOUT_SECS);
    }

    /// No shell reads the exec form: any path is run as it is.
    #[test]
    fn the_exec_form_names_cf4_as_it_is_with_its_words_apart() {
        for cf4 in [WINDOWS, r"C:\odd%PATH%\cf4.exe", "C:\\odd\"quote\\cf4.exe"] {
            assert_eq!(
                Syntax::Exec.group("", Path::new(cf4), Asked::MidTurn),
                Some(json!({ "matcher": "", "hooks": [{
                    "type": "command",
                    "command": cf4,
                    "args": ["session-role", "--mid-turn"],
                    "timeout": 5,
                }]}))
            );
        }
    }

    /// The program a hook names is run whatever is in its path, handed the role's file as one word,
    /// and left the event on its input. `findstr` stands in for `cf4`: it prints the lines that hold
    /// `session-role`, of the file it is given or of its input.
    #[cfg(windows)]
    #[test]
    #[allow(clippy::disallowed_methods, reason = "the shells themselves are what is tested")]
    fn powershell_and_cmd_run_a_hook_as_it_is_written() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("O'Neil $HOME `%PATH% & co");
        std::fs::create_dir(&folder).unwrap();
        let (cf4, role_file) = (folder.join("cf4.exe"), folder.join("role.md"));
        let system = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(Path::new(&system).join("System32").join("findstr.exe"), &cf4).unwrap();
        std::fs::write(&role_file, "session-role: chief\r\n").unwrap();
        let ran = |shell: &str, args: &[&str], command: &str, event: &str| {
            let mut shell = Command::new(shell)
                .args(args)
                .arg(command)
                .env("CF4_PATH", format!("\"{}\"", cf4.display()))
                .env("ROLE_PATH", format!("\"{}\"", role_file.display()))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            shell.stdin.take().unwrap().write_all(event.as_bytes()).unwrap();
            String::from_utf8(shell.wait_with_output().unwrap().stdout).unwrap().trim().to_owned()
        };
        let event = "{\"heard by\": \"session-role\"}";
        for (shell, args, syntax, cf4, role_file) in [
            (
                "powershell.exe",
                &["-NoProfile", "-NonInteractive", "-Command"][..],
                Syntax::PowerShell,
                &*cf4,
                &*role_file,
            ),
            ("cmd.exe", &["/C"], Syntax::Bare, Path::new("%CF4_PATH%"), Path::new("%ROLE_PATH%")),
        ] {
            let role = syntax.command(cf4, Asked::Role(role_file)).unwrap();
            assert_eq!(ran(shell, args, &role, ""), "session-role: chief", "{shell}");
            // `findstr` knows no switch of `cf4`'s, and reads its input where it is given no file.
            let turn = syntax.command(cf4, Asked::Turn).unwrap();
            let on_its_input = turn.strip_suffix(" --turn").unwrap();
            assert_eq!(ran(shell, args, on_its_input, &format!("{event}\r\n")), event, "{shell}");
        }
    }
}
