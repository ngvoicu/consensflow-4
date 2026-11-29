//! What a `cf4` command line asks for.

use std::path::{Path, PathBuf};

use cf_proto::{BoardCall, SeatRole};

pub const USAGE: &str = "\
cf4: the ConsensFlow board from the command line

For an agent in a seat
  cf4 inbox                           read what is new for you
  cf4 task show                       read the task you hold again
  cf4 task finish \"<result>\"          report your task's result, in one line
  cf4 ask \"<question>\"                ask the Chief (the Chief asks the person)
  cf4 answer <m-n> \"<answer>\"         answer a question put to you
  cf4 say <seat|you> \"<text>\"         write to a seat, or to the person (\"you\")

For the Chief, and for you
  cf4 board [--watch]                 seats, their live status, and tasks
  cf4 task new \"<title>\" [--brief \"<text>\"] [--to <seat>]
  cf4 task assign <T-n> <seat>        give a task to a worker; its copy is made
  cf4 task show [T-n]
  cf4 task diff <T-n>                 what the task changed
  cf4 task accept <T-n>               merge a done task into the project
  cf4 task rework <T-n> \"<note>\"      send a done task back

You only, from a terminal of your own
  cf4 screen <seat>                   what a seat's terminal shows now
  cf4 host stop                       end the host and every terminal it runs
  cf4 project add [<folder>] [--name <name>]
  cf4 project list                    each project's short name, its name, its folder
  cf4 project rename \"<name>\"         another name to show it by; its short name stays
  cf4 project describe \"<text>\"       one line of your own about it; empty takes it away
  cf4 harnesses                       the harnesses this host runs, and which are installed
  cf4 seat add <name> --harness <harness> [--role chief|worker] [--model <model>]
               [-- <your own arguments for the harness>]
  cf4 seat change <name> --harness <harness> [--model <model>] [-- <your own arguments>]
                                      what it runs on from its next start, said whole
  cf4 copy remove <T-n> [--anyway]    remove the copy the board kept when a task was accepted
  cf4 seat stop <name>                end a seat's terminal; it is not started again by itself
  cf4 seat start <name>               let it be started again, and start it now if it has work

Anywhere
  --project <short name|folder>       which project (default: the folder you are in); a
                                      folder is written as a path: ./sub, /work/project
  --socket <path>                     which host
  --json                              the reply as JSON
  cf4 mcp                             the same board as an MCP server on stdin/stdout
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Mcp,
    /// Run by a harness's own hook as a turn of the agent's ends, and by nobody else: it
    /// leaves what the agent said in this file. Never an error, whatever it is handed.
    TurnSaid { to: Option<PathBuf> },
    Board { watch: bool },
    Screen { seat: String },
    HostStop,
    Call(BoardCall),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub socket: Option<PathBuf>,
    pub project: Option<String>,
    pub json: bool,
    pub command: Command,
}

/// Takes `--name value` out of the words, if it is there.
fn option(words: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
    let Some(at) = words.iter().position(|word| word == name) else {
        return Ok(None);
    };
    if at + 1 >= words.len() {
        return Err(format!("{name} needs a value"));
    }
    let value = words.remove(at + 1);
    words.remove(at);
    Ok(Some(value))
}

/// Takes `--name` out of the words, and says whether it was there.
fn switch(words: &mut Vec<String>, name: &str) -> bool {
    match words.iter().position(|word| word == name) {
        Some(at) => {
            words.remove(at);
            true
        }
        None => false,
    }
}

fn text_of(words: &[String], what: &str) -> Result<String, String> {
    let text = words.join(" ");
    if text.trim().is_empty() {
        Err(format!("{what} is missing"))
    } else {
        Ok(text)
    }
}

fn one<'a>(words: &'a [String], at: usize, what: &str) -> Result<&'a str, String> {
    words
        .get(at)
        .map(String::as_str)
        .ok_or_else(|| format!("{what} is missing"))
}

fn looks_like_a_task(word: &str) -> bool {
    let rest = word.strip_prefix("T-").or_else(|| word.strip_prefix("t-"));
    rest.is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

pub fn parse(args: &[String], cwd: &Path) -> Result<Invocation, String> {
    // Everything after a bare `--` is taken as written.
    let (head, tail) = match args.iter().position(|arg| arg == "--") {
        Some(at) => (&args[..at], &args[at + 1..]),
        None => (args, &args[args.len()..]),
    };
    let mut words: Vec<String> = head.to_vec();
    let socket = option(&mut words, "--socket")?.map(PathBuf::from);
    let project = option(&mut words, "--project")?;
    let json = switch(&mut words, "--json");

    // What comes after `--` is read by the commands that take free words. Any other is
    // refused rather than run without them: what was left unread was what was meant.
    let tail_read = std::cell::Cell::new(false);
    let tail_of = || {
        tail_read.set(true);
        tail
    };
    // The command as it was written, for what is said of it afterwards.
    let written = words.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
    let verb: Vec<&str> = words.iter().take(2).map(String::as_str).collect();
    let command = match verb.as_slice() {
        [] | ["help" | "--help" | "-h", ..] => Command::Help,
        ["mcp", ..] => Command::Mcp,
        ["turn-said", ..] => Command::TurnSaid {
            to: words.get(1).map(PathBuf::from),
        },
        ["host", "stop"] => Command::HostStop,
        ["board" | "status", ..] => Command::Board {
            watch: switch(&mut words, "--watch"),
        },
        ["screen", ..] => Command::Screen {
            seat: one(&words, 1, "which seat")?.to_owned(),
        },
        ["inbox", ..] => Command::Call(BoardCall::Inbox),
        ["ask", ..] => Command::Call(BoardCall::Ask {
            question: text_of(&[&words[1..], tail_of()].concat(), "the question")?,
        }),
        ["say", ..] => Command::Call(BoardCall::Say {
            to: one(&words, 1, "who to write to")?.to_owned(),
            body: text_of(&[words.get(2..).unwrap_or(&[]), tail_of()].concat(), "the text")?,
        }),
        ["answer", ..] => Command::Call(BoardCall::Answer {
            message_id: one(&words, 1, "which question (m-<n>)")?.to_owned(),
            body: text_of(&[words.get(2..).unwrap_or(&[]), tail_of()].concat(), "the answer")?,
        }),
        ["project", "list"] => Command::Call(BoardCall::ProjectList),
        ["project", "add"] => {
            let name = option(&mut words, "--name")?;
            // From the person's home it goes as it is written, and the host reads it: a
            // shell leaves `~` as it is inside quotes, and joined to where the person is it
            // named a folder of that spelling there.
            let from_home = |dir: &str| dir == "~" || dir.starts_with("~/");
            // The folder, before `--` or after it, as a script writes a path that may begin
            // with a dash. One, and not ignored: left unread, the folder the person is in
            // was added in its place.
            let after = tail_of();
            if words.len() + after.len() > 3 {
                return Err("project add takes one folder".to_owned());
            }
            let dir = match words.get(2).or_else(|| after.first()) {
                None => cwd.to_path_buf(),
                Some(dir) if from_home(dir) => PathBuf::from(dir),
                Some(dir) => cwd.join(dir),
            };
            Command::Call(BoardCall::ProjectAdd {
                dir: dir.to_string_lossy().into_owned(),
                name,
            })
        }
        ["seat", "add"] => {
            let role = match option(&mut words, "--role")?.as_deref() {
                None | Some("worker") => SeatRole::Worker,
                Some("chief") => SeatRole::Chief,
                Some(other) => return Err(format!("a seat's role is chief or worker, not {other}")),
            };
            let harness = option(&mut words, "--harness")?
                .ok_or("say which harness the seat runs: --harness <harness>")?;
            let model = option(&mut words, "--model")?;
            Command::Call(BoardCall::SeatAdd {
                name: one(&words, 2, "the seat's name")?.to_owned(),
                role,
                harness,
                model,
                args: tail_of().to_vec(),
            })
        }
        ["project", "rename"] => Command::Call(BoardCall::ProjectRename {
            name: text_of(&[words.get(2..).unwrap_or(&[]), tail_of()].concat(), "the name")?,
        }),
        // Empty takes the description away, so no text is not an error here.
        ["project", "describe"] => Command::Call(BoardCall::ProjectDescribe {
            description: [words.get(2..).unwrap_or(&[]), tail_of()].concat().join(" "),
        }),
        ["harnesses", ..] => Command::Call(BoardCall::Harnesses),
        ["seat", "change"] => {
            let harness = option(&mut words, "--harness")?
                .ok_or("say which harness the seat runs: --harness <harness>")?;
            let model = option(&mut words, "--model")?;
            Command::Call(BoardCall::SeatChange {
                name: one(&words, 2, "the seat's name")?.to_owned(),
                harness,
                model,
                args: tail_of().to_vec(),
            })
        }
        ["seat", "stop"] => Command::Call(BoardCall::SeatStop {
            name: one(&words, 2, "the seat's name")?.to_owned(),
        }),
        ["seat", "start"] => Command::Call(BoardCall::SeatStart {
            name: one(&words, 2, "the seat's name")?.to_owned(),
        }),
        ["copy", "remove"] => {
            let anyway = switch(&mut words, "--anyway");
            Command::Call(BoardCall::CopyRemove {
                task_id: one(&words, 2, "the task, as T-<n>")?.to_owned(),
                anyway,
            })
        }
        ["task", "new"] => {
            let brief = option(&mut words, "--brief")?.unwrap_or_default();
            let assignee = option(&mut words, "--to")?;
            Command::Call(BoardCall::TaskNew {
                title: text_of(&[words.get(2..).unwrap_or(&[]), tail_of()].concat(), "the title")?,
                brief,
                assignee,
            })
        }
        ["task", "assign"] => Command::Call(BoardCall::TaskAssign {
            task_id: one(&words, 2, "which task (T-<n>)")?.to_owned(),
            seat: one(&words, 3, "which seat")?.to_owned(),
        }),
        // With no task named, a seat's own.
        ["task", "show"] => Command::Call(BoardCall::TaskShow {
            task_id: words.get(2).map(|word| (*word).to_owned()),
        }),
        ["task", "diff"] => Command::Call(BoardCall::TaskDiff {
            task_id: one(&words, 2, "which task (T-<n>)")?.to_owned(),
        }),
        ["task", "accept"] => Command::Call(BoardCall::TaskAccept {
            task_id: one(&words, 2, "which task (T-<n>)")?.to_owned(),
        }),
        ["task", "rework"] => Command::Call(BoardCall::TaskRework {
            task_id: one(&words, 2, "which task (T-<n>)")?.to_owned(),
            note: text_of(&[words.get(3..).unwrap_or(&[]), tail_of()].concat(), "what to change")?,
        }),
        ["task", "finish"] => {
            let rest = words.get(2..).unwrap_or(&[]);
            // A task may be named first; without one it is the task the seat holds.
            let (task_id, rest) = match rest.split_first() {
                Some((first, more)) if looks_like_a_task(first) && !(more.is_empty() && tail_of().is_empty()) => {
                    (Some(first.clone()), more)
                }
                _ => (None, rest),
            };
            Command::Call(BoardCall::TaskFinish {
                task_id,
                result: text_of(&[rest, tail_of()].concat(), "the result")?,
            })
        }
        other => return Err(format!("cf4 has no command {:?}", other.join(" "))),
    };
    // A harness's hook is never an error, whatever it is handed.
    let is_hook = matches!(command, Command::TurnSaid { .. });
    if !tail.is_empty() && !tail_read.get() && !is_hook {
        return Err(format!(
            "cf4 {written} takes nothing after --: {:?} would have been left unread",
            tail.join(" ")
        ));
    }
    Ok(Invocation {
        socket,
        project,
        json,
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &[&str]) -> Result<Invocation, String> {
        let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
        parse(&args, Path::new("/work/demo"))
    }

    fn call(line: &[&str]) -> BoardCall {
        match parsed(line).unwrap().command {
            Command::Call(call) => call,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_comes_after_two_dashes_is_read_or_refused_and_never_dropped() {
        // A folder written after `--`, as a script writes a path, is the folder: left
        // unread, the folder the person was in was added in its place.
        let added = |line: &[&str]| match call(line) {
            BoardCall::ProjectAdd { dir, name } => (dir, name),
            other => panic!("{other:?}"),
        };
        assert_eq!(added(&["project", "add"]), ("/work/demo".to_owned(), None));
        assert_eq!(added(&["project", "add", "/src/new"]).0, "/src/new");
        assert_eq!(
            added(&["project", "add", "--name", "New Source", "--", "/src/new"]),
            ("/src/new".to_owned(), Some("New Source".to_owned()))
        );
        assert_eq!(added(&["project", "add", "--", "-odd"]).0, "/work/demo/-odd");
        assert_eq!(added(&["project", "add", "--", "~/Fresh Repo"]).0, "~/Fresh Repo");
        for two in [&["project", "add", "/a", "--", "/b"][..], &["project", "add", "--", "/a", "/b"], &["project", "add", "/a", "/b"]] {
            assert_eq!(parsed(two).unwrap_err(), "project add takes one folder", "{two:?}");
        }
        // A command that takes no free words says so, and is not run without them.
        for line in [
            &["project", "list", "--", "x"][..],
            &["board", "--", "x"],
            &["inbox", "--", "x"],
            &["seat", "stop", "w1", "--", "now"],
            &["task", "accept", "T-1", "--", "anyway"],
            &["host", "stop", "--", "x"],
        ] {
            let why = parsed(line).unwrap_err();
            assert!(why.contains("takes nothing after --") && why.contains("left unread"), "{line:?}: {why}");
        }
        // Those that take free words take them as before.
        assert_eq!(
            call(&["say", "w1", "--", "-v", "is", "a", "flag"]),
            BoardCall::Say { to: "w1".to_owned(), body: "-v is a flag".to_owned() }
        );
        // A harness's hook is never an error.
        assert!(matches!(parsed(&["turn-said", "/x", "--", "y"]).unwrap().command, Command::TurnSaid { .. }));
    }

    #[test]
    fn an_agents_commands_read_as_their_calls() {
        assert_eq!(call(&["inbox"]), BoardCall::Inbox);
        assert_eq!(
            call(&["task", "finish", "hello.txt", "says", "hi"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "hello.txt says hi".to_owned()
            }
        );
        assert_eq!(
            call(&["task", "finish", "T-3", "done as asked"]),
            BoardCall::TaskFinish {
                task_id: Some("T-3".to_owned()),
                result: "done as asked".to_owned()
            }
        );
        // A result that is only a task's name is a result.
        assert_eq!(
            call(&["task", "finish", "T-3"]),
            BoardCall::TaskFinish {
                task_id: None,
                result: "T-3".to_owned()
            }
        );
        assert_eq!(
            call(&["ask", "Which greeting?"]),
            BoardCall::Ask {
                question: "Which greeting?".to_owned()
            }
        );
        assert_eq!(
            call(&["answer", "m-4", "Use", "hi."]),
            BoardCall::Answer {
                message_id: "m-4".to_owned(),
                body: "Use hi.".to_owned()
            }
        );
        assert!(parsed(&["ask"]).is_err());
        assert!(parsed(&["task", "finish"]).is_err());
    }

    #[test]
    fn setting_up_reads_folders_roles_and_the_persons_own_arguments() {
        assert_eq!(
            call(&["project", "add"]),
            BoardCall::ProjectAdd {
                dir: "/work/demo".to_owned(),
                name: None
            }
        );
        assert_eq!(
            call(&["project", "add", "sub", "--name", "Sub Project"]),
            BoardCall::ProjectAdd {
                dir: "/work/demo/sub".to_owned(),
                name: Some("Sub Project".to_owned())
            }
        );
        assert_eq!(
            call(&[
                "seat", "add", "w1", "--harness", "pi", "--model", "openai/small", "--",
                "--no-session", "--thinking", "off"
            ]),
            BoardCall::SeatAdd {
                name: "w1".to_owned(),
                role: SeatRole::Worker,
                harness: "pi".to_owned(),
                model: Some("openai/small".to_owned()),
                args: vec!["--no-session".to_owned(), "--thinking".to_owned(), "off".to_owned()],
            }
        );
        assert!(matches!(
            call(&["seat", "add", "chief", "--role", "chief", "--harness", "pi"]),
            BoardCall::SeatAdd { role: SeatRole::Chief, .. }
        ));
        assert!(parsed(&["seat", "add", "w1"]).is_err());
        assert!(parsed(&["seat", "add", "w1", "--harness", "pi", "--role", "boss"]).is_err());
    }

    #[test]
    fn a_task_is_written_with_its_brief_and_who_it_is_for() {
        assert_eq!(
            call(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]),
            BoardCall::TaskNew {
                title: "Say hi".to_owned(),
                brief: "Write hi.".to_owned(),
                assignee: Some("w1".to_owned())
            }
        );
        assert_eq!(
            call(&["task", "rework", "T-1", "also", "say", "bye"]),
            BoardCall::TaskRework {
                task_id: "T-1".to_owned(),
                note: "also say bye".to_owned()
            }
        );
        assert!(parsed(&["task", "assign", "T-1"]).is_err());
    }

    #[test]
    fn where_and_how_are_said_anywhere_on_the_line() {
        let it = parsed(&["--json", "board", "--project", "demo", "--socket", "/tmp/h.sock", "--watch"])
            .unwrap();
        assert!(it.json);
        assert_eq!(it.project.as_deref(), Some("demo"));
        assert_eq!(it.socket, Some(PathBuf::from("/tmp/h.sock")));
        assert_eq!(it.command, Command::Board { watch: true });
        assert_eq!(parsed(&[]).unwrap().command, Command::Help);
        assert_eq!(
            parsed(&["screen", "w1"]).unwrap().command,
            Command::Screen { seat: "w1".to_owned() }
        );
        assert!(parsed(&["screen"]).is_err());
        assert!(parsed(&["dance"]).is_err());
        assert!(parsed(&["board", "--project"]).is_err());
    }
}
