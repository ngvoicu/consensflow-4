use super::*;
use crate::rules_cmd::{RulesBlock, RulesOf};
use crate::team_cmd::utc_ms_of;
use cf_proto::{
    BrowserAction, BrowserScrollDirection, BrowserTarget, MemberRole, MemoryContribution, MemoryKind, MemoryTopic,
    MemoryVerdict, NativeSpecStatus, RetryKey, TaskOutcome, Tier,
};

/// The folder each command is given in: a whole path on this system.
const HERE: &str = if cfg!(windows) { r"C:\work\demo" } else { "/work/demo" };

/// `path` as a command given [`HERE`] makes it whole.
fn whole(path: &str) -> String {
    Path::new(HERE).join(path).to_string_lossy().into_owned()
}

fn parsed(line: &[&str]) -> Result<Invocation, String> {
    let args: Vec<String> = line.iter().map(|word| (*word).to_owned()).collect();
    parse(&args, Path::new(HERE))
}

fn call(line: &[&str]) -> BoardCall {
    match parsed(line).unwrap().command {
        Command::Call(call) => call,
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_comes_after_two_dashes_is_read_or_refused_and_never_dropped() {
    // `project add`: one optional folder before `--`; what comes after `--` are Chief args.
    let added = |line: &[&str]| match parsed(line).unwrap().command {
        Command::ProjectAdd { dir, chief_args, .. } => (dir, chief_args),
        other => panic!("{other:?}"),
    };
    assert_eq!(added(&["project", "add"]), (HERE.to_owned(), Vec::new()));
    assert_eq!(added(&["project", "add", "/src/new"]), (whole("/src/new"), Vec::new()));
    assert_eq!(added(&["project", "add", "-odd"]), (whole("-odd"), Vec::new()));
    assert_eq!(added(&["project", "add", "~/Fresh Repo"]), ("~/Fresh Repo".to_owned(), Vec::new()));
    assert_eq!(
        added(&["project", "add", "/src/new", "--harness", "codex", "--", "--sandbox", "workspace-write"]),
        (whole("/src/new"), vec!["--sandbox".to_owned(), "workspace-write".to_owned()])
    );
    assert_eq!(parsed(&["project", "add", "/a", "/b"]).unwrap_err(), "project add takes one folder");
    assert_eq!(parsed(&["project", "add", ""]).unwrap_err().split(';').next().unwrap(), "the folder to add is empty");
    assert!(parsed(&["project", "add", "  "]).is_err());
    // A command that takes just so many words is not run with one left over.
    for line in [
        &["project", "list", "--", "x"][..],
        &["board", "--", "x"],
        &["inbox", "x"],
        &["team", "stop", "w1", "--", "now"],
        &["team", "stop", "w1", "w2"],
        &["task", "accept", "T-1", "--", "anyway"],
        &["task", "assign", "T-1", "w1", "w2"],
        &["host", "stop", "--", "x"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("takes nothing more") && why.contains("left unread"), "{line:?}: {why}");
    }
    // What comes after `--` is what the command is about, as before it: a script that
    // puts `--` before a name is understood.
    assert_eq!(call(&["team", "stop", "--", "alpha"]), BoardCall::MemberStop { name: "alpha".to_owned() });
    // After `--` every word is a word, dashes and all, and one that looks like a task's
    // name or like an option too.
    assert_eq!(
        call(&["say", "w1", "--", "-v", "is", "a", "flag", "and", "so", "is", "--json"]),
        BoardCall::Say { to: "w1".to_owned(), body: "-v is a flag and so is --json".to_owned(), task_id: None }
    );
    assert_eq!(
        call(&["task", "finish", "--", "Implemented", "--dry-run", "support"]),
        BoardCall::TaskFinish {
            task_id: None,
            result: "Implemented --dry-run support".to_owned(),
            outcome: None,
            memory: None
        }
    );
    assert_eq!(
        call(&["task", "finish", "--", "T-99", "now", "passes"]),
        BoardCall::TaskFinish { task_id: None, result: "T-99 now passes".to_owned(), outcome: None, memory: None }
    );
    assert_eq!(
        call(&["task", "finish", "T-3", "--", "T-99", "now", "passes"]),
        BoardCall::TaskFinish {
            task_id: Some("T-3".to_owned()),
            result: "T-99 now passes".to_owned(),
            outcome: None,
            memory: None,
        }
    );
    assert_eq!(
        call(&["task", "finish", "--", "--help"]),
        BoardCall::TaskFinish { task_id: None, result: "--help".to_owned(), outcome: None, memory: None }
    );
    // A harness's hook is never an error.
    assert!(matches!(parsed(&["session-role", "/x", "--", "y"]).unwrap().command, Command::SessionRole { .. }));
    let hook = |args: &[&str]| match parsed(args).unwrap().command {
        Command::SessionRole { role, mode } => (role, mode),
        other => panic!("{other:?}"),
    };
    assert_eq!(hook(&["session-role", "/r.md"]), (Some(PathBuf::from("/r.md")), SessionRoleMode::Role));
    assert_eq!(hook(&["session-role", "--quiet"]), (None, SessionRoleMode::Quiet));
    assert_eq!(hook(&["session-role", "--turn"]), (None, SessionRoleMode::Turn));
    assert_eq!(hook(&["session-role", "--mid-turn"]), (None, SessionRoleMode::MidTurn));
    assert_eq!(hook(&["session-role", "--guard"]), (None, SessionRoleMode::Guard));
    assert_eq!(hook(&["session-role", "--stop"]), (None, SessionRoleMode::Stop));
    assert_eq!(hook(&["session-role", "--permission-timeout"]), (None, SessionRoleMode::PermissionTimeout));
}

/// `m-4335`: a project is archived and restored by name of the project alone.
#[test]
fn a_project_is_archived_and_restored_with_nothing_more() {
    assert_eq!(call(&["project", "archive"]), BoardCall::ProjectArchive);
    assert_eq!(call(&["project", "restore"]), BoardCall::ProjectRestore);
    let named = parsed(&["project", "archive", "--project", "alpha"]).unwrap();
    assert_eq!((named.project.as_deref(), named.command), (Some("alpha"), Command::Call(BoardCall::ProjectArchive)));
    for line in [&["project", "archive", "now"][..], &["project", "restore", "--", "x"]] {
        assert!(parsed(line).unwrap_err().contains("takes nothing more"), "{line:?}");
    }
}

#[test]
fn a_thread_is_asked_for_by_name_and_forked_only_when_said() {
    let command = |line: &[&str]| parsed(line).unwrap().command;
    let thread = |name: &str, description: Option<&str>, fork| Command::ProjectThread {
        name: name.to_owned(),
        description: description.map(str::to_owned),
        fork,
        rules: None,
    };
    assert_eq!(command(&["project", "thread", "Billing"]), thread("Billing", None, false));
    assert_eq!(command(&["project", "thread", "Billing", "page", "--fork"]), thread("Billing page", None, true));
    assert!(matches!(
        command(&["project", "thread", "Billing", "--rules", "My House"]),
        Command::ProjectThread { rules: Some(rules), fork: false, .. } if rules == "My House"
    ));
    let named = ["project", "thread", "Billing", "--project", "site", "--description", "Invoices first"];
    let named = parsed(&named).unwrap();
    assert_eq!(
        (named.project.as_deref(), named.command),
        (Some("site"), thread("Billing", Some("Invoices first"), false))
    );
    assert_eq!(parsed(&["project", "thread", "--fork"]).unwrap_err(), "the thread's name is missing");
    assert!(parsed(&["project", "thread", "Billing", "--workspace"]).is_err());
    // A plain rename is the thread's own.
    assert_eq!(parsed(&["project", "rename"]).unwrap_err(), "the thread's name is missing");
    assert_eq!(
        serde_json::to_value(call(&["project", "rename", "Site"])).unwrap(),
        serde_json::json!({"call": "projectRename", "name": "Site"})
    );
    let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        usage.contains(
            "cf4 project rename \"<name>\" rename this thread; its short name and the parent project's name stay"
        ),
        "help clarifies that cf4 project rename renames only the thread"
    );
}

#[test]
fn an_option_is_read_as_it_is_written_or_the_command_is_not_run() {
    // `--option=value` is the option, as `--option value` is: left as a word, the
    // command ran on the project the person was in.
    let stop = parsed(&["team", "stop", "beta", "--project=docs"]).unwrap();
    assert_eq!(stop.project.as_deref(), Some("docs"));
    assert_eq!(stop.command, Command::Call(BoardCall::MemberStop { name: "beta".to_owned() }));
    for line in [
        &["--project=docs", "project", "describe", "release notes"][..],
        &["project", "describe", "--project", "docs", "release notes"],
    ] {
        let describe = parsed(line).unwrap();
        assert_eq!(describe.project.as_deref(), Some("docs"), "{line:?}");
        assert_eq!(
            describe.command,
            Command::Call(BoardCall::ProjectDescribe { description: "release notes".to_owned() }),
            "{line:?}"
        );
    }
    assert_eq!(parsed(&["--socket=/tmp/a b.sock", "board"]).unwrap().socket, Some(PathBuf::from("/tmp/a b.sock")));
    assert!(parsed(&["--json", "say", "w1", "hello", "there"]).unwrap().json);
    assert_eq!(parsed(&["board", "--watch"]).unwrap().command, Command::Board { watch: true, tasks: None });

    // An option's value is the word after it, whatever that word looks like: a brief
    // about a flag is a brief, and what follows it is read as before.
    let new = parsed(&["task", "new", "Document output", "--brief", "--json", "--to", "alpha"]).unwrap();
    assert!(!new.json);
    assert_eq!(
        new.command,
        Command::Call(BoardCall::TaskNew {
            title: "Document output".to_owned(),
            brief: "--json".to_owned(),
            assignee: Some("alpha".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        })
    );
    assert_eq!(
        call(&["task", "new", "A", "--brief=--to", "--to=w1"]),
        BoardCall::TaskNew {
            title: "A".to_owned(),
            brief: "--to".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        }
    );
    assert_eq!(
        call(&["task", "new", "A", "--brief", "--"]),
        BoardCall::TaskNew {
            title: "A".to_owned(),
            brief: "--".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        }
    );
    assert_eq!(
        call(&["task", "new", "--to", "w1", "Fix", "it", "--brief", "As said."]),
        BoardCall::TaskNew {
            title: "Fix it".to_owned(),
            brief: "As said.".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        }
    );

    // A word with two dashes that is no option of the command is not run as text: a
    // mistyped `--projet` wrote "--projet=docs" into another project's description.
    // It is said, with how to write it if it is text.
    for line in [
        &["project", "describe", "Release notes", "--projet=docs"][..],
        &["task", "finish", "Implemented", "--dry-run", "support"],
        &["ask", "Should", "we", "keep", "--model", "selection"],
        &["say", "w1", "go", "--to", "the", "store"],
        &["team", "stop", "w1", "--watch"],
        &["inbox", "--anyway"],
        &["board", "--model", "x"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("is not an option of cf4") && why.contains("after --"), "{line:?}: {why}");
    }
    // One of the options every command takes, after the text has begun: an agent that
    // reports on `--json` writes it there. Taken for the option, the report went out
    // without the flag it was about. It is asked, at the end of the text as inside it.
    for line in [
        &["task", "finish", "Implemented", "--json", "support"][..],
        &["task", "finish", "Added", "support", "for", "--json"],
        &["say", "you", "Use", "--json", "for", "machine-readable", "output"],
        &["say", "w1", "use", "--project", "docs", "next", "time"],
        &["project", "describe", "Release notes", "--project=docs"],
        &["say", "w1", "see", "--help"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("stands after the text began"), "{line:?}: {why}");
    }
    // One of the command's own with text on both sides of it.
    let why = parsed(&["task", "new", "Fix", "--to", "w1", "it"]).unwrap_err();
    assert!(why.contains("stands inside the text"), "{why}");
    // In quotes, the text holds what it holds.
    assert_eq!(
        call(&["say", "w1", "the --json flag is broken"]),
        BoardCall::Say { to: "w1".to_owned(), body: "the --json flag is broken".to_owned(), task_id: None }
    );

    // One given twice, a switch with a value, an option with none.
    for (line, says) in [
        (&["board", "--project", "a", "--project=b"][..], "--project is given twice"),
        (&["board", "--json", "--json"], "--json is given twice"),
        (&["board", "--json=1"], "--json takes no value"),
        (&["task", "new", "A", "--brief"], "--brief needs a value"),
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains(says), "{line:?}: {why}");
    }
}

#[test]
fn the_help_says_where_a_task_takers_notes_go() {
    let say = USAGE
        .lines()
        .skip_while(|line| !line.contains("cf4 say"))
        .take_while(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let say = say.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(say.contains("whoever gave you your task"), "{say}");
    assert!(say.contains("leave a note in the user's Inbox"), "{say}");
}

#[test]
fn asking_for_help_is_never_run_as_the_command() {
    // `cf4 task finish --help` marked the task done, with "--help" for its result.
    for line in [
        &["task", "finish", "--help"][..],
        &["task", "finish", "-h"],
        &["project", "describe", "--help"],
        &["say", "-h"],
        &["say", "--help"],
        &["--help"],
        &["-h"],
        &["help"],
        &["task", "new", "--help", "--to", "w1"],
        &["team", "stop", "--help"],
        &["board", "-h"],
    ] {
        assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
    }
    // A text in quotes that begins like the switch is not the switch: taken for it, the
    // report printed help, and its task stayed open with nothing said.
    for line in [
        &["task", "finish", "--help=warnings now lists the new diagnostic"][..],
        &["say", "w1", "--help=is broken"],
        &["task", "finish", "--json=true is now supported"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("takes no value") && why.contains("after --"), "{line:?}: {why}");
    }
    assert_eq!(
        call(&["task", "finish", "--", "--help=warnings now lists the new diagnostic"]),
        BoardCall::TaskFinish {
            task_id: None,
            result: "--help=warnings now lists the new diagnostic".to_owned(),
            outcome: None,
            memory: None,
        }
    );
    // A word of the text that is `-h` is a word.
    assert_eq!(
        call(&["say", "w1", "-h", "prints", "help"]),
        BoardCall::Say { to: "w1".to_owned(), body: "-h prints help".to_owned(), task_id: None }
    );
}

#[test]
fn an_agents_commands_read_as_their_calls() {
    assert_eq!(call(&["inbox"]), BoardCall::Inbox);
    assert_eq!(call(&["messages"]), BoardCall::ForYou);
    assert_eq!(
        call(&["messages", "--all"]),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: None,
            compact: false,
            message_id: None,
        }
    );
    assert_eq!(
        call(&["messages", "--all", "--task", "T-3", "--before", "m-9", "--limit", "25"]),
        BoardCall::LogPage {
            task_id: Some("T-3".to_owned()),
            before_id: Some("m-9".to_owned()),
            limit: Some(25),
            find: None,
            compact: false,
            message_id: None,
        }
    );
    assert_eq!(
        call(&["messages", "--all", "--limit", "5"]),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: Some(5),
            find: None,
            compact: false,
            message_id: None,
        }
    );
    assert_eq!(
        call(&["messages", "--all", "--find", "Hello World"]),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: Some("Hello World".to_owned()),
            compact: false,
            message_id: None,
        }
    );
    assert_eq!(
        call(&["messages", "--all", "--task", "T-3", "--find", "needle", "--limit", "5"]),
        BoardCall::LogPage {
            task_id: Some("T-3".to_owned()),
            before_id: None,
            limit: Some(5),
            find: Some("needle".to_owned()),
            compact: false,
            message_id: None,
        }
    );
    assert_eq!(parsed(&["messages", "--all", "--full"]).unwrap().command, Command::MessagesFull);
    // --limit must be a positive integer.
    for bad in [&["messages", "--all", "--limit", "0"][..], &["messages", "--all", "--limit", "abc"]] {
        let why = parsed(bad).unwrap_err();
        assert!(why.contains("--limit takes a positive integer"), "{bad:?}: {why}");
    }
    // Flags without --all are refused.
    for line in [
        &["messages", "--task", "T-1"][..],
        &["messages", "--before", "m-1"],
        &["messages", "--limit", "5"],
        &["messages", "--find", "needle"],
        &["messages", "--full"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("require --all"), "{line:?}: {why}");
    }
    // --full cannot be combined with filters.
    for line in [
        &["messages", "--all", "--full", "--task", "T-1"][..],
        &["messages", "--all", "--full", "--before", "m-1"],
        &["messages", "--all", "--full", "--limit", "5"],
        &["messages", "--all", "--full", "--find", "needle"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("--full cannot be combined"), "{line:?}: {why}");
    }
    assert!(parsed(&["messages", "--some"]).is_err());
    assert!(parsed(&["feature", "open", "Say", "hi"]).is_err());
    assert_eq!(
        call(&["task", "finish", "hello.txt", "says", "hi"]),
        BoardCall::TaskFinish { task_id: None, result: "hello.txt says hi".to_owned(), outcome: None, memory: None }
    );
    assert_eq!(
        call(&["task", "finish", "T-3", "done as asked"]),
        BoardCall::TaskFinish {
            task_id: Some("T-3".to_owned()),
            result: "done as asked".to_owned(),
            outcome: None,
            memory: None,
        }
    );
    // A result that is only a task's name is a result.
    assert_eq!(
        call(&["task", "finish", "T-3"]),
        BoardCall::TaskFinish { task_id: None, result: "T-3".to_owned(), outcome: None, memory: None }
    );
    assert_eq!(
        call(&["ask", "Which greeting?"]),
        BoardCall::Ask { question: "Which greeting?".to_owned(), task_id: None }
    );
    assert_eq!(
        call(&["ask", "T-1", "Is", "a", "line", "end", "a", "defect?"]),
        BoardCall::Ask { question: "Is a line end a defect?".to_owned(), task_id: Some("T-1".to_owned()) }
    );
    // A question that is only a task's name is the question, and one after -- is all text.
    assert_eq!(call(&["ask", "T-1"]), BoardCall::Ask { question: "T-1".to_owned(), task_id: None });
    assert_eq!(
        call(&["ask", "--", "T-1", "or", "T-2?"]),
        BoardCall::Ask { question: "T-1 or T-2?".to_owned(), task_id: None }
    );
    assert_eq!(
        call(&["answer", "m-4", "Use", "hi."]),
        BoardCall::Answer { message_id: "m-4".to_owned(), body: "Use hi.".to_owned() }
    );
    assert!(parsed(&["ask"]).is_err());
    assert!(parsed(&["task", "finish"]).is_err());
}

#[test]
fn setting_up_reads_folders_roles_and_the_persons_own_arguments() {
    let project_add = |line: &[&str]| parsed(line).unwrap().command;
    assert_eq!(
        project_add(&["project", "add"]),
        Command::ProjectAdd {
            dir: HERE.to_owned(),
            name: None,
            new_project: false,
            harness: None,
            model: None,
            effort: None,
            chief_name: None,
            rules: None,
            chief_args: Vec::new(),
        }
    );
    assert_eq!(
        project_add(&["project", "add", "sub"]),
        Command::ProjectAdd {
            dir: whole("sub"),
            name: None,
            new_project: false,
            harness: None,
            model: None,
            effort: None,
            chief_name: None,
            rules: None,
            chief_args: Vec::new(),
        }
    );
    assert_eq!(
        project_add(&[
            "project",
            "add",
            "./shared",
            "--new",
            "--name",
            "App 2",
            "--harness",
            "agy",
            "--chief-name",
            "boss",
            "--model",
            "gemini-4-neon-xhigh",
            "--effort",
            "high",
            "--rules",
            "Marketing",
            "--",
            "--flag",
            "v",
        ]),
        Command::ProjectAdd {
            dir: whole("./shared"),
            name: Some("App 2".to_owned()),
            new_project: true,
            harness: Some("agy".to_owned()),
            model: Some("gemini-4-neon-xhigh".to_owned()),
            effort: Some("high".to_owned()),
            chief_name: Some("boss".to_owned()),
            rules: Some("Marketing".to_owned()),
            chief_args: vec!["--flag".to_owned(), "v".to_owned()],
        }
    );
    assert_eq!(
        parsed(&["project", "add", "--new"]).unwrap_err(),
        "a new project requires a Chief: pass --harness <harness>"
    );
    assert!(parsed(&["project", "add", "--harness", "pi", "--no-start"]).is_err());
    assert!(parsed(&["project", "add", "--harness", "pi", "--own-hands"]).is_err());
    assert!(parsed(&["team", "add", "chief", "--role", "chief", "--harness", "pi", "--own-hands"]).is_err());
    assert_eq!(
        call(&[
            "team",
            "add",
            "w1",
            "--harness",
            "pi",
            "--model",
            "openai/small",
            "--",
            "--no-session",
            "--thinking",
            "off"
        ]),
        BoardCall::MemberAdd {
            session_id: None,
            name: "w1".to_owned(),
            role: MemberRole::Worker,
            tier: None,
            harness: "pi".to_owned(),
            model: Some("openai/small".to_owned()),
            effort: None,
            read: None,
            args: vec!["--no-session".to_owned(), "--thinking".to_owned(), "off".to_owned()],
            is_consensus_coordinator: false,
            in_consensus: false,
        }
    );
    assert!(matches!(
        call(&["team", "add", "chief", "--role", "chief", "--harness", "pi"]),
        BoardCall::MemberAdd { role: MemberRole::Chief, .. }
    ));
    for (switch, coordinator, taking_part) in [("--coordinator", true, false), ("--in-consensus", false, true)] {
        let BoardCall::MemberAdd { role, is_consensus_coordinator, in_consensus, .. } =
            call(&["team", "add", "c1", "--harness", "pi", switch])
        else {
            panic!("{switch}")
        };
        assert_eq!((role, is_consensus_coordinator, in_consensus), (MemberRole::Counsel, coordinator, taking_part));
    }
    for (word, in_consensus) in [("on", true), ("off", false)] {
        let set = BoardCall::MemberConsensusSet { name: "c1".to_owned(), in_consensus };
        assert_eq!(call(&["team", "consensus", "c1", word]), set);
    }
    assert!(parsed(&["team", "consensus", "c1"]).is_err());
    assert!(parsed(&["team", "consensus", "c1", "maybe"]).is_err());
    assert!(parsed(&["team", "add", "w1"]).is_err());
    assert!(parsed(&["team", "add", "w1", "--harness", "pi", "--role", "boss"]).is_err());
}

#[test]
fn a_routine_draft_says_what_it_lacks() {
    let whole = "routine draft --name N --prompt What? --members @c1,c2 --days mon,fri --times 09:00 --timezone UTC";
    let whole: Vec<&str> = whole.split(' ').collect();
    let BoardCall::RoutineDraft { routine } = call(&whole) else { panic!("not a draft") };
    assert_eq!((routine.members, routine.timeout_minutes), (vec!["@c1".to_owned(), "c2".to_owned()], 45));
    assert!(!routine.enabled && !routine.coordinated);
    for at in (2..whole.len()).step_by(2) {
        let mut without = whole.clone();
        without.drain(at..at + 2);
        let why = parsed(&without).unwrap_err();
        assert!(why.contains(whole[at].trim_start_matches("--")), "{why}");
    }
    // Each option with its value: --days, --times and --timezone are the last three.
    let (rest, schedule) = whole.split_at(8);
    let BoardCall::RoutineDraft { routine } = call(rest) else { panic!("not a draft") };
    assert_eq!(routine.schedule, cf_proto::RoutineSchedule::on_demand());
    for alone in schedule.chunks(2) {
        let why = parsed(&[rest, alone].concat()).unwrap_err();
        assert!(why.contains("days, times and timezone, all three"), "{why}");
    }
    // Explicitly empty schedule flags are refused, never silently turned into on-demand.
    assert!(parsed(&[rest, &["--days", "", "--times", "", "--timezone", ""]].concat()).is_err());
    assert!(parsed(&[rest, &["--days", "mon", "--times", "", "--timezone", "UTC"]].concat()).is_err());
    assert!(parsed(&[rest, &["--days", "mon", "--times", "09:00", "--timezone", "  "]].concat()).is_err());
    let with = |more: &[&'static str]| parsed(&[whole.as_slice(), more].concat()).map(drop);
    assert_eq!(with(&["--timeout", "240", "--coordinated"]), Ok(()));
    for wrong in [&["--timeout", "4"][..], &["--timeout", "soon"], &["--file", "p.md"], &["--enabled"], &["now"]] {
        assert!(with(wrong).is_err(), "{wrong:?}");
    }
    let monday = whole.iter().map(|word| if *word == "mon,fri" { "monday" } else { word }).collect::<Vec<_>>();
    assert!(parsed(&monday).unwrap_err().contains("one of mon, tue"));
    assert_eq!(call(&["routine", "list"]), BoardCall::RoutineList);
    for wrong in [&["routine"][..], &["routine", "save"], &["routine", "list", "all"]] {
        assert!(parsed(wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_model_and_its_effort_are_named_by_their_own_options_and_a_harness_lists_its_models() {
    assert!(matches!(
        call(&["team", "add", "w1", "--harness", "codex", "--model", "gpt-5.6-luna", "--effort", "low"]),
        BoardCall::MemberAdd { model: Some(m), effort: Some(e), read: None, .. } if m == "gpt-5.6-luna" && e == "low"
    ));
    assert!(matches!(
        call(&["team", "change", "w1", "--harness", "pi", "--model", "openai/gpt-5.6-luna", "--effort", "high"]),
        BoardCall::MemberChange { effort: Some(e), read: None, .. } if e == "high"
    ));
    assert_eq!(
        call(&["team", "switch", "c1", "--harness", "codex", "--model", "gpt-6.2-sol", "--now"]),
        BoardCall::MemberSwitch {
            name: "c1".to_owned(),
            harness: "codex".to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            effort: None,
            read: None,
            now: true,
            skip_history: false,
        }
    );
    assert!(matches!(
        call(&["team", "switch", "chief", "--harness", "pi"]),
        BoardCall::MemberSwitch { now: false, model: None, skip_history: false, .. }
    ));
    assert!(parsed(&["team", "switch", "chief"]).is_err());
    assert_eq!(
        call(&["history"]),
        BoardCall::History {
            message_id: None,
            of: None,
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        }
    );
    assert_eq!(
        call(&["history", "--tools"]),
        BoardCall::History {
            message_id: None,
            of: None,
            page: None,
            find: None,
            tools: true,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        }
    );
    assert_eq!(
        call(&["history", "--page", "2", "--find", "hi there", "--of", "c1"]),
        BoardCall::History {
            message_id: None,
            of: Some("c1".to_owned()),
            page: Some(2),
            find: Some("hi there".to_owned()),
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        }
    );
    assert!(parsed(&["history", "--page", "0"]).is_err());
    assert_eq!(call(&["models", "pi"]), BoardCall::Models { harness: "pi".to_owned(), refresh: false });
    assert_eq!(call(&["models", "pi", "--refresh"]), BoardCall::Models { harness: "pi".to_owned(), refresh: true });
    assert!(parsed(&["models"]).is_err());
    assert!(parsed(&["models", "pi", "codex"]).is_err());
}

#[test]
fn a_fresh_switch_skips_the_handover_and_new_session_is_gone() {
    assert_eq!(
        call(&["team", "switch", "c1", "--harness", "codex", "--fresh"]),
        BoardCall::MemberSwitch {
            name: "c1".to_owned(),
            harness: "codex".to_owned(),
            model: None,
            effort: None,
            read: None,
            now: false,
            skip_history: true,
        }
    );
    assert!(matches!(
        call(&["team", "switch", "c1", "--harness", "codex", "--fresh", "--now"]),
        BoardCall::MemberSwitch { now: true, skip_history: true, .. }
    ));
    assert!(parsed(&["team", "switch", "c1", "--harness", "codex", "--fresh", "--fresh"]).is_err());
    assert!(parsed(&["team", "switch", "c1", "--harness", "codex", "--fresh=yes"]).is_err());
    // A new session is a Switch onto what it runs on now: `team new-session` is no command.
    assert!(parsed(&["team", "new-session", "c1"]).is_err());
    assert!(parsed(&["team", "use-backup", "c1", "--fresh"]).is_err());
}

#[test]
fn team_switch_now_promotes_pending_switch_and_validates_flags_and_help() {
    // Promoting an already-pending switch without re-specifying `--harness`.
    assert_eq!(call(&["team", "switch", "chief", "--now"]), BoardCall::MemberSwitchNow { name: "chief".to_owned() });
    assert_eq!(
        call(&["team", "switch", "--now", "counsel"]),
        BoardCall::MemberSwitchNow { name: "counsel".to_owned() }
    );
    // Missing member name names Chief and Counsel.
    for missing in [&["team", "switch", "--now"][..], &["team", "switch", "--harness", "codex"]] {
        let err = parsed(missing).unwrap_err();
        assert!(err.contains("Chief") && err.contains("Counsel"), "{missing:?}: {err}");
    }
    // Omitting `--harness` without `--now` is refused cleanly.
    for missing_harness in [
        &["team", "switch", "chief"][..],
        &["team", "switch", "chief", "--model", "m-2"],
        &["team", "switch", "chief", "--effort", "high"],
        &["team", "switch", "chief", "--fresh"],
    ] {
        let err = parsed(missing_harness).unwrap_err();
        assert!(err.contains("--harness <harness>") && err.contains("--now"), "{missing_harness:?}: {err}");
    }
    // Combining `--now` without `--harness` with `--model`/`--effort`/`--fresh` is refused cleanly.
    for bad_now in [
        &["team", "switch", "chief", "--now", "--model", "m-2"][..],
        &["team", "switch", "chief", "--now", "--effort", "high"],
        &["team", "switch", "chief", "--now", "--fresh"],
    ] {
        let err = parsed(bad_now).unwrap_err();
        assert!(err.contains("--harness <harness>") && err.contains("pending switch"), "{bad_now:?}: {err}");
    }
    assert!(parsed(&["team", "switch", "chief", "--now", "extra"]).is_err());
    // Help text names Chief and Counsel, documents `--now`, and drops misleading copy.
    assert!(USAGE.contains("cf4 team switch <name> --now"), "help documents --now promotion");
    assert!(USAGE.contains("the Chief or Counsel"), "help names Counsel");
    assert!(
        USAGE.contains("--fresh starts a new")
            && USAGE.contains("no handover")
            && USAGE.contains("earlier history stays in cf4 history"),
        "help has accurate SW-04 --fresh copy"
    );
    for banned in ["0 tokens", "waiting for your message", "idle until it is told something"] {
        assert!(!USAGE.contains(banned), "USAGE must not contain {banned:?}");
    }
}

#[test]
fn a_task_is_written_with_its_brief_and_who_it_is_for() {
    assert_eq!(
        call(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]),
        BoardCall::TaskNew {
            title: "Say hi".to_owned(),
            brief: "Write hi.".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        }
    );
    assert_eq!(
        call(&["task", "rework", "T-1", "also", "say", "bye"]),
        BoardCall::TaskRework { task_id: "T-1".to_owned(), note: "also say bye".to_owned() }
    );
    // Given on by role and tier, its own route's when neither is named, or to a member named.
    let assign = |member: Option<&str>, role, tier| BoardCall::TaskAssign {
        task_id: "T-1".to_owned(),
        member: member.map(str::to_owned),
        role,
        tier,
    };
    assert_eq!(call(&["task", "assign", "T-1"]), assign(None, None, None));
    assert_eq!(call(&["task", "assign", "T-1", "w2"]), assign(Some("w2"), None, None));
    assert_eq!(
        call(&["task", "assign", "T-1", "--role", "reviewer", "--tier", "complex"]),
        assign(None, Some(MemberRole::Reviewer), Some(Tier::Complex))
    );
    assert_eq!(call(&["task", "assign", "T-1", "--tier", "light"]), assign(None, None, Some(Tier::Light)));
    assert!(parsed(&["task", "assign", "--role", "lead", "T-1"]).is_err());
    for both in
        [&["task", "assign", "T-1", "w2", "--role", "worker"][..], &["task", "assign", "T-1", "w2", "--tier", "light"]]
    {
        assert!(parsed(both).unwrap_err().contains("not both"), "{both:?}");
    }
    assert!(parsed(&["task", "assign"]).is_err());
    assert!(parsed(&["task", "assign", "T-1", "--tier", "hard"]).is_err());
    assert!(parsed(&["task", "assign", "T-1", "--role", "boss"]).is_err());
    assert!(parsed(&["task", "check", "T-1", "verified"]).is_err());
    assert_eq!(
        call(&["team", "tier", "w1", "complex"]),
        BoardCall::MemberTier { name: "w1".to_owned(), tier: Tier::Complex }
    );
    // Independent members (m-6321): no backup is added, nor work moved to one.
    for gone in [
        &["team", "backup", "w1", "--harness", "codex", "--model", "gpt-6", "--", "-x"][..],
        &["team", "backup", "w1"],
        &["team", "use-backup", "w1"],
        &["team", "use-backup", "c1", "--now"],
    ] {
        assert!(parsed(gone).is_err(), "{gone:?}");
    }
    assert_eq!(call(&["team", "remove", "w1"]), BoardCall::MemberRemove { name: "w1".to_owned() });
    assert!(parsed(&["team", "remove", "w1", "--handover", "chief"]).is_err());
    assert!(parsed(&["team", "tier", "w1", "hard"]).is_err());
    assert_eq!(
        call(&["task", "new", "Look", "--tier", "light", "--role", "reviewer"]),
        BoardCall::TaskNew {
            title: "Look".to_owned(),
            brief: String::new(),
            assignee: None,
            tier: Some(Tier::Light),
            role: Some(MemberRole::Reviewer),
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        }
    );
    assert!(parsed(&["task", "new", "Look", "--tier", "hard"]).is_err());
    assert!(parsed(&["task", "new", "Fix", "--for", "T-3", "--to", "w1"]).is_err());
    // `T-606`: the person approves the revision reviewed; a Counsel revises its own draft.
    assert_eq!(
        call(&["message", "approve", "m-3", "--reviewed", "2"]),
        BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: Some(2) }
    );
    assert_eq!(
        call(&["message", "approve", "m-3", "--reviewed", "1", "Edited", "text"]),
        BoardCall::MessageApprove {
            message_id: "m-3".to_owned(),
            body: Some("Edited text".to_owned()),
            reviewed: Some(1)
        }
    );
    assert_eq!(
        call(&["message", "approve", "m-3"]),
        BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: None }
    );
    for wrong in ["two", "-1", ""] {
        let said = parsed(&["message", "approve", "m-3", "--reviewed", wrong]).unwrap_err();
        assert!(said.contains("--reviewed takes the revision"), "{said}");
    }
    // A blank edit given is refused before anything is sent, never taken for no edit; an
    // edit left out, or after a bare `--`, approves the draft as it reads.
    for blank in [
        &["message", "approve", "m-3", ""][..],
        &["message", "approve", "m-3", "  "],
        &["message", "approve", "m-3", "", " "],
        &["message", "approve", "m-3", "--reviewed", "1", ""],
        &["message", "approve", "m-3", "--reviewed", "1", "--", " \n "],
        &["message", "approve", "m-3", "--", ""],
    ] {
        let said = parsed(blank).unwrap_err();
        assert!(said.contains("the approved text is blank"), "{blank:?}: {said}");
    }
    assert_eq!(
        call(&["message", "approve", "m-3", "--reviewed", "0", "--"]),
        BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: None, reviewed: Some(0) }
    );
    assert_eq!(
        call(&["message", "approve", "m-3", "--", " Edited "]),
        BoardCall::MessageApprove { message_id: "m-3".to_owned(), body: Some(" Edited ".to_owned()), reviewed: None }
    );
    assert_eq!(
        call(&["message", "revise", "m-4", "Check", "auth.rs."]),
        BoardCall::MessageRevise { message_id: "m-4".to_owned(), body: "Check auth.rs.".to_owned() }
    );
    assert!(parsed(&["message", "revise", "m-4"]).is_err(), "a draft revised has text");
    assert!(parsed(&["message", "revise", "m-4", "--reviewed", "1", "x"]).is_err());
    // Human approval is gone (the owner, 2026-12-02): no command of it is known.
    for gone in [&["project", "approvals", "on"][..], &["approvals"], &["approve", "m-3"], &["decline", "m-3"]] {
        assert!(parsed(gone).is_err(), "{gone:?}");
    }
    assert!(parsed(&["team", "hands", "chief", "on"]).is_err(), "own hands is gone");
}

/// `QM-05`..`QM-07`, `QM-10`: the person's Try again, Schedule retry (at a UTC time or the
/// provider's reset), cancel and Retry all read as their calls, each single-member one with the
/// whole key its block showed, copied as written. A key not whole, not a number, or a time not
/// written in UTC is refused before anything is sent.
#[test]
fn the_persons_retry_commands_carry_the_whole_key_their_block_showed() {
    let key = RetryKey { incident: 7, version: 3 };
    let name = || "w1".to_owned();
    assert_eq!(
        call(&["team", "retry", "w1", "--incident", "7", "--version", "3"]),
        BoardCall::MemberRetry { name: name(), key }
    );
    assert_eq!(
        call(&["team", "retry", "--version=3", "--incident=7", "w1"]),
        BoardCall::MemberRetry { name: name(), key }
    );
    assert_eq!(
        call(&["team", "retry-schedule", "w1", "--incident", "7", "--version", "3"]),
        BoardCall::MemberRetrySchedule { name: name(), key, at_ms: None }
    );
    // Tuesday 2026-12-15 14:30 UTC, seconds optional.
    for at in ["2026-12-15T14:30Z", "2026-12-15T14:30:00Z"] {
        assert_eq!(
            call(&["team", "retry-schedule", "w1", "--incident", "7", "--version", "3", "--at", at]),
            BoardCall::MemberRetrySchedule { name: name(), key, at_ms: Some(1_797_345_000_000) },
            "{at}"
        );
    }
    assert_eq!(utc_ms_of("1970-01-01T00:00Z"), Ok(0));
    assert_eq!(
        utc_ms_of("2028-02-29T23:59:59Z").map(cf_engine::history::utc_seconds).as_deref(),
        Ok("2028-02-29 23:59:59 UTC")
    );
    assert_eq!(
        call(&["team", "retry-cancel", "w1", "--incident", "4294967296", "--version", "4294967297"]),
        BoardCall::MemberRetryCancel {
            name: name(),
            key: RetryKey { incident: 4_294_967_296, version: 4_294_967_297 }
        }
    );
    assert_eq!(call(&["project", "retry-all"]), BoardCall::ProjectRetryQuota);
    // m-6485: the person's one access check for a blocked member with no task to retry.
    assert_eq!(
        call(&["team", "verify-access", "w1", "--incident", "7", "--version", "3"]),
        BoardCall::MemberVerifyAccess { name: name(), key }
    );
    let verify = USAGE.split("cf4 team verify-access").nth(1).unwrap().split("cf4 team retry-schedule").next().unwrap();
    let verify = verify.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(verify.contains("That request may use some of its quota."), "{verify}");

    for (line, says) in [
        (&["team", "retry", "w1"][..], "--incident is missing"),
        (&["team", "retry", "w1", "--incident", "7"], "--version is missing"),
        (&["team", "retry-cancel", "w1", "--version", "3"], "--incident is missing"),
        (&["team", "verify-access", "w1", "--incident", "7"], "--version is missing"),
        (
            &["team", "verify-access", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"],
            "not an option",
        ),
        (&["team", "retry", "w1", "--incident", "-1", "--version", "3"], "--incident takes a whole number"),
        (&["team", "retry", "w1", "--incident", "7", "--version", "3.5"], "--version takes a whole number"),
        (&["team", "retry", "--incident", "7", "--version", "3"], "the team member's name is missing"),
        (&["team", "retry", "w1", "w2", "--incident", "7", "--version", "3"], "takes nothing more"),
        (&["team", "retry", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"], "not an option"),
        (
            &["team", "retry-cancel", "w1", "--incident", "7", "--version", "3", "--at", "2026-12-15T14:30Z"],
            "not an option",
        ),
        (&["project", "retry-all", "now"], "takes nothing more"),
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains(says), "{line:?}: {why}");
    }
    for at in [
        "2026-12-15 14:30",
        "2026-12-15T14:30",
        "2026-12-15T14:30+01:00",
        "2026-02-30T09:00Z",
        "2026-13-01T09:00Z",
        "2026-12-15T24:00Z",
        "2026-12-15T14:60Z",
        "1969-12-31T23:59Z",
        "26-12-15T14:30Z",
        "1797345000000",
        "",
    ] {
        let line = ["team", "retry-schedule", "w1", "--incident", "7", "--version", "3", "--at", at];
        assert!(parsed(&line).unwrap_err().contains("--at takes a UTC time"), "{at}");
    }
}

#[test]
fn where_and_how_are_said_anywhere_on_the_line() {
    let it = parsed(&["--json", "board", "--project", "demo", "--socket", "/tmp/h.sock", "--watch"]).unwrap();
    assert!(it.json);
    assert_eq!(it.project.as_deref(), Some("demo"));
    assert_eq!(it.socket, Some(PathBuf::from("/tmp/h.sock")));
    assert_eq!(it.command, Command::Board { watch: true, tasks: None });
    assert_eq!(parsed(&[]).unwrap().command, Command::Help);
    assert_eq!(parsed(&["screen", "w1"]).unwrap().command, Command::Screen { member: "w1".to_owned(), task: None });
    assert_eq!(
        parsed(&["screen", "w1", "t-7"]).unwrap().command,
        Command::Screen { member: "w1".to_owned(), task: Some("T-7".to_owned()) }
    );
    assert!(parsed(&["screen"]).is_err());
    assert!(parsed(&["screen", "w1", "seven"]).is_err());
    assert!(parsed(&["dance"]).is_err());
    assert!(parsed(&["board", "--project"]).is_err());
}

/// `cf4 rules` names whose rules they are, a thread's (`--project`) or a rule set's (`--set`): bare, or
/// with both, it is refused with both ways, and nothing is sent. `--default`, which there was, says what
/// stands in its place.
#[test]
fn rules_are_a_threads_or_a_sets_and_never_guessed() {
    for line in [
        &["rules"][..],
        &["rules", "show"],
        &["rules", "show", "worker"],
        &["rules", "set", "worker", "Write tests first."],
        &["rules", "set", "worker", "--file", "rules.md"],
        &["rules", "clear", "worker"],
        &["--machine", "box", "rules"],
    ] {
        let refused = parsed(line).unwrap_err();
        assert!(
            refused.contains("cf4 rules --project <slug>") && refused.contains("cf4 rules --set"),
            "{line:?}: {refused}"
        );
        let at = line.iter().position(|word| *word == "rules").unwrap() + 1;
        let both = [&["--project", "demo"], &line[..at], &["--set", "House"], &line[at..]].concat();
        assert!(parsed(&both).unwrap_err().contains("not both"), "{line:?}");
    }
    for line in [
        &["rules", "--default"][..],
        &["--default", "rules", "show"],
        &["--project", "demo", "rules", "--default"],
        &["rules", "--default", "set", "all", "Be brief."],
        &["rules", "--default", "clear", "all"],
        &["rules", "sets", "--default"],
        &["rules", "create", "House", "--default"],
    ] {
        let refused = parsed(line).unwrap_err();
        assert!(refused.contains("no Default rules any more"), "{line:?}: {refused}");
        assert!(refused.contains("cf4 rules sets") && refused.contains("cf4 rules --set"), "{line:?}: {refused}");
    }
    let command = |line: &[&str]| parsed(line).unwrap().command;
    let shown = |of| Command::Rules(RulesCommand::Show { of, block: None });
    // Before the command's second word or after it, with a space in the name or not.
    for line in [
        &["rules", "--set", "My House"][..],
        &["rules", "--set=My House"],
        &["rules", "--set", "My House", "show"],
        &["rules", "show", "--set", "My House"],
    ] {
        assert_eq!(command(line), shown(RulesOf::Set("My House".to_owned())), "{line:?}");
    }
    for line in [&["--project", "demo", "rules"][..], &["rules", "--project", "demo"], &["rules", "--project=demo"]] {
        let read = parsed(line).unwrap();
        assert_eq!((read.command, read.project.as_deref()), (shown(RulesOf::Thread), Some("demo")), "{line:?}");
    }
    let worker = RulesBlock::Role(MemberRole::Worker);
    assert_eq!(
        command(&["rules", "--project", "demo", "set", "worker", "Write tests first."]),
        Command::Rules(RulesCommand::Set { of: RulesOf::Thread, block: worker, text: "Write tests first.".to_owned() })
    );
    assert_eq!(
        command(&["rules", "--project", "demo", "clear", "worker"]),
        Command::Rules(RulesCommand::Set { of: RulesOf::Thread, block: worker, text: String::new() })
    );
    // Help asks for no rules at all.
    for line in [&["rules", "--help"][..], &["rules", "-h"], &["rules", "sets", "-h"]] {
        assert_eq!(command(line), Command::Help, "{line:?}");
    }
}

/// The rule sets are listed, made, renamed, deleted and given to a thread by name, each with just the
/// words it takes.
#[test]
fn rule_sets_are_named_by_the_commands_on_them() {
    let command = |line: &[&str]| parsed(line).unwrap().command;
    let word = |word: &str| word.to_owned();
    for line in [["rules", "sets"], ["rules", "list"]] {
        assert_eq!(command(&line), Command::Call(BoardCall::RuleSetsList));
    }
    let create = |from: Option<&str>| {
        Command::Rules(RulesCommand::Create { name: word("My House"), from: from.map(str::to_owned) })
    };
    assert_eq!(command(&["rules", "create", "My House"]), create(None));
    assert_eq!(command(&["rules", "create", "My House", "--from", "marketing"]), create(Some("marketing")));
    assert_eq!(
        command(&["rules", "rename", "My House", "Home"]),
        Command::Rules(RulesCommand::Rename { set: word("My House"), name: word("Home") })
    );
    assert_eq!(command(&["rules", "delete", "Home"]), Command::Rules(RulesCommand::Delete { set: word("Home") }));
    let apply = parsed(&["rules", "--project", "demo", "apply", "none"]).unwrap();
    assert_eq!(
        (apply.command, apply.project.as_deref()),
        (Command::Rules(RulesCommand::Apply { set: word("none") }), Some("demo"))
    );
    for (line, said) in [
        (&["rules", "apply", "House"][..], "cf4 rules --project <slug> apply"),
        (&["--project", "demo", "rules", "apply"], "which rule set (its name or id) is missing"),
        (&["--project", "demo", "rules", "apply", "My", "House"], "takes nothing more"),
        (&["rules", "create"], "the new rule set's name is missing"),
        (&["rules", "create", "My", "House"], "takes nothing more"),
        (&["rules", "rename", "House"], "its new name is missing"),
        (&["rules", "delete"], "which rule set (its name or id) is missing"),
        (&["rules", "delete", "My", "House"], "takes nothing more"),
        (&["rules", "sets", "House"], "takes nothing more"),
        (&["rules", "delete", "--set", "House"], "--set"),
        (&["--project", "demo", "rules", "sets"], "leave out --project"),
        (&["--project", "demo", "rules", "list"], "leave out --project"),
        (&["rules", "create", "House", "--project", "demo"], "leave out --project"),
        (&["--project", "demo", "rules", "rename", "House", "Home"], "leave out --project"),
        (&["--project", "demo", "rules", "delete", "House"], "leave out --project"),
    ] {
        let refused = parsed(line).unwrap_err();
        assert!(refused.contains(said), "{line:?}: {refused}");
    }
}

/// `cf4 rules`: every block or one shown, one block set (inline, from stdin or a file) or
/// cleared; a word that names no block is refused with every one there is (`GR-07`).
#[test]
fn rules_name_one_block_and_take_its_text_inline_from_stdin_or_a_file() {
    let of = || RulesOf::Set("House".to_owned());
    let of_house = |line: &[&str]| parsed(&[&["rules", "--set", "House"], &line[1..]].concat());
    let command = |line: &[&str]| of_house(line).unwrap().command;
    let shown = |block| Command::Rules(RulesCommand::Show { of: of(), block });
    let set = |block, text: &str| Command::Rules(RulesCommand::Set { of: of(), block, text: text.to_owned() });
    let (all, worker) = (RulesBlock::All, RulesBlock::Role(MemberRole::Worker));
    assert_eq!(command(&["rules", "show"]), shown(None));
    assert_eq!(command(&["rules", "show", "all"]), shown(Some(all)));
    // As the person's other commands take them: as JSON, and on a saved remote machine.
    let json = parsed(&["--json", "rules", "--set", "House", "show", "worker"]).unwrap();
    assert!(json.json && json.command == shown(Some(worker)));
    let remote = parsed(&["--machine", "box", "rules", "--set", "House", "set", "all", "Be brief."]).unwrap();
    assert_eq!(remote.machine.as_deref(), Some("box"));
    assert_eq!(remote.command, set(all, "Be brief."));

    assert_eq!(command(&["rules", "set", "worker", "Write", "tests", "first."]), set(worker, "Write tests first."));
    // Text that holds an option's name goes after `--`.
    assert_eq!(command(&["rules", "set", "all", "--", "--json", "is", "a", "word"]), set(all, "--json is a word"));
    // From stdin, or a file: read and put in its one block as the command runs.
    let stdin = parsed(&["rules", "--set", "House", "set", "chief", "-"]).unwrap();
    assert_eq!(
        (stdin.command, stdin.text_source),
        (set(RulesBlock::Role(MemberRole::Chief), ""), Some(TextSource::Stdin))
    );
    let file = parsed(&["rules", "--set", "House", "set", "all", "--file", "rules.md"]).unwrap();
    assert_eq!(file.text_source, Some(TextSource::File(PathBuf::from("rules.md"))));
    // Clearing is an empty block.
    assert_eq!(command(&["rules", "clear", "all"]), set(all, ""));
    for block in [all, RulesBlock::ConsensusCoordinator].into_iter().chain(MemberRole::ALL.map(RulesBlock::Role)) {
        assert_eq!(RulesBlock::from_word(block.word()), Ok(block));
    }
    let words = "all, chief, counsel, worker, frontend, architect, reviewer, tester, designer, video, \
                     consensus-coordinator";
    for (line, said) in [
        (&["rules", "set", "workers", "x"][..], format!("rules are for all or one role: {words}; not \"workers\"")),
        (&["rules", "show", "person"], format!("rules are for all or one role: {words}; not \"person\"")),
        (&["rules", "clear"], "whose rules (all or a role) is missing".to_owned()),
        (&["rules", "set", "worker"], "the rules' text is missing".to_owned()),
        (&["rules", "set", "worker", "x", "--file", "f.md"], "inline or with --file, not both".to_owned()),
        (&["rules", "show", "worker", "tester"], "takes nothing more".to_owned()),
        (&["rules", "clear", "worker", "now"], "takes nothing more".to_owned()),
        (&["rules", "worker"], "cf4 has no command \"rules worker\"".to_owned()),
    ] {
        let refused = of_house(line).unwrap_err();
        assert!(refused.contains(&said), "{line:?}: {refused}");
    }
    // The person's alone: no member is given a tool for them.
    for role in MemberRole::ALL {
        assert!(!crate::catalog::tool_names_for(role).iter().any(|tool| tool.contains("rules")), "{role:?}");
    }
}

/// `advisor` is part of the Architect / Advisor now: every role a command line takes refuses
/// it with where its work went, and nothing is sent; a member named `advisor` stays a name.
#[test]
fn the_advisor_role_is_refused_everywhere_with_where_its_work_went_and_stays_a_name() {
    let merged = "the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead";
    for line in [
        &["team", "add", "ad1", "--harness", "pi", "--role", "advisor"][..],
        &["team", "add", "ad1", "--harness", "pi", "--role", "advisor", "--tier", "complex"],
        &["task", "new", "Find", "--brief", "b", "--tier", "standard", "--role", "advisor"],
        &["task", "new", "Find", "--brief", "b", "--to", "ar1", "--role", "advisor"],
        &["task", "new", "Find", "--brief", "b", "--after", "T-3", "--role", "advisor"],
        &["rules", "--set", "House", "show", "advisor"],
        &["rules", "--set", "House", "set", "advisor", "Stay read-only."],
        &["rules", "--project", "demo", "set", "advisor", "--file", "rules.md"],
        &["rules", "--project", "demo", "clear", "advisor"],
    ] {
        assert_eq!(parsed(line).unwrap_err(), merged, "{line:?}");
    }
    // The roles a refusal lists name the Architect / Advisor once, as `architect`.
    let unknown = parsed(&["team", "add", "x", "--harness", "pi", "--role", "painter"]).unwrap_err();
    assert_eq!(
        unknown,
        "a team member's role is chief, counsel, worker, frontend, architect, reviewer, tester, designer or video, \
             not painter"
    );
    // `architect` is how it is asked for; `@advisor` is a name like any other, a Counsel's too.
    assert!(matches!(
        call(&["team", "add", "advisor", "--harness", "pi", "--role", "counsel"]),
        BoardCall::MemberAdd { ref name, role: MemberRole::Counsel, .. } if name == "advisor"
    ));
    assert!(matches!(
        call(&["task", "new", "Find", "--brief", "b", "--tier", "standard", "--role", "architect"]),
        BoardCall::TaskNew { role: Some(MemberRole::Architect), .. }
    ));
    assert!(matches!(
        call(&["task", "new", "Find", "--brief", "b", "--to", "advisor"]),
        BoardCall::TaskNew { assignee: Some(ref to), role: None, .. } if to == "advisor"
    ));
    assert_eq!(
        parsed(&["rules", "--project", "demo", "show", "architect"]).unwrap().command,
        Command::Rules(RulesCommand::Show {
            of: RulesOf::Thread,
            block: Some(RulesBlock::Role(MemberRole::Architect))
        })
    );
    // The help names no `advisor` role beside `architect`; Counsel stays the person's advisor.
    let roles_said = USAGE.lines().filter(|line| line.contains("architect")).collect::<Vec<_>>().join("\n");
    assert!(roles_said.contains("Architect / Advisor"), "{roles_said}");
    assert!(!roles_said.contains("architect, advisor"), "{roles_said}");
    assert!(USAGE.contains("counsel (your read-only advisor; up to 12)"));
}

/// `[OE-09]`: `cf4 rules resolve` is removed; rules commands stay person-only (never exposed as
/// member MCP tools), and USAGE omits `rules resolve`.
#[test]
fn rules_resolve_is_removed_and_no_member_has_rules_tools() {
    assert!(parsed(&["rules", "resolve", "--keep-architect", "--token", "tok-1"]).is_err());
    assert!(!USAGE.contains("cf4 rules resolve"));
    for role in MemberRole::STORED_ALL {
        assert!(!crate::catalog::tool_names_for(role).iter().any(|tool| tool.contains("rules")), "{role:?}");
    }
}

/// Rules written inline go as the host keeps them, and are refused here as it refuses them:
/// over what a block holds once trimmed, or nothing left at all (`clear` empties a block).
#[test]
fn rules_text_written_inline_is_normalized_and_checked_before_it_is_sent() {
    let parsed = |line: &[&str]| parsed(&[&["--project", "demo"], line].concat());
    let all = |text: &str| {
        Command::Rules(RulesCommand::Set { of: RulesOf::Thread, block: RulesBlock::All, text: text.to_owned() })
    };
    assert_eq!(parsed(&["rules", "set", "all", "  Be brief.\r\n  "]).unwrap().command, all("Be brief."));
    let padded = format!("{}{}{}", " ".repeat(5_000), "x".repeat(2_500), "\n".repeat(5_000));
    assert_eq!(parsed(&["rules", "set", "all", &padded]).unwrap().command, all(&"x".repeat(2_500)));
    assert_eq!(
        parsed(&["rules", "set", "all", &format!(" {} ", "x".repeat(2_501))]).unwrap_err(),
        "Rules for all roles: A rules block may hold at most 2500 bytes (UTF-8); this one holds 2501."
    );
    assert_eq!(
        parsed(&["rules", "set", "designer", &"é".repeat(1_251)]).unwrap_err(),
        "Rules for designer: A rules block may hold at most 2500 bytes (UTF-8); this one holds 2502."
    );
    // Only whitespace, before `--` or after it: refused with the way to empty a block.
    for line in [&["rules", "set", "worker", "   "][..], &["rules", "set", "worker", "--", " \t\r\n "]] {
        assert_eq!(
            parsed(line).unwrap_err(),
            "the rules' text is empty after trimming; to remove the block use: cf4 rules --project <slug> clear worker"
        );
    }
    assert_eq!(parsed(&["rules", "set", "worker"]).unwrap_err(), "the rules' text is missing");
}

/// `BC-04` (BC-A20): `cf4 mcp member`, exactly those two words, is a member's own server,
/// read before the plain one; it takes no host, project or machine of the command line's.
/// Plain `cf4 mcp` is as it was, and nothing else is taken for the member's.
#[test]
fn mcp_member_parses_before_mcp() {
    let command = |line: &[&str]| parsed(line).map(|invocation| invocation.command);
    assert_eq!(command(&["mcp", "member"]), Ok(Command::McpMember));
    // Plain `cf4 mcp`, with what it took before.
    assert_eq!(command(&["mcp"]), Ok(Command::Mcp));
    let plain = parsed(&["--socket", "/s.sock", "--project", "demo", "--json", "mcp"]).unwrap();
    assert_eq!(
        (plain.command, plain.socket, plain.project.as_deref(), plain.json),
        (Command::Mcp, Some(PathBuf::from("/s.sock")), Some("demo"), true)
    );
    assert_eq!(parsed(&["--machine", "far", "mcp"]).unwrap().machine.as_deref(), Some("far"));
    // A member's own server is told where its host is by its launch alone.
    for line in [
        &["mcp", "member", "--socket", "/s.sock"][..],
        &["--socket=/s.sock", "mcp", "member"],
        &["mcp", "member", "--project", "demo"],
        &["--machine", "far", "mcp", "member"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.starts_with("cf4 mcp member takes no --") && why.contains("CF4_SOCKET alone"), "{line:?}: {why}");
    }
    // Only the two words, as they stand: anything else is not the member's server, nor
    // the plain one with a word dropped.
    for line in [
        &["mcp", "member", "extra"][..],
        &["mcp", "--", "member"],
        &["mcp", "member", "--", "x"],
        &["mcp", "members"],
        &["mcp", "Member"],
        &["mcp", "person"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("takes nothing more"), "{line:?}: {why}");
    }
    assert_eq!(command(&["member", "mcp"]), Err("cf4 has no command \"member mcp\"".to_owned()));
    // Asking for help runs neither.
    assert_eq!(command(&["mcp", "member", "--help"]), Ok(Command::Help));
    assert!(USAGE.contains("\n  cf4 mcp member "), "the help names it");
}

/// `TO-03`: `--outcome success|partial|blocked` parses on `task finish` (with or without task
/// id, before or after text, with `-` or `--file`), and `task accept`, while
/// invalid values and mid-text `--outcome` are refused.
#[test]
fn task_outcome_flags_parse_and_validate() {
    assert_eq!(
        call(&["task", "finish", "--outcome", "partial", "Half done"]),
        BoardCall::TaskFinish {
            task_id: None,
            result: "Half done".to_owned(),
            outcome: Some(TaskOutcome::Partial),
            memory: None,
        }
    );
    assert_eq!(
        call(&["task", "finish", "T-3", "--outcome", "blocked", "Blocked on push"]),
        BoardCall::TaskFinish {
            task_id: Some("T-3".to_owned()),
            result: "Blocked on push".to_owned(),
            outcome: Some(TaskOutcome::Blocked),
            memory: None,
        }
    );
    assert_eq!(
        call(&["task", "finish", "T-3", "All good", "--outcome=success"]),
        BoardCall::TaskFinish {
            task_id: Some("T-3".to_owned()),
            result: "All good".to_owned(),
            outcome: Some(TaskOutcome::Success),
            memory: None,
        }
    );
    let piped = parsed(&["task", "finish", "T-3", "--outcome", "blocked", "-"]).unwrap();
    assert_eq!(piped.text_source, Some(TextSource::Stdin));
    assert_eq!(
        piped.command,
        Command::Call(BoardCall::TaskFinish {
            task_id: Some("T-3".to_owned()),
            result: String::new(),
            outcome: Some(TaskOutcome::Blocked),
            memory: None,
        })
    );
    let filed = parsed(&["task", "finish", "--outcome", "partial", "--file", "res.md"]).unwrap();
    assert_eq!(filed.text_source, Some(TextSource::File(PathBuf::from("res.md"))));
    assert_eq!(
        filed.command,
        Command::Call(BoardCall::TaskFinish {
            task_id: None,
            result: String::new(),
            outcome: Some(TaskOutcome::Partial),
            memory: None,
        })
    );
    assert_eq!(
        call(&["task", "accept", "T-2", "--outcome", "blocked"]),
        BoardCall::TaskAccept { task_id: "T-2".to_owned(), outcome: Some(TaskOutcome::Blocked) }
    );
    assert_eq!(
        call(&["task", "accept", "--outcome=partial", "T-2"]),
        BoardCall::TaskAccept { task_id: "T-2".to_owned(), outcome: Some(TaskOutcome::Partial) }
    );
    // Invalid outcome words are refused on both commands.
    for bad in
        [&["task", "finish", "--outcome", "failed", "oops"][..], &["task", "accept", "T-1", "--outcome", "maybe"]]
    {
        let err = parsed(bad).unwrap_err();
        assert!(err.contains("success, partial or blocked"), "{bad:?}: {err}");
    }
    // `--outcome` inside free text is refused.
    let err = parsed(&["task", "finish", "Half", "--outcome", "partial", "done"]).unwrap_err();
    assert!(err.contains("stands inside the text"), "{err}");
    // `--outcome` is not accepted on unrelated commands like `task rework` or `answer`.
    assert!(parsed(&["task", "rework", "T-1", "--outcome", "blocked", "fix"]).is_err());
    assert!(parsed(&["answer", "m-1", "--outcome", "success", "yes"]).is_err());
}

/// `ITCS-02`: `messages --all` (`--compact`, `--message`), `history` (`--participant`,
/// `--dialogue`), and `board`/`status` (`--active`, `--waiting`) parse cleanly and reject
/// invalid flag combinations before hitting the host.
#[test]
fn inspection_tools_flags_parse_and_validate() {
    // `messages --all --compact` and valid combinations with filters/paging.
    assert_eq!(
        call(&["messages", "--all", "--compact"]),
        BoardCall::LogPage { task_id: None, before_id: None, limit: None, find: None, compact: true, message_id: None }
    );
    assert_eq!(
        call(&["messages", "--all", "--compact", "--task", "T-4", "--find", "needle", "--limit", "10"]),
        BoardCall::LogPage {
            task_id: Some("T-4".to_owned()),
            before_id: None,
            limit: Some(10),
            find: Some("needle".to_owned()),
            compact: true,
            message_id: None,
        }
    );
    // `messages --all --message <m-n>` standalone.
    assert_eq!(
        call(&["messages", "--all", "--message", "m-42"]),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: None,
            compact: false,
            message_id: Some("m-42".to_owned()),
        }
    );
    // `--compact` and `--message` require `--all`.
    for line in [&["messages", "--compact"][..], &["messages", "--message", "m-42"]] {
        let err = parsed(line).unwrap_err();
        assert!(err.contains("require --all"), "{line:?}: {err}");
    }
    // `--message` cannot be combined with `--full`, `--task`, `--before`, `--limit`, `--find`, or `--compact`.
    for line in [
        &["messages", "--all", "--message", "m-1", "--full"][..],
        &["messages", "--all", "--message", "m-1", "--task", "T-1"],
        &["messages", "--all", "--message", "m-1", "--before", "m-9"],
        &["messages", "--all", "--message", "m-1", "--limit", "5"],
        &["messages", "--all", "--message", "m-1", "--find", "abc"],
        &["messages", "--all", "--message", "m-1", "--compact"],
    ] {
        let err = parsed(line).unwrap_err();
        assert!(err.contains("--message cannot be combined"), "{line:?}: {err}");
    }
    // `--full` cannot be combined with `--compact`.
    let err = parsed(&["messages", "--all", "--full", "--compact"]).unwrap_err();
    assert!(err.contains("--full cannot be combined"), "{err}");

    // `history` `--participant` and `--dialogue`.
    assert_eq!(
        call(&["history", "--of", "chief", "--participant", "user", "--dialogue"]),
        BoardCall::History {
            message_id: None,
            of: Some("chief".to_owned()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: Some("user".to_owned()),
            dialogue: true,
        }
    );
    assert_eq!(
        call(&["history", "--participant", "c1", "--find", "spec", "--page", "2"]),
        BoardCall::History {
            message_id: None,
            of: None,
            page: Some(2),
            find: Some("spec".to_owned()),
            tools: false,
            before: None,
            limit: None,
            participant: Some("c1".to_owned()),
            dialogue: false,
        }
    );
    assert_eq!(
        call(&["history", "--message", "m-12"]),
        BoardCall::History {
            message_id: Some("m-12".to_owned()),
            of: None,
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        }
    );
    // `--dialogue` conflicts with `--tools`; `--message` conflicts with `--page`/`--find`/`--tools`/`--participant`/`--dialogue`.
    let err = parsed(&["history", "--dialogue", "--tools"]).unwrap_err();
    assert!(err.contains("--dialogue cannot be combined with --tools"), "{err}");
    for line in [
        &["history", "--message", "m-1", "--page", "1"][..],
        &["history", "--message", "m-1", "--find", "hi"],
        &["history", "--message", "m-1", "--tools"],
        &["history", "--message", "m-1", "--participant", "user"],
        &["history", "--message", "m-1", "--dialogue"],
    ] {
        let err = parsed(line).unwrap_err();
        assert!(err.contains("--message cannot be combined"), "{line:?}: {err}");
    }

    // `board` / `status` `--active` and `--waiting` (with or without `--watch`).
    assert_eq!(
        parsed(&["board", "--active"]).unwrap().command,
        Command::Board { watch: false, tasks: Some(BoardTaskFilter::Active) }
    );
    assert_eq!(
        parsed(&["status", "--waiting", "--watch"]).unwrap().command,
        Command::Board { watch: true, tasks: Some(BoardTaskFilter::Waiting) }
    );
    let err = parsed(&["board", "--active", "--waiting"]).unwrap_err();
    assert!(err.contains("--active") && err.contains("--waiting"), "{err}");
    let err = parsed(&["status", "--active", "--waiting"]).unwrap_err();
    assert!(err.contains("--active") && err.contains("--waiting"), "{err}");

    // Help text documents the new inspection flags cleanly.
    let usage_flat = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    for snippet in [
        "--active",
        "--waiting",
        "--compact",
        "--message <m-n>",
        "--participant",
        "--dialogue",
        "cf4 memory search",
        "cf4 memory save",
        "cf4 memory withdraw <M-n>",
        "superseded, withdrawn, and cancelled",
        "--supersedes <M-n>",
        "--checks",
        "--blind",
        "always keeps native harness memory off where supported, regardless of the host setting",
        "Shared workspace files, external tools and memory without a launch switch remain outside CF4's control",
    ] {
        assert!(usage_flat.contains(snippet), "USAGE missing {snippet:?}");
    }
}

#[test]
fn memory_checks_and_blind_cli_flags_validate_and_reject_orphan_companion_flags() {
    let cwd = Path::new(HERE);
    let parsed = |words: &[&str]| parse(&words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(), cwd);

    // `memory save` supports `--summary -` (stdin) and `--file <path>`, refusing both together.
    let stdin_inv = parsed(&["memory", "save", "--kind", "finding", "--topic", "gap", "--summary", "-"]).unwrap();
    assert_eq!(stdin_inv.text_source, Some(TextSource::Stdin));
    let file_inv = parsed(&["memory", "save", "--kind", "finding", "--topic", "gap", "--file", "note.txt"]).unwrap();
    assert_eq!(file_inv.text_source, Some(TextSource::File(PathBuf::from("note.txt"))));
    assert!(parsed(&[
        "memory",
        "save",
        "--kind",
        "finding",
        "--topic",
        "gap",
        "--summary",
        "inline",
        "--file",
        "note.txt",
    ])
    .is_err());

    for bad in [
        &["memory", "save", "--kind", "attempt", "--topic", "test"][..],
        &["memory", "search", "--kind", "attempt"],
        &["task", "finish", "--memory", "attempt", "--topic", "test", "Done"],
    ] {
        assert!(parsed(bad).is_err(), "{bad:?}");
    }
    for flag in ["--basis", "--attempt"] {
        for bad in [
            &["memory", "save", "--kind", "finding", "--topic", "test", flag, "observed"][..],
            &["memory", "search", flag, "observed"],
            &["task", "finish", "--memory", "finding", "--topic", "test", flag, "observed", "Done"],
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }

    // Orphan memory companion flags on `task finish` without `--memory` are refused.
    for bad in [
        &["task", "finish", "--topic", "gap", "Done"][..],
        &["task", "finish", "--summary", "Note", "Done"],
        &["task", "finish", "--limitation", "sample", "Done"],
        &["task", "finish", "--verdict", "pass", "Done"],
        &["task", "finish", "--supersedes", "M-2", "Done"],
    ] {
        let err = parsed(bad).unwrap_err();
        assert!(err.contains("require --memory") && err.contains("--supersedes"), "{bad:?}: {err}");
    }
    // `--memory` with `--supersedes` parses on `task finish`.
    assert_eq!(
        call(&[
            "task",
            "finish",
            "T-4",
            "--memory",
            "verification",
            "--topic",
            "test",
            "--verdict",
            "pass",
            "--supersedes",
            "M-3",
            "Fixed and verified",
        ]),
        BoardCall::TaskFinish {
            task_id: Some("T-4".to_owned()),
            result: "Fixed and verified".to_owned(),
            outcome: None,
            memory: Some(MemoryContribution {
                kind: MemoryKind::Verification,
                topic: MemoryTopic::Test,
                summary: None,
                basis: None,
                limitation: None,
                attempt: None,
                verdict: Some(MemoryVerdict::Pass),
                supersedes: Some("M-3".to_owned()),
            }),
        }
    );
    // `memory withdraw <M-n>` parses cleanly and rejects missing or extra positional args.
    assert_eq!(call(&["memory", "withdraw", "M-7"]), BoardCall::MemoryWithdraw { handle: "M-7".to_owned() });
    assert!(parsed(&["memory", "withdraw"]).is_err());
    let extra_err = parsed(&["memory", "withdraw", "M-7", "extra"]).unwrap_err();
    assert!(extra_err.contains("takes nothing more"), "{extra_err}");
    assert!(parsed(&["memory"]).unwrap_err().contains("withdraw"));
    // `--memory` without `--topic` is refused on `task finish`.
    assert!(parsed(&["task", "finish", "--memory", "finding", "Done"]).unwrap_err().contains("--topic"));

    // `memory search -h`, `memory save -h`, and `memory withdraw -h` ask for help.
    assert_eq!(parsed(&["memory", "search", "-h"]).unwrap().command, Command::Help);
    assert_eq!(parsed(&["memory", "save", "-h"]).unwrap().command, Command::Help);
    assert_eq!(parsed(&["memory", "withdraw", "-h"]).unwrap().command, Command::Help);
}

#[test]
fn spec_get_options_are_local_and_mutually_exclusive() {
    use specs_cmd::SpecBodyMode;
    let get = |opts: &[&str]| parsed(&[&["spec", "get", "plan"][..], opts].concat());
    for (opts, mode) in [
        (&[][..], SpecBodyMode::Compact),
        (&["--full"], SpecBodyMode::Full),
        (&["--section", "  Știri importante  "], SpecBodyMode::Section("Știri importante".into())),
    ] {
        let invocation = get(opts).unwrap();
        assert_eq!(invocation.spec_body, mode);
        assert_eq!(invocation.command, Command::Call(BoardCall::NativeSpecGet { slug: "plan".into() }));
    }
    for blank in ["", " \t"] {
        assert_eq!(get(&["--section", blank]).unwrap_err(), "--section needs a non-blank heading");
    }
    assert_eq!(get(&["--section", "PRIVATE", "--full"]).unwrap_err(), "--section cannot be combined with --full");
}

/// `cf4 spec …` (`[NS-02]`, `[NS-04]`): each subcommand reads as its call; `--criterion` and
/// `--milestone` repeat, in order; a body comes inline, from stdin or from a file; and a word
/// or option left over, or a bad value, keeps the command from running.
#[test]
fn spec_commands_read_as_their_native_spec_calls() {
    use cf_proto::{NativeSpecPriority, SpecCriterionInput, SpecMilestoneView};
    let slug = || "native-specs".to_owned();
    assert_eq!(call(&["spec", "list"]), BoardCall::NativeSpecList { status: None });
    assert_eq!(
        call(&["spec", "list", "--status", "archived"]),
        BoardCall::NativeSpecList { status: Some(NativeSpecStatus::Archived) }
    );
    assert_eq!(call(&["spec", "get", "native-specs"]), BoardCall::NativeSpecGet { slug: slug() });
    assert_eq!(
        call(&[
            "spec",
            "create",
            "native-specs",
            "--title",
            "Native Specs",
            "--criterion",
            "First: one",
            "--milestone",
            "m1:Schema",
            "--criterion",
            "2:second",
            "--milestone",
            "m2:CLI:done",
        ]),
        BoardCall::NativeSpecCreate {
            slug: slug(),
            title: "Native Specs".to_owned(),
            priority: NativeSpecPriority::Medium,
            objective: String::new(),
            body_md: String::new(),
            milestones: vec![
                SpecMilestoneView { id: "m1".into(), title: "Schema".into(), status: String::new(), summary: None },
                SpecMilestoneView { id: "m2".into(), title: "CLI".into(), status: "done".into(), summary: None },
            ],
            // On create, a criterion is its text as written, number and colon too.
            criteria: vec![
                SpecCriterionInput { seq: None, text: "First: one".into() },
                SpecCriterionInput { seq: None, text: "2:second".into() },
            ],
        }
    );
    assert_eq!(
        call(&[
            "spec",
            "update",
            "native-specs",
            "--revision",
            "1",
            "--criterion",
            "3:Changed",
            "--criterion",
            "Added: new"
        ]),
        BoardCall::NativeSpecUpdate {
            slug: slug(),
            expected_revision: 1,
            title: None,
            priority: None,
            objective: None,
            body_md: None,
            milestones: None,
            criteria: Some(vec![
                SpecCriterionInput { seq: Some(3), text: "Changed".into() },
                SpecCriterionInput { seq: None, text: "Added: new".into() },
            ]),
            recheck_seqs: Vec::new(),
        }
    );
    assert_eq!(
        call(&["spec", "update", "native-specs", "--revision", "1", "--recheck", "1,4", "--objective", "Sharper"]),
        BoardCall::NativeSpecUpdate {
            slug: slug(),
            expected_revision: 1,
            title: None,
            priority: None,
            objective: Some("Sharper".into()),
            body_md: None,
            milestones: None,
            criteria: None,
            recheck_seqs: vec![1, 4],
        }
    );
    let status = |status| BoardCall::NativeSpecSetStatus { slug: slug(), status };
    assert_eq!(call(&["spec", "status", "native-specs", "paused"]), status(NativeSpecStatus::Paused));
    assert_eq!(call(&["spec", "status", "native-specs", "active"]), status(NativeSpecStatus::Active));
    assert_eq!(call(&["spec", "status", "native-specs", "completed"]), status(NativeSpecStatus::Completed));
    let accept = |accepted| BoardCall::NativeSpecCriterionAccept { slug: slug(), seq: 2, accepted };
    assert_eq!(call(&["spec", "accept", "native-specs", "2"]), accept(true));
    assert_eq!(call(&["spec", "accept", "native-specs", "2", "--undo"]), accept(false));
    assert_eq!(call(&["spec", "accept", "--unaccept", "native-specs", "2"]), accept(false));
    assert_eq!(
        call(&["spec", "link", "native-specs", "T-9"]),
        BoardCall::NativeSpecLinkTask { slug: slug(), task_id: "T-9".into() }
    );
    assert_eq!(
        call(&["spec", "link", "native-specs", "T-9", "--remove"]),
        BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: "T-9".into() }
    );
    assert_eq!(
        call(&["spec", "link", "native-specs", "M-2"]),
        BoardCall::NativeSpecLinkMemory { slug: slug(), handle: "M-2".into() }
    );
    assert_eq!(
        call(&["spec", "link", "native-specs", "M-2", "--remove"]),
        BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: "M-2".into() }
    );
    assert_eq!(call(&["spec", "export"]), BoardCall::NativeSpecExport { slug: None });
    assert_eq!(call(&["spec", "export", "native-specs"]), BoardCall::NativeSpecExport { slug: Some(slug()) });
    assert_eq!(
        parsed(&["spec", "export", "native-specs", "--out", "exports", "--json"]).unwrap(),
        Invocation {
            socket: None,
            project: None,
            machine: None,
            json: true,
            spec_body: specs_cmd::SpecBodyMode::Compact,
            command: Command::SpecExport { slug: Some(slug()), dir: PathBuf::from("exports") },
            text_source: None,
        }
    );

    // A body from stdin or a file is read before the call is sent; never both, never with one inline.
    let piped = parsed(&["spec", "create", "native-specs", "--title", "T", "--body", "-"]).unwrap();
    assert_eq!(piped.text_source, Some(TextSource::Stdin));
    let filed = parsed(&["spec", "update", "native-specs", "--revision", "1", "--file", "body.md"]).unwrap();
    assert_eq!(filed.text_source, Some(TextSource::File(PathBuf::from("body.md"))));
    assert!(matches!(filed.command, Command::Call(BoardCall::NativeSpecUpdate { body_md: Some(_), .. })));
    assert!(parsed(&["spec", "update", "native-specs", "--revision", "1", "--body", "x", "--file", "body.md"])
        .unwrap_err()
        .contains("pass --body or --file, not both"));

    for (line, says) in [
        (&["spec"][..], "cf4 spec takes one of"),
        (&["spec", "get"], "the spec's slug is missing"),
        (&["spec", "get", "Bad/Slug"], "path separators"),
        (&["spec", "get", "a", "b"], "takes nothing more"),
        (&["spec", "list", "--status", "done"], "active, paused, completed, or archived"),
        (&["spec", "create", "native-specs"], "--title"),
        (&["spec", "create", "native-specs", "--title", " "], "title is empty"),
        (&["spec", "create", "native-specs", "--title", "T", "--priority", "urgent"], "high, medium, or low"),
        (&["spec", "create", "native-specs", "--title", "T", "--milestone", "m1"], "<id>:<title>"),
        (&["spec", "create", "native-specs", "--title", "T", "--title", "U"], "--title is given twice"),
        (&["spec", "create", "native-specs", "--title", "T", "--recheck", "1"], "has no option by that name"),
        (&["spec", "update", "native-specs"], "say what to update"),
        (&["spec", "update", "native-specs", "--title", "T"], "Read it with cf4 spec get <slug>"),
        (&["spec", "update", "native-specs", "--revision", "0", "--title", "T"], "a positive integer like 3"),
        (&["spec", "update", "native-specs", "--criterion", "2: "], "text is empty"),
        (&["spec", "update", "native-specs", "--criterion", "1:a", "--criterion", "1:b"], "same number"),
        (&["spec", "update", "native-specs", "--recheck", "1,x"], "positive integer"),
        (&["spec", "accept", "native-specs"], "the criterion's number is missing"),
        (&["spec", "accept", "native-specs", "first"], "positive integer"),
        (&["spec", "status", "native-specs", "on-hold"], "active, paused, completed, or archived"),
        (&["spec", "link", "native-specs", "3"], "like T-12"),
        (&["spec", "link", "native-specs", "M3"], "like T-12"),
        (&["spec", "export", "--out", " "], "--out needs a folder"),
        (&["spec", "remove", "native-specs"], "cf4 spec has no such command. It takes one of: list, get,"),
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains(says), "{line:?}: {why}");
    }

    // `[T-1568 #7]`: a spec's words may be private, and no refusal repeats one of them.
    const CANARY: &str = "PRIVATE_CANARY";
    for (line, says) in [
        (&["spec", "accept", "x", "1", "--undo=PRIVATE_CANARY"][..], "--undo takes no value: cf4 spec accept"),
        (&["spec", "create", "x", "--title", "T", "--body", "two", CANARY], "cf4 spec create takes nothing more"),
        (&["spec", "get", "x", "--PRIVATE_CANARY"], "cf4 spec get has no option by that name"),
        (&["spec", "get", "x", "--PRIVATE_CANARY=1"], "cf4 spec get has no option by that name"),
        (&["spec", "export", "--json=PRIVATE_CANARY"], "--json takes no value: cf4 spec export"),
        (&["spec", "PRIVATE_CANARY", "x"], "cf4 spec has no such command"),
        (&["spec", "PRIVATE_CANARY", "--bogus=PRIVATE_CANARY"], "cf4 spec has no option by that name"),
        (&["spec", "PRIVATE_CANARY", "--help=PRIVATE_CANARY"], "--help takes no value: cf4 spec takes"),
        (&["spec", "link", "x", "PRIVATE_CANARY"], "like T-12"),
        (&["spec", "link", "x", "M-1", CANARY], "takes nothing more"),
        (&["spec", "status", "x", "PRIVATE_CANARY"], "active, paused, completed, or archived"),
        (&["spec", "list", "--status", CANARY], "active, paused, completed, or archived"),
        (&["spec", "update", "x", "--revision", CANARY], "positive integer"),
        (&["spec", "update", "x", "--recheck", CANARY], "positive integer"),
        (&["spec", "update", "x", "--priority", CANARY], "high, medium, or low"),
        (&["spec", "update", "x", "--milestone", CANARY], "<id>:<title>"),
        (&["spec", "get", "PRIVATE_CANARY/x"], "path separators"),
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains(says), "{line:?}: {why}");
        assert!(!why.contains(CANARY), "{line:?} repeats what was written: {why}");
    }

    for retired in ["pause", "resume", "link-task", "unlink-task", "link-memory", "unlink-memory"] {
        assert!(parsed(&["spec", retired, "slug", "T-1"]).unwrap_err().contains("no such command"));
    }

    // Help is help, never the command.
    for line in [&["spec", "-h"][..], &["spec", "create", "-h"], &["spec", "accept", "--help"], &["task", "-h"]] {
        assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
    }
    let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    for verb in crate::catalog::OPERATIONS.iter().filter(|op| op.cli_verb[0] == "spec") {
        let written = format!("cf4 {}", verb.cli_verb.join(" "));
        assert!(usage.contains(&written), "USAGE lacks {written}");
    }
}

/// `accept` and `link` take a list
/// `a,b,…`: read whole, each item once in its first place; one item is the call it always was,
/// more a batch of them in order. A list that does not read whole is refused, unsent.
#[test]
fn spec_lists_read_whole_into_one_call_or_a_batch_in_order() {
    let batch = |line: &[&str]| match parsed(line).unwrap().command {
        Command::SpecBatch { calls } => calls,
        other => panic!("{line:?}: {other:?}"),
    };
    let slug = || "s".to_owned();
    let accept = |seq, accepted| BoardCall::NativeSpecCriterionAccept { slug: slug(), seq, accepted };
    assert_eq!(batch(&["spec", "accept", "s", "1,2,3"]), [accept(1, true), accept(2, true), accept(3, true)]);
    assert_eq!(batch(&["spec", "accept", "s", "3, 1,3", "--undo"]), [accept(3, false), accept(1, false)]);
    assert_eq!(call(&["spec", "accept", "s", "2,2"]), accept(2, true), "one item, once: the call as ever");
    let task = |id: &str| BoardCall::NativeSpecLinkTask { slug: slug(), task_id: id.to_owned() };
    assert_eq!(batch(&["spec", "link", "s", "T-1,T-2,T-1"]), [task("T-1"), task("T-2")]);
    let untask = |id: &str| BoardCall::NativeSpecUnlinkTask { slug: slug(), task_id: id.to_owned() };
    assert_eq!(batch(&["spec", "link", "s", "T-2,T-1", "--remove"]), [untask("T-2"), untask("T-1")]);
    let memory = |handle: &str| BoardCall::NativeSpecLinkMemory { slug: slug(), handle: handle.to_owned() };
    assert_eq!(batch(&["spec", "link", "s", "M-1,M-2"]), [memory("M-1"), memory("M-2")]);
    let unmemory = |handle: &str| BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: handle.to_owned() };
    assert_eq!(batch(&["spec", "link", "s", "M-2,M-1", "--remove", "--json"]), [unmemory("M-2"), unmemory("M-1")]);
    assert_eq!(batch(&["spec", "link", "s", "M-1,T-1,M-1"]), [memory("M-1"), task("T-1")]);
    assert_eq!(batch(&["spec", "link", "s", "T-2,M-1", "--remove"]), [untask("T-2"), unmemory("M-1")]);
    assert!(parsed(&["spec", "link", "s", "M-1,M-2", "--json"]).unwrap().json);

    for (line, says) in [
        (&["spec", "accept", "s", "1,,2"][..], "none of them empty"),
        (&["spec", "accept", "s", ","], "none of them empty"),
        (&["spec", "accept", "s", "1,0"], "positive integer"),
        (&["spec", "link", "s", "T-1,PRIVATE_CANARY"], "like T-12"),
        (&["spec", "link", "s", "T-1,", "--remove"], "none of them empty"),
        (&["spec", "link", "s", "M-1,T-0"], "like T-12"),
        (&["spec", "link", "s", "PRIVATE_CANARY,M-1", "--remove"], "like T-12"),
    ] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains(says) && !why.contains("PRIVATE_CANARY"), "{line:?}: {why}");
    }
}

#[test]
fn a_browser_screenshot_is_a_png_or_json_and_never_plain_text() {
    let shot = |full_page| BoardCall::BrowserRun {
        target: BrowserTarget::Authenticated,
        action: BrowserAction::Screenshot { full_page },
    };
    let png = parsed(&["browser", "screenshot", "--target", "authenticated", "--full-page", "--png"]).unwrap();
    assert_eq!(png.command, Command::Png(shot(true)));
    assert!(!png.command.is_desktop() && !png.json);
    let json = parsed(&["--json", "browser", "screenshot", "--target", "authenticated"]).unwrap();
    assert_eq!((json.command, json.json), (Command::Call(shot(false)), true));
    assert!(parsed(&["browser", "screenshot"]).unwrap_err().contains("--png"));
}

#[test]
fn browser_commands_parse_validate_and_never_echo_inputs() {
    assert_eq!(
        call(&[
            "browser",
            "open",
            "http://127.0.0.1:3000/app",
            "--target",
            "authenticated",
            "--viewport",
            "desktop",
            "--color-scheme",
            "dark",
        ]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Authenticated,
            action: BrowserAction::Open {
                url: "http://127.0.0.1:3000/app".to_owned(),
                viewport: Some("desktop".to_owned()),
                color_scheme: Some("dark".to_owned()),
            },
        }
    );
    assert_eq!(
        call(&["browser", "inspect"]),
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect }
    );
    assert_eq!(
        call(&["browser", "click", "el-1", "--target", "isolated"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Click { element_ref: "el-1".to_owned() },
        }
    );
    let element_ref = || "el-1".to_owned();
    for (line, action) in [
        (&["browser", "hover", "el-1"][..], BrowserAction::Hover { element_ref: element_ref() }),
        (&["browser", "download", "el-1"], BrowserAction::Download { element_ref: element_ref() }),
        (
            &["browser", "scroll", "down"],
            BrowserAction::Scroll { direction: BrowserScrollDirection::Down, amount: None, element_ref: None },
        ),
        (
            &["browser", "scroll", "left", "--amount", "300", "--element-ref", "el-1"],
            BrowserAction::Scroll {
                direction: BrowserScrollDirection::Left,
                amount: Some(300),
                element_ref: Some(element_ref()),
            },
        ),
        (
            &["browser", "upload", "el-1", "a.csv", "b.csv"],
            BrowserAction::Upload { element_ref: element_ref(), paths: vec![whole("a.csv"), whole("b.csv")] },
        ),
    ] {
        assert_eq!(call(line), BoardCall::BrowserRun { target: BrowserTarget::Isolated, action }, "{line:?}");
    }
    assert_eq!(
        call(&["browser", "fill", "el-2", "hello world"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "hello world".to_owned() },
        }
    );
    assert_eq!(
        call(&["browser", "fill", "el-2", ""]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: String::new() },
        }
    );
    assert_eq!(
        call(&["browser", "fill", "el-2", "--value", "secret-val"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "secret-val".to_owned() },
        }
    );
    assert_eq!(
        call(&[
            "browser",
            "fill-fields",
            "--fields",
            r#"[{"elementRef":"el-1-1","value":"Alice"},{"element_ref":"el-1-2","value":"Bob"}]"#,
        ]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::FillFields {
                fields: vec![
                    cf_proto::BrowserFillField { element_ref: "el-1-1".to_owned(), value: "Alice".to_owned() },
                    cf_proto::BrowserFillField { element_ref: "el-1-2".to_owned(), value: "Bob".to_owned() },
                ],
            },
        }
    );
    let ff_stdin = parsed(&["browser", "fill-fields", "--fields", "-"]).unwrap();
    assert_eq!(ff_stdin.text_source, Some(TextSource::Stdin));
    assert_eq!(
        ff_stdin.command,
        Command::Call(BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::FillFields { fields: Vec::new() },
        })
    );
    let ff_file = parsed(&["browser", "fill-fields", "--file", "form.json"]).unwrap();
    assert_eq!(ff_file.text_source, Some(TextSource::File(PathBuf::from("form.json"))));
    assert!(parsed(&[
        "browser",
        "fill-fields",
        "--target",
        "authenticated",
        "--fields",
        r#"[{"elementRef":"el-1-1","value":"x"}]"#,
    ])
    .unwrap_err()
    .contains("isolated"));
    assert!(parsed(&["browser", "fill-fields", "--fields", "[]", "--file", "f.json"])
        .unwrap_err()
        .contains("not both"));
    assert!(parsed(&["browser", "fill-fields"]).unwrap_err().contains("--fields"));
    assert_eq!(
        call(&["browser", "fill", "el-2", "--", "-"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "-".to_owned() },
        }
    );
    assert_eq!(
        call(&["browser", "fill", "el-2", "-h"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: "-h".to_owned() },
        }
    );
    for stdin_fill in [&["browser", "fill", "el-2", "--value", "-"][..], &["browser", "fill", "el-2", "-"]] {
        let inv = parsed(stdin_fill).unwrap();
        assert_eq!(inv.text_source, Some(TextSource::Stdin), "{stdin_fill:?}");
        assert_eq!(
            inv.command,
            Command::Call(BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-2".to_owned(), value: String::new() },
            })
        );
    }
    for (line, target, key, element_ref) in [
        (&["browser", "press", "Enter"][..], BrowserTarget::Isolated, "Enter", None),
        (&["browser", "press", " "], BrowserTarget::Isolated, " ", None),
        (&["browser", "press", "Enter", "--element-ref", "el-1-2"], BrowserTarget::Isolated, "Enter", Some("el-1-2")),
        (&["browser", "press", "--element-ref=el-1-2", " "], BrowserTarget::Isolated, " ", Some("el-1-2")),
        (
            &["browser", "press", "Enter", "--target", "authenticated", "--element-ref", "el-1-2"],
            BrowserTarget::Authenticated,
            "Enter",
            Some("el-1-2"),
        ),
        (&["browser", "press", "+"], BrowserTarget::Isolated, "+", None),
        (&["browser", "press", "Shift+Tab"], BrowserTarget::Isolated, "Shift+Tab", None),
        (
            &["browser", "press", "Shift+Enter", "--element-ref", "el-1-2"],
            BrowserTarget::Isolated,
            "Shift+Enter",
            Some("el-1-2"),
        ),
        (&["browser", "press", "Shift+ "], BrowserTarget::Isolated, "Shift+ ", None),
        (&["browser", "press", "Control+Shift+Enter"], BrowserTarget::Isolated, "Control+Shift+Enter", None),
        (&["browser", "press", "Control++"], BrowserTarget::Isolated, "Control++", None),
        (&["browser", "press", "control+enter"], BrowserTarget::Isolated, "Control+enter", None),
    ] {
        assert_eq!(
            call(line),
            BoardCall::BrowserRun {
                target,
                action: BrowserAction::Press { key: key.to_owned(), element_ref: element_ref.map(str::to_owned) },
            },
            "{line:?}"
        );
    }
    assert_eq!(
        call(&["browser", "wait", "--text", "Done", "--selector", "#done", "--timeout-ms", "1500"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Wait {
                text: Some("Done".to_owned()),
                selector: Some("#done".to_owned()),
                timeout_ms: Some(1500),
            },
        }
    );
    assert_eq!(
        call(&["browser", "select-tab", "tab-1"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::SelectTab { tab_ref: "tab-1".to_owned() },
        }
    );
    assert_eq!(
        call(&["browser", "close-tab", "tab-2"]),
        BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::CloseTab { tab_ref: "tab-2".to_owned() },
        }
    );
    assert_eq!(
        call(&["browser", "close-session", "--target", "authenticated"]),
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession }
    );
    assert_eq!(
        call(&["browser", "diagnose", "lighthouse", "--url", "https://example.com"]),
        BoardCall::BrowserDiagnose {
            target: BrowserTarget::Isolated,
            kind: cf_proto::BrowserDiagnosticKind::LighthousePerformanceSeo,
            url: Some("https://example.com".to_owned()),
        }
    );
    assert_eq!(
        call(&["browser", "diagnose", "trace-metrics"]),
        BoardCall::BrowserDiagnose {
            target: BrowserTarget::Isolated,
            kind: cf_proto::BrowserDiagnosticKind::InternalTraceMetrics,
            url: None,
        }
    );
    let request_login = BoardCall::BrowserRun {
        target: BrowserTarget::Authenticated,
        action: BrowserAction::RequestLogin {
            url: "https://staging.example.com/login".to_owned(),
            reason: "Check the billing page".to_owned(),
        },
    };
    for line in [
        &[
            "browser",
            "request-login",
            "--url",
            "https://staging.example.com/login",
            "--reason",
            "Check the billing page",
        ][..],
        &["browser", "request-login", "--reason=Check the billing page", "--url=https://staging.example.com/login"],
        &[
            "browser",
            "request-login",
            "--url",
            " https://staging.example.com/login ",
            "--reason",
            " Check the billing page ",
        ],
    ] {
        assert_eq!(call(line), request_login, "{line:?}");
    }

    // Help forms return Command::Help.
    for line in [
        &["browser", "-h"][..],
        &["browser", "--help"],
        &["browser", "open", "-h"],
        &["browser", "fill", "--help"],
        &["browser", "request-login", "-h"],
        &["browser", "request-login", "--help"],
        &["browser", "request-login", "--url", "https://example.com", "--help"],
    ] {
        assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
    }

    // Refusals never echo raw fill values, secrets, unknown options, or unknown subcommands.
    const CANARY: &str = "SECRET_FILL_CANARY";
    for line in [
        &["browser"][..],
        &["browser", CANARY],
        &["browser", "open"],
        &["browser", "open", "javascript:SECRET_FILL_CANARY"],
        &["browser", "open", "http://127.0.0.1:3000", "--viewport", CANARY],
        &["browser", "open", "http://127.0.0.1:3000", "--color-scheme", CANARY],
        &["browser", "open", "http://127.0.0.1:3000", "--target", CANARY],
        &["browser", "inspect", CANARY],
        &["browser", "click"],
        &["browser", "fill"],
        &["browser", "fill", "el-1"],
        &["browser", "fill", "el-1", CANARY, "extra"],
        &["browser", "fill", "el-1", CANARY, "--value", CANARY],
        &["browser", "fill", "el-1", CANARY, "--target", CANARY],
        &["browser", "fill", "el-1", CANARY, "--SECRET_FILL_CANARY=1"],
        &["browser", "fill", "el-1", CANARY, "--json=SECRET_FILL_CANARY"],
        &["browser", "press"],
        &["browser", "press", ""],
        &["browser", "press", "  "],
        &["browser", "press", "\t"],
        &["browser", "press", "SECRET_FILL_CANARY\n"],
        &["browser", "press", "SECRET_FILL_CANARY\u{7}"],
        &["browser", "press", "Enter+Tab"],
        &["browser", "press", "Space+Escape"],
        &["browser", "press", "Shift+Enter+Tab"],
        &["browser", "press", "Shift+"],
        &["browser", "press", "+Enter"],
        &["browser", "press", "Shift+Shift+Enter"],
        &["browser", "press", "Enter Tab"],
        &["browser", "press", "SECRET_FILL_CANARY+Enter"],
        &["browser", "press", "Shift+SECRET_FILL_CANARY+Tab"],
        &["browser", "press", "Enter SECRET_FILL_CANARY"],
        &["browser", "press", "Enter", CANARY],
        &["browser", "press", "Enter", "--element-ref", ""],
        &["browser", "press", "Enter", "--element-ref", "bad SECRET_FILL_CANARY"],
        &["browser", "press", "Enter", "--element-ref", "el-1", "--element-ref", "el-2"],
        &["browser", "press", "Enter", "--value", CANARY],
        &["browser", "press", "Enter", "--SECRET_FILL_CANARY=1"],
        &["browser", "click", "el-1", "--element-ref", CANARY],
        &["browser", "wait", "--timeout-ms", "0"],
        &["browser", "wait", "--timeout-ms", CANARY],
        &["browser", "diagnose"],
        &["browser", "screenshot"],
        &["browser", "screenshot", CANARY, "--png"],
        &["browser", "screenshot", "--png", "--target", CANARY],
        &["--json", "browser", "screenshot", "--png"],
        &["browser", "hover"],
        &["browser", "download", "el-1", CANARY],
        &["browser", "scroll"],
        &["browser", "scroll", CANARY],
        &["browser", "scroll", "down", "--amount", CANARY],
        &["browser", "scroll", "down", "--amount", "0"],
        &["browser", "upload", "el-1"],
        &["browser", "upload", "el-1", ""],
        &["browser", "upload", "el-1", "SECRET_FILL_CANARY\n"],
        &["browser", "diagnose", CANARY],
        &["browser", "diagnose", "lighthouse", "--url", "file:///SECRET_FILL_CANARY"],
        &["browser", "request-login"],
        &["browser", "request-login", "--reason", CANARY],
        &["browser", "request-login", "--url", "https://example.com"],
        &["browser", "request-login", "--url", "javascript:SECRET_FILL_CANARY", "--reason", "x"],
        &["browser", "request-login", "--url", "file:///SECRET_FILL_CANARY", "--reason", "x"],
        &["browser", "request-login", "--url", "https://user:SECRET_FILL_CANARY@example.com", "--reason", "x"],
        &["browser", "request-login", "--url", "https://example.com/SECRET_FILL_CANARY\u{7}", "--reason", "x"],
        &["browser", "request-login", "--url", "https://example.com", "--reason", "SECRET_FILL_CANARY\nmore"],
        &["browser", "request-login", "--url", "https://example.com", "--reason", "SECRET_FILL_CANARY", CANARY],
        &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--target", "authenticated"],
        &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--target", CANARY],
        &["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--SECRET_FILL_CANARY=1"],
        &["browser", "request-login", "--url", "https://example.com", "--url", "https://example.com", "--reason", "x"],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
    }

    // A URL or reason over its limit is refused, in words that never repeat it.
    let long_url = format!("https://example.com/{}{CANARY}", "a".repeat(2048));
    let long_reason = format!("{CANARY}{}", "r".repeat(200));
    for line in [
        ["browser", "request-login", "--url", long_url.as_str(), "--reason", "x"],
        ["browser", "request-login", "--url", "https://example.com", "--reason", long_reason.as_str()],
    ] {
        let why = parsed(&line).unwrap_err();
        assert!(!why.contains(CANARY) && why.len() < 200, "{why}");
    }
    // `request-login` names no target: it always signs in on the authenticated browser.
    let why =
        parsed(&["browser", "request-login", "--url", "https://example.com", "--reason", "x", "--target", "isolated"])
            .unwrap_err();
    assert_eq!(why, "cf4 browser request-login has no option by that name");

    // Every `cf4 browser` subcommand is documented in USAGE.
    let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    for cmd in crate::browser_cmd::BROWSER_COMMANDS {
        assert!(usage.contains(&format!("cf4 {cmd}")), "USAGE lacks `cf4 {cmd}`");
    }

    // `--element-ref` belongs to `press` alone among the commands that take `--target` only.
    for command in ["inspect", "click", "select-tab", "close-tab", "close-session"] {
        let why = parsed(&["browser", command, "x-1", "--element-ref", "el-1"]).unwrap_err();
        assert_eq!(why, format!("cf4 browser {command} has no option by that name"));
    }

    // `press`'s help says when an activating key needs a focus target.
    let press_help = usage.split("cf4 browser press").nth(1).unwrap().split("cf4 browser wait").next().unwrap();
    for says in [
            "<key> [--element-ref <element-ref>] [--target isolated|authenticated]",
            "navigation and page-level keys (Escape, Tab, Arrow*, Home, End, PageUp, PageDown) need no target",
            "An activating key (Enter, NumpadEnter, or \" \" for Space) needs --element-ref from inspect",
            "or focus unchanged on the control you last inspected",
            "press refuses without sending it and asks you to run inspect",
            "A chord may hold only Shift, Control, Alt, Meta, or ControlOrMeta before its last key, joined by + (e.g. Shift+Tab)",
        ] {
            assert!(press_help.contains(says), "press help lacks {says:?}: {press_help}");
        }
}

#[test]
fn memory_withdraw_cli_parse_errors_never_echo_canaries() {
    const CANARY: &str = "VALUE_CANARY";
    for line in [
        &["memory", "withdraw", "M-7", CANARY][..],
        &["memory", "withdraw", "--VALUE_CANARY"],
        &["memory", "withdraw", "M-7", "--json=VALUE_CANARY"],
        &["memory", "withdraw", "M-7", "--help=VALUE_CANARY"],
    ] {
        let why = parse(&line.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(), Path::new("/tmp")).unwrap_err();
        assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
    }
}

/// `[BCU-09]`, `T-1929` §4.2: every `cf4 desktop` subcommand parses, and `inspect` and
/// `invoke` as the very calls of `inspect-window` and `invoke-control`, their options too.
/// Refusals never echo what was given: not a handle, a role, a name, a key, an unknown
/// subcommand, an option's value, or an unknown option; and never list actions.
#[test]
fn desktop_commands_and_their_aliases_parse_alike_and_never_echo_inputs() {
    use cf_proto::{
        DesktopGesture, DesktopKey, DesktopModifier, DesktopOp, DesktopScrollDirection, DesktopSurface, DesktopTextMode,
    };
    let run = |op| BoardCall::DesktopRun { op };
    let inspect = run(DesktopOp::InspectWindow {
        window_handle: "win-1".to_owned(),
        max_depth: Some(4),
        max_nodes: Some(50),
        root_handle: None,
        surface: None,
    });
    let invoke = run(DesktopOp::InvokeControl { element_handle: "el-2".to_owned() });
    for (line, expected) in [
        (&["desktop", "list-apps"][..], run(DesktopOp::ListApps)),
        (&["desktop", "list-windows", "--app", "Notes"], run(DesktopOp::ListWindows { app: Some("Notes".to_owned()) })),
        (&["desktop", "inspect-window", "win-1", "--max-depth", "4", "--max-nodes", "50"], inspect.clone()),
        (&["desktop", "inspect", "win-1", "--max-depth", "4", "--max-nodes", "50"], inspect),
        (
            &["desktop", "inspect", "win-1", "--surface", "menubar", "--root", "el-9", "--max-depth", "32"],
            run(DesktopOp::InspectWindow {
                window_handle: "win-1".to_owned(),
                max_depth: Some(32),
                max_nodes: None,
                root_handle: Some("el-9".to_owned()),
                surface: Some(DesktopSurface::Menubar),
            }),
        ),
        (
            &["desktop", "find", "win-1", "--role", "button", "--name", "Model Quota", "--exact", "--limit", "5"],
            run(DesktopOp::Find {
                window_handle: "win-1".to_owned(),
                root_handle: None,
                surface: None,
                role: Some("button".to_owned()),
                name: Some("Model Quota".to_owned()),
                exact: Some(true),
                limit: Some(5),
            }),
        ),
        // A name to match exactly goes exactly as written, its spaces kept.
        (
            &["desktop", "find", "win-1", "--name", " Model  Quota ", "--exact"],
            run(DesktopOp::Find {
                window_handle: "win-1".to_owned(),
                root_handle: None,
                surface: None,
                role: None,
                name: Some(" Model  Quota ".to_owned()),
                exact: Some(true),
                limit: None,
            }),
        ),
        (
            &["desktop", "find", "win-1", "--name", "Usage", "--surface", "menu", "--root", "el-1"],
            run(DesktopOp::Find {
                window_handle: "win-1".to_owned(),
                root_handle: Some("el-1".to_owned()),
                surface: Some(DesktopSurface::Menu),
                role: None,
                name: Some("Usage".to_owned()),
                exact: None,
                limit: None,
            }),
        ),
        (&["desktop", "invoke-control", "el-2"], invoke.clone()),
        (&["desktop", "invoke", "el-2"], invoke),
        (&["desktop", "focus-control", "el-2"], run(DesktopOp::FocusControl { element_handle: "el-2".to_owned() })),
        (
            &["desktop", "set-text", "el-3", "hello", "--mode", "insert"],
            run(DesktopOp::SetText {
                element_handle: "el-3".to_owned(),
                text: "hello".to_owned(),
                mode: DesktopTextMode::Insert,
            }),
        ),
        (
            &["desktop", "scroll", "el-4", "down", "--amount", "3"],
            run(DesktopOp::Scroll {
                element_handle: "el-4".to_owned(),
                direction: DesktopScrollDirection::Down,
                amount: Some(3),
            }),
        ),
        (&["desktop", "focus-window", "win-1"], run(DesktopOp::FocusWindow { window_handle: "win-1".to_owned() })),
        (
            &["desktop", "press-key", "win-1", "escape"],
            run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Escape }),
        ),
        (
            &["desktop", "press-key", "win-1", "backspace"],
            run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Backspace }),
        ),
        (
            &["desktop", "press-key", "win-1", "delete"],
            run(DesktopOp::PressKey { window_handle: "win-1".to_owned(), key: DesktopKey::Delete }),
        ),
        (
            &["desktop", "hotkey", "win-1", "shift+cmd+z"],
            run(DesktopOp::Hotkey {
                window_handle: "win-1".to_owned(),
                modifiers: vec![DesktopModifier::Cmd, DesktopModifier::Shift],
                key: DesktopKey::Z,
            }),
        ),
        (
            &["desktop", "hotkey", "win-1", "cmd+comma"],
            run(DesktopOp::Hotkey {
                window_handle: "win-1".to_owned(),
                modifiers: vec![DesktopModifier::Cmd],
                key: DesktopKey::Comma,
            }),
        ),
        (
            &["desktop", "hotkey", "win-1", "shift+cmd+digit1"],
            run(DesktopOp::Hotkey {
                window_handle: "win-1".to_owned(),
                modifiers: vec![DesktopModifier::Cmd, DesktopModifier::Shift],
                key: DesktopKey::Digit1,
            }),
        ),
        (
            &["--json", "desktop", "screenshot", "win-1"],
            run(DesktopOp::Screenshot { window_handle: "win-1".to_owned() }),
        ),
        (
            &["desktop", "pointer", "win-1", "f-1", "doubleClick", "0", "16383"],
            run(DesktopOp::Pointer {
                window_handle: "win-1".to_owned(),
                frame_handle: "f-1".to_owned(),
                gesture: DesktopGesture::DoubleClick,
                x: 0,
                y: 16_383,
                to_x: None,
                to_y: None,
            }),
        ),
        (
            &["desktop", "pointer", "win-1", "f-1", "drag", "10", "20", "--to-x", "30", "--to-y", "40"],
            run(DesktopOp::Pointer {
                window_handle: "win-1".to_owned(),
                frame_handle: "f-1".to_owned(),
                gesture: DesktopGesture::Drag,
                x: 10,
                y: 20,
                to_x: Some(30),
                to_y: Some(40),
            }),
        ),
        (&["desktop", "status"], BoardCall::DesktopStatus),
        (&["desktop", "done"], BoardCall::DesktopDone),
    ] {
        assert_eq!(call(line), expected, "{line:?}");
    }
    // `--png`: the frame's bytes, for a file or a pipe; the call is the very screenshot.
    let png = parsed(&["desktop", "screenshot", "win-1", "--png"]).unwrap();
    assert_eq!(
        png.command,
        Command::Png(BoardCall::DesktopRun { op: DesktopOp::Screenshot { window_handle: "win-1".to_owned() } })
    );
    assert!(png.command.is_desktop() && !png.json);
    for line in [
        &["desktop", "-h"][..],
        &["desktop", "inspect", "--help"],
        &["desktop", "invoke", "-h"],
        &["desktop", "invoke-control", "-h"],
        &["desktop", "status", "-h"],
        &["desktop", "screenshot", "-h"],
    ] {
        assert_eq!(parsed(line).unwrap().command, Command::Help, "{line:?}");
    }

    // A screenshot with no output named is refused before anything is sent; so is one with two.
    let bare = parsed(&["desktop", "screenshot", "win-1"]).unwrap_err();
    assert!(bare.contains("--png") && bare.contains("--json"), "{bare}");
    assert!(parsed(&["--json", "desktop", "screenshot", "win-1", "--png"]).is_err());

    const CANARY: &str = "SECRET_DESKTOP_CANARY";
    // Past the 256 bytes a name may take.
    let long_name = CANARY.repeat(13);
    for line in [
        &["desktop"][..],
        &["desktop", CANARY],
        &["desktop", "inspect"],
        &["desktop", "inspect", "win-1", CANARY],
        &["desktop", "inspect", "bad SECRET_DESKTOP_CANARY"],
        &["desktop", "inspect", "win-1", "--max-depth", CANARY],
        &["desktop", "inspect", "win-1", "--max-depth", "33"],
        &["desktop", "inspect", "win-1", "--max-nodes", "513"],
        &["desktop", "inspect", "win-1", "--surface", CANARY],
        &["desktop", "inspect", "win-1", "--root", "bad SECRET_DESKTOP_CANARY"],
        &["desktop", "inspect", "win-1", "--SECRET_DESKTOP_CANARY=1"],
        &["desktop", "invoke"],
        &["desktop", "invoke", "el-1", CANARY],
        &["desktop", "invoke", "bad SECRET_DESKTOP_CANARY"],
        &["desktop", "invoke", "el-1", "--max-depth", CANARY],
        &["desktop", "focus-control", "el-1", CANARY],
        &["desktop", "list-windows", "--app", "bad\u{7}SECRET_DESKTOP_CANARY"],
        &["desktop", "set-text", "el-1", CANARY, "extra"],
        &["desktop", "set-text", "el-1", CANARY, "--mode", CANARY],
        &["desktop", "scroll", "el-1", CANARY],
        &["desktop", "scroll", "el-1", "up", "--amount", "101"],
        &["desktop", "status", CANARY],
        &["desktop", "find", "win-1"],
        &["desktop", "find", "win-1", "--exact", "--limit", "3"],
        &["desktop", "find", "win-1", "--role", "bad\u{1b}SECRET_DESKTOP_CANARY"],
        &["desktop", "find", "win-1", "--name", long_name.as_str()],
        &["desktop", "find", "win-1", "--name", "   "],
        &["desktop", "find", "win-1", "--name", "SECRET_DESKTOP_CANARY\n"],
        &["desktop", "find", "win-1", "--role", "\tSECRET_DESKTOP_CANARY"],
        &["desktop", "find", "win-1", "--name", "x", "--limit", "51"],
        &["desktop", "find", "win-1", "--name", "x", "--limit", "0"],
        &["desktop", "find", "win-1", CANARY, "--name", "x"],
        &["desktop", "focus-window", "bad SECRET_DESKTOP_CANARY"],
        &["desktop", "press-key", "win-1", CANARY],
        &["desktop", "press-key", "win-1", "comma"],
        &["desktop", "press-key", "win-1", "a"],
        &["desktop", "press-key", "win-1", "f"],
        &["desktop", "press-key", "win-1", "s"],
        &["desktop", "press-key", "win-1", "z"],
        &["desktop", "press-key", "win-1"],
        &["desktop", "hotkey", "win-1", "cmd"],
        &["desktop", "hotkey", "win-1", "tab"],
        &["desktop", "hotkey", "win-1", "cmd+cmd+tab"],
        &["desktop", "hotkey", "win-1", "cmd+ctrl+alt+shift+tab"],
        &["desktop", "hotkey", "win-1", "SECRET_DESKTOP_CANARY+tab"],
        &["desktop", "hotkey", "win-1", "cmd+SECRET_DESKTOP_CANARY"],
        &["desktop", "screenshot", "win-1", CANARY, "--png"],
        &["desktop", "screenshot", "bad SECRET_DESKTOP_CANARY", "--png"],
        &["desktop", "pointer", "win-1", "f-1", "drag", "1", "2"],
        &["desktop", "pointer", "win-1", "f-1", "drag", "1", "2", "--to-x", "3"],
        &["desktop", "pointer", "win-1", "f-1", "click", "1", "2", "--to-x", "3", "--to-y", "4"],
        &["desktop", "pointer", "win-1", "f-1", "click", "16384", "2"],
        &["desktop", "pointer", "win-1", "f-1", "click", "-1", "2"],
        &["desktop", "pointer", "win-1", "f-1", CANARY, "1", "2"],
        &["desktop", "pointer", "win-1", "f-1", "click", CANARY, "2"],
        &["desktop", "pointer", "win-1", "f-1", "click", "1"],
        &["desktop", "pointer", "win-1", "f-1", "click", "1", "2", CANARY],
    ] {
        let why = parsed(line).unwrap_err();
        assert!(!why.contains(CANARY), "{line:?} echoed canary: {why}");
        // No list of actions: only the command given, when it is one, is named back.
        for action in ["list-apps", "list-windows ", "screenshot W", "menubar", "rightClick", "pageUp"] {
            assert!(!why.contains(action), "{line:?} lists {action}: {why}");
        }
    }
    for line in [&["desktop"][..], &["desktop", CANARY]] {
        let why = parsed(line).unwrap_err();
        assert!(why.contains("cf4 desktop status says the actions this host runs now"), "{line:?}: {why}");
        assert!(!why.contains("cf4 help"), "{line:?}: {why}");
    }

    // `T-1929` §4.2: static help names no action, which a host may not run; it points to
    // `status`, which says them, and `done`, with where the desktop may be driven from.
    let usage = USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    for cmd in ["desktop status", "desktop done"] {
        assert!(usage.contains(&format!("cf4 {cmd} ")), "USAGE lacks `cf4 {cmd}`");
    }
    assert!(usage.contains("never accepts --machine, CF4_MACHINE, or --socket"), "{usage}");
    let actions =
        desktop_cmd::DESKTOP_COMMANDS.iter().filter(|cmd| !cmd.ends_with(" status") && !cmd.ends_with(" done"));
    for cmd in actions.copied().chain(["desktop inspect", "desktop invoke"]) {
        assert!(!usage.contains(&format!("cf4 {cmd}")), "USAGE names `cf4 {cmd}`");
    }
    for word in ["pointer", "hotkey", "press-key", "set-text", "--to-x", "--surface"] {
        assert!(!usage.contains(word), "USAGE says {word}");
    }
}

/// The files of the specs folder are listed; its settings have no command.
#[test]
fn the_specs_folder_is_listed_and_not_set() {
    assert_eq!(call(&["specs", "tree"]), BoardCall::SpecsTree);
    for gone in [&["specs"][..], &["specs", "set", "--on"], &["project", "specs", "--on"]] {
        assert!(parsed(gone).is_err(), "{gone:?}");
    }
}
