//! Boards that share one folder (`multi-project-same-folder`): a harness told by a member's own
//! arguments to take up the latest conversation in its folder, or to offer a pick of those
//! there, could take up another board's.

use super::*;

/// How `harness` is told which one conversation to take up, where a member's own arguments
/// have it take up the latest in its folder, or offer a pick of those there, naming none; none
/// where they do not. By each harness's `--help`: `-c`/`--continue` takes up the latest; the
/// `--resume` of Claude Code, Devin and agy (and agy's `--conversation`) names one by the id
/// beside it, and offers a pick without one; Pi's `--resume` always offers a pick. Grok Build's, and
/// its `--fork`, take up the latest without one, count back from it with `-1`, and look any word that is
/// no id up among the titles there. Codex and
/// Muse Code, whose `-c` is a setting, read the word right after `resume` (or Codex's `fork`) as
/// the session, unless it is `--last` or an option. What follows a bare `--` is no option.
fn names_none(harness: &str, own_args: &[String]) -> Option<&'static str> {
    let words: Vec<&str> = own_args.iter().map(String::as_str).take_while(|word| *word != "--").collect();
    let given = |options: &[&str]| {
        words.iter().any(|word| {
            options
                .iter()
                .any(|option| word.strip_prefix(option).is_some_and(|rest| rest.is_empty() || rest.starts_with('=')))
        })
    };
    let alone = |options: &[&str]| {
        words
            .iter()
            .enumerate()
            .any(|(at, word)| options.contains(word) && words.get(at + 1).is_none_or(|next| next.starts_with('-')))
    };
    let names_no_session = |commands: &[&str]| {
        words.iter().position(|word| commands.contains(word)).is_some_and(|at| {
            let after = &words[at + 1..];
            after.contains(&"--last") || after.first().is_none_or(|first| first.starts_with('-'))
        })
    };
    match harness {
        "claude" | "devin" => (given(&["-c", "--continue"]) || alone(&["-r", "--resume"])).then_some("--resume <id>"),
        "grok" => {
            let no_id = words.iter().enumerate().any(|(at, word)| {
                let session = match *word {
                    "-r" | "--resume" | "--fork" => Some(words.get(at + 1).copied().unwrap_or_default()),
                    word => ["-r=", "-r", "--resume=", "--fork="].iter().find_map(|option| word.strip_prefix(option)),
                };
                session.is_some_and(|session| uuid::Uuid::parse_str(session).is_err())
            });
            (given(&["-c", "--continue"]) || no_id).then_some("--resume <id>")
        }
        "agy" => (given(&["-c", "--continue"]) || alone(&["-r", "--resume", "--conversation"]))
            .then_some("--conversation <id>"),
        "pi" => given(&["-c", "--continue", "-r", "--resume"]).then_some("--session <id>"),
        "codex" => names_no_session(&["resume", "fork"]).then_some("resume <id>, the id right after resume"),
        "muse" => names_no_session(&["resume"]).then_some("resume <id>, the id right after resume"),
        _ => None,
    }
}

impl BoardRuntime {
    /// Every board on this host in the folder `dir`, as it was resolved: several may share one.
    pub(super) fn boards_in_folder(&self, dir: &str) -> Result<Vec<Project>, cf_ledger::LedgerError> {
        let folder = cf_base::paths::canonical(Path::new(dir)).unwrap_or_else(|_| PathBuf::from(dir));
        let in_folder = |other: &Project| {
            other.dir == dir || cf_base::paths::canonical(Path::new(&other.dir)).is_ok_and(|d| d == folder)
        };
        Ok(self.board.ledger().projects()?.into_iter().filter(in_folder).collect())
    }

    /// Refuses a member's own arguments that have `harness` take up the latest conversation in
    /// the folder `dir`, or offer a pick of those there, while a board other than `own` works in
    /// that folder too: the latest there could be that board's. A conversation named by its id,
    /// and a folder of one board's alone, are as they were.
    pub(super) fn check_latest_in_shared_folder(
        &self,
        dir: &str,
        own: Option<i64>,
        harness: &str,
        own_args: &[String],
    ) -> Result<(), String> {
        let Some(named_by) = names_none(harness, own_args) else { return Ok(()) };
        let others: Vec<String> = self
            .boards_in_folder(dir)
            .map_err(|why| why.to_string())?
            .into_iter()
            .filter(|other| Some(other.id) != own)
            .map(|other| other.slug)
            .collect();
        if others.is_empty() {
            return Ok(());
        }
        Err(format!(
            "its own arguments have {harness} take up the latest conversation in {dir}, or offer a pick of \
             those there, and another board works in that folder too ({}): it could be that board's. Name \
             the one to take up ({named_by}), or leave that out of its arguments",
            others.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::names_none;

    fn of(harness: &str, words: &[&str]) -> Option<&'static str> {
        names_none(harness, &words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>())
    }

    const GROK_ID: &str = "4f1c2d3e-0000-4000-8000-000000000001";

    /// The forms each harness's `--help` gives for its latest conversation, or a pick of those,
    /// in its folder; and those that name one, keep none, or are no such thing at all.
    #[test]
    fn the_latest_conversation_or_a_pick_is_told_apart_from_one_named_for_each_harness() {
        let latest: &[(&str, &[&str])] = &[
            ("claude", &["-c"]),
            ("claude", &["--continue", "--fork-session"]),
            ("claude", &["--resume"]),
            ("claude", &["-r", "--verbose"]),
            ("devin", &["--continue"]),
            ("devin", &["-r"]),
            ("grok", &["-c"]),
            ("grok", &["--continue=true"]),
            ("grok", &["--continue", "--fork-session"]),
            ("grok", &["-r"]),
            ("grok", &["--resume"]),
            ("grok", &["--resume", "--verbose"]),
            ("grok", &["--resume="]),
            ("grok", &["--resume=-1"]),
            ("grok", &["--resume", "-1"]),
            ("grok", &["--resume", "2"]),
            ("grok", &["-r=-1"]),
            ("grok", &["-r", "-1"]),
            ("grok", &["-r-1"]),
            ("grok", &["-rTITLE"]),
            ("grok", &["-rfix=login"]),
            ("grok", &["--fork"]),
            ("grok", &["--fork", "--verbose"]),
            ("grok", &["--fork="]),
            ("grok", &["--fork=-1"]),
            ("grok", &["--fork", "-1"]),
            ("grok", &["--fork", "fix-login-bug"]),
            ("grok", &["--resume", GROK_ID, "--fork"]),
            ("agy", &["-c", "--mode", "plan"]),
            ("agy", &["--resume"]),
            ("pi", &["-c"]),
            ("pi", &["--resume"]),
            ("pi", &["-r", "fix it"]),
            ("codex", &["resume", "--last"]),
            ("codex", &["-a", "never", "resume"]),
            ("codex", &["resume", "--all"]),
            ("codex", &["fork", "--last"]),
            ("codex", &["-c", "model=\"o3\"", "fork"]),
            ("muse", &["resume"]),
            ("muse", &["--yolo", "resume", "--last"]),
        ];
        for (harness, words) in latest {
            assert!(of(harness, words).is_some(), "{harness} {words:?}");
        }
        let not: &[(&str, &[&str])] = &[
            ("claude", &["--resume", "4f1c2d3e"]),
            ("claude", &["--resume=4f1c2d3e"]),
            ("claude", &["--session-id", "4f1c2d3e"]),
            ("claude", &["--no-session-persistence"]),
            ("claude", &["--", "--continue"]),
            ("claude", &["--continued"]),
            ("claude", &[]),
            ("devin", &["-r", "four-fall"]),
            ("grok", &["--resume", GROK_ID]),
            ("grok", &["--resume", GROK_ID, "--fork-session"]),
            ("grok", &["-r=4f1c2d3e-0000-4000-8000-000000000001"]),
            ("grok", &["-r4f1c2d3e-0000-4000-8000-000000000001"]),
            ("grok", &["--fork", GROK_ID]),
            ("grok", &["--fork=4f1c2d3e-0000-4000-8000-000000000001"]),
            ("grok", &["--session-id", GROK_ID]),
            ("grok", &["--", "--resume"]),
            ("agy", &["--conversation", "x"]),
            ("agy", &["-r", "x"]),
            ("pi", &["--session", "x"]),
            ("pi", &["--session-id", "x"]),
            ("pi", &["--fork", "x"]),
            ("pi", &["--no-session"]),
            ("codex", &["resume", "4f1c2d3e"]),
            ("codex", &["fork", "4f1c2d3e", "go on"]),
            // Codex's and Muse Code's `-c` is a setting, not "continue".
            ("codex", &["-c", "model=\"resume\""]),
            ("codex", &["-c", "x=1"]),
            ("muse", &["-c", "a.b=1", "resume", "s-1"]),
            ("muse", &["-c", "x=1"]),
            ("mock", &["-c", "--resume"]),
        ];
        for (harness, words) in not {
            assert_eq!(of(harness, words), None, "{harness} {words:?}");
        }
    }
}
