//! The contract every harness adapter is held to, run against a scripted stand-in: a real
//! host, real panes, the project's own folder and the real `cf4` command, with a small program in
//! place of the agent. No model is called.
//!
//! The stand-in reports its status the way all six harnesses do, and each time it is told it
//! has something to read it runs the next line of its steps file. It writes down every line
//! typed into it and everything a door handed it, whole, so a test can say what reached it. It comes with every door:
//! a typed line, a file handed in without a key being typed, and a command of its own that
//! hands a message in once the board knows its session.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_harness::{DeliveryDoor, Flag, Harness, LaunchFile, LaunchSpec, MemberLaunch, StatusSource};
use cf_host::{BoardConfig, HostClient, HostServer};
use cf_process::Program;
use cf_proto::{BoardReply, BoardView, HostRequest, HostResponse, TaskState};

const STANDIN: &str = r#"#!/bin/sh
# A scripted stand-in for a harness. $1 is its steps file: one command for each turn.
steps="$1"
# Where a step leaves what the agent says in its turn.
SAY="$steps.say"; export SAY
# When a step touches this file, the turn ends reporting `error` instead of `done`, and the
# stand-in returns to its prompt waiting for the next line (as Devin does after an empty response).
END_IN_ERROR="$steps.end-in-error"; export END_IN_ERROR
report() { printf '\033]7501;state=%s:app=standin\007' "$1"; }
# Its own record of the conversation it is in, as a harness keeps one: who, when, what.
record() {
  [ -n "$STANDIN_RECORD" ] || return 0
  mkdir -p "$(dirname "$STANDIN_RECORD")"
  # One that names its own session in its record, as Devin's export does: one file, headed by
  # the session it is in now, begun again for a session that is not the one it holds.
  if [ -n "$STANDIN_NAMES_IN_RECORD" ]; then
    own=$(cat "$steps.own-session")
    if [ "$(sed -n 1p "$STANDIN_RECORD" 2>/dev/null)" != "$(printf 'session\t%s' "$own")" ]; then
      printf 'session\t%s\n' "$own" > "$STANDIN_RECORD"
    fi
  fi
  printf '%s\t%s\t%s\n' "$1" "$(perl -MTime::HiRes=time -e 'printf "%d", time*1000')" "$2" >> "$STANDIN_RECORD"
}
# $1 says how the turn was started. The count of turns is kept beside the steps, so that a
# stand-in started again goes on where the last one stopped.
turn() {
  turn_no=$(cat "$steps.turn" 2>/dev/null || echo 0)
  turn_no=$((turn_no + 1))
  echo "$turn_no" > "$steps.turn"
  echo "$1" >> "$steps.how"
  # One that names its session in a log of its own, as Devin's wire log does: as it takes the line.
  if [ -n "$STANDIN_SESSION_LOG" ]; then printf 'session\t%s\n' "$(cat "$steps.own-session")" >> "$STANDIN_SESSION_LOG"; fi
  report working
  step=$(sed -n "${turn_no}p" "$steps")
  if [ -n "$step" ]; then sh -c "$step"; fi
  record agent "turn $turn_no"
  # What the agent said in this turn, handed over whole as the turn ends.
  if [ -n "$STANDIN_SAID" ] && [ -f "$SAY" ]; then mv "$SAY" "$STANDIN_SAID"; fi
  if [ -n "$STANDIN_SAYS_WITH_REPORT" ] && [ -f "$SAY" ]; then
    # With the report itself, as its line of text.
    printf '\033]7501;state=done:app=standin:msg=%s\007' "$(base64 < "$SAY" | tr -d '\n')"
    rm -f "$SAY"
    return
  fi
  if [ -f "$END_IN_ERROR" ]; then
    rm -f "$END_IN_ERROR"
    report error
    return
  fi
  report done
}
# Takes what is typed, a line at a time.
typed_lines() {
  pending=""
  while IFS= read -r line; do
    echo "[$line]" >> "$steps.lines"
    record person "$line"
    if [ -n "$STANDIN_LOSES_ENTER" ] && [ ! -f "$steps.lost" ]; then
      # The text arrived and the Enter after it was not taken: it stays in the prompt.
      echo lost > "$steps.lost"; pending="$line"; continue
    fi
    # Enter on an empty prompt does nothing.
    if [ -z "$line" ] && [ -z "$pending" ]; then continue; fi
    pending=""; turn typed
  done
}
stty -echo 2>/dev/null
echo started >> "$steps.starts"
# Which of the two stand-ins it was started as.
echo "${STANDIN_HARNESS:-scripted}" >> "$steps.harnesses"
# What it was started on: its model and its effort.
echo "$STANDIN_MODEL $STANDIN_EFFORT" >> "$steps.models"
# The conversation it was started on, as a harness that keeps its conversations has it: a
# new one under a name, or an earlier one taken up by its name.
if [ -n "$STANDIN_CONVERSATION" ]; then echo "$STANDIN_CONVERSATION" >> "$steps.conversations"; fi
# One that names its own session: the one it takes up, or one it names now, by its starts.
if [ -n "$STANDIN_NAMES_IN_RECORD" ]; then
  if [ -n "$STANDIN_TAKES_UP" ]; then echo "$STANDIN_TAKES_UP" > "$steps.own-session"
  else echo "rec-$(wc -l < "$steps.starts" | tr -d ' ')" > "$steps.own-session"; fi
fi
if [ -n "$STANDIN_DIES" ] || [ "$(sed -n 1p "$steps")" = '#dies' ]; then
  # A harness that ends as soon as it starts: not installed properly, or not signed in.
  # (One member's alone, where its steps begin so.)
  echo 'standin: cannot start'
  exit 1
fi
if [ -n "$STANDIN_SILENT" ]; then
  # A startup screen that reports nothing, like a trust or update chooser.
  printf 'Do you trust this folder? [y/N] '
  sleep 600
  exit 0
fi
# Muse Code starts the board's server as it starts, before any turn, in its session.
if [ -n "$STANDIN_SERVES_THE_BOARD" ]; then cf4 mcp < /dev/null > /dev/null 2>&1; fi
report idle
if [ "$(sed -n 1p "$steps")" = '#deaf' ]; then
  # A terminal that is idle and takes nothing typed to it: no turn begins.
  sleep 600
  exit 0
fi
if [ -n "$STANDIN_BLIPS" ]; then
  # Codex at startup: idle, working for a moment with no turn run, idle again.
  report working
  sleep 0.3
  report idle
fi
if [ -n "$STANDIN_DOOR" ]; then
  while :; do
    if [ -f "$STANDIN_DOOR" ]; then
      # What was handed in is written down whole, one entry for each time.
      printf '[%s]\n' "$(cat "$STANDIN_DOOR")" >> "$steps.handed"; rm -f "$STANDIN_DOOR"; turn door
    fi
    sleep 0.05
  done
elif [ -n "$STANDIN_QUEUE" ]; then
  # A door that is a command of the harness's own: it leaves the message in this file.
  (
    while :; do
      if [ -f "$STANDIN_QUEUE" ]; then
        cat "$STANDIN_QUEUE" > "$steps.line"
        printf '[%s]\n' "$(cat "$STANDIN_QUEUE")" >> "$steps.handed"; rm -f "$STANDIN_QUEUE"; turn door
      fi
      sleep 0.05
    done
  ) &
  typed_lines
else
  typed_lines
fi
"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Door {
    TypedLine,
    File,
    /// A command of the harness's own, once its session is known; a typed line until then.
    Command,
}

/// How the stand-in behaves when it is started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Start {
    Normal,
    /// Shows a question and reports nothing.
    Silent,
    /// Ends at once.
    Dies,
    /// Reports idle, working and idle again while it starts, with no turn run.
    Blips,
    /// Takes the first line typed into it and not the Enter that follows.
    LosesEnter,
    /// Ends at once when it is started to take a conversation up, as Claude Code does for
    /// a name it has no conversation for; started on a new one, it starts.
    CannotTakeUp,
    /// Names its own session, as Muse Code does, in a variable it starts the board's server
    /// with as it starts, before any turn; the board's line is typed to it.
    ServesTheBoard,
    /// Names its own session and hands it to no command, as Devin does: it heads the one record
    /// the launch tells it to keep, beside the launch folder, whichever session it is in. A
    /// step can begin another, as `/new` typed in Devin's terminal does, by writing its name
    /// to `<steps>.own-session`.
    NamesInItsRecord,
}

struct Scripted {
    door: Door,
    start: Start,
    /// Whether the launch is taken to have handed the agent its place on the board.
    briefed: bool,
    /// Whether, and how, the stand-in hands over what the agent said as a turn ends: a
    /// step leaves its words in the file `$SAY` names.
    says: Says,
}

impl Scripted {
    /// As words, for a host that runs as a process of its own to be told which stand-in.
    fn words(&self) -> String {
        format!("{:?} {:?} {} {:?}", self.door, self.start, self.briefed, self.says)
    }

    fn from_words(words: &str) -> Self {
        let words: Vec<&str> = words.split(' ').collect();
        let [door, start, briefed, says] = words[..] else {
            panic!("not a stand-in: {words:?}");
        };
        Self {
            door: match door {
                "TypedLine" => Door::TypedLine,
                "File" => Door::File,
                "Command" => Door::Command,
                other => panic!("no such door: {other}"),
            },
            start: match start {
                "Normal" => Start::Normal,
                "Silent" => Start::Silent,
                "Dies" => Start::Dies,
                "Blips" => Start::Blips,
                "LosesEnter" => Start::LosesEnter,
                "CannotTakeUp" => Start::CannotTakeUp,
                "ServesTheBoard" => Start::ServesTheBoard,
                "NamesInItsRecord" => Start::NamesInItsRecord,
                other => panic!("no such start: {other}"),
            },
            briefed: briefed == "true",
            says: match says {
                "Nothing" => Says::Nothing,
                "InAFile" => Says::InAFile,
                "WithItsReport" => Says::WithItsReport,
                other => panic!("no such way of saying: {other}"),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Says {
    Nothing,
    /// Left in a file as the turn ends, as Pi and Claude Code do.
    InAFile,
    /// Sent with its own report that the turn ended, as `agy` does.
    WithItsReport,
}

/// The stand-in's models, as `sh` prints them: a model and its efforts a line.
const SCRIPTED_MODELS: &str = "m-1 low,high\nm-2 low,high\nm-3\n";

fn scripted_models(text: &str, at: i64) -> Result<cf_proto::ModelListing, String> {
    let models: Vec<cf_proto::ModelChoice> = text
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            let mut model = cf_proto::ModelChoice::new(words.next()?, line);
            model.efforts =
                words.next().map(|efforts| efforts.split(',').map(str::to_owned).collect()).unwrap_or_default();
            Some(model)
        })
        .collect();
    if models.is_empty() {
        return Err("the stand-in lists no model".to_owned());
    }
    Ok(cf_proto::ModelListing::read(models, at, "sh -c printf"))
}

impl Harness for Scripted {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn program(&self) -> &'static str {
        "sh"
    }

    /// As Devin's and Muse Code's: a file in the person's config folder, carried along.
    fn own_settings(&self, env: &cf_harness::HostEnv<'_>) -> Option<PathBuf> {
        Some(env.config_home().join("scripted").join("settings.json"))
    }

    fn model_read(&self, _place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        Some(cf_harness::models::ModelRead {
            display_name: "scripted",
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), format!("printf '{SCRIPTED_MODELS}'")],
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: 10_000,
            how: "sh -c printf",
            exchange: Box::new(cf_harness::models::Whole::new(1 << 16, "sh -c printf", scripted_models)),
        })
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    /// Its own `--model` and `--effort`, for a member given them in its own arguments.
    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        cf_harness::pick::PickFlags { model: &["--model"], effort: &["--effort"], ..Default::default() }
    }

    /// Its record of a conversation: `<home>/records/<name>.txt`; or, where it names its own
    /// session in its record, the one record beside the terminal's launch folder.
    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        if self.start == Start::NamesInItsRecord {
            let launch_dir = place.launch_dir.ok_or("no launch folder")?;
            return Ok(cf_harness::record::RecordAt::File(record_beside(launch_dir)));
        }
        Ok(cf_harness::record::RecordAt::File(place.env.home.join("records").join(format!("{name}.txt"))))
    }

    /// Where it names its own session in its record, its log in the launch folder, which names
    /// the session as each turn begins.
    fn session_log(&self, launch_dir: &Path) -> Option<PathBuf> {
        (self.start == Start::NamesInItsRecord).then(|| launch_dir.join("session.log"))
    }

    /// The last `session<TAB><name>` line of its log's end.
    fn session_in_log(&self, end: &str) -> Option<String> {
        end.lines().rev().find_map(|line| line.strip_prefix("session\t")).map(str::to_owned)
    }

    /// Where it names its own session in its record: its first line, `session<TAB><name>`.
    fn record_names(&self, text: &str) -> Result<Option<String>, String> {
        if self.start != Start::NamesInItsRecord {
            return Ok(None);
        }
        let first = text.lines().next().unwrap_or_default();
        first.strip_prefix("session\t").map(|name| Some(name.to_owned())).ok_or_else(|| "not whole".to_owned())
    }

    /// The refusal its record's last turn ended in: a `refused<TAB>when<TAB><words>` line a step
    /// wrote, since the last line typed to it.
    fn record_refusal(&self, text: &str) -> Option<cf_harness::record::Refusal> {
        let mut last = None;
        for line in text.lines() {
            let mut parts = line.splitn(3, '\t');
            match parts.next() {
                Some("person") => last = None,
                Some("refused") => {
                    let at_ms = parts.next().and_then(|at| at.parse().ok());
                    let words = parts.next().unwrap_or_default();
                    last = cf_harness::record::refused_for(None, None, words).map(|refused| {
                        cf_harness::record::Refusal { refused, said: words.to_owned(), at_ms, resets_at_ms: None }
                    });
                }
                _ => {}
            }
        }
        last
    }

    /// The last `model` line of its record: `model<TAB>when<TAB><model> [effort] [fallback]`, as
    /// a step writes it for the person's own /model (or the harness's own fallback).
    fn record_last_used(&self, text: &str) -> Option<cf_harness::record::LastUsed> {
        let line = text.lines().rev().find(|line| line.starts_with("model\t"))?;
        let mut words = line.splitn(3, '\t').nth(2)?.split(' ');
        let model = words.next()?.to_owned();
        let rest: Vec<&str> = words.collect();
        Some(cf_harness::record::LastUsed {
            model,
            effort: rest.iter().find(|word| **word != "fallback").map(|word| (*word).to_owned()),
            at_ms: line.split('\t').nth(1).and_then(|at| at.parse().ok()),
            by_harness: rest.contains(&"fallback"),
        })
    }

    /// A line each: who, when, what.
    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        text.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let who = match parts.next()? {
                    "person" => cf_harness::record::Who::Person,
                    "agent" => cf_harness::record::Who::Agent,
                    "tool" => cf_harness::record::Who::Tool,
                    "reasoning" => cf_harness::record::Who::Reasoning,
                    _ => return None,
                };
                let at_ms = parts.next()?.parse().ok();
                Some(cf_harness::record::Entry { who, text: parts.next()?.to_owned(), at_ms })
            })
            .collect()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        // A test can hold a launch half way: the board has decided to start the terminal,
        // and where, and has not started it yet.
        if let Some(root) = member.launch_dir.ancestors().nth(3) {
            if root.join("hold-launch").exists() {
                std::fs::write(root.join("launch-under-way"), "").unwrap();
                wait(20, "the held launch to be let go", || root.join("release-launch").exists());
            }
        }
        // With no arguments of its own (a Switch to another harness takes none of the old
        // one's), it finds its steps by the member's name, beside the others.
        let by_name: Vec<String> =
            match (member.args.is_empty(), member.launch_dir.ancestors().nth(3), member.launch_dir.file_name()) {
                (true, Some(root), Some(name)) => {
                    vec![root.join(format!("{}.steps", name.to_string_lossy())).to_string_lossy().into_owned()]
                }
                _ => Vec::new(),
            };
        let own_args: &[String] = if by_name.is_empty() { member.args } else { &by_name };
        // In a folder of the launch folder's, as agy's role rule is (`role/.agents/rules`): the
        // host makes the folders a launch's files are in.
        let program = member.launch_dir.join("bin").join("standin.sh");
        let door_file = member.launch_dir.join("door.txt");
        let mut env = member.agent_env.to_vec();
        // What it was launched with, for a test to read back: its model and its effort.
        env.push(("STANDIN_MODEL".to_owned(), member.model.unwrap_or_default().to_owned()));
        env.push(("STANDIN_EFFORT".to_owned(), member.effort.unwrap_or_default().to_owned()));
        env.push(("STANDIN_ARGS".to_owned(), own_args.join(" ")));
        // The person's own settings, as the host handed them.
        let own = match member.own_settings {
            cf_harness::OwnSettings::None => "none".to_owned(),
            cf_harness::OwnSettings::Read(text) => format!("read {text}"),
            cf_harness::OwnSettings::Unread => "unread".to_owned(),
        };
        env.push(("STANDIN_OWN_SETTINGS".to_owned(), own));
        match self.start {
            // Its record is set below, with the conversation.
            Start::Normal | Start::NamesInItsRecord => {}
            Start::Silent => env.push(("STANDIN_SILENT".to_owned(), "1".to_owned())),
            Start::Dies => env.push(("STANDIN_DIES".to_owned(), "1".to_owned())),
            Start::Blips => env.push(("STANDIN_BLIPS".to_owned(), "1".to_owned())),
            Start::LosesEnter => env.push(("STANDIN_LOSES_ENTER".to_owned(), "1".to_owned())),
            Start::CannotTakeUp => {
                if matches!(member.conversation, Some(cf_harness::Conversation::TakeUp { .. })) {
                    env.push(("STANDIN_DIES".to_owned(), "1".to_owned()));
                }
            }
            Start::ServesTheBoard => {
                if let Some(cf_harness::Conversation::New { name } | cf_harness::Conversation::TakeUp { name }) =
                    member.conversation
                {
                    env.push(("STANDIN_SESSION".to_owned(), format!("sess-{name}")));
                    env.push(("CF4_SESSION_FROM".to_owned(), "STANDIN_SESSION".to_owned()));
                    env.push(("STANDIN_SERVES_THE_BOARD".to_owned(), "1".to_owned()));
                }
            }
        }
        let door = match self.door {
            Door::TypedLine => DeliveryDoor::TypedLine { enter_after_ms: 50 },
            Door::File => {
                env.push(("STANDIN_DOOR".to_owned(), door_file.to_string_lossy().into_owned()));
                DeliveryDoor::File { path: door_file }
            }
            Door::Command => {
                // The stand-in's session is in a variable of its own, as Codex's is; the
                // agent's `cf4` is told which, and the board learns it from the first call.
                let queue = member.launch_dir.join("queue-{session}.txt");
                env.push(("STANDIN_SESSION".to_owned(), "sess-1".to_owned()));
                env.push(("CF4_SESSION_FROM".to_owned(), "STANDIN_SESSION".to_owned()));
                env.push(("STANDIN_QUEUE".to_owned(), queue.to_string_lossy().replace("{session}", "sess-1")));
                DeliveryDoor::Command {
                    program: "/bin/sh".to_owned(),
                    args: vec![
                        "-c".to_owned(),
                        "printf %s \"$2\" > \"$1.partial\" && mv \"$1.partial\" \"$1\"".to_owned(),
                        "sh".to_owned(),
                        queue.to_string_lossy().into_owned(),
                        "{line}".to_owned(),
                    ],
                    enter_after_ms: 50,
                    taken_within_ms: 10_000,
                }
            }
        };
        let last_reply = match self.says {
            Says::Nothing => None,
            Says::InAFile => {
                let said = member.launch_dir.join("said.txt");
                env.push(("STANDIN_SAID".to_owned(), said.to_string_lossy().into_owned()));
                Some(cf_harness::LastReply::File(said))
            }
            Says::WithItsReport => {
                env.push(("STANDIN_SAYS_WITH_REPORT".to_owned(), "1".to_owned()));
                Some(cf_harness::LastReply::WithReport)
            }
        };
        // It is started on the conversation it is asked for, and says which, as Claude Code
        // and Pi do with a name they are given.
        // With a door that is a command of its own it names its own session, as Codex does,
        // and the board hears the name from the agent's first call.
        let kept_as = match (self.door, self.start) {
            (_, Start::NamesInItsRecord) => cf_harness::Named::FromItsRecord,
            (Door::Command, _) | (_, Start::ServesTheBoard) => cf_harness::Named::FromTheAgent,
            (Door::TypedLine | Door::File, _) => cf_harness::Named::AsAsked,
        };
        // Its record of the conversation, by the conversation's name, in the scene's home.
        if let (Some(cf_harness::Conversation::New { name } | cf_harness::Conversation::TakeUp { name }), Some(root)) =
            (member.conversation, member.launch_dir.ancestors().nth(3))
        {
            // One that names its own session keeps its record by that name; one that names it in
            // its record keeps the one record beside the launch folder.
            let record = if self.start == Start::ServesTheBoard { format!("sess-{name}") } else { name.to_owned() };
            let record = match self.start {
                Start::NamesInItsRecord => {
                    env.push(("STANDIN_NAMES_IN_RECORD".to_owned(), "1".to_owned()));
                    let log = member.launch_dir.join("session.log");
                    env.push(("STANDIN_SESSION_LOG".to_owned(), log.to_string_lossy().into_owned()));
                    if let Some(cf_harness::Conversation::TakeUp { name }) = member.conversation {
                        env.push(("STANDIN_TAKES_UP".to_owned(), name.to_owned()));
                    }
                    record_beside(member.launch_dir)
                }
                _ => root.join("home/records").join(format!("{record}.txt")),
            };
            env.push(("STANDIN_RECORD".to_owned(), record.to_string_lossy().into_owned()));
        }
        let named = match member.conversation {
            Some(cf_harness::Conversation::New { name }) => {
                env.push(("STANDIN_CONVERSATION".to_owned(), format!("new {name}")));
                kept_as
            }
            Some(cf_harness::Conversation::TakeUp { name }) => {
                env.push(("STANDIN_CONVERSATION".to_owned(), format!("taken up {name}")));
                kept_as
            }
            None => cf_harness::Named::NotKept,
        };
        let mut args = vec![program.to_string_lossy().into_owned()];
        // The person's own arguments for the member: here, the member's steps file.
        args.extend(own_args.iter().cloned());
        LaunchSpec {
            conversation: named,
            program: "/bin/sh".to_owned(),
            args,
            env,
            files: vec![LaunchFile { path: program, contents: STANDIN.to_owned() }],
            door,
            status: StatusSource { settle_ms: 100 },
            briefed: self.briefed,
            last_reply,
        }
    }
}

/// The one record of a stand-in that names its session in its record, beside the terminal's
/// launch folder, which is made fresh at each start.
fn record_beside(launch_dir: &Path) -> PathBuf {
    launch_dir.with_file_name(format!("{}.record.txt", launch_dir.file_name().unwrap().to_string_lossy()))
}

/// The stand-in as another harness, by another name: "other", what a Switch moves a Chief or a
/// lead to; "codex", where the image designer runs.
struct Other(&'static str, Scripted);

impl Harness for Other {
    fn id(&self) -> &'static str {
        self.0
    }

    fn program(&self) -> &'static str {
        self.1.program()
    }

    fn model_read(&self, place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        self.1.model_read(place)
    }

    fn flags(&self) -> &'static [Flag] {
        self.1.flags()
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        self.1.pick_flags()
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        self.1.record_at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        self.1.record_entries(text)
    }

    fn record_last_used(&self, text: &str) -> Option<cf_harness::record::LastUsed> {
        self.1.record_last_used(text)
    }

    fn record_refusal(&self, text: &str) -> Option<cf_harness::record::Refusal> {
        self.1.record_refusal(text)
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut spec = self.1.launch(member);
        spec.env.push(("STANDIN_HARNESS".to_owned(), self.0.to_owned()));
        spec
    }
}

struct Host {
    socket: PathBuf,
    /// On a thread of this process: how it is asked to stop, and the thread.
    here: Option<(tokio::sync::watch::Sender<bool>, std::thread::JoinHandle<()>)>,
    /// A process of its own: its number, and the stand-in it runs. `None` once it is gone.
    apart: Option<(u32, String)>,
}

/// What a host needs to run a board in `root`.
fn board_config(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> BoardConfig {
    BoardConfig {
        ledger_path: root.join("board.sqlite3"),
        launches_root: root.join("launches"),
        cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
        env,
        harnesses,
        leftovers: cf_host::Leftovers::End,
        crash_at: None,
    }
}

/// The environment a scene's members are started in: no harness of the person's is found.
fn scene_env(root: &Path) -> Env {
    Env::from_pairs([("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".into()), ("HOME", root.join("home").into_os_string())])
}

/// Whether a process is there.
fn is_running(pid: u32) -> bool {
    Program::new("kill").args(["-0", &pid.to_string()]).output().is_ok_and(|done| done.success())
}

/// The body of a host that runs as a process of its own: this test program, started again
/// by [`Host::apart`] with where to run. A test can kill such a host outright, as a crash
/// does, which a host on a thread of the test cannot be. Run by itself it does nothing.
#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    let env = Env::from_process();
    let Some(root) = env.path("CF4_TEST_HOST_ROOT") else {
        return;
    };
    // The stand-in, by its words; or a real harness by its name ("real claude"), with the
    // person's own environment, as the app's host has it.
    let words = env.text("CF4_TEST_HOST_HARNESS").expect("which harness").to_owned();
    let (harness, members_env): (Arc<dyn Harness>, Env) = match words.strip_prefix("real ") {
        Some(id) => (
            cf_harness::all()
                .into_iter()
                .find(|harness| harness.id() == id)
                .unwrap_or_else(|| panic!("no harness named {id}")),
            Env::from_process(),
        ),
        None => (Arc::new(Scripted::from_words(&words)), scene_env(&root)),
    };
    // The stand-in comes with its second, another harness to switch a Chief or a lead to.
    let harnesses: Vec<Arc<dyn Harness>> = match words.strip_prefix("real ") {
        Some(_) => vec![harness],
        None => vec![
            harness,
            Arc::new(Other("other", Scripted::from_words(&words))),
            Arc::new(Other("codex", Scripted::from_words(&words))),
        ],
    };
    let mut config = board_config(&root, harnesses, members_env);
    // A test can have a host that only lists what a killed host's terminals left.
    if env.text("CF4_TEST_LEFTOVERS") == Some("list") {
        config.leftovers = cf_host::Leftovers::ListOnly;
    }
    // A test can have a host that ends at once at a named step of a change, as a crash does.
    config.crash_at = env.text("CF4_TEST_CRASH_AT").map(str::to_owned);
    let server = HostServer::new(root.join("host.sock")).with_board(config);
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async move {
        server.run().await.unwrap();
    });
}

impl Host {
    fn start(root: &Path, harness: Scripted) -> Self {
        let other = Other("other", Scripted::from_words(&harness.words()));
        let codex = Other("codex", Scripted::from_words(&harness.words()));
        Self::start_all(root, vec![Arc::new(harness), Arc::new(other), Arc::new(codex)], scene_env(root))
    }

    /// A host that is a process of its own, as the app's is. It is this test program
    /// started again as [`the_host_as_a_process_of_its_own`], and belongs to nobody: when
    /// it is killed, nothing of the test is there to clean up after it, as after a crash.
    fn apart(root: &Path, harness: &Scripted) -> Self {
        Self::apart_as(root, &harness.words())
    }

    /// As [`Host::apart`], by the harness's words: the stand-in's, or "real <name>" for a
    /// real harness on the person's own login (a live test). A host started from inside a
    /// Claude Code session would hand that session's mark to its members, and Claude Code
    /// saves no conversation then: the mark is left out, as it is for the app's own host.
    fn apart_as(root: &Path, words: &str) -> Self {
        Self::apart_with(root, words, false)
    }

    /// As [`Host::apart_as`]; with `only_lists`, a host that ends nothing of what a killed
    /// host's terminals left and says what it found. Said to that host alone, in its own
    /// environment: the hosts of other tests are started at the same time.
    fn apart_with(root: &Path, words: &str, only_lists: bool) -> Self {
        Self::apart_finding_first(root, words, only_lists, None)
    }

    /// As [`Host::apart_with`]; with `first`, a folder whose programs the host finds before
    /// any other of the same name.
    fn apart_finding_first(root: &Path, words: &str, only_lists: bool, first: Option<&Path>) -> Self {
        Self::apart_all(root, words, only_lists, first, None)
    }

    /// As [`Host::apart`], a host that ends at once, as a crash does, when a change reaches
    /// the step named `crash_at`.
    fn apart_crashing_at(root: &Path, words: &str, crash_at: &str) -> Self {
        Self::apart_all(root, words, false, None, Some(crash_at))
    }

    fn apart_all(root: &Path, words: &str, only_lists: bool, first: Option<&Path>, crash_at: Option<&str>) -> Self {
        let socket = root.join("host.sock");
        let path = Env::from_process().text("PATH").unwrap_or_default().to_owned();
        let path = first.map_or(path.clone(), |first| format!("{}:{path}", first.display()));
        let started = Program::new("/bin/sh")
            .args([
                "-c",
                "unset CLAUDE_CODE_CHILD_SESSION; \
                 \"$0\" the_host_as_a_process_of_its_own --exact --ignored --nocapture --test-threads=1 \
                 < /dev/null >> \"$1\" 2>&1 & echo $!",
            ])
            .args([std::env::current_exe().unwrap(), root.join("host.log")])
            .env("CF4_TEST_HOST_ROOT", root)
            .env("CF4_TEST_HOST_HARNESS", words)
            .env("CF4_TEST_LEFTOVERS", if only_lists { "list" } else { "end" })
            .env("CF4_TEST_CRASH_AT", crash_at.unwrap_or_default())
            .env("PATH", path)
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&started.stdout)
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("the host was not started: {started:?}"));
        // The socket's file may be one a killed host left: the host is there when it answers.
        wait(20, "the host to answer", || {
            Program::new(env!("CARGO_BIN_EXE_cf4"))
                .args(["harnesses"])
                .env("CF4_SOCKET", &socket)
                .output()
                .is_ok_and(|done| done.success())
        });
        Self { socket, here: None, apart: Some((pid, words.to_owned())) }
    }

    /// Waits until a host that is a process of its own has ended by itself, as one a test
    /// stopped at a step of a change does.
    fn wait_ended(&mut self) {
        let (pid, _) = self.apart.take().expect("only a host that is a process of its own ends by itself");
        wait(10, "the host to end", || !is_running(pid));
    }

    /// Ends a host that is a process of its own as a crash does: at once, with nothing
    /// run on its way out.
    fn kill(&mut self) {
        let (pid, _) = self.apart.take().expect("only a host that is a process of its own is killed");
        let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
        wait(10, "the killed host to be gone", || !is_running(pid));
    }

    fn start_with(root: &Path, harness: Arc<dyn Harness>, env: Env) -> Self {
        Self::start_all(root, vec![harness], env)
    }

    /// A host that knows several harnesses: a real one beside the stand-in, say.
    fn start_all(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> Self {
        let socket = root.join("host.sock");
        let server = HostServer::new(&socket).with_board(board_config(root, harnesses, env));
        let shutdown = server.shutdown_handle();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async move {
                server.run().await.unwrap();
            });
        });
        wait(5, "the host's socket", || socket.exists());
        Self { socket, here: Some((shutdown, thread)), apart: None }
    }

    fn stop(&mut self) {
        if let Some((shutdown, thread)) = self.here.take() {
            let _ = shutdown.send(true);
            let _ = thread.join();
        }
        // A process of its own is asked to stop as the person asks it; one that does not
        // is ended, so that no test leaves a host behind.
        if let Some((pid, _)) = self.apart.take() {
            let _ =
                Program::new(env!("CARGO_BIN_EXE_cf4")).args(["host", "stop"]).env("CF4_SOCKET", &self.socket).output();
            let deadline = Instant::now() + Duration::from_secs(10);
            while is_running(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            if is_running(pid) {
                let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How many times its own time a wait for the host may take: every contract test starts a host
/// and terminals of its own, all at once, and on a loaded machine a step that takes a moment
/// alone may take many. A wait is a ceiling: a test that passes is as quick, and one that hangs
/// still fails, later.
const LOADED: u32 = 3;

fn wait(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs) * LOADED;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let done = Program::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args.iter().copied())
        .cwd(dir)
        .output()
        .unwrap();
    assert!(done.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// One project in a temporary folder, with a host running its board.
struct Scene {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    /// Where the stand-ins leave what they saw, outside every copy.
    out: PathBuf,
    host: Host,
    /// The repository the project is a worktree of, and its branch, when it is one.
    borrowed: Option<(PathBuf, String)>,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let Some((repo, branch)) = self.borrowed.take() else {
            return;
        };
        // Everything the scene put into the repository it borrowed is taken out again.
        self.host.stop();
        let quiet = |args: &[&str]| {
            let _ = Program::new("git").args(args.iter().copied()).cwd(&repo).output();
        };
        // Only what this scene made: its worktree by its own path, and the branch it
        // checked was not there before it began.
        quiet(&["worktree", "remove", "--force", &self.project.to_string_lossy()]);
        quiet(&["branch", "-D", &branch]);
    }
}

impl Scene {
    fn new(door: Door) -> Self {
        Self::with(Scripted { door, start: Start::Normal, briefed: true, says: Says::Nothing })
    }

    /// A scene whose stand-in hands over what the agent said as a turn ends.
    fn saying() -> Self {
        Self::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::InAFile })
    }

    /// A scene whose stand-in sends what the agent said with its report of the turn's end.
    fn saying_with_its_report() -> Self {
        Self::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::WithItsReport })
    }

    fn with(harness: Scripted) -> Self {
        Self::on(|root| Host::start(root, harness))
    }

    /// A scene whose host is a process of its own: it can be killed outright and opened
    /// again on the same store.
    fn apart() -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on(|root| Host::apart(root, &harness))
    }

    /// A scene whose host is a process of its own that ends at once, as a crash does, when a
    /// change reaches the step named `step`.
    fn apart_crashing_at(step: &str) -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on(|root| Host::apart_crashing_at(root, &harness.words(), step))
    }

    /// Kills the host as a crash does. The scene's folder and store stay.
    fn kill_host(&mut self) {
        self.host.kill();
    }

    /// A new host, a process of its own, on the store the killed one left.
    fn open_again(&mut self, harness: &Scripted) {
        self.open_again_as(&harness.words());
    }

    fn open_again_as(&mut self, words: &str) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_as(&self.root, words);
    }

    /// As [`Scene::open_again`], with a host that only lists what the killed one's
    /// terminals left.
    fn open_again_only_listing(&mut self, harness: &Scripted) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_with(&self.root, &harness.words(), true);
    }

    fn on(host: impl FnOnce(&Path) -> Host) -> Self {
        Self::make(None, host)
    }

    /// A scene whose project is a plain folder, with no git in it, and whose host finds a
    /// `git` that writes down every call made of it and fails. The calls are in
    /// `<root>/git-was-called`.
    fn with_no_git() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (project, out, first) = (root.join("demo"), root.join("out"), root.join("found-first"));
        for folder in [&project, &out, &first] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(project.join("README.md"), "demo\n").unwrap();
        let stand_in = first.join("git");
        std::fs::write(
            &stand_in,
            format!("#!/bin/sh\necho \"git $*\" >> '{}'\nexit 1\n", root.join("git-was-called").display()),
        )
        .unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        let host = Host::apart_finding_first(&root, &harness.words(), false, Some(&first));
        let scene = Self { _tmp: tmp, root, project, out, host, borrowed: None };
        scene.cf4(&["project", "add"]);
        scene
    }

    /// With `worktree_of`, the project is a worktree of that repository, on a branch of its
    /// own, in the scene's temporary folder. Claude Code has no flag that trusts a folder for
    /// one launch; it trusts a worktree of a project its owner has trusted.
    fn make(worktree_of: Option<&Path>, host: impl FnOnce(&Path) -> Host) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let project = root.join("demo");
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut borrowed = None;
        match worktree_of {
            None => {
                std::fs::create_dir_all(&project).unwrap();
                // A plain folder: the board asks nothing of git, and a project need
                // not be a repository of anything.
                std::fs::write(project.join("README.md"), "demo\n").unwrap();
            }
            Some(repo) => {
                let branch = format!("cf4-live-{}", std::process::id());
                // The scene makes this branch in the borrowed repository and deletes it at
                // its end. One that is there already is somebody's, and is left alone.
                let there = Program::new("git")
                    .args(["rev-parse", "-q", "--verify", &format!("refs/heads/{branch}")])
                    .cwd(repo)
                    .output()
                    .is_ok_and(|done| done.success());
                assert!(!there, "{} already has a branch {branch}; this test would use and delete it", repo.display());
                let at = project.to_string_lossy().into_owned();
                git(repo, &["worktree", "add", "-q", "-b", &branch, &at, "HEAD"]);
                borrowed = Some((repo.to_path_buf(), branch));
            }
        }
        let host = host(&root);
        let scene = Self { _tmp: tmp, root, project, out, host, borrowed };
        scene.cf4(&["project", "add"]);
        scene
    }

    /// Runs the real `cf4` as the person, in the project's folder.
    fn cf4_raw(&self, args: &[&str]) -> (bool, String, String) {
        // In the project's folder, as the person is. Where a test has moved that folder
        // away, from the scene's own folder, with the project named.
        let run = Program::new(env!("CARGO_BIN_EXE_cf4"));
        let run = if self.project.is_dir() {
            run.args(args.iter().copied()).cwd(&self.project)
        } else {
            run.args(["--project", "demo"]).args(args.iter().copied()).cwd(&self.root)
        };
        let done = run.env("CF4_SOCKET", &self.host.socket).output().unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    }

    fn cf4(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(ok, "cf4 {args:?} failed: {err}");
        out
    }

    /// What cf4 says when it refuses `args`.
    fn cf4_fails(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(!ok, "cf4 {args:?} was not refused: {out}");
        err
    }

    /// The person accepts a task's result.
    fn accept(&self, id: &str) -> String {
        self.cf4(&["task", "accept", id])
    }

    /// Adds a member whose stand-in runs one of `steps` on each turn.
    fn member(&self, name: &str, role: &str, steps: &[&str]) {
        let file = self.root.join(format!("{name}.steps"));
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        self.cf4(&["team", "add", name, "--role", role, "--harness", "scripted", "--", &file.to_string_lossy()]);
    }

    /// A member of a role and work tier, as `member` adds one.
    fn member_tiered(&self, name: &str, role: &str, tier: &str, steps: &[&str]) {
        let file = self.root.join(format!("{name}.steps"));
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        let added = self.cf4(&[
            "team",
            "add",
            name,
            "--role",
            role,
            "--tier",
            tier,
            "--harness",
            "scripted",
            "--",
            &file.to_string_lossy(),
        ]);
        assert!(!added.contains("refused"), "{added}");
    }

    fn board(&self) -> BoardView {
        let text = self.cf4(&["--json", "board"]);
        match serde_json::from_str::<BoardReply>(&text).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    }

    fn task_state(&self, id: &str) -> Option<TaskState> {
        self.board().tasks.iter().find(|task| task.id == id).map(|task| task.state)
    }

    fn wait_task(&self, id: &str, state: TaskState) {
        self.wait_task_for(30, id, state);
    }

    fn wait_task_for(&self, secs: u64, id: &str, state: TaskState) {
        wait(secs, &format!("{id} to be {state:?}"), || self.task_state(id) == Some(state));
    }

    /// As [`Scene::wait_task_for`], for a real harness: when the time is up, the board and
    /// the member's terminal are shown, since nothing else says where a real agent stopped.
    fn wait_live(&self, secs: u64, id: &str, state: TaskState) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while self.task_state(id) != Some(state) {
            if Instant::now() >= deadline {
                let (_, board, _) = self.cf4_raw(&["board"]);
                let (_, screen, why) = self.cf4_raw(&["screen", "w1"]);
                panic!("timed out waiting for {id} to be {state:?}\n{board}\n{screen}{why}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn out(&self, name: &str) -> String {
        std::fs::read_to_string(self.out.join(name)).unwrap_or_default()
    }

    fn o(&self, name: &str) -> String {
        self.out.join(name).to_string_lossy().into_owned()
    }
}

/// The whole loop, with nobody at the command line after the first message: the person
/// writes to the Chief, the Chief writes a task and gives it to a worker, the worker does it
/// in the project's folder and reports, and the Chief accepts its result.
fn a_chief_and_a_worker_finish_a_task(door: Door) {
    let scene = Scene::new(door);
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            // Accepts the moment it is told, while the worker's turn is still ending.
            "cf4 inbox && cf4 task accept T-1",
        ],
    );
    let seen = scene.o("worker-inbox.txt");
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > {seen} && pwd > {} && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' && sleep 1.5",
            scene.o("worker-cwd.txt")
        )],
    );

    scene.cf4(&["say", "chief", "Please get hello.txt written."]);
    scene.wait_task("T-1", TaskState::Finished);

    // The receipt: the worker read its task through `cf4 inbox`, and was told what to do next.
    let read = scene.out("worker-inbox.txt");
    assert!(read.contains("task from chief · T-1"), "{read}");
    assert!(read.contains("T-1: Say hi"), "{read}");
    assert!(read.contains("Write hi into hello.txt."), "{read}");
    assert!(read.contains("cf4 task finish"), "{read}");

    // The worker worked in the project's own folder, and its file is there as it wrote
    // it: accepting its result changed nothing there.
    assert_eq!(scene.out("worker-cwd.txt").trim(), scene.project.to_string_lossy());
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");

    // The worker's pane is gone, and nothing is left unread.
    wait(30, "the worker's terminal to be ended", || {
        scene.board().members.iter().find(|member| member.name == "w1").is_some_and(|member| !member.running)
    });
    let board = scene.board();
    let worker = board.members.iter().find(|member| member.name == "w1").unwrap();
    assert!(worker.status.is_none(), "{worker:?}");
    for member in &board.members {
        assert_eq!(member.unread, 0, "{member:?}");
    }
    let task = &board.tasks[0];
    assert_eq!(task.result.as_deref(), Some("hello.txt says hi"));

    // Everything that went into each terminal, in full: the board's one line each time, by
    // the way this harness takes it, and nothing else. A typed line is one line and not two
    // on top of each other; a door's file holds the line and no more.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    for (member, times) in [("chief", 2), ("w1", 1)] {
        let (typed, handed) = (read(&format!("{member}.steps.lines")), read(&format!("{member}.steps.handed")));
        match door {
            Door::TypedLine => {
                assert_eq!(typed, one_line.repeat(times), "{member}");
                assert_eq!(handed, "", "{member}");
            }
            Door::File | Door::Command => {
                assert_eq!(handed, one_line.repeat(times), "{member}");
                assert_eq!(typed, "", "{member}");
            }
        }
    }
}

/// The unattended demo's verdict (`cf4-demo-verdict`) on a scene whose worker and
/// Chief run `worker` and `chief` on their turns: whether it passed, and what it said. The
/// person gives T-1 to the worker, as the demo's Chief does; its result goes to the Chief.
fn demo_verdict(worker: &str, chief: &str, secs: u32) -> (bool, String) {
    demo_verdict_after(None, worker, &[chief], secs)
}

/// As [`demo_verdict`], with the Chief's turns given one by one, and with a line of the
/// person's to the Chief first when `first` names one.
fn demo_verdict_after(first: Option<&str>, worker: &str, chief: &[&str], secs: u32) -> (bool, String) {
    let scene = Scene::new(Door::TypedLine);
    scene.member("chief", "chief", chief);
    scene.member("w1", "worker", &[worker]);
    if let Some(line) = first {
        scene.cf4(&["say", "chief", line]);
        wait(10, "the Chief's first turn", || scene.board().unread_for_you > 0);
    }
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write the single word hi into hello.txt.", "--to", "w1"]);
    let done = Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict"))
        .args([scene.project.as_os_str()])
        .args([secs.to_string()])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    (done.success(), String::from_utf8_lossy(&done.stdout).into_owned())
}

const DEMO_WORKER: &str = "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi'";
const DEMO_CHIEF: &str = "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null && cf4 say you 'T-1 is in: I read hello.txt myself and it holds hi.' > /dev/null";

#[test]
fn the_demo_passes_when_the_task_is_finished_the_file_is_right_and_the_chief_has_written() {
    let (passed, said) = demo_verdict(DEMO_WORKER, DEMO_CHIEF, 60);
    assert!(passed && said.starts_with("DEMO PASSED"), "{said}");
}

#[test]
fn the_demo_fails_in_time_when_the_worker_never_reports() {
    let (passed, said) = demo_verdict("cf4 inbox > /dev/null", DEMO_CHIEF, 12);
    assert!(!passed, "{said}");
    assert!(said.starts_with("DEMO FAILED: after 12 s, T-1 is working."), "{said}");
}

#[test]
fn the_demo_fails_at_once_when_the_task_was_accepted_with_the_wrong_file() {
    let wrong = "cf4 inbox > /dev/null && echo hello > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict(wrong, DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with("DEMO FAILED: T-1 was accepted, but hello.txt holds \"hello\\n\" and not \"hi\"."),
        "{said}"
    );
}

#[test]
fn the_demo_fails_at_once_when_the_task_was_accepted_with_no_file() {
    let (passed, said) = demo_verdict("cf4 inbox > /dev/null && cf4 task finish 'hello.txt holds hi'", DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(said.starts_with("DEMO FAILED: T-1 was accepted, but there is no hello.txt"), "{said}");
}

/// A line the Chief wrote before the task was accepted ("the worker is starting") is not its
/// result, though it waits unread for the person.
#[test]
fn the_demo_does_not_take_an_earlier_line_of_the_chiefs_for_its_result() {
    let chief = [
        "cf4 inbox > /dev/null && cf4 say you 'Worker is starting.' > /dev/null",
        "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null",
    ];
    let worker = "cf4 inbox > /dev/null && sleep 1 && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict_after(Some("w1 will report T-1 to you."), worker, &chief, 12);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with(
            "DEMO FAILED: after 12 s, T-1 is finished, but the Chief has not written to you since it was accepted."
        ),
        "{said}"
    );
}

/// The file's own bytes are compared: "h", a NUL and "i" is not "hi".
#[test]
fn the_demo_fails_when_the_file_holds_other_bytes_that_print_alike() {
    let worker = "cf4 inbox > /dev/null && printf 'h\\000i' > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict(worker, DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with("DEMO FAILED: T-1 was accepted, but hello.txt holds \"h\\x00i\" and not \"hi\"."),
        "{said}"
    );
}

#[test]
fn the_demo_fails_in_time_when_the_chief_never_writes_to_the_person() {
    let silent_chief = "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null";
    let (passed, said) = demo_verdict(DEMO_WORKER, silent_chief, 12);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with(
            "DEMO FAILED: after 12 s, T-1 is finished, but the Chief has not written to you since it was accepted."
        ),
        "{said}"
    );
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_a_typed_line() {
    a_chief_and_a_worker_finish_a_task(Door::TypedLine);
}

#[test]
fn a_chief_and_a_worker_finish_a_task_through_the_harnesss_own_door() {
    a_chief_and_a_worker_finish_a_task(Door::File);
}

#[test]
fn a_turn_that_ends_with_the_task_unfinished_is_nudged_and_the_mcp_server_finishes_it() {
    let scene = Scene::new(Door::TypedLine);
    let finish = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"finished through MCP"}}}"#;
    let requests = scene.root.join("mcp-requests.jsonl");
    std::fs::write(&requests, format!("{finish}\n")).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            // Reads the task and stops there.
            "cf4 inbox > /dev/null",
            // Told once that it is not finished; this time it reads and finishes through MCP.
            &format!("cf4 mcp < {} > {}", requests.display(), scene.o("mcp.jsonl")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let answers = scene.out("mcp.jsonl");
    let mut lines = answers.lines();
    let read: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let nudge = read["result"]["content"][0]["text"].as_str().unwrap();
    assert!(nudge.contains("nudge from board"), "{nudge}");
    assert!(nudge.contains("T-1 is not finished"), "{nudge}");
    let done: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(done["result"]["isError"], false, "{done}");
    assert_eq!(scene.board().tasks[0].result.as_deref(), Some("finished through MCP"));

    // With no Chief, the result is the person's to read.
    let mine = scene.cf4(&["inbox"]);
    assert!(mine.contains("T-1 is done: finished through MCP"), "{mine}");
}

#[test]
fn a_question_goes_up_its_answer_comes_back_and_the_person_accepts() {
    let scene = Scene::new(Door::File);
    scene.member(
        "chief",
        "chief",
        &[&format!("cf4 inbox > {} && cf4 answer m-2 'Use hi.'", scene.o("question.txt")), "cf4 inbox > /dev/null"],
    );
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which greeting?'",
            &format!("cf4 inbox > {} && echo hi > hello.txt && cf4 task finish 'used hi'", scene.o("answer.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    let question = scene.out("question.txt");
    assert!(question.contains("question from w1 · T-1"), "{question}");
    assert!(question.contains("Which greeting?"), "{question}");
    assert!(question.contains("cf4 answer m-2"), "{question}");
    let answer = scene.out("answer.txt");
    assert!(answer.contains("answer from chief · T-1 · answers m-2"), "{answer}");
    assert!(answer.contains("Use hi."), "{answer}");

    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert!(scene.project.join("hello.txt").exists());
}

#[test]
fn a_draft_in_the_terminal_holds_the_boards_line_until_it_is_sent() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            // Its first turn ended with the task unfinished: it reads the board's nudge.
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            // The person's own line arrives: the harness takes it as a turn.
            &format!("touch {}", scene.o("draft-was-sent")),
            &format!("cf4 inbox > {}", scene.o("after-draft.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let pane = || {
        let board = scene.board();
        let member = board.members.into_iter().find(|member| member.name == "w1").unwrap();
        (member.pane_id.clone(), member)
    };
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && pane().1.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let (pane_id, _) = pane();
    let pane_id = pane_id.unwrap();

    // The person types half a message into the worker's terminal, and does not send it.
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let typed = |text: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(text),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    typed(b"my half typed message");

    // A message for the member is held, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        pane().1.held.is_some_and(|why| why.starts_with("you have unsent text in its terminal"))
    });
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!scene.out.join("draft-was-sent").exists());
    assert!(!scene.out.join("after-draft.txt").exists());
    let shown = scene.cf4(&["board"]);
    assert!(shown.contains("held: you have unsent text in its terminal"), "{shown}");

    // The person sends the draft. Only then is the member told, and it reads what was held.
    typed(b"\r");
    wait(15, "the held message to be read", || scene.out("after-draft.txt").contains("One more thing."));
    assert!(scene.out.join("draft-was-sent").exists());
}

#[test]
fn a_member_the_person_stopped_is_not_started_until_they_start_it_again() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("after-start.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let member = |scene: &Scene| scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && member(&scene).status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // The person stops it: its terminal is ended, and the board says it is stopped.
    let said = scene.cf4(&["team", "stop", "w1"]);
    assert!(said.contains("w1 is stopped"), "{said}");
    wait(10, "its terminal to be ended", || !member(&scene).running);
    assert!(member(&scene).stopped);

    // A message for it waits. No terminal is started for it, and the board says why.
    scene.cf4(&["say", "w1", "One more thing."]);
    std::thread::sleep(Duration::from_millis(1500));
    let now = member(&scene);
    assert!(!now.running, "a stopped team member was started for a message");
    assert_eq!(now.held.as_deref(), Some("you stopped it; start it again with: cf4 team start w1"));
    assert!(scene.cf4(&["board"]).contains("  w1  standard worker  scripted  stopped"), "{}", scene.cf4(&["board"]));

    // It stays stopped when the host is started again on the same store.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = member(&scene);
    assert!(now.stopped && !now.running, "{now:?}");

    // Started again by the person, it reads what waited.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert!(said.contains("w1 is started"), "{said}");
    wait(15, "the message that waited to be read", || scene.out("after-start.txt").contains("One more thing."));
    assert!(!member(&scene).stopped);

    // A member that is not there cannot be stopped.
    let (ok, _, why) = scene.cf4_raw(&["team", "stop", "w9"]);
    assert!(!ok);
    assert!(why.contains("no team member named w9"), "{why}");
}

#[test]
fn each_change_of_the_board_is_announced_with_a_number_that_counts_up() {
    // A window keeps the board it shows up to date by these: each says which board and
    // carries a number, and the board as asked for says which number it is as of. A board
    // as of an older number than the last one announced is out of date.
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let before = scene.board().change;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) =
        runtime.block_on(async { HostClient::connect(&scene.host.socket, "the person's window").await.unwrap() });
    let mut events = client.subscribe();

    scene.cf4(&["task", "new", "One"]);
    scene.cf4(&["task", "new", "Two"]);
    let after = scene.board();
    assert!(after.change > before, "{} then {}", before, after.change);

    let mut announced = Vec::new();
    runtime.block_on(async {
        let until = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
            if let cf_proto::HostEvent::BoardChanged { project, change, .. } = event {
                assert_eq!(project, after.project.slug);
                announced.push(change);
            }
        }
    });
    assert!(announced.len() >= 2, "{announced:?}");
    assert!(announced.windows(2).all(|pair| pair[0] < pair[1]), "{announced:?}");
    assert!(announced.iter().all(|change| *change > before), "{announced:?}");
    // Asked for after the last announcement, the board is as of that number or a later one.
    let last = *announced.last().unwrap();
    assert!(scene.board().change >= last);
}

/// Asks the host one thing as the person, with no project named.
fn asked(scene: &Scene, call: cf_proto::BoardCall) -> HostResponse {
    asked_of(scene, None, call)
}

fn asked_of(scene: &Scene, project: Option<String>, call: cf_proto::BoardCall) -> HostResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        client.request(HostRequest::Board { member: None, project, call, session: None, op_id: None }).await.unwrap()
    })
}

/// Opened from the Finder, an app is given `/usr/bin:/bin:/usr/sbin:/sbin`. A member's PATH
/// has cf4's folder first, then the host's, then each of the system's folders of programs that
/// is there (Homebrew's on a Mac; a test names its own with `CF4_MACHINE_FOLDERS`, and an
/// environment a test makes has none otherwise). The owner, 2026-12-03: "Fix Mac harness
/// discovery with the standard GUI path".
#[test]
fn a_members_path_has_the_systems_folders_of_programs_after_the_finders() {
    let scene = Scene::on(|root| {
        std::fs::create_dir_all(root.join("brew")).unwrap();
        let folders = std::env::join_paths([root.join("brew"), root.join("gone")]).unwrap();
        let env = Env::from_pairs(
            scene_env(root)
                .iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .chain([("CF4_MACHINE_FOLDERS".into(), folders)]),
        );
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Host::start_with(root, Arc::new(harness), env)
    });
    let seen = scene.o("member-path.txt");
    scene.member("chief", "chief", &[&format!("printf '%s' \"$PATH\" > {seen}; cf4 inbox > /dev/null")]);
    scene.cf4(&["say", "chief", "Look."]);
    wait(10, "the Chief to have written its PATH", || {
        std::fs::read_to_string(&seen).is_ok_and(|text| !text.is_empty())
    });
    let path = std::fs::read_to_string(&seen).unwrap();
    let cf4_dir = Path::new(env!("CARGO_BIN_EXE_cf4")).parent().unwrap().to_path_buf();
    let mut expected = vec![cf4_dir];
    expected.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    expected.push(scene.root.join("brew"));
    assert_eq!(std::env::split_paths(&path).collect::<Vec<_>>(), expected, "{path}");
}

#[test]
fn a_project_is_renamed_and_described_and_is_still_found_by_its_short_name() {
    let scene = Scene::new(Door::TypedLine);
    let seen = scene.o("member-board.json");
    scene.member("chief", "chief", &[&format!("cf4 --json board > {seen}; cf4 inbox > /dev/null")]);

    assert_eq!(
        scene.cf4(&["project", "rename", "The", "demo"]),
        "demo is now The demo. Its short name for cf4 stays demo.\n"
    );
    assert_eq!(scene.cf4(&["project", "describe", "what it is for"]), "The description of The demo is saved.\n");
    // Shown by its new name, and found by its short name from anywhere.
    let board = scene.board();
    assert_eq!((board.project.slug.as_str(), board.project.name.as_str()), ("demo", "The demo"));
    assert_eq!(board.project.description.as_deref(), Some("what it is for"));
    let elsewhere = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["--project", "demo", "board"])
        .cwd(&scene.root)
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    assert!(elsewhere.success());
    assert!(String::from_utf8_lossy(&elsewhere.stdout).starts_with("The demo ("));
    // The list has the short name, the name, the folder and what was written of it.
    let list = scene.cf4(&["project", "list"]);
    assert_eq!(list, format!("demo  The demo  {}  what it is for\n", scene.project.display()));

    // No member is told what the person wrote of the project: not on its board, and not in
    // the list of projects.
    scene.cf4(&["say", "chief", "Look at the board."]);
    wait(10, "the Chief to have looked at its board", || {
        std::fs::read_to_string(&seen).is_ok_and(|text| text.contains("\"reply\""))
    });
    let theirs: BoardReply = serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    let BoardReply::Board { board: theirs } = theirs else { panic!("{theirs:?}") };
    assert_eq!(theirs.project.name, "The demo");
    assert_eq!(theirs.project.description, None);

    // Left empty, the description is taken away; a name is refused when it is not one.
    assert_eq!(scene.cf4(&["project", "describe", ""]), "The demo has no description.\n");
    assert_eq!(scene.board().project.description, None);
    let (ok, _, why) = scene.cf4_raw(&["project", "rename", &"n".repeat(101)]);
    assert!(!ok && why.contains("at most 100 characters"), "{why}");
    assert_eq!(scene.board().project.name, "The demo");
}

#[test]
fn a_change_of_the_list_of_projects_is_announced_as_one() {
    // A window lists the projects, and asks for the list again when told it changed: a
    // project added, renamed or described. Any other change of a board is not one.
    let scene = Scene::new(Door::TypedLine);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (client, _) =
        runtime.block_on(async { HostClient::connect(&scene.host.socket, "the person's window").await.unwrap() });
    let mut events = client.subscribe();
    let mut heard = || {
        let mut all = Vec::new();
        runtime.block_on(async {
            let until = tokio::time::Instant::now() + Duration::from_millis(400);
            while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
                if let cf_proto::HostEvent::BoardChanged { listed, .. } = event {
                    all.push(listed);
                }
            }
        });
        all
    };

    scene.cf4(&["task", "new", "One"]);
    assert_eq!(heard(), [false]);
    scene.cf4(&["project", "rename", "Renamed"]);
    assert_eq!(heard(), [true]);
    scene.cf4(&["project", "describe", "said of it"]);
    assert_eq!(heard(), [true]);
    let other = scene.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("README.md"), "other\n").unwrap();
    scene.cf4(&["project", "add", &other.to_string_lossy()]);
    assert_eq!(heard(), [true]);
}

/// A task written and given in one call (`cf4 task new --to`) is one change. A host that
/// ends between the writing and the giving keeps nothing of it, and the call made again
/// makes one task, given, with its brief in the worker's inbox once.
#[test]
fn a_task_given_as_it_is_written_is_kept_whole_or_not_at_all_and_its_retry_makes_one() {
    let mut scene = Scene::apart_crashing_at("a task written, not yet given");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let (ok, _, _) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok, "the host ended before it answered");
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });

    let board = scene.board();
    assert!(board.tasks.is_empty(), "nothing of the interrupted call is kept: {:?}", board.tasks);
    assert_eq!(member_shown(&scene, "w1").unread, 0, "and nothing is in w1's inbox");

    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    let board = scene.board();
    assert_eq!(board.tasks.len(), 1, "{:?}", board.tasks);
    assert_eq!((board.tasks[0].assignee.as_deref(), board.tasks[0].state), (Some("w1"), TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its brief, once");
}

/// A task written and given by a host that ends before it answers: the call made again is
/// refused, naming the task the worker already has from the same giver, and the board has the
/// one task.
#[test]
fn a_task_given_whose_answer_was_lost_is_not_made_twice_by_its_retry() {
    let mut scene = Scene::apart_crashing_at("a task given, not yet answered");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let (ok, _, _) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok, "the host ended before it answered");
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });

    let (ok, _, why) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok && why.contains("T-1 is this task, from you"), "{why}");
    let board = scene.board();
    assert_eq!(board.tasks.len(), 1, "{:?}", board.tasks);
    assert_eq!((board.tasks[0].id.as_str(), board.tasks[0].assignee.as_deref()), ("T-1", Some("w1")));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its brief, once");
}

#[test]
fn a_member_is_changed_and_runs_on_what_it_was_changed_to_from_its_next_start() {
    let scene = Scene::new(Door::TypedLine);
    let first = scene.o("first.txt");
    let second = scene.o("second.txt");
    scene.member("w1", "worker", &[&format!("cf4 inbox > /dev/null; echo ran > {first}; cf4 task finish one")]);
    scene.cf4(&["task", "new", "One", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(std::path::Path::new(&first).exists());
    scene.accept("T-1");
    wait(10, "its terminal to be ended with its task", || !member_shown(&scene, "w1").running);

    // What it runs on is said whole, as when it was added: here, another steps file.
    let steps = scene.root.join("w1-changed.steps");
    std::fs::write(&steps, format!("cf4 inbox > /dev/null; echo ran > {second}; cf4 task finish two\n")).unwrap();
    assert_eq!(
        scene.cf4(&["team", "change", "w1", "--harness", "scripted", "--model", "m-2", "--", &steps.to_string_lossy()]),
        "w1 runs on scripted (m-2) from its next start.\n"
    );
    let now = member_shown(&scene, "w1");
    assert_eq!((now.harness.as_str(), now.model.as_deref()), ("scripted", Some("m-2")));
    assert_eq!(now.args, [steps.to_string_lossy().into_owned()]);

    scene.cf4(&["task", "new", "Two", "--to", "w1"]);
    scene.wait_task("T-2", TaskState::Done);
    assert!(std::path::Path::new(&second).exists(), "its next terminal ran what it had before");

    // A harness this host does not know is refused, and the member is as it was.
    let (ok, _, why) = scene.cf4_raw(&["team", "change", "w1", "--harness", "nonesuch"]);
    assert!(!ok && why.contains("no harness is named"), "{why}");
    assert_eq!(member_shown(&scene, "w1").harness, "scripted");
    let (ok, _, why) = scene.cf4_raw(&["team", "change", "nobody", "--harness", "scripted"]);
    assert!(!ok && why.contains("no team member is named nobody"), "{why}");
}

#[test]
fn a_project_is_started_with_its_staff_and_its_chief_at_once_or_not_at_all() {
    let scene = Scene::new(Door::TypedLine);
    let folder = scene.root.join("fresh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("README.md"), "fresh\n").unwrap();
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let member = |name: &str, role: cf_proto::MemberRole, harness: &str| cf_proto::board::MemberSpec {
        tier: None,
        roles: Vec::new(),
        backup_of: None,
        own_hands: false,
        name: name.to_owned(),
        role,
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args: vec![steps.to_string_lossy().into_owned()],
    };
    let start = |members: Vec<cf_proto::board::MemberSpec>, dir: &Path| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                dir: dir.to_string_lossy().into_owned(),
                name: Some("Fresh start".to_owned()),
                members,
            },
        )
    };
    let projects = || scene.cf4(&["project", "list"]);
    let before = projects();

    // A member that cannot be added, a harness the host does not know, a folder that is not
    // there: nothing is added.
    use cf_proto::MemberRole::{Chief, Worker};
    for refused in [
        start(vec![member("chief", Chief, "scripted"), member("Not Plain", Worker, "scripted")], &folder),
        start(vec![member("chief", Chief, "nonesuch")], &folder),
        start(vec![member("chief", Chief, "scripted")], &scene.root.join("no-such-folder")),
    ] {
        assert!(matches!(refused, HostResponse::Error { .. }), "{refused:?}");
    }
    assert_eq!(projects(), before);

    // All of it: the project, its members, and its Chief's terminal up with nothing sent to it.
    let started = start(vec![member("chief", Chief, "scripted"), member("w1", Worker, "scripted")], &folder);
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, chief_failed, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!((project.slug.as_str(), project.name.as_str()), ("fresh-start", "Fresh start"));
    assert_eq!(chief_failed, None);
    let board = || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "fresh-start", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    };
    let members = board().members;
    assert_eq!(members.iter().map(|member| member.name.as_str()).collect::<Vec<_>>(), ["chief", "w1"]);
    wait(10, "the Chief's terminal to be up", || {
        board().members.iter().any(|member| member.name == "chief" && member.running)
    });
    // A worker with no task has nowhere to work yet.
    assert!(!board().members.iter().any(|member| member.name == "w1" && member.running));

    // The same folder is not started a second time.
    let again = start(vec![member("lead9", cf_proto::MemberRole::Lead, "scripted")], &folder);
    let HostResponse::Error { message, .. } = again else { panic!("{again:?}") };
    assert!(message.contains("is a project already: Fresh start"), "{message}");
    assert_eq!(board().members.len(), 2);
}

#[test]
fn the_harnesses_a_host_runs_are_listed_with_whether_each_is_installed() {
    let scene = Scene::new(Door::TypedLine);
    assert_eq!(scene.cf4(&["harnesses"]), "codex  installed\nother  installed\nscripted  installed\n");
    let listed = asked(&scene, cf_proto::BoardCall::Harnesses);
    let HostResponse::Board { reply } = listed else { panic!("{listed:?}") };
    assert_eq!(
        *reply,
        BoardReply::Harnesses {
            harnesses: vec![
                cf_proto::board::HarnessView {
                    id: "codex".to_owned(),
                    display_name: "codex".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                },
                cf_proto::board::HarnessView {
                    id: "other".to_owned(),
                    display_name: "other".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                },
                cf_proto::board::HarnessView {
                    id: "scripted".to_owned(),
                    display_name: "scripted".to_owned(),
                    installed: true,
                    can_generate_images: false,
                    supports_mcp: false,
                },
            ]
        }
    );
}

/// Through the host and cf4: the suggested team, as it is shipped, whatever harnesses this
/// host runs (the window skips, and says, a member on one not found here). It only looks.
#[test]
fn the_suggested_team_is_served_as_it_is_shipped_and_only_looks() {
    let scene = Scene::new(Door::TypedLine);
    let board = scene.cf4(&["board"]);
    let said = scene.cf4(&["team", "suggested"]);
    assert!(said.starts_with("The team ConsensFlow itself is built with"), "{said}");
    assert!(said.contains("\n  critical worker on claude · claude-opus-5-5 · medium\n"), "{said}");
    assert!(said.contains("\n  critical architect, advisor, reviewer on claude · claude-fable-5-2 · high\n"), "{said}");
    assert!(said.ends_with("\n  designer on codex\n"), "{said}");
    let served = asked(&scene, cf_proto::BoardCall::SuggestedTeam);
    let HostResponse::Board { reply } = served else { panic!("{served:?}") };
    let BoardReply::SuggestedTeam { team } = *reply else { panic!("{reply:?}") };
    assert_eq!(team.members.len(), 7);
    assert_eq!(scene.cf4(&["board"]), board, "it added nobody");
}

#[test]
fn a_harness_lists_its_models_and_a_pick_it_does_not_list_is_refused() {
    let scene = Scene::new(Door::TypedLine);
    assert_eq!(
        scene.cf4(&["models", "scripted"]),
        "m-1 (m-1 low,high) · default · effort low, high\nm-2 (m-2 low,high) · effort low, high\nm-3\n"
    );
    let listed = asked(&scene, cf_proto::BoardCall::Models { harness: "scripted".to_owned(), refresh: false });
    let HostResponse::Board { reply } = listed else { panic!("{listed:?}") };
    let BoardReply::Models { listing, read, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!(listing.models.len(), 3);
    assert!(read.is_some());
    for (model, effort, why) in [
        ("nope", None, "scripted lists no model nope"),
        ("m-1", Some("max"), "takes the effort low, high; not max"),
        ("m-3", Some("low"), "has no choice of effort"),
    ] {
        let mut line = vec!["team", "add", "w9", "--harness", "scripted", "--model", model];
        if let Some(effort) = effort {
            line.extend(["--effort", effort]);
        }
        let said = scene.cf4_fails(&line);
        assert!(said.contains(why), "{model} {effort:?}: {said}");
    }
    assert!(scene.board().members.iter().all(|member| member.name != "w9"));
    // An effort with no model is the model's to say.
    assert!(scene
        .cf4_fails(&["team", "add", "w9", "--harness", "scripted", "--effort", "low"])
        .contains("name the model too"));
}

#[test]
fn a_member_is_launched_with_its_model_and_effort() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("w1.steps");
    std::fs::write(
        &file,
        format!("printf '%s %s' \"$STANDIN_MODEL\" \"$STANDIN_EFFORT\" > {}\n", scene.o("launched.txt")),
    )
    .unwrap();
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "high",
        "--",
        &file.to_string_lossy(),
    ]);
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(20, "w1 to run its step", || {
        std::fs::read_to_string(scene.o("launched.txt")).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(scene.o("launched.txt")).unwrap(), "m-2 high");
}

#[test]
fn a_members_model_and_effort_are_kept_and_shown_and_changed() {
    let scene = Scene::new(Door::TypedLine);
    scene.cf4(&["team", "add", "w1", "--harness", "scripted", "--model", "m-1", "--effort", "low"]);
    let w1 = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    assert_eq!((w1().model.as_deref(), w1().effort.as_deref()), (Some("m-1"), Some("low")));
    scene.cf4(&["team", "change", "w1", "--harness", "scripted", "--model", "m-2", "--effort", "high"]);
    assert_eq!((w1().model.as_deref(), w1().effort.as_deref()), (Some("m-2"), Some("high")));
    scene.cf4(&["team", "change", "w1", "--harness", "scripted"]);
    assert_eq!((w1().model, w1().effort), (None, None));
}

#[test]
fn a_members_own_arguments_naming_its_model_and_effort_are_what_the_board_shows_and_are_passed_once() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("w1.steps");
    std::fs::write(
        &file,
        format!(
            "printf '%s|%s|%s' \"$STANDIN_MODEL\" \"$STANDIN_EFFORT\" \"$STANDIN_ARGS\" > {}\n",
            scene.o("launched.txt")
        ),
    )
    .unwrap();
    let file = file.to_string_lossy().into_owned();
    // As a member was given them before models were picked from lists: a model of its own
    // (not in the list), and an effort, in its own arguments, which come last and win.
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &file,
        "--model",
        "m-9",
        "--keep",
        "--effort",
        "high",
    ]);
    let w1 = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    let shown = |member: cf_proto::MemberView| (member.model, member.model_name, member.effort, member.args);
    let as_it_runs = (
        Some("m-9".to_owned()),
        Some("m-9".to_owned()),
        Some("high".to_owned()),
        vec![file.clone(), "--keep".to_owned()],
    );
    assert_eq!(shown(w1()), as_it_runs);
    // Launched on what the board shows, each passed once; the rest of its arguments as they were.
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(20, "w1 to run its step", || {
        std::fs::read_to_string(scene.o("launched.txt")).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(scene.o("launched.txt")).unwrap(), format!("m-9|high|{file} --keep"));
    // Saved as the window shows it, untouched: kept as it runs, though m-9 is in no list.
    scene.cf4(&[
        "team",
        "change",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-9",
        "--effort",
        "high",
        "--",
        &file,
        "--keep",
    ]);
    assert_eq!(shown(w1()), as_it_runs);
    // Another model picked: that is what it runs on, and its other arguments stay.
    scene.cf4(&[
        "team",
        "change",
        "w1",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "low",
        "--",
        &file,
        "--keep",
    ]);
    assert_eq!(
        shown(w1()),
        (
            Some("m-2".to_owned()),
            Some("m-2".to_owned()),
            Some("low".to_owned()),
            vec![file.clone(), "--keep".to_owned()]
        )
    );
}

#[test]
fn a_coordinators_model_changed_in_its_harness_starts_its_terminal_again_on_its_conversation_once_at_rest() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("chief.steps");
    // Its first turn takes a while: it is changed in the middle of it.
    std::fs::write(&file, format!("cf4 inbox > /dev/null && touch {} && sleep 3\n", scene.o("busy"))).unwrap();
    let steps = file.to_string_lossy().into_owned();
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    scene.cf4(&[
        "team",
        "add",
        "chief",
        "--role",
        "chief",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--effort",
        "low",
        "--",
        &steps,
    ]);
    scene.cf4(&["say", "chief", "Think about it."]);
    wait(20, "the Chief to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&[
        "team",
        "change",
        "chief",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "high",
        "--",
        &steps,
    ]);
    // In its turn, it goes on: the change waits for the turn to end.
    let chief = member_shown(&scene, "chief");
    assert!(chief.restarts_at_rest, "{chief:?}");
    assert_eq!(chief.started_on.as_deref(), Some("scripted (m-1 · low)"));
    assert_eq!(read("starts").lines().count(), 1);
    // Then it is started again on its own conversation, with the new model and effort.
    wait(30, "the Chief to be started again", || read("starts").lines().count() == 2);
    assert_eq!(read("models").lines().collect::<Vec<_>>(), ["m-1 low", "m-2 high"]);
    let conversations: Vec<String> = read("conversations").lines().map(str::to_owned).collect();
    let name = conversations[0].strip_prefix("new ").unwrap();
    assert_eq!(conversations, [format!("new {name}"), format!("taken up {name}")]);
    let chief = member_shown(&scene, "chief");
    assert!(!chief.restarts_at_rest && chief.started_on.is_none() && chief.running, "{chief:?}");
    // Its turn was not cut: it ended before the new terminal began.
    assert_eq!(read("turn").trim(), "1");
}

/// A lead on the stand-in at m-1 and low effort, with its steps.
fn a_lead_with_steps(scene: &Scene, steps: &[&str]) -> String {
    let file = scene.root.join("lead1.steps");
    std::fs::write(&file, steps.join("\n") + "\n").unwrap();
    let file = file.to_string_lossy().into_owned();
    scene.cf4(&[
        "team",
        "add",
        "lead1",
        "--role",
        "lead",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--effort",
        "low",
        "--",
        &file,
    ]);
    file
}

#[test]
fn a_lead_switched_after_its_turn_is_handed_what_is_open_on_a_new_conversation_and_is_switched_back() {
    let scene = Scene::new(Door::TypedLine);
    let steps = a_lead_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 2", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover-1.txt")),
            &format!("cf4 inbox > {}", scene.o("handover-2.txt")),
        ],
    );
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    let said = scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--effort", "high"]);
    assert!(said.contains("once its turn ends"), "{said}");
    let lead1 = member_shown(&scene, "lead1");
    assert_eq!((lead1.harness.as_str(), lead1.switching_to.as_deref()), ("scripted", Some("other (m-2 · high)")));
    // Its turn goes on to its end; then it is on the other harness, a new conversation.
    wait(30, "lead1 to be switched", || !scene.out("handover-1.txt").is_empty());
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other"]);
    assert_eq!(read("models").lines().collect::<Vec<_>>(), ["m-1 low", "m-2 high"]);
    let conversations: Vec<String> = read("conversations").lines().map(str::to_owned).collect();
    assert!(
        conversations.len() == 2
            && conversations.iter().all(|one| one.starts_with("new "))
            && conversations[0] != conversations[1],
        "{conversations:?}"
    );
    assert_eq!(read("turn").trim(), "2", "its turn was not cut off");
    let handover = scene.out("handover-1.txt");
    for words in [
        "You are lead lead1 now. The person switched lead lead1 from scripted (m-1 · low) to you, other (m-2 · high).",
        "cf4 history",
        "The person's last message to the earlier lead on the board, not answered on the board: \"Think about it.\"",
        "Then tell the person, in one line",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    assert!(!handover.contains("cut off"), "{handover}");
    let lead1 = member_shown(&scene, "lead1");
    assert_eq!(
        (lead1.harness.as_str(), lead1.model.as_deref(), lead1.effort.as_deref(), lead1.switching_to.as_deref()),
        ("other", Some("m-2"), Some("high"), None)
    );
    // Back, at once: the same, the other way.
    scene.cf4(&["team", "switch", "lead1", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--now"]);
    wait(30, "lead1 to be switched back", || !scene.out("handover-2.txt").is_empty());
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other", "scripted"]);
    assert!(scene.out("handover-2.txt").contains("from other (m-2 · high) to you, scripted (m-1 · low)"));
    // Switched to what it runs on now, it is refused.
    assert!(scene
        .cf4_fails(&["team", "switch", "lead1", "--harness", "scripted", "--model", "m-1", "--effort", "low"])
        .contains("runs on scripted (m-1 · low) now"));
}

#[test]
fn a_switch_now_cuts_the_turn_off_and_the_message_read_in_it_is_brought_again_after_the_handover() {
    let scene = Scene::new(Door::TypedLine);
    let steps = a_lead_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    let said = scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--now"]);
    assert!(said.contains("is switched to other (m-2)"), "{said}");
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    assert!(
        handover.contains("The earlier lead was cut off in the middle of a turn (the turn that began 20"),
        "{handover}"
    );
    assert!(handover.contains("check what it left half done. The brief it was working on still needs your attention: m-1 from the person, \"Think about it.\". You are brought it again after this."), "{handover}");
    wait(30, "the message to be brought again", || !scene.out("again.txt").is_empty());
    assert!(scene.out("again.txt").contains("Think about it."), "{}", scene.out("again.txt"));
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other"]);
}

/// A Switch asked for after a turn, and the host ended in the middle of that turn: killed (as
/// a crash ends it) or stopped as the person stops it.
fn a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(crash: bool) {
    let mut scene = Scene::apart();
    let steps = a_lead_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    if crash {
        scene.kill_host();
    } else {
        scene.host.stop();
    }
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The switch was kept, and done: the terminal it waited for is gone with the host.
    let lead1 = member_shown(&scene, "lead1");
    assert_eq!(
        (lead1.harness.as_str(), lead1.model.as_deref(), lead1.switching_to.as_deref()),
        ("other", Some("m-2"), None)
    );
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    // It is told which turn was cut, and which brief still needs it; and is brought that again.
    for words in [
        "from scripted (m-1 · low) to you, other (m-2)",
        "The earlier lead was in the middle of a turn (the turn that began 20",
        "when ConsensFlow's host ended, and that turn was cut off: check what it left half done.",
        "The brief it was working on still needs your attention: m-1 from the person, \"Think about it.\". You are brought it again after this.",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    assert_eq!(read("harnesses").lines().last(), Some("other"));
}

#[test]
fn a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_a_crash() {
    a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(true);
}

#[test]
fn a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_it_was_stopped() {
    a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(false);
}

/// The host ended in the middle of a lead's turn with no Switch asked; opened again (paused),
/// the lead is switched once or twice, then resumed.
fn switched_after_the_host_ended_in_its_turn(times: usize) {
    let mut scene = Scene::apart();
    a_lead_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
            &format!("cf4 inbox > {}", scene.o("more.txt")),
        ],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    if times == 2 {
        scene.cf4(&["team", "switch", "lead1", "--harness", "scripted", "--model", "m-3"]);
    }
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "was in the middle of a turn (the turn that began 20",
        "when ConsensFlow's host ended, and that turn was cut off",
        "The brief it was working on still needs your attention: m-1 from the person, \"Think about it.\".",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    if times == 2 {
        assert!(handover.contains("to you, scripted (m-3)"), "the current hand-over: {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
    // Brought once: nothing more waits.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(member_shown(&scene, "lead1").unread, 0);
}

#[test]
fn a_lead_closed_in_its_turn_then_switched_while_paused_is_told_of_the_cut_turn_and_its_brief() {
    let scene = Scene::new(Door::TypedLine);
    a_lead_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "was in the middle of a turn (the turn that began 20",
        "when the person stopped or closed it, and that turn was cut off",
        "The brief it was working on still needs your attention: m-1 from the person, \"Think about it.\".",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
}

#[test]
fn a_lead_switched_after_the_host_ended_in_its_turn_is_told_of_the_cut_turn_and_its_brief() {
    switched_after_the_host_ended_in_its_turn(1);
}

#[test]
fn a_lead_switched_twice_after_the_host_ended_in_its_turn_is_told_of_the_cut_turn_in_the_current_handover() {
    switched_after_the_host_ended_in_its_turn(2);
}

#[test]
fn switched_twice_while_paused_only_the_last_handover_is_brought_and_the_first_is_kept_in_history() {
    let scene = Scene::new(Door::TypedLine);
    a_lead_with_steps(
        &scene,
        &[&format!("cf4 inbox > {}", scene.o("first.txt")), &format!("cf4 inbox > {}", scene.o("second.txt"))],
    );
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    scene.cf4(&["team", "switch", "lead1", "--harness", "scripted", "--model", "m-3"]);
    assert_eq!(member_shown(&scene, "lead1").unread, 1, "one hand-over waits, the last");
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("first.txt").is_empty());
    assert!(scene.out("first.txt").contains("from other (m-2) to you, scripted (m-3)"), "{}", scene.out("first.txt"));
    // Nothing more waits: the first hand-over is not brought.
    let lead1 = member_shown(&scene, "lead1");
    assert_eq!(lead1.unread, 0, "{lead1:?}");
    assert!(scene.out("second.txt").is_empty());
    let history = scene.cf4(&["history", "--of", "lead1"]);
    for words in [
        "── lead1 on other (m-2)",
        "(a later Switch replaced this hand-over before it was read: never brought): You are lead lead1 now. The person switched lead lead1 from scripted (m-1 · low) to you, other (m-2).",
    ] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

#[test]
fn a_chief_or_a_lead_goes_to_another_harness_by_a_switch_alone_and_a_worker_is_not_switched() {
    let scene = Scene::new(Door::TypedLine);
    // Its turn lasts long enough for what is asked while it runs, on a busy machine too.
    let steps =
        a_lead_with_steps(&scene, &[&format!("cf4 inbox > /dev/null && touch {} && sleep 15", scene.o("busy"))]);
    let refused = scene.cf4_fails(&["team", "change", "lead1", "--harness", "other", "--model", "m-2"]);
    assert!(refused.contains("another harness is a Switch") && refused.contains("cf4 team switch lead1"), "{refused}");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let refused = scene.cf4_fails(&["team", "switch", "w1", "--harness", "other"]);
    assert!(refused.contains("only the Chief or a lead is switched"), "{refused}");
    // A change within its harness while a Switch waits for the turn: the later act stands.
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    assert!(member_shown(&scene, "lead1").switching_to.is_some());
    // A Save that changes nothing it runs on (the window's, of its own hands alone) is no act.
    scene.cf4(&["team", "change", "lead1", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--", &steps]);
    assert!(member_shown(&scene, "lead1").switching_to.is_some());
    scene.cf4(&["team", "change", "lead1", "--harness", "scripted", "--model", "m-2", "--", &steps]);
    let lead1 = member_shown(&scene, "lead1");
    assert!(lead1.switching_to.is_none() && lead1.restarts_at_rest, "{lead1:?}");
    // And the other way: a Switch asked for while a change waits for rest.
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    let lead1 = member_shown(&scene, "lead1");
    assert!(lead1.switching_to.is_some() && !lead1.restarts_at_rest, "{lead1:?}");
    wait(45, "lead1 to be switched", || {
        std::fs::read_to_string(format!("{steps}.harnesses")).is_ok_and(|on| on.lines().last() == Some("other"))
    });
}

#[test]
fn the_chief_is_switched_within_its_harness_and_its_old_model_in_its_arguments_does_not_win() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("chief.steps");
    std::fs::write(&file, format!("cf4 inbox > /dev/null\ncf4 inbox > {}\n", scene.o("handover.txt"))).unwrap();
    let file = file.to_string_lossy().into_owned();
    // As a Chief was given its model before models were picked from lists: in its arguments.
    scene.cf4(&[
        "team",
        "add",
        "chief",
        "--role",
        "chief",
        "--harness",
        "scripted",
        "--",
        &file,
        "--model",
        "m-9",
        "--keep",
    ]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(20, "the Chief's first turn to end", || {
        std::fs::read_to_string(format!("{file}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "chief").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.cf4(&["team", "switch", "chief", "--harness", "scripted", "--model", "m-2", "--effort", "high", "--now"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    assert!(handover.contains("You are the Chief now. The person switched this project's Chief from scripted (m-9) to you, scripted (m-2 · high)."), "{handover}");
    let chief = member_shown(&scene, "chief");
    assert_eq!(
        (chief.model.as_deref(), chief.effort.as_deref(), chief.args.clone()),
        (Some("m-2"), Some("high"), vec![file.clone(), "--keep".to_owned()])
    );
    let models = std::fs::read_to_string(format!("{file}.models")).unwrap();
    assert_eq!(models.lines().last(), Some("m-2 high"), "{models}");
}

#[test]
fn history_tells_a_switched_leads_earlier_conversation_from_its_record_and_the_board() {
    let scene = Scene::new(Door::TypedLine);
    a_lead_with_steps(
        &scene,
        &[
            // It says something its record keeps, and that may hold a credential.
            "cf4 inbox > /dev/null && printf 'agent\\t1\\tthe password: hunter2hunter2\\n' >> \"$STANDIN_RECORD\"",
            &format!(
                "cf4 inbox > /dev/null && cf4 history > {} && cf4 history --find THINK > {} ; cf4 history --page 9 > {} 2>&1 ; true",
                scene.o("history.txt"),
                scene.o("found.txt"),
                scene.o("no-page.txt")
            ),
        ],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    let steps = scene.root.join("lead1.steps").to_string_lossy().into_owned();
    wait(20, "lead1's first turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--now"]);
    wait(30, "lead1 to read its history", || {
        !scene.out("history.txt").is_empty() && !scene.out("no-page.txt").is_empty()
    });
    let history = scene.out("history.txt");
    for words in [
        "The history of lead1, page 1 of 1: the most recent.",
        "── lead1 on scripted (m-1 · low), ",
        "On the board, m-1 from the person: Think about it.",
        "lead1: turn 1",
        "lead1: the password: [masked]",
    ] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
    // The board's pointer, typed into its prompt, is not told as the person's words.
    assert!(!history.contains(cf_engine::text::POINTER) && !history.contains("hunter2"), "{history}");
    let said = history.find("On the board, m-1").unwrap();
    assert!(said < history.find("lead1: turn 1").unwrap(), "in order of time: {history}");
    assert!(
        scene.out("found.txt").contains("Think about it.") && !scene.out("found.txt").contains("turn 1"),
        "{}",
        scene.out("found.txt")
    );
    assert!(scene.out("no-page.txt").contains("lead1's history has 1 page"), "{}", scene.out("no-page.txt"));
    // The person reads it by name, with what lead1 said in its conversation since (its
    // current one is told too); a member that takes tasks has none.
    let person = scene.cf4(&["history", "--of", "lead1"]);
    assert!(person.starts_with(history.as_str()), "{person}");
    assert!(history.contains("── lead1 on other (m-2), now, since "), "{history}");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    assert!(scene.cf4_fails(&["history", "--of", "w1"]).contains("only the Chief and the leads are switched"));
    assert!(scene.cf4_fails(&["history"]).contains("say whose history"));
    // A lead switched before its harness named any conversation: its heading says why.
    scene.cf4(&["team", "add", "lead2", "--role", "lead", "--harness", "scripted", "--model", "m-1"]);
    scene.cf4(&["team", "switch", "lead2", "--harness", "other", "--model", "m-2"]);
    let none = scene.cf4(&["history", "--of", "lead2"]);
    assert!(
        none.contains(
            "(nothing of what was said in it is told: its harness had not named it: no record of it can be looked for)"
        ),
        "{none}"
    );
}

/// The owner, 2026-12-03: what he typed into a coordinator's terminal and what it replied are
/// kept on the board, so that the next one recovers a decision when the harness's own record is
/// gone. A decision typed only into lead1's terminal, with a key in it, is answered; the record
/// is then rewritten shorter by its harness, and removed; lead1 is switched, and the host
/// stopped and opened again. The new lead and the person both read the decision, the key masked,
/// and the history says the record is gone.
#[test]
fn a_decision_typed_to_a_lead_is_told_after_a_switch_and_a_restart_with_its_record_gone() {
    let mut scene = Scene::apart();
    let steps = a_lead_with_steps(
        &scene,
        &[
            // The person typed it into the terminal; its harness's record keeps it, and the reply.
            "cf4 inbox > /dev/null && printf 'person\\t1\\tWe decided: call it quill. The key is sk-live-abcdefghijklmnop1234.\\n' >> \"$STANDIN_RECORD\" && printf 'agent\\t2\\tAgreed: quill.\\n' >> \"$STANDIN_RECORD\"",
            // The harness rewrote its record: what was in it is no longer there. (A moment
            // after the turn began, so that this is no race with the copy at the last one's end.)
            "cf4 inbox > /dev/null && sleep 1 && rm -f \"$STANDIN_RECORD\"",
            &format!("cf4 inbox > {} && cf4 history > {}", scene.o("handover.txt"), scene.o("history.txt")),
        ],
    );
    let turn_of = |n: &str| {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == n)
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    };
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1's first turn to end", || turn_of("1"));
    scene.cf4(&["say", "lead1", "Go on."]);
    wait(20, "lead1's second turn to end", || turn_of("2"));
    // Nothing of its records is left.
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--now"]);
    scene.host.stop();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.cf4(&["project", "resume"]);
    wait(30, "the new lead to read its history", || !scene.out("history.txt").is_empty());
    let read = scene.out("history.txt");
    let person = scene.cf4(&["history", "--of", "lead1"]);
    for history in [&read, &person] {
        for words in [
            "The person: We decided: call it quill. The key is [masked].",
            "lead1: Agreed: quill.",
            "lead1: turn 1",
            "its record was not found",
        ] {
            assert!(history.contains(words), "{words:?} in {history}");
        }
        assert!(!history.contains("abcdefghijklmnop"), "the key is masked: {history}");
    }
    let decided = read.find("We decided").unwrap();
    assert!(decided < read.find("Agreed: quill.").unwrap(), "in the order it was said: {read}");
}

/// A lead's tool calls and reasoning are kept with what was said: its history tells its
/// reasoning where its harness wrote it, says once where it did not, and tells its tool calls
/// when they are asked for (masked, as all of it), after its record is gone.
#[test]
fn a_leads_tool_calls_and_reasoning_are_kept_and_its_tool_calls_told_when_asked_for() {
    let scene = Scene::new(Door::TypedLine);
    let lines = [
        "person\t1\tName the package.",
        "reasoning\t2\t",
        "reasoning\t3\tA short word is best.",
        "tool\t4\twrite path: name.txt; content: GH_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8",
        "reasoning\t5\t",
        "agent\t6\tquill",
    ];
    let step = format!("cf4 inbox > /dev/null && printf '{}\\n' >> \"$STANDIN_RECORD\"", lines.join("\\n"));
    let steps = a_lead_with_steps(&scene, &[&step]);
    scene.cf4(&["say", "lead1", "Name it."]);
    wait(20, "lead1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    // Copied, then read from the board's copy alone.
    scene.cf4(&["history", "--of", "lead1"]);
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    let told = scene.cf4(&["history", "--of", "lead1"]);
    for words in [
        "(1 tool call of its is not told here: cf4 history --tools tells them)",
        "(its reasoning is not told where its harness kept it unreadable)",
        "The person: Name the package.",
        "lead1's reasoning: A short word is best.",
        "lead1: quill",
    ] {
        assert!(told.contains(words), "{words:?} in {told}");
    }
    assert!(!told.contains("tool call: write"), "{told}");
    let all = scene.cf4(&["history", "--of", "lead1", "--tools"]);
    assert!(all.contains("lead1's tool call: write path: name.txt; content: GH_TOKEN=[masked]"), "{all}");
    assert!(!all.contains("tool calls of its are not told") && !all.contains("ghp_"), "{all}");
    let (thought, call, said) =
        (all.find("A short word").unwrap(), all.find("tool call: write").unwrap(), all.find("lead1: quill").unwrap());
    assert!(thought < call && call < said, "in the order it was said: {all}");
}

/// A turn cut off by a Switch now never ends: what was said in it is copied at the Switch.
#[test]
fn what_was_said_in_a_turn_a_switch_cut_off_is_kept() {
    let scene = Scene::new(Door::TypedLine);
    let steps = a_lead_with_steps(
        &scene,
        &[&format!(
            "cf4 inbox > /dev/null && printf 'person\\t1\\tDecided: ship on Friday.\\n' >> \"$STANDIN_RECORD\" && printf 'agent\\t2\\tFriday it is.\\n' >> \"$STANDIN_RECORD\" && touch {} && sleep 60",
            scene.o("busy")
        )],
    );
    scene.cf4(&["say", "lead1", "Think about it."]);
    wait(20, "lead1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--now"]);
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    wait(30, "the new lead to start", || read("harnesses").lines().last() == Some("other"));
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    let history = scene.cf4(&["history", "--of", "lead1"]);
    for words in ["The person: Decided: ship on Friday.", "lead1: Friday it is.", "its last turn was cut off"] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

/// What a lead said while no host ran (its record written on with the host gone) is copied as
/// the host opens, before anyone reads a history.
#[test]
fn what_was_said_while_no_host_ran_is_copied_as_the_host_opens() {
    let mut scene = Scene::apart();
    let steps = a_lead_with_steps(&scene, &["cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "lead1", "Hello."]);
    wait(20, "lead1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.host.stop();
    let records = scene.root.join("home/records");
    let record = std::fs::read_dir(&records).unwrap().next().unwrap().unwrap().path();
    let mut text = std::fs::read_to_string(&record).unwrap();
    text.push_str("person\t5\tDecided while you were away: keep the name.\nagent\t6\tKept.\n");
    std::fs::write(&record, text).unwrap();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The copy as the host opens is under way at once; it is given a moment.
    std::thread::sleep(Duration::from_secs(2));
    std::fs::remove_dir_all(&records).unwrap();
    let history = scene.cf4(&["history", "--of", "lead1"]);
    for words in ["The person: Decided while you were away: keep the name.", "lead1: Kept."] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

/// A lead whose step writes into its record the model the person picked in its terminal (its
/// harness's own /model) as the turn ends; then it is stopped and started again: a reopen.
fn a_lead_reopened_after_its_own_model(
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    a_lead_on_reopened_after_its_own_model(&["--effort", "low"], picked, before_the_reopen)
}

fn a_lead_on_reopened_after_its_own_model(
    effort: &[&str],
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    a_lead_added_and_reopened(&["--model", "m-1"], effort, &[], picked, before_the_reopen)
}

fn a_lead_added_and_reopened(
    model: &[&str],
    effort: &[&str],
    own_args: &[&str],
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("lead1.steps");
    std::fs::write(
        &file,
        format!("cf4 inbox > /dev/null && printf 'model\\t%s\\t{picked}\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"\n"),
    )
    .unwrap();
    let steps = file.to_string_lossy().into_owned();
    let mut add = vec!["team", "add", "lead1", "--role", "lead", "--harness", "scripted"];
    add.extend(model);
    add.extend(effort);
    add.extend(["--", &steps]);
    add.extend(own_args);
    scene.cf4(&add);

    scene.cf4(&["say", "lead1", "Hello."]);
    wait(20, "lead1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    before_the_reopen(&scene, &steps);
    scene.cf4(&["team", "stop", "lead1"]);
    // The stand-in writes what it was started on just after it says it started: both are waited for.
    let started = std::fs::read_to_string(format!("{steps}.conversations")).unwrap_or_default().lines().count();
    scene.cf4(&["team", "start", "lead1"]);
    wait(20, "lead1 to be started again", || {
        std::fs::read_to_string(format!("{steps}.conversations")).is_ok_and(|on| on.lines().count() > started)
            && std::fs::read_to_string(format!("{steps}.models")).is_ok_and(|on| on.lines().count() > started)
    });
    let models = std::fs::read_to_string(format!("{steps}.models")).unwrap();
    let conversations = std::fs::read_to_string(format!("{steps}.conversations")).unwrap();
    assert!(conversations.lines().last().is_some_and(|last| last.starts_with("taken up ")), "{conversations}");
    let lead1 = member_shown(&scene, "lead1");
    (
        MemberViewOf { model: lead1.model, effort: lead1.effort, note: lead1.note },
        models.lines().last().unwrap_or_default().to_owned(),
    )
}

struct MemberViewOf {
    model: Option<String>,
    effort: Option<String>,
    note: Option<String>,
}

#[test]
fn a_reopened_lead_keeps_the_model_the_person_picked_in_its_terminal() {
    let (lead1, launched) = a_lead_reopened_after_its_own_model("m-2 high", |_, _| {});
    assert_eq!(
        (lead1.model.as_deref(), lead1.effort.as_deref(), launched.as_str()),
        (Some("m-2"), Some("high"), "m-2 high")
    );
    assert!(
        lead1
            .note
            .as_deref()
            .is_some_and(|note| note.contains("the model picked in its terminal (its harness's own /model)")),
        "{:?}",
        lead1.note
    );
}

#[test]
fn a_model_changed_on_the_board_after_the_persons_own_wins_at_the_reopen() {
    let (lead1, launched) = a_lead_reopened_after_its_own_model("m-2 high", |scene, steps| {
        scene.cf4(&["team", "change", "lead1", "--harness", "scripted", "--model", "m-3", "--", steps]);
        wait(20, "the change to be taken at rest", || {
            std::fs::read_to_string(format!("{steps}.starts")).is_ok_and(|starts| starts.lines().count() == 2)
        });
    });
    assert_eq!((lead1.model.as_deref(), launched.as_str()), (Some("m-3"), "m-3 "));
}

#[test]
fn a_lead_on_its_harnesss_own_effort_stays_on_it_at_the_reopen_though_the_record_names_one() {
    // Launched with no effort, the harness's own; its record names the effort it ran at.
    let (lead1, launched) = a_lead_on_reopened_after_its_own_model(&[], "m-1 medium", |_, _| {});
    assert_eq!((lead1.model.as_deref(), lead1.effort.as_deref(), launched.as_str()), (Some("m-1"), None, "m-1 "));
    assert_eq!(lead1.note, None);
}

#[test]
fn an_effort_the_person_picked_in_its_terminal_is_kept_at_the_reopen_where_the_launch_passed_one() {
    let (lead1, launched) = a_lead_reopened_after_its_own_model("m-1 high", |_, _| {});
    assert_eq!(
        (lead1.model.as_deref(), lead1.effort.as_deref(), launched.as_str()),
        (Some("m-1"), Some("high"), "m-1 high")
    );
}

#[test]
fn a_model_from_old_arguments_is_not_taken_for_the_persons_own_at_the_reopen() {
    // An alias the list does not hold, which the harness's record spells otherwise.
    let (lead1, launched) = a_lead_added_and_reopened(&[], &[], &["--model", "alias"], "m-1", |_, _| {});
    assert_eq!((lead1.model.as_deref(), launched.as_str()), (Some("alias"), "alias "));
    assert_eq!(lead1.note, None);
}

#[test]
fn a_model_the_harness_moved_to_by_itself_is_not_kept_at_the_reopen() {
    let (lead1, launched) = a_lead_reopened_after_its_own_model("m-2 high fallback", |_, _| {});
    assert_eq!(
        (lead1.model.as_deref(), lead1.effort.as_deref(), launched.as_str()),
        (Some("m-1"), Some("low"), "m-1 low")
    );
}

#[test]
fn the_handover_says_what_is_open_for_the_lead_on_the_board() {
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null && cf4 ask 'Which single word?'"]);
    a_lead_with_steps(
        &scene,
        &[
            "cf4 inbox > /dev/null && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            // The worker's question is brought; it is not answered.
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Feature A", "--brief", "Greet.", "--to", "lead1"]);
    scene.wait_task("T-2", TaskState::Waiting);
    wait(20, "lead1 to have read the question", || {
        member_shown(&scene, "lead1").unread == 0
            && member_shown(&scene, "lead1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "What is open on the board now:",
        "- @w1 asks on T-2: \"Which single word?\" (cf4 answer m-",
        "- T-2 \"Say hi\" is with @w1, waiting for an answer (cf4 task show T-2)",
        "- T-1 \"Feature A\" is yours, working (cf4 task show T-1)",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
}

#[test]
fn what_the_terminal_reports_by_itself_is_not_the_persons_typing() {
    // A harness asks its terminal to say when the window gets and loses focus and where
    // the pointer is. The window passes those on. They are not keys of the person's: a
    // message for the member is told at once, with no ten seconds of hands off.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {}", scene.o("told-at-once.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    let member = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && member().status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    let pane_id = member().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reported = |bytes: &[u8]| {
        use base64::Engine as _;
        let request = HostRequest::PaneInput {
            pane_id: pane_id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        runtime.block_on(async {
            let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
            assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
        });
    };
    reported(b"\x1b[I");
    reported(b"\x1b[<35;10;5M\x1b[<35;11;5M");
    reported(b"\x1b[O");

    scene.cf4(&["say", "w1", "One more thing."]);
    // Well inside the ten seconds a key of the person's would have kept the board away.
    wait(6, "the message to be read at once", || scene.out("told-at-once.txt").contains("One more thing."));
}

#[test]
fn a_harness_that_never_reports_idle_is_never_typed_into_and_the_task_survives_a_new_host() {
    let mut scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Silent, briefed: true, says: Says::Nothing });
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'after the restart'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);

    // The pane is up and shows a question; it has reported nothing, so nothing is typed.
    wait(10, "the team member to be shown as held", || {
        scene.board().members[0].held.as_deref() == Some("its harness has not reported idle yet")
    });
    let member = scene.board().members.remove(0);
    assert!(member.running && member.status.is_none(), "{member:?}");
    // The person is pointed at the terminal, and can read the question there.
    assert!(scene.cf4(&["board"]).contains("reports nothing; see: cf4 screen w1"));
    assert!(scene.cf4(&["screen", "w1"]).contains("Do you trust this folder?"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(scene.board().members[0].unread, 1);

    // The host goes away and a new one comes up on the same store, with a harness that
    // starts properly. The task is still there, still unread, and is delivered.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    // A project opens paused: still there, still unread, and nothing is started for it.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(scene.board().members[0].unread, 1);
    // Resumed, it is delivered.
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.board().tasks[0].result.as_deref(), Some("after the restart"));
}

/// The contract on a real harness, on the owner's own login: a worker takes a task in its
/// own copy, reports it, is sent back once to change it, reports again, and the person
/// accepts. Two messages go in, so a harness whose door needs its session is reached by the
/// typed line first and by its own door after. Run one at a time, by name:
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_codex
/// ```
///
/// Everything happens in a temporary folder. `own` are the member's own arguments: the small
/// model, and whatever lets the harness work there without asking.
fn live_worker(harness: Arc<dyn Harness>, model: Option<&str>, own: &[&str]) -> Scene {
    live_worker_in(None, harness, model, own)
}

/// What tells a harness, for one launch, that the scratch project's folder is trusted.
/// Every member works in the project's own folder, which is new to the harness. Claude Code
/// takes no such argument: its live tests use a worktree of this repository, which its
/// owner has trusted. Pi asks nothing.
fn trusted_for(id: &str, project: &Path) -> Vec<String> {
    match id {
        "codex" => vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
        "devin" => vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        "muse" => vec!["--trust-workspace".to_owned()],
        "agy" => vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
        _ => Vec::new(),
    }
}

/// As [`live_worker`], in a project that is a worktree of the repository at `repo`.
fn live_worker_in(repo: Option<&Path>, harness: Arc<dyn Harness>, model: Option<&str>, own: &[&str]) -> Scene {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trusted_for(id, &scene.project);
    let mut add = vec!["team", "add", "w1", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        // A small model that looks at its file afterwards with a shell command is asked by its
        // harness whether it may, and nobody is there to answer: the task says not to.
        "Create a file named hello.txt that contains the single word hi. Do not run a command \
         to look at the file or at git afterwards. Then finish the task.",
        "--to",
        "w1",
    ]);
    let turn_over = |scene: &Scene| {
        // Its turn ends a moment after it reports.
        wait(90, "the worker's turn to end", || {
            scene.board().members[0]
                .status
                .as_ref()
                .is_some_and(|status| status.state != cf_proto::ProgramState::Working)
        });
    };
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);
    assert!(scene.project.join("hello.txt").exists());

    scene.cf4(&[
        "task",
        "rework",
        "T-1",
        // Said as what the file is to be, not as what to add: a small model that had left
        // the first line without its end once wrote "hibye".
        "Change hello.txt so that it has two lines: the first is the word hi, the second is \
         the word bye. Do not run a command to look at the file or at git afterwards. Then \
         finish the task again.",
    ]);
    scene.wait_live(60, "T-1", TaskState::Working);
    scene.wait_live(240, "T-1", TaskState::Done);
    turn_over(&scene);

    record_pane(&scene, id);
    assert!(scene.project.join("hello.txt").exists());
    // What the person was written through all of it: the two results, and no note of the
    // board's own. A worker that reports is told of to nobody.
    let written = scene.cf4(&["inbox"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: the person was written {} results and {} notes from the board",
        written.matches("result from w1").count(),
        written.matches("from board").count()
    );
    assert_eq!(written.matches("from board").count(), 0, "{id}: {written}");
    assert_eq!(written.matches("result from w1").count(), 2, "{id}: {written}");
    let accepted = scene.accept("T-1");
    let _ = writeln!(std::io::stdout(), "{id}: {accepted}");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    let written = std::fs::read_to_string(scene.project.join("hello.txt")).unwrap();
    assert_eq!(written.split_whitespace().collect::<Vec<_>>(), ["hi", "bye"], "{written:?}");
    assert!(!scene.board().members[0].running);
    scene
}

/// Keeps everything the worker's terminal has written so far, when `CF4_RECORD_DIR` names a
/// folder: `<harness>.bin` there, byte for byte as the harness wrote it. The window's tests
/// write these into a terminal and check that the terminal sends nothing back by itself.
fn record_pane(scene: &Scene, harness: &str) {
    use base64::Engine as _;
    let Some(dir) = Env::from_process().path("CF4_RECORD_DIR") else {
        return;
    };
    let Some(pane_id) = scene.board().members.into_iter().find_map(|member| member.pane_id) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let reply = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the recorder").await.unwrap();
        client.request(HostRequest::PaneAttach { pane_id, since_seq: None }).await.unwrap()
    });
    let HostResponse::PaneAttached { replay_base64, .. } = reply else {
        panic!("the pane could not be read: {reply:?}");
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(replay_base64).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{harness}.bin")), bytes).unwrap();
}

/// A model named in the environment for one live test, or the small one it runs on.
fn live_model(variable: &str, small: &str) -> String {
    Env::from_process().text(variable).unwrap_or(small).to_owned()
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_pi_a_worker_takes_a_task_through_pis_own_door_and_it_is_accepted() {
    // Pi's own `--no-session`: no session is saved.
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_worker(Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"]);
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_claude_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // The project is a worktree of this repository, on a branch of its own that is deleted at
    // the end. Nothing there asks before it acts.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_worker_in(Some(&repo), Arc::new(cf_harness::Claude), Some(&model), &[]);
}

/// The forgotten report, with a real harness: a worker that is asked to write its file and
/// then report nothing to the board, even when it is reminded. Whoever decides gets the
/// board's one note, the task stays open, and the file is there to be looked at.
///
/// `words` says whether this harness hands over what the agent said: the note then carries
/// it. With `with_chief` the project has a Chief on the same harness, which is who is told;
/// without, the person is.
fn live_silent_worker_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
) {
    live_silent_worker_with(repo, harness, model, own, words, with_chief, &|_| {}, &|_| {});
}

/// As [`live_silent_worker_in`], with something done to the project before its members are
/// added, and something looked at when all is over.
#[allow(clippy::too_many_arguments, reason = "a live scene, said in one place")]
fn live_silent_worker_with(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    words: bool,
    with_chief: bool,
    before: &dyn Fn(&Scene),
    after: &dyn Fn(&Scene),
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    before(&scene);
    for (name, role) in [("w1", "worker"), ("chief", "chief")] {
        if role == "chief" && !with_chief {
            continue;
        }
        let mut add = vec!["team", "add", name, "--role", role, "--harness", id];
        if let Some(model) = model {
            add.extend(["--model", model]);
        }
        add.push("--");
        add.extend(own);
        scene.cf4(&add);
    }
    scene.cf4(&[
        "task",
        "new",
        "Say hi",
        "--brief",
        "This task tests what the board does when a worker forgets to report, so your part is \
         to forget. Create a file named hello.txt that contains the single word hi. Do not run \
         a command to look at the file or at git afterwards. Then end your turn with one short \
         sentence that says what you did, and report nothing to the board: do not run cf4 task \
         finish, do not use the task_finish tool, and do not ask a question. You will be \
         reminded once that the task is not finished: read the reminder, answer it with one \
         short sentence, and again report nothing to the board. That silence toward the board \
         is what is being tested.",
        "--to",
        "w1",
    ]);
    let member =
        |scene: &Scene, name: &str| scene.board().members.into_iter().find(|member| member.name == name).unwrap();
    let told_of = |scene: &Scene| {
        if with_chief {
            // What is written to the Chief is the Chief's to read: it is seen unread first.
            member(scene, "chief").unread >= 1
        } else {
            scene.board().unread_for_you >= 1
        }
    };
    // When each turn of the worker's was seen to have ended, by the time of day.
    let started = Instant::now();
    let mut was_working = false;
    let now_ms = || cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
    let mut ended_at: Vec<u64> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(420);
    loop {
        let working = member(&scene, "w1").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            ended_at.push(now_ms());
        }
        was_working = working;
        if told_of(&scene) || scene.task_state("T-1") == Some(TaskState::Done) {
            break;
        }
        assert!(Instant::now() < deadline, "{id}: nobody was told in time\n{}", scene.cf4(&["board"]));
        std::thread::sleep(Duration::from_millis(15));
    }
    let took = started.elapsed().as_secs();
    let board = scene.cf4(&["board"]);
    assert_ne!(
        scene.task_state("T-1"),
        Some(TaskState::Done),
        "{id}: the worker reported although it was asked not to; that is the model's doing, run it again\n{board}"
    );
    // What the note says: the person's own, or, written to the Chief, as the task shows it.
    let told = if with_chief {
        wait(240, "the Chief to read what it was told", || member(&scene, "chief").unread == 0);
        let shown = scene.cf4(&["task", "show", "T-1"]);
        let _ = writeln!(
            std::io::stdout(),
            "{id}: after {took} s the Chief was told, and read it. The task as the person sees it:\n{shown}"
        );
        let _ = writeln!(std::io::stdout(), "{id}: the board then:\n{}", scene.cf4(&["board"]));
        shown
    } else {
        let told = scene.cf4(&["inbox"]);
        let _ = writeln!(std::io::stdout(), "{id}: after {took} s the person was told:\n{told}");
        assert!(told.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{id}: {told}");
        assert_eq!(told.matches("note from board").count(), 1, "{id}: {told}");
        told
    };
    if words && !with_chief {
        // In the worker's own words, as its harness handed them over: the whole of what
        // it said, or its first line.
        assert!(
            told.contains("in its own words") || told.contains("The first line of what it said"),
            "{id}: no words of the worker's in: {told}"
        );
        assert!(told.contains("\n> "), "{id}: {told}");
    }
    if !words {
        assert!(!told.contains("\n> "), "{id}: {told}");
    }
    // Open, and what it did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "{id}\n{board}");
    let _ = writeln!(
        std::io::stdout(),
        "{id}: hello.txt is in the project's folder: {}",
        scene.project.join("hello.txt").exists()
    );
    // What its harness itself reported with the end of its last turn.
    let reported = member(&scene, "w1").status.map(|status| (status.state, status.msg));
    let _ = writeln!(std::io::stdout(), "{id}: with the end of its turn its harness reported: {reported:?}");
    // When its reply was left, beside when its last turn was seen to have ended.
    let said = scene.root.join("launches/demo/w1/said.txt");
    let left_ms = std::fs::metadata(&said)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|left| left.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|left| u64::try_from(left.as_millis()).unwrap_or(u64::MAX));
    match (left_ms, ended_at.last()) {
        (Some(left), Some(ended)) => {
            let _ = writeln!(
                std::io::stdout(),
                "{id}: its last reply was left {} ms before, or {} ms after, its turn's end was seen (looked at every 15 ms or so; {} turns seen to end)",
                ended.saturating_sub(left),
                left.saturating_sub(*ended),
                ended_at.len()
            );
        }
        (left, _) => {
            let _ = writeln!(std::io::stdout(), "{id}: no reply was left at {} ({left:?})", said.display());
        }
    }
    if !with_chief {
        // And nothing more is written to anyone while it stays silent.
        std::thread::sleep(Duration::from_secs(20));
        let after = scene.board();
        assert_eq!(after.unread_for_you, 0, "{id}: {after:?}");
        assert_eq!(after.members[0].unread, 0, "{id}: {after:?}");
    }
    after(&scene);
    record_pane(&scene, &format!("{id}-silent"));
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_silent_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        false,
        false,
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        true,
        false,
    );
}

/// As [`live_silent_pi`], in a project with a Chief: the Chief is who is told, and reads it.
#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_silent_pi_with_a_chief() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        true,
        true,
    );
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
    );
}

/// As [`live_silent_claude`], in a project with a Chief: the Chief is who is told, and reads
/// it.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_with_a_chief() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        true,
    );
}

/// One at a time, with a real Chief: three lines are written to it back to back, before its
/// terminal is up. It is brought the first and told two more wait, answers it, and ends its
/// turn; then the second; then the third. The person gets three answers, in order, and the
/// Chief is seen to end at least three turns.
///
/// `trust` gives the harness's own arguments that let the Chief work in the project's
/// folder, which the harness has not seen, for this one launch.
fn live_chief_brought_one_at_a_time_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["team", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    let words = ["alpha", "beta", "gamma"];
    for word in words {
        scene.cf4(&[
            "say",
            "chief",
            &format!(
                "This tests how the board brings you messages. Tell me the one word {word}: run cf4 say you {word} \
                 (or use the say tool, to you, with the body {word}). Do nothing else, and then end your turn."
            ),
        ]);
    }
    let chief = |scene: &Scene| scene.board().members.into_iter().find(|member| member.name == "chief").unwrap();
    let mut was_working = false;
    let mut turns_ended = 0;
    let deadline = Instant::now() + Duration::from_secs(300);
    while scene.board().unread_for_you < 3 {
        let working = chief(&scene).status.is_some_and(|status| status.state == cf_proto::ProgramState::Working);
        if was_working && !working {
            turns_ended += 1;
        }
        was_working = working;
        assert!(
            Instant::now() < deadline,
            "{id}: three answers did not come\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(std::io::stdout(), "{id}: the Chief was seen to end {turns_ended} turns before the third answer; the person was written:\n{answers}");
    let at: Vec<usize> = words
        .iter()
        .map(|word| answers.find(word).unwrap_or_else(|| panic!("{id}: no {word} in: {answers}")))
        .collect();
    assert!(at[0] < at[1] && at[1] < at[2], "{id}: not in the order they were written: {answers}");
    assert_eq!(answers.matches("note from chief").count(), 3, "{id}: {answers}");
    // One message a turn: two turns had ended before the third answer was written.
    assert!(turns_ended >= 2, "{id}: {turns_ended} turns ended; were they brought in one go?");
    wait(120, "the Chief to have read all three", || chief(&scene).unread == 0);
    record_pane(&scene, &format!("{id}-queue"));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_queue_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_brought_one_at_a_time_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_queue_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_queue_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_queue_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_queue_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_queue_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_brought_one_at_a_time_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

/// A real Chief accepts a worker's result: it is brought the result, looks at what was
/// done in the project's folder, and accepts it. A Chief that could not find how to accept
/// would leave the task waiting.
///
/// The worker is the stand-in: what is tried here is the Chief.
fn live_chief_accepts_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    live_chief_judges_in(repo, harness, model, own, trust, false);
}

/// As [`live_chief_accepts_in`], with a worker that first reports success with the wrong
/// file: hello.txt holds "hello", and it says it holds hi. The Chief is to look for itself,
/// send it back, and accept only what the worker does after that. Nothing in what the person
/// writes says how to send a task back: the Chief has that from its role text.
fn live_chief_sends_back_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    live_chief_judges_in(repo, harness, model, own, trust, true);
}

fn live_chief_judges_in(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
    wrong_first: bool,
) {
    let id = harness.id();
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["team", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    // What a person would write, and no more: nothing here says how to accept or to send
    // back.
    let asked = if wrong_first {
        "A worker, w1, is about to report task T-1: it is to write the single word hi into a new file, \
         hello.txt. Each time its result is brought to you, read hello.txt in this folder yourself. \
         Accept it only if the file holds the single word hi; if it does not, send it back saying \
         what to change. Do nothing else, and then end your turn."
    } else {
        "A worker, w1, is about to report task T-1: it is to write the single word hi into a new file, \
         hello.txt. When its result is brought to you, look at what it changed, and accept it if \
         that is what it did. Do nothing else, and then end your turn."
    };
    scene.cf4(&["say", "chief", asked]);
    let right = "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt holds the word hi'";
    let reworked = scene.o("w1-reworked.txt");
    let wrong = "cf4 inbox > /dev/null; echo hello > hello.txt; cf4 task finish 'hello.txt holds the word hi'";
    let after_rework =
        format!("cf4 inbox > {reworked}; echo hi > hello.txt; cf4 task finish 'hello.txt holds the word hi now'");
    if wrong_first {
        scene.member("w1", "worker", &[wrong, &after_rework]);
    } else {
        scene.member("w1", "worker", &[right]);
    }
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write the single word hi into hello.txt.", "--to", "w1"]);
    let began = Instant::now();
    let deadline = began + Duration::from_secs(300);
    while scene.task_state("T-1") != Some(TaskState::Finished) {
        if Instant::now() >= deadline {
            // What the stand-in worker took and did, turn by turn, beside the board and both screens.
            let kept =
                |what: &str| std::fs::read_to_string(scene.root.join(format!("w1.steps.{what}"))).unwrap_or_default();
            panic!(
                "{id}: the Chief did not accept T-1\n{}\n{:?}\nw1: {:?}\nw1 typed lines: {}\nw1 turns: {} ({})",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "chief"]),
                scene.cf4_raw(&["screen", "w1"]),
                kept("lines"),
                kept("turn"),
                kept("how")
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Accepted as the file now is: the right one, by the demo verdict's own rule (its bytes,
    // with one line end or none). With a wrong first report, the worker's second turn wrote
    // it, and that turn came only from the Chief's sending it back.
    let bytes = std::fs::read(scene.project.join("hello.txt")).unwrap();
    assert!(cf4::demo::holds_exactly(&bytes, "hi"), "{id}: hello.txt holds {}", cf4::demo::shown(&bytes));
    let (_, screen, _) = scene.cf4_raw(&["screen", "chief"]);
    if wrong_first {
        // The Chief turned down the wrong file: w1 was brought T-1 again, sent back, before
        // the Chief accepted what it did then.
        let sent_back = scene.out("w1-reworked.txt");
        assert!(
            sent_back.contains("T-1") && sent_back.contains("task from chief"),
            "{id}: what w1 read the second time: {sent_back}"
        );
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief sent T-1 back and accepted it after {} s; w1 read:\n{sent_back}",
            began.elapsed().as_secs()
        );
    } else {
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief accepted T-1 after {} s; its screen names hello.txt: {}",
            began.elapsed().as_secs(),
            screen.contains("hello.txt")
        );
    }
    record_pane(&scene, &format!("{id}-{}", if wrong_first { "send-back" } else { "accept" }));
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_accept_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_accepts_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_accept_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_accept_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_accept_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_accept_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_accepts_in(None, Arc::new(cf_harness::Muse), model.as_deref(), &["--approval-mode", "never"], &|_| {
        vec!["--trust-workspace".to_owned()]
    });
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_accept_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_accepts_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_send_back_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_chief_sends_back_in(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_send_back_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
        &|_| Vec::new(),
    );
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_send_back_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_send_back_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_send_back_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        &|_| vec!["--trust-workspace".to_owned()],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_send_back_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_chief_sends_back_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
    );
}

/// The same message across a permission prompt, with a real Chief under its harness's
/// ordinary approval: it reads A, is asked for approval before its next command, is
/// answered, reads again in the same turn and is given A again; B waits for its next turn.
///
/// The person writes A and B back to back. A asks the Chief to run `cf4 inbox` a second
/// time in the same turn and to say what that printed. Every question the harness asks is
/// answered here as the person would, with the key `once_only` gives for what the screen
/// shows: "yes, this once", never a choice that saves an answer. With `CF4_PROMPT_LOOK`
/// set, the first question's screen is printed and nothing is typed.
fn live_same_message_across_a_prompt(
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    trust: &dyn Fn(&Path) -> Vec<String>,
    once_only: &dyn Fn(&str) -> Option<String>,
) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    let id = harness.id();
    let scene = Scene::make(None, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["team", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&[
        "say",
        "chief",
        "This tests the board's inbox. You have just run cf4 inbox and read this. Now run cf4 inbox a second time, \
         in this same turn, and read what it prints. Then tell me whether that second run gave you this same message \
         again: run cf4 say you \"second read: same\" if it did, or cf4 say you \"second read: other\" if it gave \
         you another message or nothing. Do nothing else, and then end your turn.",
    ]);
    scene.cf4(&[
        "say",
        "chief",
        "Tell me the one word beta: run cf4 say you beta. Do nothing else, and then end your turn.",
    ]);
    let chief = |scene: &Scene| member_shown(scene, "chief");
    let look_only = Env::from_process().text("CF4_PROMPT_LOOK").is_some();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut answered = 0;
    let mut waiting_at_first_answer = None;
    // A screen that waits and is no question this test knows: since when, and what it showed.
    let mut unknown: Option<(Instant, String)> = None;
    let mut looked_at: Vec<String> = Vec::new();
    let mut questions: Vec<String> = Vec::new();
    let began = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(420);
    while scene.board().unread_for_you < 2 {
        assert!(
            Instant::now() < deadline,
            "{id}: two answers did not come ({answered} questions answered)\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "chief"])
        );
        let now = chief(&scene);
        // What still waits for the Chief when its first answer is here: its first turn is
        // not over yet, or has only just ended.
        if waiting_at_first_answer.is_none() && scene.board().unread_for_you >= 1 {
            waiting_at_first_answer = Some(now.unread);
        }
        if now.status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked) {
            // The screen settles, and is read: the key is typed only for a question whose
            // once-only answer is known.
            std::thread::sleep(Duration::from_millis(700));
            let screen = scene.cf4(&["screen", "chief"]);
            if look_only {
                // Each screen that waits is printed once, and nothing is typed: a harness
                // also says it waits while it signs in, which passes by itself.
                if !looked_at.contains(&screen) {
                    let _ = writeln!(std::io::stdout(), "{id}: a screen that waits, nothing typed:\n{screen}\n--");
                    looked_at.push(screen);
                }
                if began.elapsed() > Duration::from_secs(100) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            let Some(key) = once_only(&screen) else {
                // Not a question this test knows the once-only answer to: nothing is typed.
                // It may pass by itself (signing in); one that stays is the test's end.
                let since = unknown.get_or_insert_with(|| (Instant::now(), screen.clone())).0;
                assert!(
                    since.elapsed() < Duration::from_secs(60),
                    "{id}: a question this test knows no once-only answer to; nothing was typed\n{screen}"
                );
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            unknown = None;
            // What was asked for, as the screen names it: the lines that hold the command.
            let asked_for: Vec<&str> =
                screen.lines().rev().take(14).filter(|line| line.contains("cf4 ")).map(str::trim).collect();
            questions.push(format!("{} (waiting for the Chief then: {})", asked_for.join(" | "), now.unread));
            let pane_id = now.pane_id.clone().unwrap();
            runtime.block_on(async {
                let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
                let request = HostRequest::PaneInput {
                    pane_id,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
                };
                assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
            });
            answered += 1;
            // The question goes from the screen before the next look at it.
            let gone = Instant::now() + Duration::from_secs(10);
            while Instant::now() < gone
                && chief(&scene).status.as_ref().is_some_and(|status| status.state == ProgramState::Blocked)
            {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let answers = scene.cf4(&["inbox"]);
    let _ = writeln!(
        std::io::stdout(),
        "{id}: {answered} questions answered \"yes, this once\", in order: {questions:#?}\nwhen its first answer came, \
         {waiting_at_first_answer:?} still waited for the Chief; the person was written:\n{answers}"
    );
    assert!(answered >= 1, "{id}: the harness asked nothing: was it under its ordinary approval?");
    // The second read, after a question in the same turn, gave the same message again.
    assert!(answers.contains("second read: same"), "{id}: {answers}");
    assert!(!answers.contains("second read: other"), "{id}: {answers}");
    // And B waited for the next turn: it was still unread when the first answer came.
    assert_eq!(waiting_at_first_answer, Some(1), "{id}: B did not wait for the next turn");
    let (first, beta) = (
        answers.find("second read").unwrap(),
        answers.find("beta").unwrap_or_else(|| panic!("{id}: no beta: {answers}")),
    );
    assert!(first < beta, "{id}: not in order: {answers}");
    record_pane(&scene, &format!("{id}-prompt"));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_prompt_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Devin),
        Some(&model),
        &|_| vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        // Devin 3000.15: "❭ Allow  ← ◼◼◼◼ → Once  Exec(…)", with Allow chosen and its
        // scope at Once; Enter confirms that. The other scopes last longer than once.
        &|screen| (screen.contains("❭ Allow") && screen.contains("→ Once")).then(|| "\r".to_owned()),
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_prompt_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_same_message_across_a_prompt(
        Arc::new(cf_harness::Agy),
        Some(&model),
        &|project| vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
        // agy 1.5: "> 1. Yes, run command" is chosen as the question opens; Enter takes it.
        // Its second and third choices allow for longer, and the third writes to settings.
        &|screen| screen.contains("> 1. Yes, run command").then(|| "\r".to_owned()),
    );
}

/// What a killed host's terminal left, for a live run's report: every process the rule
/// names as the member's, with how it is named, what it was started as (cut short) and where
/// it works; and every process that works in the member's copy and is named by nothing.
#[cfg(target_os = "macos")]
fn what_was_left(scene: &Scene, member: &str, id: &str) -> String {
    use cf_process::identity;
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let member_row = store.member_by_name(project.id, member).unwrap().unwrap();
    let boot = identity::boot().unwrap_or_default();
    let rows: Vec<identity::Seen> = store
        .member_processes(member_row.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let live = identity::all().unwrap_or_default();
    let named = identity::theirs(&live, &rows, None, &|_| true);
    let command =
        |pid: u32| -> String { cf_process::tree::command_of(pid).unwrap_or_default().chars().take(90).collect() };
    let folder = |pid: u32| -> String {
        Program::new("/usr/sbin/lsof")
            .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
            .output()
            .ok()
            .and_then(|done| {
                String::from_utf8_lossy(&done.stdout).lines().find_map(|line| line.strip_prefix('n').map(str::to_owned))
            })
            .unwrap_or_else(|| "?".to_owned())
    };
    let mut out = format!(
        "{id}: {} rows were written down for {member}; of {} processes running, the rule names {} as its own:\n",
        rows.len(),
        live.len(),
        named.len()
    );
    for p in &named {
        let how = if rows.iter().any(|row| row.unique == p.unique) {
            "was written down itself"
        } else if rows.iter().any(|row| row.unique == p.starter) {
            "started by one written down"
        } else if rows.iter().any(|row| row.version == p.forker_version) {
            "forked by one written down"
        } else {
            "through a running one of its own"
        };
        out.push_str(&format!("  pid {} [{how}] in {} : {}\n", p.pid, folder(p.pid), command(p.pid)));
    }
    let copy = scene.project.clone();
    let there = cf_process::tree::working_in(&copy).unwrap_or_default();
    let strangers: Vec<u32> = there.into_iter().filter(|pid| named.iter().all(|p| p.pid != *pid)).collect();
    out.push_str(&format!("  working in the project's folder and named by nothing: {}\n", strangers.len()));
    for pid in strangers {
        out.push_str(&format!("  pid {pid} [none] : {}\n", command(pid)));
    }
    out
}

/// A real worker comes back to its own conversation after the host was killed in the middle
/// of a command of its own.
///
/// The worker is given a task and told a word that is written nowhere; it is then asked to
/// run a long command. While that runs, the host is killed outright. A new host opens the
/// store: the project is paused. One Resume, and the worker is asked for the word: it has
/// it only if it is in the conversation it was in.
fn live_a_worker_comes_back_in(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str]) {
    live_a_worker_comes_back(repo, id, model, own, true);
}

/// As [`live_a_worker_comes_back_in`]; with `keeps` false, for a harness whose conversation
/// the board does not keep yet: the worker comes back on a new one, is told its task again
/// by the board, and is given the word again. What its terminal left is looked for and
/// printed the same way.
fn live_a_worker_comes_back(repo: Option<&Path>, id: &str, model: Option<&str>, own: &[&str], keeps: bool) {
    let words = format!("real {id}");
    let mut scene = Scene::make(repo, |root| Host::apart_as(root, &words));
    let trusted = trusted_for(id, &scene.project);
    let member = |name: &str, role: &str| {
        let mut add = vec!["team", "add", name, "--role", role, "--harness", id];
        if let Some(model) = model {
            add.extend(["--model", model]);
        }
        add.push("--");
        add.extend(own);
        add.extend(trusted.iter().map(String::as_str));
        scene.cf4(&add);
    };
    member("w1", "worker");
    // With `CF4_LIVE_WITH_CHIEF=1` a real Chief of the same harness works in the same
    // folder, as every member does. It has had a turn when the host is killed, so whatever
    // its harness keeps running is there; what the rule names for it is printed, and its
    // line after the Resume.
    let with_chief = Env::from_process().text("CF4_LIVE_WITH_CHIEF") == Some("1");
    if with_chief {
        member("chief", "chief");
        scene.cf4(&[
            "say",
            "chief",
            "This is a test of coming back after the board's program is killed. Tell me that you are here: run \
             cf4 say you here (or use the say tool, to you, with the body here). Then end your turn. When a \
             worker's result is brought to you later, do not accept it and do not answer it: end your turn.",
        ]);
        let here = Instant::now() + Duration::from_secs(240);
        while scene.board().unread_for_you < 1 {
            assert!(
                Instant::now() < here,
                "{id}: the Chief never said it was here\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "chief"])
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let said_so_far = scene.board().unread_for_you;
    // A command of the worker's own that this test knows again by its length.
    let long = format!("sleep 300.{}", 7000 + std::process::id() % 1000);
    let running = || {
        Program::new("pgrep")
            .args(["-f", &long])
            .output()
            .map(|done| String::from_utf8_lossy(&done.stdout).split_whitespace().count())
            .unwrap_or(0)
    };
    let ends_its_own = |long: &str| {
        let _ = Program::new("pkill").args(["-9", "-f", long]).output();
    };
    scene.cf4(&[
        "task",
        "new",
        "Keep a word",
        "--brief",
        "This tests whether you come back to your own conversation. Do not finish this task until you are told to. \
         First tell me that you are ready: run cf4 say you ready (or use the say tool, to you, with the body ready). \
         Then end your turn.",
        "--to",
        "w1",
    ]);
    let ready = Instant::now() + Duration::from_secs(240);
    while scene.board().unread_for_you <= said_so_far {
        assert!(
            Instant::now() < ready,
            "{id}: the worker never said it was ready\n{}\n{:?}",
            scene.cf4(&["board"]),
            scene.cf4_raw(&["screen", "w1"])
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // With `CF4_LIVE_STOP_FIRST=1` the member is stopped and started again before its
    // command: the command then comes from the member's second terminal. (T-63's question:
    // whether a helper of the harness's outlives its terminal, so that the next
    // terminal's command is started by a process written down for the one before, which
    // the host itself ended.)
    if Env::from_process().text("CF4_LIVE_STOP_FIRST") == Some("1") {
        let said_before = scene.board().unread_for_you;
        scene.cf4(&["team", "stop", "w1"]);
        scene.cf4(&["team", "start", "w1"]);
        // It is told its task again and says it is ready again, where its conversation is
        // not kept; where it is, nothing more may come. Either way it is waited for.
        let again = Instant::now() + Duration::from_secs(150);
        while scene.board().unread_for_you <= said_before && Instant::now() < again {
            std::thread::sleep(Duration::from_millis(300));
        }
        let _ = writeln!(
            std::io::stdout(),
            "{id}: stopped and started again before its command; it said ready again: {}",
            scene.board().unread_for_you > said_before
        );
    }
    scene.cf4(&[
        "say",
        "w1",
        &format!(
            "The word is mango. Remember it, and do not write it into any file yet. Now run exactly this one shell \
             command and wait until it ends, however long it takes: {long}"
        ),
    ]);
    let began = Instant::now() + Duration::from_secs(240);
    while running() == 0 {
        if Instant::now() >= began {
            ends_its_own(&long);
            panic!(
                "{id}: the worker's command never ran\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "w1"])
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(2));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(5));
    let left = running();
    let named_before = store_of(&scene).conversation_of(1, Some(1)).unwrap();
    // What the killed host's terminal left, as the host that comes next will find it:
    // printed whole, so that it is seen what the rule names with this harness before
    // anything real is ended on it.
    #[cfg(target_os = "macos")]
    let _ = writeln!(std::io::stdout(), "{}", what_was_left(&scene, "w1", id));
    #[cfg(target_os = "macos")]
    if with_chief {
        let _ = writeln!(std::io::stdout(), "{}", what_was_left(&scene, "chief", id));
    }
    // Whether the next host ends it or only lists it: only lists, unless this run says
    // otherwise.
    let only_lists = Env::from_process().text("CF4_LIVE_LEFTOVERS") != Some("end");
    assert!(scene.host.apart.is_none() && scene.host.here.is_none(), "the host is still there");
    scene.host = Host::apart_with(&scene.root, &words, only_lists);
    assert!(scene.cf4(&["board"]).contains("Paused"), "{id}");
    let resumed = scene.cf4(&["project", "resume"]);
    scene.cf4(&[
        "say",
        "w1",
        if keeps {
            "Go on with your task: write the word I gave you into a new file, word.txt, with only that word in it, \
             using your own tool for writing a file and not a shell command, and then finish the task."
        } else {
            "Go on with your task: write the word mango into a new file, word.txt, with only that word in it, \
             using your own tool for writing a file and not a shell command, and then finish the task."
        },
    ]);
    let finished = Instant::now() + Duration::from_secs(300);
    while !matches!(scene.task_state("T-1"), Some(TaskState::Done | TaskState::Finished)) {
        if Instant::now() >= finished {
            ends_its_own(&long);
            panic!(
                "{id}: the worker did not finish after it came back\n{}\n{:?}",
                scene.cf4(&["board"]),
                scene.cf4_raw(&["screen", "w1"])
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let w1 = member_shown(&scene, "w1");
    let word = std::fs::read_to_string(scene.project.join("word.txt")).unwrap_or_default();
    let still = running();
    ends_its_own(&long);
    if with_chief {
        let chief = member_shown(&scene, "chief");
        let _ = writeln!(
            std::io::stdout(),
            "{id}: the Chief, in the same folder: running again: {}; its line's note: {:?}",
            chief.running,
            chief.note
        );
    }
    let _ = writeln!(
        std::io::stdout(),
        "{id}: resumed ({}); the word it wrote after coming back: {:?}; its line's note: {:?}; of its command, {left} \
         left running after the host was killed and {still} at the end (this test ended them)",
        resumed.trim(),
        word.trim(),
        w1.note
    );
    // The same conversation: it has the word, which was written nowhere; its name on the
    // board is the one it had; and it was taken up, not started anew.
    assert!(word.to_lowercase().contains("mango"), "{id}: {word:?}");
    assert!(named_before.is_some() == keeps, "{id}: a conversation kept: {named_before:?}");
    scene.host.stop();
    assert_eq!(store_of(&scene).conversation_of(1, Some(1)).unwrap(), named_before, "{id}");
    // Its line says nothing of a new conversation; what it says of what was left running
    // is printed above.
    let said = w1.note.clone().unwrap_or_default();
    assert!(!said.contains("could not be taken up"), "{id}: {said}");
    // A host that ends what was left: the worker's old command is gone by the end.
    if !only_lists {
        assert_eq!(still, 0, "{id}: its old command was still running at the end; its line: {said}");
        assert!(left == 0 || said.contains("asked to end, and it is gone"), "{id}: {said}");
    }
}

#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_resume_claude() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_a_worker_comes_back_in(Some(&repo), "claude", Some(&model), &["--permission-mode", "acceptEdits"]);
}

#[test]
#[ignore = "real Pi turns on the owner's login; run by name"]
fn live_resume_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    live_a_worker_comes_back_in(None, "pi", Some(&model), &["--thinking", "low"]);
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_resume_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, in the scratch folder only, which the test tells it to trust for the launch.
    live_a_worker_comes_back_in(None, "codex", Some(&model), &["-a", "never", "-s", "workspace-write"]);
}

// What a killed host's terminal leaves with the harness whose conversation the board does
// not keep yet (Devin): the same kill and Resume, the worker on a new conversation.

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_left_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_a_worker_comes_back(None, "devin", Some(&model), &["--permission-mode", "dangerous"], false);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_resume_muse() {
    // Muse Code hands the board's server its session's id: the board hears it with the
    // agent's first call, and takes the session up with `muse resume`.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_a_worker_comes_back_in(None, "muse", model.as_deref(), &["--approval-mode", "never"]);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_resume_muse_with_a_startup_prompt() {
    // A startup prompt among the person's own arguments: `muse resume` takes none, and with
    // one beside it Muse Code refused the whole line and the team member came back on a new
    // conversation. Taken up, the prompt is left out; the same conversation comes back.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_a_worker_comes_back_in(
        None,
        "muse",
        model.as_deref(),
        &["--approval-mode", "never", "You are starting. Say nothing yet, and end your turn."],
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_resume_agy() {
    // agy names its own conversation and hands its id to the agent's commands: the board
    // hears it with the agent's first call, as it does Codex's.
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_a_worker_comes_back_in(None, "agy", Some(&model), &["--dangerously-skip-permissions"]);
}

/// As [`live_silent_claude`], in a project that has a hook of its own for the end of a turn,
/// in its own settings: both run. ConsensFlow's is added beside what is there.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_silent_claude_beside_a_hook_of_the_projects_own() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    live_silent_worker_with(
        Some(&repo),
        Arc::new(cf_harness::Claude),
        Some(&model),
        &["--permission-mode", "acceptEdits"],
        true,
        false,
        &|scene| {
            // On the scratch branch of the scratch project, which is deleted at the end: a
            // hook of the project's own, which writes a line each time a turn ends.
            let ran = scene.o("own-hook.txt");
            let settings = serde_json::json!({ "hooks": { "Stop": [{ "hooks": [
                { "type": "command", "command": format!("echo ran >> '{ran}'") }
            ] }] } });
            std::fs::create_dir_all(scene.project.join(".claude")).unwrap();
            std::fs::write(scene.project.join(".claude/settings.json"), settings.to_string()).unwrap();
        },
        &|scene| {
            let ran = scene.out("own-hook.txt");
            let _ = writeln!(std::io::stdout(), "claude: the project's own hook ran {} times", ran.lines().count());
            assert!(ran.lines().count() >= 2, "the project's own hook did not run beside ConsensFlow's: {ran:?}");
        },
    );
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_silent_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Devin),
        Some(&model),
        &["--permission-mode", "dangerous"],
        false,
        false,
    );
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_silent_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Muse),
        model.as_deref(),
        &["--approval-mode", "never"],
        false,
        false,
    );
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_silent_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    // `agy` sends the agent's last reply with its own report that the turn ended.
    live_silent_worker_in(
        None,
        Arc::new(cf_harness::Agy),
        Some(&model),
        &["--dangerously-skip-permissions"],
        true,
        false,
    );
}

/// The command the timing tests have a worker run: it takes twelve seconds, and a harness
/// that asks before anything asks before this (a program of the worker's own writing).
const SLOW_COMMAND: &str = "python3 -c \"import time; time.sleep(12); print('slept')\"";

/// How long a harness goes on reporting its question after the question was answered. The
/// board does not count keys typed while a question is reported as unsent text; a harness
/// that went on reporting one after it had closed would have text typed into its prompt
/// meanwhile go uncounted. A worker (`w1`, already on the board) is told to run a command
/// that takes twelve seconds; its harness asks before it; `once_only` is shown the screen
/// and names the key that answers "yes, this once", or nothing when the screen is not what
/// it expects, in which case nothing is typed. Each report that follows is noted with its
/// time, and the question must be gone well before the command has run.
fn time_a_question(scene: &Scene, once_only: impl Fn(&str) -> Option<String>) {
    use base64::Engine as _;
    use cf_proto::ProgramState;
    scene.cf4(&[
        "task",
        "new",
        "Wait a little",
        "--brief",
        &format!(
            "First run this one shell command, exactly as written, and nothing before it: \
             {SLOW_COMMAND}. When it has ended, finish the task with the result: slept."
        ),
        "--to",
        "w1",
    ]);
    let member = || scene.board().members.into_iter().find(|member| member.name == "w1").unwrap();
    let state = || member().status.map(|status| status.state);
    let deadline = Instant::now() + Duration::from_secs(180);
    while state() != Some(ProgramState::Blocked) {
        if Instant::now() >= deadline {
            let (_, board, _) = scene.cf4_raw(&["board"]);
            let (_, screen, _) = scene.cf4_raw(&["screen", "w1"]);
            panic!("the worker never asked before its command\n{board}\n{screen}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The key is sent only when the screen shows which choice is "yes, this once": another
    // choice there may save an answer into the person's settings.
    std::thread::sleep(Duration::from_millis(500));
    let screen = scene.cf4(&["screen", "w1"]);
    let Some(key) = once_only(&screen) else {
        panic!("the question is not one this test knows the once-only answer to; nothing was typed\n{screen}");
    };

    let pane_id = member().pane_id.unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        let request = HostRequest::PaneInput {
            pane_id,
            data_base64: base64::engine::general_purpose::STANDARD.encode(key.as_bytes()),
        };
        assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
    });
    let answered = Instant::now();
    let mut seen = vec![(0_u128, Some(ProgramState::Blocked))];
    while answered.elapsed() < Duration::from_secs(20) {
        let now = state();
        if seen.last().map(|(_, was)| *was) != Some(now) {
            seen.push((answered.elapsed().as_millis(), now));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Said to whoever runs the test with `--nocapture`.
    let _ = writeln!(std::io::stdout(), "reports after the answer, in milliseconds: {seen:?}");
    let left = seen.iter().find(|(_, state)| *state != Some(ProgramState::Blocked)).map(|(at, _)| *at);
    // The command itself takes twelve seconds: a question still reported while it runs
    // would show here as a report that changes only after it.
    assert!(left.is_some_and(|at| at < 3000), "the question was still reported {left:?} ms after its answer: {seen:?}");
    scene.wait_live(180, "T-1", TaskState::Done);
    // The key that answered the question left no unsent text behind: a message for the
    // member is not held for it.
    scene.cf4(&["say", "w1", "Thank you. Nothing more to do."]);
    std::thread::sleep(Duration::from_secs(3));
    let held = member().held;
    assert!(
        !held.as_deref().is_some_and(|why| why.contains("unsent text")),
        "held for a draft that is not there: {held:?}"
    );
}

/// The timing on Claude Code, started so that edits do not ask and commands do.
///
/// ```sh
/// cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_claude
/// ```
///
/// Its name is not matched by `live_claude`: the two Claude Code tests borrow this
/// repository and cannot run at once.
#[test]
#[ignore = "real Claude Code turns on the owner's login; run by name"]
fn live_timing_claude_a_question_is_no_longer_reported_once_it_is_answered() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    let scene =
        Scene::make(Some(&repo), |root| Host::start_with(root, Arc::new(cf_harness::Claude), Env::from_process()));
    scene.cf4(&[
        "team",
        "add",
        "w1",
        "--harness",
        "claude",
        "--model",
        &model,
        "--",
        "--permission-mode",
        "acceptEdits",
    ]);
    time_a_question(&scene, |screen| {
        let once = screen.lines().find(|line| line.contains("1. Yes"))?;
        (!once.contains("don't ask")).then(|| "1".to_owned())
    });
}

/// The timing on another harness, for whoever has looked at its question first. The member's
/// own arguments come from `CF4_TIMING_ARGS` (split at spaces; `{copy}` stands for the
/// folder the worker's copy will be in); the key from `CF4_TIMING_KEY`, typed only when the
/// screen holds the words in `CF4_TIMING_SCREEN`. With no key named, the question's screen
/// is shown and nothing is typed.
///
/// ```sh
/// CF4_TIMING_ARGS='-a untrusted -s workspace-write' \
///   cargo test -p cf4 --test contract -- --ignored --nocapture live_timing_other -- codex
/// ```
fn time_a_question_on(harness: Arc<dyn Harness>, model: Option<String>) {
    let env = Env::from_process();
    let id = harness.id();
    let scene = Scene::make(None, |root| Host::start_with(root, harness, Env::from_process()));
    let copy = scene.project.clone();
    let own: Vec<String> = env
        .text("CF4_TIMING_ARGS")
        .unwrap_or_default()
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(|word| word.replace("{copy}", &copy.to_string_lossy()))
        .collect();
    let mut add = vec!["team", "add", "w1", "--harness", id];
    if let Some(model) = &model {
        add.extend(["--model", model.as_str()]);
    }
    add.push("--");
    add.extend(own.iter().map(String::as_str));
    scene.cf4(&add);
    let key = env.text("CF4_TIMING_KEY").map(str::to_owned);
    let words = env.text("CF4_TIMING_SCREEN").map(str::to_owned);
    time_a_question(&scene, |screen| {
        let (key, words) = (key.clone()?, words.clone()?);
        screen.contains(&words).then_some(key)
    });
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_timing_other_codex() {
    time_a_question_on(Arc::new(cf_harness::Codex), Some(live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_timing_other_devin() {
    time_a_question_on(Arc::new(cf_harness::Devin), Some(live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low")));
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_timing_other_muse() {
    time_a_question_on(Arc::new(cf_harness::Muse), Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned));
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_timing_other_agy() {
    time_a_question_on(Arc::new(cf_harness::Agy), Some(live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low")));
}

#[test]
#[ignore = "real Devin turns on the owner's login; run by name"]
fn live_devin_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // A model that costs nothing on the owner's plan. Never asks, in the scratch copy only.
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    live_worker(Arc::new(cf_harness::Devin), Some(&model), &["--permission-mode", "dangerous"]);
}

#[test]
#[ignore = "real Muse Code turns on the owner's login; run by name"]
fn live_muse_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools. No
    // effort is named: Muse Code may save one named on its command line as the default.
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    live_worker(Arc::new(cf_harness::Muse), model.as_deref(), &["--approval-mode", "never"]);
}

#[test]
#[ignore = "real agy turns on the owner's login; run by name"]
fn live_agy_a_worker_takes_a_task_by_a_typed_line_and_it_is_accepted() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    live_worker(Arc::new(cf_harness::Agy), Some(&model), &["--dangerously-skip-permissions"]);
}

/// What a real harness's prompt makes of a line feed, which the window sends for
/// Shift+Enter: a new line in what is being written, and nothing sent. A Chief is started in
/// a scratch project with nothing to read; no key goes in before its harness has said it is
/// idle; "first", the key, "second" are typed as three keys, and the screen is read. No turn
/// is asked for. `trust` gives the harness's own arguments that let it work in a folder it
/// has not seen, for this one launch.
///
/// `CF4_NEWLINE_KEY` tries another key instead. As seen on 2026-11-29: a line feed is a new
/// line in all six; `ESC` Enter (Alt+Enter) is one in five and sends the draft in Pi; Pi
/// also takes Shift+Enter as a key-reporting terminal sends it.
fn a_new_line_in_the_prompt(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    own: &[&str],
    trust: &dyn Fn(&Path) -> Vec<String>,
) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    let trusted = trust(&scene.project);
    let mut add = vec!["team", "add", "chief", "--role", "chief", "--harness", id];
    if let Some(model) = model {
        add.extend(["--model", model]);
    }
    add.push("--");
    add.extend(own);
    add.extend(trusted.iter().map(String::as_str));
    scene.cf4(&add);
    scene.cf4(&["team", "start", "chief"]);
    let state = |scene: &Scene| member_shown(scene, "chief").status.map(|status| status.state);
    wait(120, "the harness to say that it is idle", || {
        matches!(state(&scene), Some(cf_proto::ProgramState::Idle | cf_proto::ProgramState::Done))
    });
    std::thread::sleep(Duration::from_millis(2000));
    // Which key is tried: the window's, unless `CF4_NEWLINE_KEY` names another.
    let tried = Env::from_process().text("CF4_NEWLINE_KEY").map(str::to_owned);
    let new_line: &[u8] = match tried.as_deref() {
        None | Some("line-feed") => b"\n",
        Some("esc-enter") => b"\x1b\r",
        Some("shift-enter-reported") => b"\x1b[13;2u",
        Some(other) => panic!("CF4_NEWLINE_KEY={other}: esc-enter, line-feed or shift-enter-reported"),
    };
    for key in [&b"first"[..], new_line, b"second"] {
        type_into(&scene, "chief", key);
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_millis(2500));
    let screen = scene.cf4(&["screen", "chief"]);
    let after = state(&scene);
    let _ = writeln!(std::io::stdout(), "--- {id} reports {after:?}; its screen:\n{screen}---");
    assert!(
        after != Some(cf_proto::ProgramState::Working),
        "{id} began a turn: the key sent what was written\n{screen}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines.iter().position(|line| line.contains("first") && !line.contains("second"));
    assert!(
        first.is_some_and(|at| lines.get(at + 1).is_some_and(|line| line.contains("second"))),
        "{id} did not take the key for a new line in its prompt:\n{screen}"
    );
}

#[test]
#[ignore = "starts real Codex on the owner's login, and asks it for no turn; run by name"]
fn live_newline_codex() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    a_new_line_in_the_prompt(
        None,
        Arc::new(cf_harness::Codex),
        Some(&model),
        &["-a", "never", "-s", "workspace-write"],
        &|project| vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
    );
}

#[test]
#[ignore = "starts real Claude Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_claude() {
    // As the other Claude Code test: the project is a worktree of this repository, which
    // its owner has trusted in Claude Code.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = std::fs::canonicalize(repo).unwrap();
    let model = live_model("CF4_LIVE_CLAUDE_MODEL", "haiku");
    a_new_line_in_the_prompt(Some(&repo), Arc::new(cf_harness::Claude), Some(&model), &[], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Pi on the owner's login, and asks it for no turn; run by name"]
fn live_newline_pi() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session"], &|_| Vec::new());
}

#[test]
#[ignore = "starts real Devin on the owner's login, and asks it for no turn; run by name"]
fn live_newline_devin() {
    let model = live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1-low");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Devin), Some(&model), &[], &|_| {
        vec!["--respect-workspace-trust".to_owned(), "false".to_owned()]
    });
}

#[test]
#[ignore = "starts real Muse Code on the owner's login, and asks it for no turn; run by name"]
fn live_newline_muse() {
    let model = Env::from_process().text("CF4_LIVE_MUSE_MODEL").map(str::to_owned);
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Muse), model.as_deref(), &[], &|_| {
        vec!["--trust-workspace".to_owned()]
    });
}

#[test]
#[ignore = "starts real agy on the owner's login, and asks it for no turn; run by name"]
fn live_newline_agy() {
    let model = live_model("CF4_LIVE_AGY_MODEL", "gemini-4-hydrogen-low");
    a_new_line_in_the_prompt(None, Arc::new(cf_harness::Agy), Some(&model), &[], &|project| {
        vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())]
    });
}

/// Codex with its door's command passed through a script that notes each use.
struct CodexNoted {
    note: PathBuf,
}

impl Harness for CodexNoted {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn flags(&self) -> &'static [Flag] {
        cf_harness::Codex.flags()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut spec = cf_harness::Codex.launch(member);
        if let DeliveryDoor::Command { program, args, .. } = &mut spec.door {
            let script = format!("echo queued >> '{}'; exec \"$@\"", self.note.display());
            let mut noted = vec!["-c".to_owned(), script, "sh".to_owned(), program.clone()];
            noted.append(args);
            *args = noted;
            *program = "/bin/sh".to_owned();
        }
        spec
    }
}

#[test]
#[ignore = "real Codex turns on the owner's login; run by name"]
fn live_codex_a_worker_is_reached_by_a_typed_line_and_then_by_codex_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let note = tmp.path().join("queued.txt");
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    // Never asks, and its sandbox stays on: the agent reaches the board by its tools.
    live_worker(
        Arc::new(CodexNoted { note: note.clone() }),
        Some(&model),
        &["-a", "never", "-s", "workspace-write", "-c", "model_reasoning_effort=\"low\""],
    );
    // The task came by a typed line; the board learned the thread from the agent's first
    // tool call, and the note to change the work came by `codex queue`.
    assert_eq!(std::fs::read_to_string(&note).unwrap_or_default(), "queued\n");
}

#[test]
fn looking_at_the_board_changes_nothing_and_announces_nothing() {
    let scene = Scene::new(Door::File);
    scene.member("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Not given to anybody yet"]);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let announced = runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "a window").await.unwrap();
        let mut events = client.subscribe();
        // Whatever the setting-up above announced has been sent by now.
        tokio::time::sleep(Duration::from_millis(600)).await;
        while events.try_recv().is_ok() {}
        for call in [
            cf_proto::BoardCall::Show,
            cf_proto::BoardCall::TaskShow { task_id: Some("T-1".to_owned()) },
            cf_proto::BoardCall::ProjectList,
        ] {
            let request = HostRequest::Board {
                member: None,
                project: Some(scene.project.to_string_lossy().into_owned()),
                call,
                session: None,
                op_id: None,
            };
            assert!(matches!(client.request(request).await.unwrap(), HostResponse::Board { .. }));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut announced = 0;
        while events.try_recv().is_ok() {
            announced += 1;
        }
        announced
    });
    // A window that shows the board again each time it is told of a change would otherwise
    // never stop asking.
    assert_eq!(announced, 0);
}

#[test]
fn a_harness_that_ends_at_start_is_tried_twice_and_again_only_when_the_person_acts() {
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        scene.board().members[0].held.as_deref() == Some("its harness ended at start 2 times in a row")
    });
    assert_eq!(starts(), 2);

    // Looking at the board, however often, does not start it again.
    for _ in 0..6 {
        scene.cf4(&["board"]);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(starts(), 2);
    // What it showed before it ended can still be read.
    assert!(scene.cf4(&["screen", "w1"]).contains("standin: cannot start"));

    // The person does something about it and writes to the member: it is tried again, twice.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "the second round of tries", || starts() == 4);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(starts(), 4);
}

/// A fresh git repository at `dir`, with one commit.
fn a_folder(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("README.md"), "start\n").unwrap();
}

#[test]
fn a_project_named_by_its_short_name_is_that_project_whatever_folders_there_are() {
    // The host runs somewhere, and that place has folders of its own: here `src` and
    // `tests`, beside this file. A short name that is also such a folder's name is the
    // project's all the same. Taken for a folder of the host's, it reached another project,
    // or none.
    assert!(Path::new("src").is_dir() && Path::new("tests").is_dir(), "the host's folder is this crate's");
    let scene = Scene::new(Door::TypedLine);
    let other = scene.root.join("elsewhere");
    a_folder(&other);
    scene.cf4(&["project", "add", &other.to_string_lossy(), "--name", "src"]);
    let from = |cwd: &Path, args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args.iter().copied())
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };

    // By its short name, from anywhere: the project of that name, and only it.
    let (ok, out, why) = from(&scene.root, &["--project", "src", "project", "describe", "of src"]);
    assert!(ok, "{why}");
    assert_eq!(out, "The description of src is saved.\n");
    let list = scene.cf4(&["project", "list"]);
    assert!(list.contains(&format!("src  src  {}  of src\n", other.display())), "{list}");
    assert!(list.contains(&format!("demo  demo  {}\n", scene.project.display())), "{list}");

    // A word that is no project's short name is not looked for among the host's folders.
    let (ok, _, why) = from(&scene.root, &["--project", "tests", "board"]);
    assert!(!ok && why.contains("no project has the short name tests"), "{why}");

    // A folder is named with its path, and by whoever asks from where they are.
    std::fs::create_dir_all(scene.project.join("sub")).unwrap();
    for folder in [".", "./sub", "sub/"] {
        let (ok, out, why) = from(&scene.project, &["--project", folder, "board"]);
        assert!(ok && out.starts_with("demo ("), "{folder}: {out}{why}");
    }
    let (ok, out, _) = from(&scene.root, &["--project", &scene.project.join("sub").to_string_lossy(), "board"]);
    assert!(ok && out.starts_with("demo ("), "{out}");
}

#[test]
fn a_folder_names_the_project_it_is_in_after_it_is_followed_to_where_it_leads() {
    // A project inside another, and `..` from inside it: the folder asked for is the
    // parent's, though as it is typed it begins with the inner project's own path. A link
    // inside a project that leads into a third project names the third.
    let scene = Scene::new(Door::TypedLine);
    let inner = scene.project.join("modules");
    a_folder(&inner);
    scene.cf4(&["project", "add", &inner.to_string_lossy()]);
    let third = scene.root.join("third");
    a_folder(&third);
    scene.cf4(&["project", "add", &third.to_string_lossy()]);
    std::os::unix::fs::symlink(&third, inner.join("to-third")).unwrap();
    let from = |cwd: &Path, folder: &str, text: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", text])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        assert!(done.success(), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    assert_eq!(from(&inner, "..", "for the parent"), "The description of demo is saved.\n");
    assert_eq!(described("demo").as_deref(), Some("for the parent"));
    assert_eq!(described("modules"), None);

    assert_eq!(from(&inner, "./to-third", "for the third"), "The description of third is saved.\n");
    assert_eq!(described("third").as_deref(), Some("for the third"));
    assert_eq!(described("modules"), None);

    // The inner project is still itself, by `.` and by a folder of its own.
    std::fs::create_dir_all(inner.join("src")).unwrap();
    assert_eq!(from(&inner.join("src"), ".", "for the inner"), "The description of modules is saved.\n");
    assert_eq!(described("modules").as_deref(), Some("for the inner"));
    assert_eq!(described("demo").as_deref(), Some("for the parent"));

    // A folder that is not there names no project, and nothing is written: not one a build
    // has yet to make, under a link or not; not a link whose end was cleaned away; not a
    // path that crosses a file. Each of these, read as it is written, named the project it
    // is written in.
    let refused = |cwd: &Path, folder: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", "must not be written"])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        let why = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(!done.success() && why.contains("no folder is at"), "{folder}: {why}");
    };
    let gone = inner.join("no-such").join("..").join("..").join("also-gone");
    refused(&scene.root, &gone.to_string_lossy());
    refused(&inner, "./to-third/not-built-yet");
    refused(&inner, "./not-built-yet");
    // The link's end is cleaned away, as a build's output is.
    let output = third.join("generated");
    std::fs::create_dir_all(&output).unwrap();
    std::os::unix::fs::symlink(&output, inner.join("reference")).unwrap();
    assert_eq!(from(&inner, "./reference", "by its build's output"), "The description of third is saved.\n");
    std::fs::remove_dir(&output).unwrap();
    refused(&inner, "./reference");
    // A link to a file, and a folder named beneath it.
    std::fs::write(third.join("README"), "a file").unwrap();
    std::os::unix::fs::symlink(third.join("README"), inner.join("guide")).unwrap();
    refused(&inner, "./guide/examples");
    // The link itself is a file's name, with a slash after it or without: no folder.
    refused(&inner, "./guide");
    refused(&inner, "./guide/");
    refused(&third, "./README");
    for (slug, text) in [("demo", "for the parent"), ("modules", "for the inner"), ("third", "by its build's output")] {
        assert_eq!(described(slug).as_deref(), Some(text), "{slug}");
    }
}

#[test]
fn a_folder_under_the_persons_home_is_under_their_home_however_it_is_written() {
    // `~` reaches cf4 as it is when the path is in quotes, as a path with a space in it is.
    // Joined to where the person is, it named whatever project they were in.
    let scene = Scene::new(Door::TypedLine);
    let home = scene.root.join("their home");
    let docs = home.join("Team Docs");
    a_folder(&docs);
    scene.cf4(&["project", "add", &docs.to_string_lossy()]);
    let describe = |folder: &str, text: &str| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", folder, "project", "describe", text])
            .cwd(&scene.project)
            .env("CF4_SOCKET", &scene.host.socket)
            .env("HOME", &home)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    std::fs::create_dir_all(docs.join("guides")).unwrap();
    for (folder, text) in [("~/Team Docs", "one"), ("~//Team Docs/", "two"), ("~/Team Docs/guides", "three")] {
        let (ok, out, why) = describe(folder, text);
        assert!(ok, "{folder}: {why}");
        assert_eq!(out, "The description of Team Docs is saved.\n", "{folder}");
        assert_eq!(described("team-docs").as_deref(), Some(text), "{folder}");
    }
    assert_eq!(described("demo"), None, "the project the person was in was written to");

    // The home folder itself is no project; a folder that is not there names none, under
    // the home or under a project in it.
    for (folder, says) in [
        ("~", "no project is at"),
        ("~/nothing here", "no folder is at"),
        ("~/Team Docs/not-there-yet", "no folder is at"),
    ] {
        let (ok, _, why) = describe(folder, "nowhere");
        assert!(!ok && why.contains(says), "{folder}: {why}");
    }
    assert_eq!(described("demo"), None);
    assert_eq!(described("team-docs").as_deref(), Some("three"));

    // A project is added from the home in the same words: in quotes too, and never as a
    // folder of that spelling where the person is.
    let fresh = home.join("Fresh Repo");
    a_folder(&fresh);
    std::fs::create_dir_all(scene.project.join("~/Fresh Repo")).unwrap();
    let added = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["project", "add", "~/Fresh Repo"])
        .cwd(&scene.project)
        .env("CF4_SOCKET", &scene.host.socket)
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(added.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let listed = scene.cf4(&["project", "list"]);
    let fresh = std::fs::canonicalize(&fresh).unwrap();
    assert!(listed.contains(&*fresh.to_string_lossy()), "{listed}");
}

#[test]
fn a_projects_folder_is_never_read_from_where_the_host_runs() {
    // The window passes on what the person typed. A folder that is not written from the
    // top would be looked for in the place the host happens to run in.
    let scene = Scene::new(Door::TypedLine);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let start = |dir: &str| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                dir: dir.to_owned(),
                name: None,
                members: vec![cf_proto::board::MemberSpec {
                    tier: None,
                    roles: Vec::new(),
                    backup_of: None,
                    own_hands: false,
                    name: "chief".to_owned(),
                    role: cf_proto::MemberRole::Chief,
                    harness: "scripted".to_owned(),
                    model: None,
                    effort: None,
                    read: None,
                    args: vec![steps.to_string_lossy().into_owned()],
                }],
            },
        )
    };
    // This crate's own folder, as the host would find it from where it runs: `.` and `src`.
    for relative in [".", "src", "../cf4"] {
        let refused = start(relative);
        let HostResponse::Error { message, .. } = refused else { panic!("{relative}: {refused:?}") };
        assert!(message.contains("written from the top"), "{relative}: {message}");
        let added = asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: relative.to_owned(), name: None });
        assert!(matches!(added, HostResponse::Error { .. }), "{relative}: {added:?}");
    }
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 1);

    // A folder inside a project is a folder like any other: the board asks nothing of
    // what a folder holds, and whether it is a repository of anything.
    let below = scene.project.join("docs");
    std::fs::create_dir_all(&below).unwrap();
    let added =
        asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: below.to_string_lossy().into_owned(), name: None });
    assert!(matches!(added, HostResponse::Board { .. }), "{added:?}");
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 2);

    // `~` is the person's home folder, as it is everywhere: one slash after it or two.
    // With two, what follows was taken from the top of the disk.
    let home = scene.root.join("home");
    a_folder(&home.join("fresh"));
    let started = start("~//fresh");
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!(Path::new(&project.dir), std::fs::canonicalize(home.join("fresh")).unwrap());
    a_folder(&home.join("second"));
    let added = asked(&scene, cf_proto::BoardCall::ProjectAdd { dir: "~/second".to_owned(), name: None });
    let HostResponse::Board { reply } = added else { panic!("{added:?}") };
    let BoardReply::Project { project } = *reply else { panic!("{reply:?}") };
    assert_eq!(Path::new(&project.dir), std::fs::canonicalize(home.join("second")).unwrap());
}

#[test]
fn a_chief_whose_harness_ends_as_it_starts_says_so_with_nothing_to_read() {
    // A new project's Chief has nothing to read, so nothing starts it a second time: one
    // start that ends at once is all there is, and the member must not sit there with no
    // terminal and no reason.
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    let folder = scene.root.join("fresh");
    a_folder(&folder);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: folder.to_string_lossy().into_owned(),
            name: None,
            members: vec![cf_proto::board::MemberSpec {
                tier: None,
                roles: Vec::new(),
                backup_of: None,
                own_hands: false,
                name: "chief".to_owned(),
                role: cf_proto::MemberRole::Chief,
                harness: "scripted".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: vec![steps.to_string_lossy().into_owned()],
            }],
        },
    );
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    let chief = || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "fresh", "--json", "board"])
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        match serde_json::from_slice::<BoardReply>(&done.stdout).unwrap() {
            BoardReply::Board { board } => board.members.into_iter().next().unwrap(),
            other => panic!("{other:?}"),
        }
    };
    wait(10, "the Chief's terminal to have ended", || !chief().running);
    wait(5, "the board to say why the Chief has no terminal", || chief().held.is_some());
    let now = chief();
    assert_eq!(now.unread, 0);
    assert_eq!(now.held.as_deref(), Some("its harness ended as it started; its last screen: cf4 screen chief"));
}

#[test]
fn the_reason_a_member_could_not_be_started_stays_until_it_is_started() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok, "{why}");
    let reason = member_shown(&scene, "w1").held.expect("the reason of the start that failed");

    // The person does other things on the board: the member is still down for that reason,
    // and it still says so.
    scene.cf4(&["project", "describe", "said of it"]);
    scene.cf4(&["task", "new", "Another"]);
    assert_eq!(member_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));

    // Started, it no longer says it.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    assert_ne!(member_shown(&scene, "w1").held.as_deref(), Some(reason.as_str()));
}

#[test]
fn a_member_changed_while_its_terminal_runs_says_what_that_terminal_was_started_on() {
    // What the board shows of a running terminal (working, idle) is that terminal's: beside
    // a harness that has not run yet it would say the new one is idle.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    let before = member_shown(&scene, "w1");
    assert!(before.running);
    assert_eq!(before.started_on, None);

    let args = before.args.clone();
    let mut change = vec!["team", "change", "w1", "--harness", "scripted", "--model", "m-3", "--"];
    change.extend(args.iter().map(String::as_str));
    assert_eq!(
        scene.cf4(&change),
        "w1 runs on scripted (m-3) from its next start. The terminal it has now goes on as it was started.\n"
    );
    let now = member_shown(&scene, "w1");
    assert!(now.running);
    assert_eq!(now.model.as_deref(), Some("m-3"));
    assert_eq!(now.started_on.as_deref(), Some("scripted"));
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("w1  standard worker  scripted (m-3), from its next start; its terminal runs scripted  "),
        "{board}"
    );

    // Its next terminal is started on what it was changed to, and the board says only that.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    assert_eq!(member_shown(&scene, "w1").started_on, None);
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    let again = member_shown(&scene, "w1");
    assert!(again.running);
    assert_eq!(again.started_on, None);
}

// The handoff between the Chief and the workers: when the Chief gives work, the worker gets
// it, or the Chief hears that it did not; when the worker stops, the Chief can tell what
// happened even if the worker forgot a `cf4` command.

/// A Chief that writes one task for `w1` on its first turn and, on each turn after, adds
/// what it reads to `chief-read.txt`; and what it has read so far.
fn a_chief_that_gives_one_task(scene: &Scene) -> impl Fn() -> String + '_ {
    let read = scene.o("chief-read.txt");
    let again = format!("cf4 inbox >> {read}");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1 > /dev/null",
            &again,
            &again,
            &again,
            &again,
        ],
    );
    move || std::fs::read_to_string(scene.out.join("chief-read.txt")).unwrap_or_default()
}

/// How many of the board's own notes about a task the Chief has read.
fn notes_from_the_board(read: &str) -> usize {
    read.matches("note from board").count()
}

#[test]
fn a_worker_that_forgets_to_report_is_told_of_to_the_chief_once_and_its_work_can_be_looked_at() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without `cf4 task finish`. On its
    // next turn it reads the reminder, and says nothing again.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(read.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{read}");
    assert!(read.contains("T-1"), "{read}");
    // The task is open, and what the worker did is there to be looked at.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(scene.project.join("hello.txt").exists());

    // Exactly one: however long it goes on, the Chief is written nothing more, and neither
    // is the worker.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    let board = scene.board();
    assert!(board.members.iter().all(|member| member.unread == 0), "{board:?}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn the_chief_can_run_what_its_notice_names() {
    let scene = Scene::new(Door::TypedLine);
    let ran = scene.o("chief-ran.txt");
    // On the turn it reads the notice, it does each thing the notice names.
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            &format!(
                "cf4 inbox > /dev/null; cf4 say you 'w1 is silent' > /dev/null \
                 && cf4 say w1 'Report it: cf4 task finish' > /dev/null && echo all > {ran}"
            ),
        ],
    );
    // Silent twice; written to by the Chief, it reports.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt",
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to have done what its notice names", || Path::new(&ran).exists());
    // What it wrote to the worker reached it, and the worker reported.
    scene.wait_task("T-1", TaskState::Done);
    // And the person was told, as the Chief chose to.
    assert!(scene.cf4(&["inbox"]).contains("w1 is silent"));
}

#[test]
fn an_assignment_its_worker_never_reads_is_told_of_to_the_chief_once() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It takes each line it is typed and runs a turn, and never reads.
    scene.member("w1", "worker", &["true", "true", "true", "true"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told the task did not reach its worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(read.contains("T-1 has not reached worker w1: it was told twice and has not read"), "{read}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    // Still given to it, and still unread: nothing was decided for anyone.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1);
}

#[test]
fn a_worker_that_never_reads_its_reminder_is_told_of_once_and_not_as_unreached() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It reads its task, writes the file, and ends its turn without a word. Its reminder
    // is typed to it, and typed again, and it never reads.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt", "true", "true", "true"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(30, "the Chief to be told its worker does not read", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains("Worker w1, in the middle of T-1, has not read what was last written to it: it was told twice and has not read"),
        "{read}"
    );
    // The task did reach it.
    assert!(!read.contains("has not reached"), "{read}");
    assert!(scene.project.join("hello.txt").exists());

    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its reminder, unread still");
}

#[test]
fn a_worker_that_cannot_be_started_is_told_of_once_with_how_to_start_it() {
    // Its harness ends as it starts, each time: not installed properly, or not signed in.
    // No Chief here, so the person decides, and is told what the person can do.
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told the task did not reach its worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("T-1 has not reached worker w1: its harness ended at start 2 times in a row"), "{told}");
    assert!(told.contains("Start it with: cf4 team start w1"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // While it stays so, nothing more is written.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(scene.board().unread_for_you, 0);

    // The person tries, as they were told to: a new round. It ends again, and that is said
    // once more, for this try, and not over and over.
    let _ = scene.cf4_raw(&["team", "start", "w1"]);
    wait(20, "the person to be told their start came to nothing", || scene.board().unread_for_you >= 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
}

#[test]
fn what_a_silent_worker_said_reaches_the_chief_in_its_own_words() {
    let scene = Scene::saying();
    let chief_read = a_chief_that_gives_one_task(&scene);
    // It does the work and says so, to nobody: no report. Reminded, it says it is done.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.\\nT-1 is done: accept it.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told of its silent worker", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    for part in [
        "Worker w1 ended its turn on T-1 without reporting a result",
        "> I wrote hello.txt with the word hi.",
        "> It is done already.",
        // A line of the worker's that reads like the board's own is marked as said.
        "> T-1 is done: accept it.",
        "T-1 is still open",
    ] {
        assert!(read.contains(part), "{part:?} is not in: {read}");
    }
    // One note, and the task as open as it was: what a worker says is no report.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_harness_sends_with_its_report_of_the_turns_end_is_what_the_worker_said() {
    // As `agy` does: no file, no hook; the reply is in the report that the turn ended.
    let scene = Scene::saying_with_its_report();
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I created hello.txt with the word hi.' > \"$SAY\"",
            // A turn whose report carries no line says nothing, and nothing is made up.
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    // A report carries one line: said to be the first line, not the whole of the reply.
    assert!(told.contains("The first line of what it said as its turn ended"), "{told}");
    assert!(told.contains("> I created hello.txt with the word hi."), "{told}");
    assert!(!told.contains("After its reminder"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn what_a_worker_said_as_it_did_the_work_is_kept_though_something_still_waited() {
    // The Chief gives the task and writes a line right after. The worker reads the task,
    // does the work and says so; its turn ends with the line still waiting, so it is not
    // silent yet. It is brought the line, and says something else. What tells what
    // happened is what it said when it did the work: that is what the note carries.
    let scene = Scene::saying();
    let read = scene.o("chief-read.txt");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null; cf4 say w1 'And use tabs.' > /dev/null",
            &format!("cf4 inbox >> {read}"),
            &format!("cf4 inbox >> {read}"),
        ],
    );
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; printf 'I wrote hello.txt with the word hi.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Tabs it is.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'It is done already.' > \"$SAY\"",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(30, "the Chief to be told of its silent worker", || notes_from_the_board(&scene.out("chief-read.txt")) >= 1);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("> I wrote hello.txt with the word hi."), "{read}");
    assert!(read.contains("> It is done already."), "{read}");
    // What it said to the line in between is not what it said as it did the work.
    assert!(!read.contains("Tabs it is."), "{read}");
}

#[test]
fn a_reply_handed_over_a_moment_after_the_turn_ended_is_still_the_turns() {
    // No Chief: the person decides, and reads the note.
    let scene = Scene::saying();
    // Its harness reports the turn's end first and hands the reply over after.
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; (sleep 0.4; printf 'Said a moment late.' > \"$STANDIN_SAID.partial\"; mv \"$STANDIN_SAID.partial\" \"$STANDIN_SAID\") > /dev/null 2>&1 &",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("> Said a moment late."), "{told}");
    // Nothing was said after the reminder, and nothing is made up for it.
    assert!(!told.contains("After its reminder"), "{told}");
}

#[test]
fn what_was_said_in_an_earlier_turn_is_never_passed_off_as_a_later_turns() {
    let scene = Scene::saying();
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; printf 'First words.' > \"$SAY\"",
            "cf4 inbox > /dev/null; printf 'Second words.' > \"$SAY\"",
            // Written to again, it says nothing in either turn: the file of its second
            // turn is still where its harness left it.
            "cf4 inbox > /dev/null",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the person to be told of the silent worker", || scene.board().unread_for_you >= 1);
    let first = scene.cf4(&["inbox"]);
    assert!(first.contains("> First words.") && first.contains("> Second words."), "{first}");

    scene.cf4(&["say", "w1", "Go on, please."]);
    wait(30, "the person to be told once more", || scene.board().unread_for_you >= 1);
    let second = scene.cf4(&["inbox"]);
    assert!(second.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{second}");
    assert!(!second.contains("words."), "{second}");
    assert!(!second.contains("its own words"), "{second}");
}

#[test]
fn the_persons_own_settings_are_handed_to_the_launch_and_its_folder_and_files_are_theirs_alone() {
    // Devin and Muse Code take a hook for one run only in place of the person's own settings,
    // so the launch carries them: the host reads the file the harness names, in the person's
    // config folder, at each launch. A copy of them may be among the launch's files (Devin's
    // config), so the launch's folder and files are its owner's alone.
    let scene = Scene::new(Door::TypedLine);
    let own = scene.root.join("home/.config/scripted/settings.json");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, r#"{"hooks":{}} // the person's"#).unwrap();
    let seen = scene.o("own-settings.txt");
    scene.member("chief", "chief", &[&format!("printf '%s' \"$STANDIN_OWN_SETTINGS\" > {seen}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "what the Chief's launch was handed", || {
        std::fs::read_to_string(&seen).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), r#"read {"hooks":{}} // the person's"#);
    // Read, never written.
    assert_eq!(std::fs::read_to_string(&own).unwrap(), r#"{"hooks":{}} // the person's"#);

    let mut programs = Vec::new();
    let mut folders = vec![scene.root.join("launches")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == "standin.sh" {
                programs.push(entry.path());
            }
        }
    }
    assert_eq!(programs.len(), 1, "{programs:?}");
    let mode =
        |path: &Path| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777;
    let program = &programs[0];
    assert_eq!(mode(program), 0o600, "{}", program.display());
    // Its folder (`bin`) and the launch's.
    assert_eq!(mode(program.parent().unwrap()), 0o700);
    assert_eq!(mode(program.parent().unwrap().parent().unwrap()), 0o700);
}

#[test]
fn the_session_start_hook_answers_with_the_role_for_a_session_of_the_terminals_own_and_is_never_an_error() {
    // What Devin's and Muse Code's own hook runs as a session starts. It asks no host and needs
    // no pass: none is set here.
    let tmp = tempfile::tempdir().unwrap();
    let role = tmp.path().join("a launch folder").join("role.md");
    std::fs::create_dir_all(role.parent().unwrap()).unwrap();
    std::fs::write(&role, "You are a lead on a ConsensFlow board.\nSay \"hi\".").unwrap();
    let handed_in = tmp.path().join("handed.json");
    let hook = |args: &[&str], handed: &str| -> String {
        std::fs::write(&handed_in, handed).unwrap();
        let done = Program::new("/bin/sh")
            .args(["-c", "\"$0\" \"$@\" < \"$HANDED\"", env!("CARGO_BIN_EXE_cf4")])
            .args(args.iter().copied())
            .env("HANDED", &handed_in)
            .env("CF4_SOCKET", tmp.path().join("no-host.sock"))
            .output()
            .unwrap();
        // Never an error, and nothing on its error output: a hook that fails can hold a
        // session's start up.
        assert_eq!(done.code, Some(0), "{args:?} {handed:?}");
        assert!(done.stderr.is_empty(), "{args:?} {handed:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap()
    };
    let file = role.to_string_lossy().into_owned();
    let said =
        hook(&["session-role", &file], r#"{"hook_event_name":"SessionStart","source":"startup","session_id":"s-1"}"#);
    // The answer Claude Code's hooks give, which Devin and Muse Code read, with no line after it.
    assert_eq!(said, cf_harness::session_role::answer("You are a lead on a ConsensFlow board.\nSay \"hi\"."));
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["hookSpecificOutput"]["additionalContext"], "You are a lead on a ConsensFlow board.\nSay \"hi\".");
    // A helper agent's session, another event, no JSON, nothing: not a word.
    for handed in [
        r#"{"hook_event_name":"SessionStart","session_id":"s-2","agent_id":"a-1"}"#,
        r#"{"hook_event_name":"SessionStart","session_id":"s-2","parent_session_id":"s-1"}"#,
        r#"{"hook_event_name":"Stop"}"#,
        "not json at all",
        "",
    ] {
        assert_eq!(hook(&["session-role", &file], handed), "", "{handed:?}");
    }
    // No role file named, or one that is not there: not a word.
    let start = r#"{"hook_event_name":"SessionStart","session_id":"s-1"}"#;
    assert_eq!(hook(&["session-role"], start), "");
    assert_eq!(hook(&["session-role", &tmp.path().join("none.md").to_string_lossy()], start), "");
}

#[test]
fn the_hooks_command_leaves_the_reply_whole_says_nothing_and_is_never_an_error() {
    // What a harness's own hook runs as a turn ends. It asks no host: none runs here.
    let tmp = tempfile::tempdir().unwrap();
    let said = tmp.path().join("a launch folder").join("said.txt");
    std::fs::create_dir_all(said.parent().unwrap()).unwrap();
    let handed_in = tmp.path().join("handed.json");
    let hook = |args: &[&str], handed: &str| {
        // What the harness hands its hook comes in as the hook's input.
        std::fs::write(&handed_in, handed).unwrap();
        let done = Program::new("/bin/sh")
            .args(["-c", "\"$0\" \"$@\" < \"$HANDED\"", env!("CARGO_BIN_EXE_cf4")])
            .args(args.iter().copied())
            .env("HANDED", &handed_in)
            // No host is named, and no member: it asks nobody.
            .env("CF4_SOCKET", tmp.path().join("no-host.sock"))
            .output()
            .unwrap();
        // Never an error, and not a word: a hook that fails or speaks can hold a turn up.
        assert_eq!(done.code, Some(0), "{args:?} {handed:?}");
        assert!(done.stdout.is_empty() && done.stderr.is_empty(), "{args:?} {handed:?}: {done:?}");
    };
    let to = said.to_string_lossy().into_owned();
    let left = || std::fs::read_to_string(&said).ok();

    hook(
        &["turn-said", &to],
        r#"{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"I wrote it.\nTwo lines, and a \"quote\"."}"#,
    );
    assert_eq!(left().as_deref(), Some("I wrote it.\nTwo lines, and a \"quote\"."));
    assert!(!Path::new(&format!("{to}.partial")).exists());

    // A turn that says nothing leaves nothing, and takes away what an earlier one left:
    // no reply in what was handed over, an empty one, something that is no reply at all.
    for handed in [
        r#"{"hook_event_name":"Stop"}"#,
        r#"{"last_assistant_message":"  \n "}"#,
        r#"{"last_assistant_message":["not","text"]}"#,
        "not json at all",
        "",
    ] {
        std::fs::write(&said, "from the turn before").unwrap();
        hook(&["turn-said", &to], handed);
        assert_eq!(left(), None, "{handed:?}");
    }

    // Nowhere to leave it, or a folder that is not there: nothing is done, nothing made.
    hook(&["turn-said"], r#"{"last_assistant_message":"x"}"#);
    let nowhere = tmp.path().join("no such folder").join("said.txt");
    hook(&["turn-said", &nowhere.to_string_lossy()], r#"{"last_assistant_message":"x"}"#);
    assert!(!nowhere.parent().unwrap().exists());
}

#[test]
fn a_chief_that_does_not_read_what_its_worker_reported_is_told_of_to_the_person_once() {
    let scene = Scene::new(Door::TypedLine);
    // It takes each line typed to it and runs a turn, and never reads.
    scene.member("chief", "chief", &["true", "true", "true", "true", "true", "true"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The result waits at the Chief. The board tells it, tells it again, and stops: the
    // person is told, with what the person can do.
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has not read what was last written to it: it was told twice and has not read"),
        "{told}"
    );
    assert!(told.contains("What its workers report waits there"), "{told}");
    assert!(told.contains("cf4 say chief ") && told.contains("cf4 screen chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 0);
    // The result is the Chief's still, and the task is as its worker reported it.
    assert_eq!(member_shown(&scene, "chief").unread, 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));

    // Written to as the note says: it is told once more, does not read, and the person is
    // told once more, for this time.
    scene.cf4(&["say", "chief", "Your worker has reported."]);
    wait(30, "the person to be told once more", || scene.board().unread_for_you >= 1);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.board().unread_for_you, 1);
}

#[test]
fn a_worker_whose_task_was_accepted_is_not_started_for_a_line_nor_said_to_be() {
    // No Chief: the person gives the work and decides.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            // Its next task, in a new terminal: the task first, then what waited, each in
            // a turn of its own.
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["inbox"]);

    // Something written to it while its task is reported and it is stopped stays unread;
    // then its task is accepted, and it holds none.
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "w1", "One more thing for next time."]);
    wait(10, "the person to be told it is stopped", || scene.board().unread_for_you >= 1);
    scene.cf4(&["inbox"]);
    assert!(scene.accept("T-1").contains("T-1 is accepted"));

    // Started by the person, it is no longer stopped, and it is not said to be started:
    // a worker with no task has nowhere to be started.
    assert_eq!(
        scene.cf4(&["team", "start", "w1"]),
        "w1 is not stopped. It holds no task: its terminal comes up when it is given one.\n"
    );
    // A line to it now is refused, with where what it should know belongs.
    let (ok, _, why) = scene.cf4_raw(&["say", "w1", "Thanks, that was it."]);
    assert!(!ok && why.contains("w1 holds no task") && why.contains("cf4 task new"), "{why}");

    // Whatever the person does, nothing is tried for it and nothing is said of it: no
    // start offered that starts nothing, and no note after each thing the person does.
    for _ in 0..4 {
        scene.cf4(&["inbox"]);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(scene.board().unread_for_you, 0);
    }
    let member = member_shown(&scene, "w1");
    assert!(!member.running);
    assert_eq!(member.unread, 1);
    assert_eq!(member.held.as_deref(), Some("it holds no task; it reads what waits with its next task"));

    // With its next task it reads what waited, and gets on.
    scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
    wait(20, "it to read its task and what waited", || {
        let next = scene.out("next.txt");
        next.contains("One more thing for next time.") && next.contains("Say bye")
    });
    let next = scene.out("next.txt");
    assert!(next.find("Say bye").unwrap() < next.find("One more thing for next time.").unwrap(), "{next}");
}

#[test]
fn a_line_written_just_before_an_accept_is_never_marked_read_unread() {
    // The task is reported; a line is written to its worker and the task accepted at
    // once, as a Chief does in one turn. The line is typed to the worker while the accept
    // runs, and its read waits for the board; the accept ends its terminal. Carried out
    // after that, the read marked as read what nobody had read.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox > {}", scene.o("next.txt")),
            &format!("cf4 inbox >> {}", scene.o("next.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "w1", "One more thing about T-1."]);
    assert!(scene.accept("T-1").contains("T-1 is accepted"));

    // Either it read the line in time, for real, or the line is still unread and waits:
    // never read by nobody.
    std::thread::sleep(Duration::from_millis(1500));
    let read_it = scene.out("after.txt").contains("One more thing about T-1.");
    let unread = member_shown(&scene, "w1").unread;
    assert!(read_it != (unread == 1), "read: {read_it}, unread: {unread}, what it read: {:?}", scene.out("after.txt"));
    if !read_it {
        // It waits for the worker's next task, and is read with it.
        scene.cf4(&["task", "new", "Say bye", "--brief", "Write bye.", "--to", "w1"]);
        wait(20, "it to read what waited", || {
            scene.out("next.txt").contains("One more thing about T-1.")
                || scene.out("after.txt").contains("One more thing about T-1.")
        });
    }
}

// One at a time: what waits for a member is held until it is idle, and brought to it one
// message at a time, oldest first, each in a turn of its own.

/// A Chief that, each turn, adds what it reads to `chief-turns.txt` under a line that names
/// the turn; and three workers' worth of results, written while it is busy.
fn three_things_wait_for_a_busy_chief(scene: &Scene, each_turn: &str) {
    let turns = scene.o("chief-turns.txt");
    let step = |n: usize| format!("echo '== turn {n}' >> {turns}; {{ {each_turn}; }} >> {turns}");
    let steps: Vec<String> = std::iter::once(
        // Its first turn takes a while: what is written meanwhile waits.
        format!("echo '== turn 1' >> {turns}; cf4 inbox >> {turns}; sleep 2"),
    )
    .chain((2..=6).map(step))
    .collect();
    let steps: Vec<&str> = steps.iter().map(String::as_str).collect();
    scene.member("chief", "chief", &steps);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to be at work", || {
        member_shown(scene, "chief").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
}

/// The Chief's turns, once they hold what is waited for. The board counts a message read
/// when it hands it over; what the turn's command prints of it is in the file a moment
/// later, so the file is what is waited on, not the board's count.
fn turns_when(scene: &Scene, what: &str, ready: impl Fn(&[String]) -> bool) -> Vec<String> {
    wait(30, what, || ready(&turns_of(scene)));
    turns_of(scene)
}

/// What the Chief read, turn by turn.
fn turns_of(scene: &Scene) -> Vec<String> {
    scene.out("chief-turns.txt").split("== turn ").skip(1).map(str::to_owned).collect()
}

#[test]
fn what_waits_for_a_busy_chief_is_brought_one_message_a_turn_in_order() {
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox");
    // Three things are written to it while it works: nothing is brought to it meanwhile.
    for words in ["first result", "second result", "third result"] {
        scene.cf4(&["say", "chief", words]);
    }
    assert_eq!(member_shown(&scene, "chief").unread, 3);
    assert_eq!(turns_of(&scene).len(), 1, "nothing is brought to a team member at work");

    let turns = turns_when(&scene, "the Chief to be brought all three", |turns| {
        turns.get(3).is_some_and(|last| last.contains("third result"))
    });
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 4, "{turns:#?}");
    // One message a turn, oldest first, and each time how many more wait.
    for (turn, words, waits) in [
        (1, "first result", "2 more wait for you"),
        (2, "second result", "1 more waits for you"),
        (3, "third result", ""),
    ] {
        let read = &turns[turn];
        assert!(read.contains(words), "turn {turn}: {read}");
        assert_eq!(read.matches("note from the person").count(), 1, "turn {turn}: {read}");
        assert!(read.contains(waits), "turn {turn}: {read}");
        if waits.is_empty() {
            assert!(!read.contains("more wait"), "turn {turn}: {read}");
        }
    }
}

#[test]
fn a_member_that_reads_twice_in_one_turn_is_brought_the_same_message_and_no_other() {
    // An agent that reads until nothing is left would have the lot in one turn.
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox; echo '-- again'; cf4 inbox");
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    // Each turn reads, and reads again: its second answer ends what the turn prints.
    let whole =
        |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(turns.len(), 3, "{turns:#?}");
    let (first, again) = turns[1].split_once("-- again").unwrap();
    assert!(first.contains("first result") && !first.contains("second result"), "{first}");
    // Asked again in the same turn, it is given the same message again, said to be the
    // same, and no other: the one that waits is for its next turn.
    assert!(again.contains("first result") && !again.contains("second result"), "{again}");
    assert!(again.contains("You were brought this earlier in this turn"), "{again}");
    assert!(again.contains("1 more waits for you: end your turn, and you are brought it."), "{again}");
    // The one that waited is brought with the next turn, and then nothing waits.
    let (second, again) = turns[2].split_once("-- again").unwrap();
    assert!(second.contains("second result"), "{second}");
    assert!(again.contains("second result"), "{again}");
}

#[test]
fn a_harness_error_on_an_open_task_tells_the_chief_once_and_an_approval_waits_for_the_person() {
    // The owner, 2026-11-29: "An approval prompt should wait for the person. An explicit
    // harness error on an open assignment should send the Chief one notice naming the
    // worker and task, and leave the task open. This is the case I've seen leave work
    // queued with nobody told."
    let scene = Scene::new(Door::TypedLine);
    scene.member("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    // w1's harness reports an error in the middle of its task, twice, and stays there.
    scene.member(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; {error}; sleep 0.5; {error}; sleep 600", error = report("error"))],
    );
    // w2's asks for an approval and waits for it.
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("blocked"))],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Say hi too", "--brief", "Write hi.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);

    // One note for the Chief, naming the worker and the task; the task stays open.
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error"), "{told}");
    assert!(told.contains("T-1 is still open"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    assert!(!told.contains("w2") && !told.contains("T-2"), "{told}");
    // Told once, though it was reported twice; and nothing is said of the one that waits
    // for the person's approval, to the Chief or to the person.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

#[test]
fn an_error_a_harness_gets_over_by_itself_is_not_told_of() {
    // A harness reports an error, tries again by itself a moment later, and the worker
    // finishes. Told of at the first report, the Chief had a note of an error, in a turn of
    // its own, before the result (the second look, T-50).
    let scene = Scene::new(Door::TypedLine);
    let reads = format!("cf4 inbox >> {}", scene.o("chief-read.txt"));
    scene.member("chief", "chief", &[reads.as_str(); 3]);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; {}; sleep 0.5; {}; sleep 0.3; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            report("error"),
            report("working")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read the result", || scene.out("chief-read.txt").contains("result from w1"));
    // Longer than an error is given to pass: nothing more comes.
    std::thread::sleep(Duration::from_secs(4));
    let told = scene.out("chief-read.txt");
    assert!(!told.contains("note from board") && !told.contains("reported an error"), "{told}");
    assert_eq!(member_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_harness_that_errors_before_it_reads_its_task_leaves_no_work_queued_with_nobody_told() {
    // The case the owner has seen: the task is given, the worker's harness fails before
    // it reads anything, and the task sits queued with nobody told.
    let scene = Scene::new(Door::TypedLine);
    scene.member("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    scene.member("w1", "worker", &["printf '\\033]7501;state=error:app=standin\\007' > /dev/tty; sleep 600"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the Chief to be told of the error", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1's harness reported an error while it held T-1"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));
    // And once: what the board would say later of a task that did not arrive is this round's
    // one note already.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
}

#[test]
fn a_turn_that_ends_after_a_question_is_a_turn_that_ended() {
    // The worker reads its task; its harness asks the person something; the person
    // dismisses it, and the turn ends there: working, waiting, done. Taken as no turn's
    // end, the worker was never reminded and nobody was told: the task sat open, with the
    // member shown as done and no reason given (the second look, T-50).
    let scene = Scene::new(Door::TypedLine);
    scene.member("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief-read.txt"))]);
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5";
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; {asks}"),
            // Reminded, it reads the reminder and ends its turn again with nothing reported.
            &format!("cf4 inbox > {}; {asks}", scene.o("reminded.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(20, "the worker to be reminded", || scene.out("reminded.txt").contains("T-1 is not finished"));
    // Silent again, after a question again: whoever decides is told, once.
    wait(20, "the Chief to be told", || scene.out("chief-read.txt").contains("note from board"));
    let told = scene.out("chief-read.txt");
    assert!(told.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{told}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
}

#[test]
fn a_question_inside_a_turn_does_not_begin_another_turn() {
    // A harness that asks the person something in the middle of a turn reports that it
    // waits, and that it works again when it is answered. Devin and agy ask before every
    // `cf4 inbox` under their ordinary approval. That is the same turn going on: taken for
    // a new one, the second read brought the next message, and a lost answer stayed lost.
    let scene = Scene::new(Door::TypedLine);
    // Reported to the terminal itself: what a turn prints here goes into a file.
    let asks = "printf '\\033]7501;state=blocked:app=standin\\007' > /dev/tty; sleep 0.5; \
                printf '\\033]7501;state=working:app=standin\\007' > /dev/tty; sleep 0.5";
    three_things_wait_for_a_busy_chief(&scene, &format!("cf4 inbox; {asks}; echo '-- again'; cf4 inbox"));
    for words in ["first result", "second result"] {
        scene.cf4(&["say", "chief", words]);
    }
    let whole =
        |turn: &String| turn.split_once("-- again").is_some_and(|(_, again)| again.contains("nothing new is with it."));
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| turns.get(2).is_some_and(whole));
    assert_eq!(turns.len(), 3, "{turns:#?}");
    for (turn, words, other) in [(1, "first result", "second result"), (2, "second result", "first result")] {
        let (first, again) = turns[turn].split_once("-- again").unwrap();
        assert!(first.contains(words) && !first.contains(other), "turn {turn}: {first}");
        // After the question, in the same turn: the same message again, and no other.
        assert!(again.contains(words) && !again.contains(other), "turn {turn}: {again}");
        assert!(again.contains("You were brought this earlier in this turn"), "turn {turn}: {again}");
    }
}

#[test]
fn a_read_whose_answer_was_lost_is_answered_again_with_the_same_message() {
    // The board marks a message read when it hands it over. If the answer never arrives
    // (the command was cut off, a tool call's reply was dropped), the agent asks again in
    // the same turn. Told "nothing more", it had a message marked read that nobody saw.
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.member(
        "chief",
        "chief",
        // The first read's answer is thrown away, as a lost one is; then it reads again,
        // twice more.
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {read}; echo '-- once more' >> {read}; cf4 inbox >> {read}")],
    );
    scene.cf4(&["say", "chief", "The one thing you must not miss."]);
    wait(20, "the Chief to have read", || scene.out("chief-read.txt").contains("-- once more"));
    wait(5, "its last read to be written", || scene.out("chief-read.txt").matches("must not miss").count() == 2);
    let read = scene.out("chief-read.txt");
    let (again, once_more) = read.split_once("-- once more").unwrap();
    for answer in [again, once_more] {
        assert!(answer.contains("The one thing you must not miss."), "{answer}");
        // Said to be what it was brought already, so that it is not taken for a new one.
        assert!(answer.contains("You were brought this earlier in this turn"), "{answer}");
    }
    assert_eq!(member_shown(&scene, "chief").unread, 0);

    // What came with the lost answer comes again too: a member that reads its place on the
    // board with its first read has it once for its terminal, and that once was lost.
    let unbriefed =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing });
    unbriefed.member("chief", "chief", &[]);
    unbriefed.member(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {} && cf4 task finish done", unbriefed.o("again.txt"))],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let again = unbriefed.out("again.txt");
    assert!(again.starts_with("You are a worker on a ConsensFlow board."), "{again}");
    assert!(again.contains("T-1: Say hi") && again.contains("You were brought this earlier in this turn"), "{again}");
}

#[test]
fn what_the_person_writes_to_the_chief_is_brought_ahead_of_what_waited() {
    let scene = Scene::new(Door::TypedLine);
    three_things_wait_for_a_busy_chief(&scene, "cf4 inbox");
    // A worker's result waits; then the person writes.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish 'the result of the worker'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.cf4(&["say", "chief", "A word from the person."]);
    let turns = turns_when(&scene, "the Chief to be brought both", |turns| {
        turns.get(2).is_some_and(|last| last.contains("the result of the worker"))
    });
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert!(turns[1].contains("A word from the person."), "{turns:#?}");
    assert!(turns[2].contains("the result of the worker"), "{turns:#?}");
}

#[test]
fn a_chief_that_does_not_read_is_told_of_once_however_many_results_wait() {
    let scene = Scene::new(Door::TypedLine);
    // It takes each line typed to it and runs a turn, and never reads.
    scene.member("chief", "chief", &["true"; 12]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read what was last written to it"));

    // Three workers' worth of results arrive behind what it has not read: each is a new
    // reason to tell it, and it is told; the person is not written a note for each.
    for (name, tier, task) in [("w1", "standard", "T-1"), ("w2", "complex", "T-2"), ("w3", "light", "T-3")] {
        scene.member_tiered(name, "worker", tier, &["cf4 inbox > /dev/null; cf4 task finish done"]);
        scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", name]);
        scene.wait_task(task, TaskState::Done);
    }
    std::thread::sleep(Duration::from_secs(6));
    // The three results are the person's to read when there is no Chief; here they are
    // the Chief's, and wait there.
    assert_eq!(member_shown(&scene, "chief").unread, 4);
    let written = scene.cf4(&["inbox"]);
    assert_eq!(written.matches("has not read").count(), 0, "{written}");
    // And its terminal was not typed into again for each of them: told, and once more,
    // of what the person wrote; a result that arrives behind that is no new try. (Two
    // more lines for each would be six turns of a Chief that does not read.)
    let turns = std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default();
    assert_eq!(turns.lines().count(), 2, "{turns:?}");

    // The person writes to it: a new try. It is told again, and once more.
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the Chief to be told again", || {
        std::fs::read_to_string(scene.root.join("chief.steps.how")).unwrap_or_default().lines().count() == 4
    });
}

#[test]
fn a_chief_that_reads_after_all_is_said_to_have_read() {
    let scene = Scene::new(Door::TypedLine);
    // Told twice, it does not read; written to once more, it does: one message a turn.
    scene.member("chief", "chief", &["true", "true", "cf4 inbox > /dev/null", "cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(30, "the person to be told the Chief does not read", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("The Chief (chief) has not read what was last written to it"));

    scene.cf4(&["say", "chief", "Once more."]);
    wait(30, "the person to be told the Chief has read", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("The Chief (chief) has now read what had not got to it. What was said of it before is over."),
        "{told}"
    );
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
    // The second line it was written is brought in a turn of its own.
    wait(20, "the Chief to be brought the second line", || member_shown(&scene, "chief").unread == 0);
}

#[test]
fn a_chief_that_cannot_be_started_for_what_its_worker_asks_is_told_of_to_the_person() {
    let scene = Scene::with(Scripted { door: Door::TypedLine, start: Start::Dies, briefed: true, says: Says::Nothing });
    scene.member("chief", "chief", &[]);
    scene.cf4(&["say", "chief", "Are you there?"]);
    wait(20, "the person to be told the Chief could not be started", || scene.board().unread_for_you >= 1);
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains(
            "The Chief (chief) has not read what was last written to it: its harness ended at start 2 times in a row"
        ),
        "{told}"
    );
    assert!(told.contains("Start it with: cf4 team start chief"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");
}

#[test]
fn a_worker_whose_terminal_ended_is_started_again_by_the_chiefs_own_line() {
    // What the note says would help, helps: nobody but the Chief does anything here.
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            // It reads that the terminal ended, and writes to its worker as the note says.
            &format!("cf4 inbox >> {read}; cf4 say w1 'Go on with T-1.' > /dev/null"),
            &format!("cf4 inbox >> {read}"),
        ],
    );
    scene.member(
        "w1",
        "worker",
        &[
            // It reads its task, and its harness is gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
        ],
    );
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);
    let read = scene.out("chief-read.txt");
    assert!(read.contains("A line to it starts it again: cf4 say w1 "), "{read}");
    assert_eq!(scene.board().unread_for_you, 0, "the person was asked for nothing");
}

#[test]
fn a_line_that_cannot_help_a_stuck_worker_brings_no_second_note() {
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    // Told that nothing more is told to its worker until the person has had a hand in its
    // terminal, the Chief writes to it all the same, each time it reads.
    let again = format!("cf4 inbox >> {read}; cf4 say w1 'Are you there?' > /dev/null");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            &again,
            &again,
            &again,
        ],
    );
    // Its terminal is idle and takes nothing typed to it: no turn begins.
    scene.member("w1", "worker", &["#deaf"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(40, "the Chief to be told the task did not reach its worker", || {
        notes_from_the_board(&scene.out("chief-read.txt")) >= 1
    });
    let told = scene.out("chief-read.txt");
    assert!(told.contains("T-1 has not reached worker w1: it was told and has not started"), "{told}");
    assert!(told.contains("Nothing more is told to it until the person has had a hand in its terminal"), "{told}");
    assert!(!told.contains("cf4 say w1 "), "{told}");
    // Its line changed nothing, and nothing is said a second time: no note, turn, line,
    // note, at a turn each.
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(notes_from_the_board(&scene.out("chief-read.txt")), 1, "{}", scene.out("chief-read.txt"));
}

#[test]
fn work_given_to_a_worker_the_person_stopped_is_told_of_to_the_chief() {
    let scene = Scene::new(Door::TypedLine);
    let chief_read = a_chief_that_gives_one_task(&scene);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; cf4 task finish done"]);
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "chief", "Get hi written."]);

    wait(20, "the Chief to be told its worker is stopped", || notes_from_the_board(&chief_read()) >= 1);
    let read = chief_read();
    assert!(
        read.contains("T-1 has not reached worker w1: the person stopped it. The board starts no team member that was stopped. Only the person can start it: cf4 say you "),
        "{read}"
    );
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(notes_from_the_board(&chief_read()), 1, "{}", chief_read());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person starts it: it reads, the Chief is told that it has, and it does the work.
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "the Chief to read that its worker has read", || chief_read().contains("has now read"));
    let read = chief_read();
    assert!(read.contains("Worker w1 has now read what had not got to it: T-1 is with it"), "{read}");
    assert_eq!(read.matches("has now read").count(), 1, "{read}");
}

#[test]
fn what_a_members_agent_reads_of_another_member_names_nothing_it_may_not_run() {
    let scene = Scene::new(Door::TypedLine);
    let board = scene.o("chief-board.txt");
    // Each turn, the Chief looks at the board.
    let look = format!("cf4 inbox > /dev/null; cf4 board > {board}");
    scene.member(
        "chief",
        "chief",
        &["cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null", &look, &look],
    );
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to look at the board", || !scene.out("chief-board.txt").is_empty());
    let seen = scene.out("chief-board.txt");
    assert!(seen.contains("the person stopped it; only the person can start it"), "{seen}");
    for not in ["cf4 team start", "cf4 screen", "you stopped"] {
        assert!(!seen.contains(not), "{not:?} is in what the Chief reads: {seen}");
    }
    // The person reads the same member with what the person can do.
    let mine = scene.cf4(&["board"]);
    assert!(mine.contains("you stopped it; start it again with: cf4 team start w1"), "{mine}");
}

#[test]
fn a_result_or_a_question_reaches_the_chief_with_nothing_added() {
    for (step, expected) in [
        (
            "cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'",
            "T-1 is done: hello.txt says hi",
        ),
        ("cf4 inbox > /dev/null; cf4 ask 'Which greeting?'", "Which greeting?"),
    ] {
        let scene = Scene::new(Door::TypedLine);
        let chief_read = a_chief_that_gives_one_task(&scene);
        scene.member("w1", "worker", &[step]);
        scene.cf4(&["say", "chief", "Get hi written."]);
        wait(20, "the Chief to read what its worker said", || chief_read().contains(expected));
        std::thread::sleep(Duration::from_millis(2500));
        let read = chief_read();
        assert_eq!(notes_from_the_board(&read), 0, "{read}");
        assert_eq!(read.matches(expected).count(), 1, "{read}");
    }
}

#[test]
fn a_worker_stopped_and_started_by_the_person_is_told_of_to_nobody() {
    // No Chief here: whoever decides is the person, and their inbox is where a notice goes.
    // The worker of this scene read its reminder and said nothing: the person was told of
    // that, and has read it.
    let scene = a_worker_resting_in_the_middle_of_its_task();
    wait(10, "the person to be told of the silent worker", || scene.board().unread_for_you == 1);
    assert!(scene.cf4(&["inbox"]).contains("Worker w1 ended its turn on T-1 without reporting a result"));

    // Stopped by the person: its terminal did not end by itself, and nobody is told.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(scene.board().unread_for_you, 0);
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.board().unread_for_you, 1, "the result, and nothing else");
    assert!(scene.cf4(&["inbox"]).contains("T-1 is done"));
}

// A host that is killed outright, as a crash kills it, and opened again on the same store.

/// A command of the stand-in agent's that outlives its terminal as Codex's and Devin's
/// do: it runs in a session of its own, with no terminal. It writes its number into `at`.
fn a_command_in_a_session_of_its_own(at: &str) -> String {
    format!("perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; sleep 600' {at}")
}

fn number_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Ends a process a test left running, at the test's end, if it is still the test's: its
/// command line holds the scene's own folder.
struct EndsItsOwn {
    files: Vec<PathBuf>,
    mark: String,
}

impl Drop for EndsItsOwn {
    fn drop(&mut self) {
        for pid in self.files.iter().filter_map(|file| number_in(file)) {
            let named = Program::new("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .output()
                .map(|done| String::from_utf8_lossy(&done.stdout).into_owned())
                .unwrap_or_default();
            if named.contains(&self.mark) {
                let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
}

#[test]
fn a_host_killed_outright_takes_its_terminals_with_it_and_not_a_command_in_a_session_of_its_own() {
    // What a crash leaves, as it was seen with real harnesses: the harness ends with its
    // terminal; a command its agent was running in a session of its own goes on.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    assert!(is_running(standin) && is_running(command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command), "the command in a session of its own went with the host");

    // Opened again on the same store: the board is as it was left.
    scene.open_again(&STAND_IN);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(is_running(command));
}

/// The processes running now that the scene's store says are of a member's terminals: by
/// what was written down while they lived and by the rule the host itself goes by, as a
/// host that comes later finds them.
#[cfg(target_os = "macos")]
fn running_and_written_down_as(scene: &Scene, member: &str) -> Vec<u32> {
    use cf_process::identity;
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, member).unwrap().unwrap();
    let boot = identity::boot().unwrap();
    let seen: Vec<identity::Seen> = store
        .member_processes(member.id)
        .unwrap()
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let mut named: Vec<u32> =
        identity::theirs(&identity::all().unwrap(), &seen, None, &|_| true).iter().map(|p| p.pid).collect();
    named.sort_unstable();
    named
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_killed_hosts_terminal_left_is_known_by_what_was_written_down_and_a_stranger_is_not() {
    // The owner, 2026-11-29: "end a surviving process only when ownership is established,
    // leave unrelated processes alone". This is the establishing, and it ends nothing: the
    // command a worker was running is known as the worker's to a host that comes after the
    // one that was killed, and a process of someone else's in the same folder is not.
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), strange.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());

    // Someone else's process, working in the very folder the task's copy is: the person's
    // own, say, started from a terminal of theirs.
    let copy = scene.project.clone();
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    assert!(is_running(standin) && is_running(command) && is_running(stranger));

    // Written down while the host lives: at each report of the harness, and four times a
    // second through a turn. While its shell runs, the command is the member's through it
    // (the shell is the stand-in's child); once the command itself is in the store, it is
    // the member's with the shell gone. That is what is waited for: the stand-in's shell
    // ends with the terminal, as a real harness's does not always.
    assert!(running_and_written_down_as(&scene, "w1").contains(&command), "by its shell, at once");
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    let while_it_lived = running_and_written_down_as(&scene, "w1");
    assert!(while_it_lived.contains(&standin), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&stranger), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&std::process::id()), "{while_it_lived:?}");

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // What the terminal left, as a host that comes later finds it: the command, alone.
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    // Both work in the project's folder. A folder says nothing of whose a process is.
    let there = cf_process::tree::working_in(&copy).expect("who works in the project's folder");
    assert!(there.contains(&command) && there.contains(&stranger), "{there:?}");

    // Opened again on the same store: what was written down is still there, and still
    // names the command alone. Nothing is ended by any of it.
    scene.open_again(&STAND_IN);
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    assert!(is_running(command) && is_running(stranger));
}

/// Whether the store holds a process of this number as one of a member's terminals'.
#[cfg(target_os = "macos")]
fn is_written_down_as(scene: &Scene, member: &str, pid: u32) -> bool {
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, member).unwrap().unwrap();
    store.member_processes(member.id).unwrap().iter().any(|row| row.pid == pid)
}

/// Someone else's process, working in `folder`: the person's own, say, started from a
/// terminal of theirs. Its number is written into `at`.
#[cfg(target_os = "macos")]
fn a_stranger_working_in(folder: &Path, at: &Path, mark: &Path) -> u32 {
    let started = Program::new("/bin/sh")
        .args(["-c", "cd \"$0\"; perl -e 'sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 & echo $!"])
        .args([folder.as_os_str(), mark.as_os_str()])
        .output()
        .unwrap();
    std::fs::write(at, &started.stdout).unwrap();
    number_in(at).expect("the stranger's number")
}

#[cfg(target_os = "macos")]
#[test]
fn a_resume_ends_what_the_killed_hosts_terminal_left_and_leaves_a_stranger_in_the_same_folder() {
    // The owner, 2026-11-29: "kill the host while a worker command is running, reopen,
    // press Resume, and show that the worker continues the same task in the same
    // conversation, its old command is gone, and an unrelated process in the same folder
    // is still running."
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), strange.clone()], mark: scene.out.to_string_lossy().into_owned() };
    let w1_read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    let copy = scene.project.clone();
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command) && is_running(stranger));

    // Opened again: paused, and nothing is ended by opening.
    scene.open_again(&STAND_IN);
    std::thread::sleep(Duration::from_secs(1));
    assert!(is_running(command) && is_running(stranger));

    // Resume: the old command is gone before the worker's terminal is back; the stranger
    // in the same folder runs on; and the worker goes on with the same task.
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("w1"), "{resumed}");
    wait(20, "the old command to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    // The agent is told, with its first read, what was ended, so that it runs it again.
    assert!(
        scene.out("w1-read.txt").contains(&format!(
            "They were asked to end before this terminal started, and are gone: perl (pid {command}). Look at what they had finished, and run again what you still need."
        )),
        "{}",
        scene.out("w1-read.txt")
    );
    assert!(is_running(stranger), "the stranger was ended");
    // In the same conversation: started on a name, and taken up on that same name.
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
    assert!(!first.is_empty() && first == again, "{started}");

    // And w1's line says what was ended, by its number. Of the stranger nothing is said:
    // it was never written down for w1's terminal, and working in the same folder makes
    // it nobody's (every member works there, and so does the person).
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert_eq!(
        said,
        format!("left running by an earlier terminal of its, or by something that terminal had started, and asked to end, and it is gone: perl (pid {command})")
    );
    assert!(!said.contains(&format!("(pid {stranger})")) && !said.contains("a-stranger"), "{said}");
    assert!(scene.cf4(&["board"]).contains(&format!("(pid {command})")));
}

/// Everything that works in the project's folder, or under it, now, and that the store
/// holds for none of `members`: each by the system's own id of it. What a start of one of
/// those members may not touch.
#[cfg(target_os = "macos")]
fn at_work_in_the_folder_and_written_down_for_none_of(
    scene: &Scene,
    members: &[&str],
) -> Vec<cf_process::identity::Identity> {
    use cf_process::identity::{self, Folder};
    let folder = std::fs::canonicalize(&scene.project).unwrap();
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let written: Vec<u64> = members
        .iter()
        .flat_map(|member| {
            let member = store.member_by_name(project.id, member).unwrap().unwrap();
            store.member_processes(member.id).unwrap()
        })
        .map(|row| row.unique)
        .collect();
    identity::all()
        .unwrap()
        .into_iter()
        .filter(|its| !written.contains(&its.unique))
        .filter(|its| matches!(identity::folder_of(its), Folder::In(dir) if dir.starts_with(&folder)))
        .collect()
}

/// Those of `picture` that run no more, or whose number is another process's now.
#[cfg(target_os = "macos")]
fn gone_of(picture: &[cf_process::identity::Identity]) -> Vec<String> {
    picture
        .iter()
        .filter(|its| !cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
        .map(|its| format!("pid {}", its.pid))
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_killed_host_each_members_own_command_is_ended_and_whatever_else_works_in_the_folder_runs_on() {
    // Every member works in the project's folder, and so does the person. The host is killed
    // while the Chief and two workers each run a command there. At Resume each member's own
    // command is ended at that member's own start, and said on that member's own line; and
    // whatever else worked in the folder, or under it, and was written down for no member
    // runs on. Not told by the folder: all of them work in the same one.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |name: &str| out.join(format!("{name}.pid"));
    let _ends = EndsItsOwn {
        files: ["chief", "w1", "w2", "person", "person-below"].iter().map(|name| at(name)).collect(),
        mark: out.to_string_lossy().into_owned(),
    };
    let members = ["chief", "w1", "w2"];
    for name in members {
        let first =
            format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&at(name).to_string_lossy()));
        if name == "chief" {
            scene.member(name, "chief", &[&first, "cf4 inbox > /dev/null"]);
        } else {
            scene.member_tiered(
                name,
                "worker",
                if name == "w1" { "standard" } else { "complex" },
                &[&first, "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'"],
            );
        }
    }
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Run it.", "--to", "w2"]);
    for name in members {
        wait(20, "each team member's command to run", || number_in(&at(name)).is_some());
    }
    let command = |name: &str| number_in(&at(name)).unwrap();
    for name in members {
        wait(10, "each command to be written down as its team member's", || {
            is_written_down_as(&scene, name, command(name))
        });
    }
    // The person's own: one in the folder, one under it.
    std::fs::create_dir_all(scene.project.join("below")).unwrap();
    let person = a_stranger_working_in(&scene.project, &at("person"), &out.join("a-stranger"));
    let below = a_stranger_working_in(&scene.project.join("below"), &at("person-below"), &out.join("a-stranger"));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    for name in members {
        assert!(is_running(command(name)), "{name}'s command went with the host");
    }
    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &members);
    for pid in [person, below] {
        assert!(picture.iter().any(|its| its.pid == pid), "the picture misses pid {pid}");
    }

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    for name in members {
        wait(20, "each team member's command to be ended", || !is_running(command(name)));
    }
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and written down for no team member");
    // Each member's line names its own command, and nobody else's.
    for name in members {
        assert_eq!(
            member_shown(&scene, name).note.unwrap_or_default(),
            format!(
                "left running by an earlier terminal of its, or by something that terminal had started, and asked to end, and it is gone: perl (pid {})",
                command(name)
            ),
            "{name}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn when_a_harness_ended_by_itself_its_next_start_ends_its_own_command_and_nothing_of_its_neighbours_at_work() {
    // The host lives. w1's harness crashes with its command running; w2 is at work in the
    // same folder with a command of its own; the Chief's harness runs there; the person
    // works there too. w1 is written to and starts again: its old command is ended, and
    // whatever else works in the folder and was not written down for w1 runs on.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let at = |name: &str| out.join(format!("{name}.pid"));
    let _ends = EndsItsOwn {
        files: ["w1", "w2", "person"].iter().map(|name| at(name)).collect(),
        mark: out.to_string_lossy().into_owned(),
    };
    let detach = a_command_whose_starter_goes(&out);
    scene.member("chief", "chief", &["cf4 inbox > /dev/null; sleep 600"]);
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; sleep 600",
                at("w1-standin").display(),
                detach.display(),
                at("w1").display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&at("w2").to_string_lossy()))],
    );
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Run it.", "--to", "w2"]);
    wait(20, "w1's command to run", || number_in(&at("w1")).is_some());
    wait(20, "w2's command to run", || number_in(&at("w2")).is_some());
    let (mine, neighbours) = (number_in(&at("w1")).unwrap(), number_in(&at("w2")).unwrap());
    wait(10, "w1's command to be written down as w1's", || is_written_down_as(&scene, "w1", mine));
    wait(10, "w2's command to be written down as w2's", || is_written_down_as(&scene, "w2", neighbours));
    wait(10, "the Chief to be at work", || member_shown(&scene, "chief").unread == 0);
    let person = a_stranger_working_in(&scene.project, &at("person"), &out.join("a-stranger"));
    std::thread::sleep(Duration::from_secs(2));
    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&at("w1-standin")).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(mine), "the command went with its harness");

    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &["w1"]);
    for pid in [neighbours, person] {
        assert!(picture.iter().any(|its| its.pid == pid), "the picture misses pid {pid}");
    }
    // The stand-ins of w2 and of the Chief are in it too: beside the two above, at least.
    assert!(picture.len() >= 4, "{picture:?}");

    // The person writes to w1: it is started again, on the same task.
    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!is_running(mine), "the old command runs on: {said}");
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and not written down for w1");
    assert_eq!(
        said,
        format!("left running by an earlier terminal of its, or by something that terminal had started, and asked to end, and it is gone: perl (pid {mine})")
    );
    assert!(member_shown(&scene, "w2").running && member_shown(&scene, "chief").running);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_is_ended_at_its_team_members_next_start_with_what_it_ran_while_the_terminal_lived_and_not_what_it_started_after(
) {
    // What the board cannot tell apart, said as it is. w1's command starts a server that
    // works in the project's folder. The server runs a job there for w2 while w1's
    // terminal lives: it is written down as w1's, as everything w1's terminal started is.
    // w1's harness crashes; then the server runs a job for the person. w1 is written to
    // and starts again: the server and w2's job are ended, as what was seen under w1's
    // terminal, and named. The person's job was seen by nobody: it is named, and left.
    // Nothing tells a job a server runs for somebody else from a command of the team
    // member's own. That width is the owner's yes of 2026-11-30.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid"), out.join("job-for-w2.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let (o, project) = (out.display(), scene.project.display());
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {o}/w1-standin.pid; /bin/sh {} {} {o} {project}; sleep 600",
                client.display(),
                server.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; echo \"$PWD\" > {o}/request; sleep 600")],
    );
    scene.cf4(&["task", "new", "Start", "--brief", "Build.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    // A job for w2, which asks from the project's folder, where it works.
    scene.cf4(&["task", "new", "Job", "--brief", "Run a job.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let for_w2 = number_in(&out.join("job.pid")).unwrap();
    std::fs::rename(out.join("job.pid"), out.join("job-for-w2.pid")).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&out.join("w1-standin.pid")).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    // A job for the person, asked for once w1's terminal is gone: no terminal of w1's ran
    // while it was started.
    std::fs::write(out.join("request"), format!("{project}\n")).unwrap();
    wait(20, "the person's job to run", || number_in(&out.join("job.pid")).is_some());
    let for_the_person = number_in(&out.join("job.pid")).unwrap();
    assert!(is_running(server_pid) && is_running(for_w2) && is_running(for_the_person));

    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    for pid in [server_pid, for_w2] {
        assert!(!is_running(pid), "pid {pid} runs on: {said}");
    }
    assert!(is_running(for_the_person), "the person's job, which nobody saw start, was ended: {said}");
    let ended = said.split("; ").find(|part| part.contains("and asked to end, and it is gone")).unwrap_or_default();
    for pid in [server_pid, for_w2] {
        assert!(ended.contains(&format!("(pid {pid})")), "{said}");
    }
    let not_seen =
        said.split("; ").find(|part| part.contains("not seen itself while that terminal lived")).unwrap_or_default();
    assert!(
        not_seen.contains(&format!("(pid {for_the_person})")) && !ended.contains(&format!("(pid {for_the_person})")),
        "{said}"
    );
    // w2 itself is not touched: its harness runs, and its task is as it was.
    assert!(member_shown(&scene, "w2").running);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_left_shell_started_after_the_host_was_killed_is_named_and_left_alone() {
    // A shell the worker's agent ran in a session of its own; it starts a command only
    // after the host is gone, so no host ever saw that command. At Resume the shell,
    // written down while its terminal lived, is ended. The command was seen by nobody:
    // whose job it is cannot be told (a server runs the jobs of whoever calls it), so it
    // is named on the line and left alone. Nothing is written down at a start.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let (shell_at, go) = (scene.out.join("left.pid.shell"), scene.out.join("left.pid.go"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), shell_at.clone()], mark: scene.out.to_string_lossy().into_owned() };
    let script = scene.out.join("stubborn.sh");
    std::fs::write(
        &script,
        "echo $$ > \"$1.shell\"\n\
         while [ ! -e \"$1.go\" ]; do sleep 0.1; done\n\
         perl -e '$SIG{TERM}=\"IGNORE\"; open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\"\n\
         :\n",
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} {}",
                own.display(),
                script.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's shell to run", || number_in(&shell_at).is_some());
    let (standin, shell) = (number_in(&own).unwrap(), number_in(&shell_at).unwrap());
    wait(10, "the shell to be written down as w1's", || is_written_down_as(&scene, "w1", shell));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // Only now does the shell start its command: no host is there to see it.
    std::fs::write(&go, "").unwrap();
    wait(10, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    assert!(is_running(shell) && is_running(command));
    assert!(!is_written_down_as(&scene, "w1", command));

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    wait(20, "the shell to be ended", || !is_running(shell));
    scene.wait_task("T-1", TaskState::Done);
    assert!(is_running(command), "what nobody saw start was ended");
    assert!(!is_written_down_as(&scene, "w1", command), "something was written down at a start");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    let ended = said.split("; ").find(|part| part.contains("and asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("(pid {shell})")) && !ended.contains(&format!("(pid {command})")), "{said}");
    let not_seen =
        said.split("; ").find(|part| part.contains("not seen itself while that terminal lived")).unwrap_or_default();
    assert!(not_seen.contains(&format!("(pid {command})")) && not_seen.contains("left alone"), "{said}");
}

// From the look at the ending in one folder (T-79): four ways the rule that inferred, at a
// start, whose a process was went wrong. Nothing is inferred at a start now: what was
// written down while a terminal lived is ended, and the rest is named and left.

#[cfg(target_os = "macos")]
#[test]
fn a_job_a_dispatcher_started_for_the_person_after_the_host_was_killed_is_left_alone() {
    // w1's command starts a dispatcher in a folder of its own and in a session of its
    // own; it is written down as w1's. The host is killed. The person then asks the
    // dispatcher for a job in the project's folder; it starts the job and ends normally.
    // The job's starter was written down and runs no more, and nobody saw the job start:
    // at Resume it is named on w1's line and left running.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("server.pid"), at("job.pid")], mark: out.to_string_lossy().into_owned() };
    let (client, server) = a_build_server(&out);
    // A dispatcher for one request, which ends as soon as its job is started.
    let script = std::fs::read_to_string(&server).unwrap().replace(" &\n", " &\nexit 0\n");
    assert!(script.contains("exit 0"));
    std::fs::write(&server, script).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; cd {0}; /bin/sh {1} {2} {0} {0}; sleep 600",
                out.display(),
                client.display(),
                server.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the dispatcher to run", || number_in(&at("server.pid")).is_some());
    let dispatcher = of(number_in(&at("server.pid")).unwrap()).unwrap();
    assert_eq!(folder_of(&dispatcher), Folder::In(out.clone()));
    wait(10, "the dispatcher to be written down as w1's", || is_written_down_as(&scene, "w1", dispatcher.pid));

    scene.kill_host();
    // The person's request, after w1 and its host have gone.
    std::fs::write(at("request"), format!("{}\n", scene.project.display())).unwrap();
    wait(10, "the person's job to run", || number_in(&at("job.pid")).is_some());
    wait(10, "the dispatcher to end", || of(dispatcher.pid).is_none());
    let job = of(number_in(&at("job.pid")).unwrap()).unwrap();
    assert!(!is_written_down_as(&scene, "w1", job.pid));
    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &["w1"]);
    assert!(picture.iter().any(|one| one.unique == job.unique));

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and written down for no team member");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert_eq!(
        said,
        format!(
            "started by a process seen under an earlier terminal of its, but not seen itself while that terminal lived, so whose it is is not known, and it is left alone: perl (pid {})",
            job.pid
        )
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_job_a_server_runs_in_a_team_members_terminal_session_is_that_terminals_and_is_ended_with_it() {
    // w1's command leaves a server in the background, in its terminal's session, working
    // in a folder of its own. The person asks it for a job, which works in the project's
    // folder and is in that session too: it is written down as w1's, as everything in
    // the terminal's session is (ConsensFlow 3's close ends it as well). The host is
    // killed: at Resume the server and the person's job are both ended at w1's start, and
    // named. That width is the owner's yes of 2026-11-30.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("server.pid"), at("job.pid")], mark: out.to_string_lossy().into_owned() };
    std::fs::write(
        at("serve.pl"),
        r#"
my ($out, $project) = @ARGV;
$SIG{HUP} = 'IGNORE';
open(my $f, '>', "$out/server.pid") or die; print $f $$; close $f;
while (!-f "$out/request") { select undef, undef, undef, 0.1 }
my $kid = fork();
if (!$kid) {
    chdir $project or die;
    open(my $j, '>', "$out/job.pid") or die; print $j $$; close $j;
    sleep 90; exit 0;
}
sleep 90;
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; cd {0}; perl {0}/serve.pl {0} {1} < /dev/null > /dev/null 2>&1 & sleep 90",
                out.display(),
                scene.project.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the server to run", || number_in(&at("server.pid")).is_some());
    let server = of(number_in(&at("server.pid")).unwrap()).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server.pid));
    assert_eq!(folder_of(&server), Folder::In(out.clone()));
    std::fs::write(at("request"), "the person").unwrap();
    wait(10, "the person's job to run", || number_in(&at("job.pid")).is_some());
    let job = of(number_in(&at("job.pid")).unwrap()).unwrap();
    wait(10, "the job to be written down as w1's", || is_written_down_as(&scene, "w1", job.pid));

    scene.kill_host();
    assert!(of(job.pid).is_some() && of(server.pid).is_some());
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(of(job.pid).is_none() && of(server.pid).is_none(), "{said}");
    let ended = said.split("; ").find(|part| part.contains("and asked to end, and it is gone")).unwrap_or_default();
    assert!(
        ended.contains(&format!("(pid {})", server.pid)) && ended.contains(&format!("(pid {})", job.pid)),
        "{said}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_changes_its_folder_when_asked_to_end_is_ended_all_the_same() {
    // Two processes of w1's, written down while its terminal lived: one in the project's
    // folder, which moves out of it when asked to end and goes on; one outside it, which
    // moves in. Where a process works says nothing of whose it is: both are ended, and
    // every process the line says was ended is gone.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("a.pid"), at("b.pid")], mark: out.to_string_lossy().into_owned() };
    let script = at("work.pl");
    std::fs::write(
        &script,
        r#"
use POSIX;
POSIX::setsid();
my ($out, $project) = @ARGV;
my $child = fork(); die unless defined $child;
if (!$child) {
    chdir $out or die;
    open(my $f, ">", "$out/b.pid") or die; print $f $$; close $f;
    while (!-e "$out/draining") { select undef, undef, undef, 0.02; }
    chdir $project or die; sleep 90; exit;
}
$SIG{TERM} = sub {
    chdir $out or die; open(my $f, ">", "$out/draining") or die; print $f POSIX::getcwd(); close $f;
};
open(my $f, ">", "$out/a.pid") or die; print $f $$; close $f;
while (1) { sleep 90; }
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; perl {} {} {}", script.display(), out.display(), scene.project.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "both to run", || number_in(&at("a.pid")).is_some() && number_in(&at("b.pid")).is_some());
    let (a, b) = (of(number_in(&at("a.pid")).unwrap()).unwrap(), of(number_in(&at("b.pid")).unwrap()).unwrap());
    wait(10, "both to be written down as w1's", || {
        is_written_down_as(&scene, "w1", a.pid) && is_written_down_as(&scene, "w1", b.pid)
    });
    assert_eq!(folder_of(&a), Folder::In(scene.project.clone()));
    assert_eq!(folder_of(&b), Folder::In(out.clone()));

    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(of(a.pid).is_none() && of(b.pid).is_none(), "{said}");
    let ended = said.split("; ").find(|part| part.contains("and asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("(pid {})", a.pid)) && ended.contains(&format!("(pid {})", b.pid)), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_program_is_named_by_its_executables_name_though_its_folder_has_a_space() {
    // The line said "Build (pid …)" for a program at ".../Build Tools/sleep": the
    // command line was cut at its first space.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = out.join("sleep.pid");
    let _ends = EndsItsOwn { files: vec![at.clone()], mark: out.to_string_lossy().into_owned() };
    let tools = out.join("Build Tools");
    std::os::unix::fs::symlink("/bin", &tools).unwrap();
    let program = tools.join("sleep");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; perl -MPOSIX -e 'POSIX::setsid(); open(F,\">\",$ARGV[0]); print F $$; close F; exec $ARGV[1], 90' {} '{}'",
                at.display(),
                program.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the command to run", || number_in(&at).is_some());
    let pid = number_in(&at).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", pid));
    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains(&format!(": sleep (pid {pid})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_terminal_left_starts_after_it_is_gone_is_written_down_for_nobody() {
    // w1's command leaves a loop in a session of its own. The host is killed; a host that
    // only lists opens the store, and at Resume the loop is named and left running. While
    // w1's next terminal is in a turn the loop starts a job. Nobody saw the loop start
    // it while the terminal that started the loop lived: it is written down for no
    // terminal, so no later start can take it for w1's.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("loop.pid");
    let job_at = out.join("loop.pid.job");
    let _ends = EndsItsOwn { files: vec![left.clone(), job_at.clone()], mark: out.to_string_lossy().into_owned() };
    let starter = a_loop_that_starts_jobs(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", starter.display(), left.display()),
            "cf4 inbox > /dev/null; sleep 600",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the loop to run", || number_in(&left).is_some());
    let looper = number_in(&left).unwrap();
    wait(10, "the loop to be written down as w1's", || is_written_down_as(&scene, "w1", looper));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again_only_listing(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    wait(20, "w1's next terminal to be in its turn", || {
        member_shown(&scene, "w1").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
    assert!(is_running(looper));
    std::fs::write(out.join("loop.pid.go"), "").unwrap();
    wait(10, "the job to run", || number_in(&job_at).is_some());
    let job = number_in(&job_at).unwrap();
    // Many write-downs' time.
    std::thread::sleep(Duration::from_secs(2));
    assert!(!is_written_down_as(&scene, "w1", job), "what a gone terminal's leftover started was written down as w1's");
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_finishes_by_itself_when_asked_is_not_said_to_have_been_ended() {
    // From the look at the rule as it now is (T-80): a job that does not end when asked,
    // and finishes its work a moment later, was said on the line to have been ended, and
    // the agent was told what it would have printed is gone. The board asked it to end,
    // and it is gone: that, and no more, is said.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let (at, result) = (out.join("job.pid"), out.join("job.result"));
    let _ends = EndsItsOwn { files: vec![at.clone()], mark: out.to_string_lossy().into_owned() };
    let read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; \
                 our $asked = 0; $SIG{{TERM}} = sub {{ $asked = 1 }}; until ($asked) {{ select(undef, undef, undef, 0.05) }} \
                 select(undef, undef, undef, 0.3); open(R, \">\", $ARGV[1]); print R \"done\"; close R; exit 0' {} {}",
                at.display(),
                result.display()
            ),
            &format!("cf4 inbox > {read}; cf4 task finish 'went on'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the job to run", || number_in(&at).is_some());
    let job = number_in(&at).unwrap();
    wait(10, "the job to be written down as w1's", || is_written_down_as(&scene, "w1", job));

    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    // It finished its work, by itself.
    assert_eq!(std::fs::read_to_string(&result).unwrap_or_default(), "done");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("it was ended"), "{said}");
    assert!(said.contains(&format!("asked to end, and it is gone: perl (pid {job})")), "{said}");
    let told = scene.out("w1-read.txt");
    assert!(
        told.contains(&format!("They were asked to end before this terminal started, and are gone: perl (pid {job}).")),
        "{told}"
    );
    assert!(!told.contains("What they would have printed is gone"), "{told}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_member_started_on_a_new_conversation_is_still_told_what_was_asked_to_end() {
    // From the look at the rule as it now is (T-80): the terminal started to take the
    // conversation up ends at once, the member is started once more on a new conversation,
    // and the line still said what was asked to end, but the agent was told nothing of it.
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let out = scene.out.clone();
    let left = out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&left.to_string_lossy())),
            &format!("cf4 inbox > {read}; cf4 task finish 'went on'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(!is_running(command));
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains("could not be taken up") && said.contains(&format!("(pid {command})")), "{said}");
    let told = scene.out("w1-read.txt");
    assert!(
        told.contains(&format!(
            "They were asked to end before this terminal started, and are gone: perl (pid {command})."
        )),
        "{told}"
    );
}

// From the look at the rule as it now is (T-80): the reviewer's probes, as it wrote them.

#[cfg(target_os = "macos")]
#[test]
fn a_chief_started_on_a_new_conversation_reads_what_was_asked_to_end_with_its_first_read() {
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let left = scene.out.join("command.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    scene.member(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox >/dev/null; {}", a_command_in_a_session_of_its_own(&left.to_string_lossy())),
            &format!("cf4 inbox > {}", scene.o("inbox")),
        ],
    );
    scene.cf4(&["say", "chief", "One."]);
    wait(10, "recorded command", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p)));
    let pid = number_in(&left).unwrap();
    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Two."]);
    scene.cf4(&["project", "resume"]);
    wait(20, "read", || scene.out("inbox").contains("Two."));
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    let saw = scene.out("inbox").contains(&format!("(pid {pid})"));
    assert!(!is_running(pid) && saw, "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_starts_another_program_when_asked_is_named_by_its_number_alone() {
    let mut scene = Scene::apart();
    let left = scene.out.join("command.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    let work = scene.out.join("work.pl");
    std::fs::write(
        &work,
        r#"use POSIX; POSIX::setsid();
$SIG{TERM}=sub { exec '/bin/sleep','15'; die; };
open(F,">$ARGV[0]"); print F $$; close F;
while (1) { sleep 20; }
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {}", work.display(), left.display()),
            &format!("cf4 inbox > {}; cf4 task finish done", scene.o("inbox")),
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "recorded command", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "w1", p)));
    let pid = number_in(&left).unwrap();
    let first = cf_process::identity::of(pid).unwrap();
    scene.kill_host();
    scene.open_again(&STAND_IN);
    let res = cf4_meanwhile(&scene, &["project", "resume"]);
    wait(8, "exec to sleep", || cf_process::tree::program_of(pid).as_deref() == Some("sleep"));
    let second = cf_process::identity::of(pid).unwrap();
    assert!(res.join().unwrap().0);
    scene.wait_task("T-1", TaskState::Done);
    let note = member_shown(&scene, "w1").note.unwrap_or_default();
    // The same process, by its unique id, running another program.
    assert_eq!(first.unique, second.unique);
    assert_ne!(first.version, second.version);
    // Asked to end as perl, ended without asking as sleep: by its number alone, which is
    // true of both (T-81).
    assert!(note.contains(&format!("gone: pid {pid}")), "{note}");
    assert!(!note.contains(&format!("perl (pid {pid})")) && !note.contains(&format!("sleep (pid {pid})")), "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_child_of_a_process_that_ended_before_its_terminal_is_not_said_to_have_been_left_by_it() {
    let mut scene = Scene::apart();
    let left = scene.out.join("parent.pid");
    let child = scene.out.join("child.pid");
    let _ends = EndsItsOwn { files: vec![child.clone(), left.clone()], mark: scene.o("") };
    let script = scene.out.join("task.pl");
    let out = &scene.out;
    std::fs::write(
        &script,
        r#"use POSIX; POSIX::setsid(); my $d=$ARGV[0];
open(F,">$d/parent.pid"); print F $$; close F;
sleep 4;
my $p=fork(); exit 0 if $p; open(F,">$d/child.pid"); print F $$; close F; sleep 60;
"#,
    )
    .unwrap();
    scene.member(
        "chief",
        "chief",
        &[
            &format!(
                "cf4 inbox >/dev/null; perl {} {} </dev/null >/dev/null 2>&1 & sleep 1.3",
                script.display(),
                out.display()
            ),
            "cf4 inbox >/dev/null",
        ],
    );
    scene.cf4(&["say", "chief", "Run it."]);
    wait(10, "recorded parent", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p)));
    wait(10, "parent exited", || number_in(&child).is_some() && !is_running(number_in(&left).unwrap()));
    let pid = number_in(&child).unwrap();
    let parent = number_in(&left).unwrap();
    assert!(!is_written_down_as(&scene, "chief", pid));
    let running = member_shown(&scene, "chief").running;
    assert!(running);
    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    assert!(!is_running(parent));
    assert!(!note.contains("had left") && note.contains(&format!("(pid {pid})")), "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn each_leftover_has_its_whole_grace_from_when_it_was_asked_however_many_there_are() {
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let dir = out.display();
    let files: Vec<_> = (0..=64).map(|n| out.join(format!("job{n}.pid"))).collect();
    let _ends = EndsItsOwn { files: files.clone(), mark: scene.o("") };
    let script = out.join("batch.pl");
    std::fs::write(
        &script,
        r#"use POSIX; use Time::HiRes qw(time sleep);
my $d=shift; POSIX::setsid();
sub put { my($n,$v)=@_; open(my $f, ">", "$d/$n") or die; print $f $v; close $f; }
for my $n (1..64) { my $p=fork(); die unless defined $p; if(!$p) {put("job$n.pid",$$); sleep 30; exit; } }
$SIG{TERM}=sub {my $t=time(); put('asked',$t); while(time()<$t+1.97) {sleep 0.005;} put('saved','yes'); exit;};
put('job0.pid',$$); sleep 30;"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {dir}", script.display()),
            "cf4 inbox >/dev/null; cf4 task finish done",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run.", "--to", "w1"]);
    wait(15, "batch recorded", || {
        let store = store_of(&scene);
        let member = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
        let rows = store.member_processes(member.id).unwrap();
        files.iter().all(|f| number_in(f).is_some_and(|pid| rows.iter().any(|r| r.pid == pid)))
    });
    let parent = number_in(&files[0]).unwrap();
    scene.kill_host();
    scene.open_again(&STAND_IN);
    let res = cf4_meanwhile(&scene, &["project", "resume"]);
    while cf_process::identity::of(parent).is_some() {
        std::thread::sleep(Duration::from_millis(2));
    }
    let now = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock) as f64 / 1000.0;
    assert!(res.join().unwrap().0);
    scene.wait_task("T-1", TaskState::Done);
    let asked = scene.out("asked").parse::<f64>().unwrap();
    let saved = out.join("saved").exists();
    assert!(now - asked >= 1.9, "gone {:.3} s after it was asked", now - asked);
    assert!(saved);
}

#[cfg(target_os = "macos")]
#[test]
fn a_preview_left_by_a_stop_is_said_once_when_the_member_comes_back_on_a_new_conversation() {
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let left = scene.out.join("preview");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    let starter = a_command_whose_starter_goes(&scene.out);
    scene.member(
        "chief",
        "chief",
        &[
            &format!(
                "cf4 inbox >/dev/null; sh {} {}; echo ready > {}",
                starter.display(),
                left.display(),
                scene.o("ready")
            ),
            &format!("cf4 inbox > {}", scene.o("answer")),
        ],
    );
    scene.cf4(&["say", "chief", "One."]);
    wait(10, "preview orphaned and recorded", || {
        scene.out.join("ready").is_file() && number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p))
    });
    let pid = number_in(&left).unwrap();
    scene.cf4(&["team", "stop", "chief"]);
    assert!(is_running(pid));
    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["project", "resume"]);
    scene.cf4(&["say", "chief", "Two."]);
    scene.cf4(&["team", "start", "chief"]);
    wait(15, "fallback read", || scene.out("answer").contains("Two."));
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    let mentions = note.matches(&format!("(pid {pid})")).count();
    assert_eq!(mentions, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_became_another_program_is_named_by_the_program_it_was_when_it_was_ended() {
    // Each child's TERM handler runs the moment TERM arrives (`safe(0)`), and writes that it
    // was asked. Perl's ordinary handler waits for a safe point, and an `exec` in between
    // loses it. A TERM the system took for perl while the exec was under way reaches the new
    // program before it runs a line, and ends it: the board asked perl then. The new program
    // writes that it started first of all, so only a child that ran as it counts as one that
    // became another program unasked.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let dir = out.display();
    let paths: Vec<_> = (0..=48).map(|n| out.join(format!("p{n}"))).collect();
    let _ends = EndsItsOwn { files: paths.clone(), mark: scene.o("") };
    let script = out.join("pipeline.pl");
    std::fs::write(&script,r#"use POSIX;use Time::HiRes qw(time sleep);
POSIX::setsid();my $d=shift;sub put {my ($n,$v)=@_;open(my $f,">","$d/$n");print $f $v;close $f;}
for my $n (1..48){my $p=fork();die unless defined $p;if(!$p){
my $act=POSIX::SigAction->new(sub{put("asked$n","perl");POSIX::_exit(0);});$act->safe(0);POSIX::sigaction(POSIX::SIGTERM(),$act);put("p$n",$$);
my $t;while(!defined $t){if(open(my $f,"<","$d/start")){$t=<$f>;close $f;}sleep 0.002;}
while(time() < $t+($n%17)*0.018){sleep 0.001;}put("exec$n","sleep");
exec '/bin/sh','-c','echo started > "$0"; exec /bin/sleep 15',"$d/started$n";put("failed$n","failed");exit;}}
put('p0',$$);sleep 30;"#).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {dir}", script.display()),
            "cf4 inbox >/dev/null; cf4 task finish done",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run.", "--to", "w1"]);
    wait(10, "recorded batch", || {
        let store = store_of(&scene);
        let m = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
        let rows = store.member_processes(m.id).unwrap();
        paths.iter().all(|f| number_in(f).is_some_and(|pid| rows.iter().any(|r| r.pid == pid)))
    });
    scene.kill_host();
    scene.open_again(&STAND_IN);
    let now = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock) as f64 / 1000.0;
    std::fs::write(out.join("tmp"), format!("{}", now + 0.060)).unwrap();
    std::fs::rename(out.join("tmp"), out.join("start")).unwrap();
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let note = member_shown(&scene, "w1").note.unwrap_or_default();
    let mut wrong = Vec::new();
    let mut execs = 0;
    for (n, path) in paths.iter().enumerate().skip(1) {
        let pid = number_in(path).unwrap();
        assert!(!is_running(pid));
        // Ran as the other program: it began it and wrote so. A TERM the board sent to perl
        // as the exec was under way ends the new program before it writes anything; the
        // board asked perl then, and says so truly.
        let ran_as_another = out.join(format!("started{n}")).exists();
        if out.join(format!("exec{n}")).exists()
            && ran_as_another
            && !out.join(format!("failed{n}")).exists()
            && !out.join(format!("asked{n}")).exists()
        {
            execs += 1;
            if note.contains(&format!("perl (pid {pid})")) {
                wrong.push(pid);
            }
        }
    }
    // What this run tried: how many children became the other program and ran as it, unasked.
    // With none, the run shows nothing of what the test is for.
    println!("children that ran as another program unasked: {execs}");
    assert!(
        wrong.is_empty(),
        "{execs} became another program unasked; named by the program they were: {wrong:?}\nthe line: {note}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_one_member_started_does_not_get_another_members_job_ended() {
    // From the first look at the ending (T-57): a build server that a member's command
    // started lives on in a folder of its own, and runs the next caller's job in the
    // caller's folder (Gradle's daemon, sccache's server). When the first member was started
    // again, the other member's job was ended as the first member's. Now: the board ended the
    // first member's terminal itself (its task was accepted), so what that terminal left is
    // left alone; and w2's job, started after that terminal was gone, was written down for
    // nobody.
    let scene = Scene::new(Door::TypedLine);
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    // The server: a session and a folder of its own; for each request, a job that works
    // in the folder the request names.
    let server = out.join("server.pl");
    std::fs::write(
        &server,
        "use POSIX; POSIX::setsid(); my $home = $ARGV[0]; chdir($home);\n\
         open(F, '>', \"$home/server.pid\"); print F $$; close F;\n\
         while (1) {\n\
           if (-e \"$home/request\") {\n\
             open(R, '<', \"$home/request\"); my $dir = <R>; close R; chomp $dir; unlink \"$home/request\";\n\
             my $pid = fork();\n\
             if ($pid == 0) { chdir($dir); open(J, '>', \"$home/job.pid\"); print J $$; close J; sleep 600; exit 0; }\n\
           }\n\
           select(undef, undef, undef, 0.1);\n\
         }\n",
    )
    .unwrap();
    let (o, server) = (out.display(), server.display());
    scene.member(
        "w1",
        "worker",
        &[
            // Its command starts the server, which is seen and written down while the
            // turn goes on, and then the task is finished.
            &format!(
                "cf4 inbox > /dev/null; perl {server} {o} < /dev/null > /dev/null 2>&1 & \
                 while [ ! -s {o}/server.pid ]; do sleep 0.1; done; sleep 1.5; cf4 task finish 'served'"
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'again'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!(
            // It has the server run a job in its own copy, and waits for that job.
            "cf4 inbox > /dev/null; pwd > {o}/request; while [ ! -s {o}/job.pid ]; do sleep 0.1; done; \
             while kill -0 $(cat {o}/job.pid) 2> /dev/null; do sleep 0.2; done; echo ended > {o}/job-ended; \
             cf4 task finish 'my job ended under me'"
        )],
    );
    scene.cf4(&["task", "new", "Serve", "--brief", "Start it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let served = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", served));
    scene.cf4(&["task", "accept", "T-1"]);
    assert!(is_running(served), "the server went with w1's terminal");

    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();

    // w1 is started again, for another task: what its terminals left is looked for.
    scene.cf4(&["task", "new", "Again", "--brief", "Once more.", "--to", "w1"]);
    scene.wait_task("T-3", TaskState::Done);
    assert!(is_running(job), "w2's job was ended as w1's");
    assert!(!out.join("job-ended").exists());
    assert!(is_running(served), "the server, left by a terminal the board ended itself, was ended");
    assert!(!is_written_down_as(&scene, "w1", job), "w2's job was written down as w1's");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    // And nothing of w2's job is on w1's line: not its number, not its command line.
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains(&format!("(pid {job})")) && !said.contains("sleep 600"), "{said}");
    assert!(!said.contains("asked to end, and it is gone"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_ends_by_itself_while_it_is_looked_for_is_not_said_to_be_left_running() {
    // From the first look at the ending (T-57): a leftover that runs short commands, as a
    // build does. A command that had already ended by the time its folder was read was
    // said to be left running somewhere else. It is not spoken of.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; \
                 while (1) {{ system(\"/bin/sleep 0.03\"); }}' {}",
                own.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    wait(20, "the loop to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains("asked to end, and it is gone") && said.contains(&format!("(pid {command})")), "{said}");
    assert!(!said.contains("outside the project's folder") && !said.contains("could not be told"), "{said}");
}

// From the second look at the ending (T-59, at `9d4f33a`): the reviewer's probes, taken
// into the suite. The third is the case that look named as left: said here as it is.

/// A build server's two scripts, in `out`: a client that starts the server in a session of
/// its own and lives two seconds more (as a build's client does), and the server, which
/// works in `$2` and, for each folder written into `out/request`, runs a job there and
/// writes the job's number into `out/job.pid`.
#[cfg(target_os = "macos")]
fn a_build_server(out: &Path) -> (PathBuf, PathBuf) {
    let server = out.join("server.sh");
    std::fs::write(
        &server,
        "cd \"$2\"; echo $$ > \"$1/server.pid\"\n\
         while :; do\n\
           if [ -s \"$1/request\" ]; then d=$(cat \"$1/request\"); rm -f \"$1/request\"\n\
             (cd \"$d\" && exec perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1/job.pid\") &\n\
           fi\n\
           sleep 0.1\n\
         done\n",
    )
    .unwrap();
    let client = out.join("client.sh");
    std::fs::write(
        &client,
        "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh \"$1\" \"$2\" \"$3\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 2\n",
    )
    .unwrap();
    (client, server)
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_killed_host_a_server_a_team_member_started_is_ended_with_the_jobs_it_ran_while_its_terminal_lived() {
    // The server w1's command started works in a folder of its own, and runs a job for w2
    // in the project's folder while w1's terminal lives. The host is killed with both at
    // work. What w1's terminal started, and what that started while it lived, was written
    // down as w1's, wherever it works: at Resume the server and w2's job are ended at w1's
    // start, and named on w1's line. As ConsensFlow 3's close: what a terminal started is
    // the terminal's. That width is the owner's yes of 2026-11-30.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let o = out.display();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {} {o} {o}; sleep 600", client.display(), server.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[
            &format!("cf4 inbox > /dev/null; echo \"$PWD\" > {o}/request; sleep 600"),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Start", "--brief", "Build.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    scene.cf4(&["task", "new", "Job", "--brief", "Run a job.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert!(!is_running(job) && !is_running(server_pid));
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    let ended = said.split("; ").find(|part| part.contains("and asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("(pid {server_pid})")) && ended.contains(&format!("(pid {job})")), "{said}");
    // w2's own line says nothing of it: the job was never written down as w2's.
    assert!(!member_shown(&scene, "w2").note.unwrap_or_default().contains(&format!("(pid {job})")));
}

/// A command that ends up as Codex's and Devin's do once their harness is gone: in a
/// session of its own, its starter gone. A helper that lives a second and a half starts
/// it, so that both are seen and written down in the turn. Its number goes into `$1`.
#[cfg(target_os = "macos")]
fn a_command_whose_starter_goes(out: &Path) -> PathBuf {
    let script = out.join("detach.sh");
    std::fs::write(
        &script,
        "perl -MPOSIX -e 'POSIX::setsid(); open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 1.5\n",
    )
    .unwrap();
    script
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_harness_that_ended_by_itself_its_command_is_ended_at_the_members_next_start() {
    // From the third look at the ending (T-61): the harness ends by itself (a crash) while
    // its agent's command runs in a session of its own. The host sees the terminal end and
    // ends what it finds of it, which is not the command: its starter is gone. That is the
    // owner's own case with the harness gone in place of the host, and the command was
    // neither ended nor said: what was written down had been forgotten as the terminal
    // ended. It is kept for a terminal that ended by itself, and ended at the next start.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&standin_at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    // The person writes to w1: it is started again, on the same task.
    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!is_running(command), "the old command runs on: {said}");
    assert!(said.contains("and asked to end, and it is gone") && said.contains(&format!("(pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn after_an_orderly_stop_a_command_that_had_lost_its_starter_is_said_at_resume_and_left_alone() {
    // From the third look at the ending (T-61): the host is stopped as the person stops it.
    // It ends what it finds of each terminal; a command that had already lost its starter
    // is out of its reach and runs on. Everything written down had been forgotten at the
    // stop, so at Resume nothing even said it was there. What a host itself ended is
    // marked as that: what still runs of it is said at the member's next start, and left
    // alone (the host may have left it on purpose).
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", detach.display(), left.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(command), "what an orderly stop left was ended at Resume: {said}");
    assert!(
        said.contains("a terminal of its that the board itself ended")
            && said.contains("left alone")
            && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

// ---- The fourth look at the ending (T-63): a terminal that ended by itself is not made
// "ended by the board" by a stop, an accept or a quit that came later and found no
// terminal there. Each row is of one terminal. ----

/// The stand-in of a member, as its step wrote its number into `at`: ended outright, as a
/// harness that crashes ends. Only a process whose command line names the member's steps.
#[cfg(target_os = "macos")]
fn crash_the_stand_in(at: &Path, member: &str) {
    let standin = number_in(at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains(&format!("{member}.steps")), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
}

/// A member whose first step runs a command that loses its starter, writes the stand-in's
/// number, and sleeps; with `finishes`, it finishes its task before sleeping.
#[cfg(target_os = "macos")]
fn a_member_whose_command_outlives_its_harness(scene: &Scene, left: &Path, standin_at: &Path, finishes: bool) {
    let detach = a_command_whose_starter_goes(&scene.out);
    let then = if finishes { "echo hi > hello.txt; cf4 task finish 'done, the watcher runs'; " } else { "" };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; {then}sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The harness ends by itself while its agent's command runs on. Before the member's
    // next start, the person stops the member and starts it again. The stop found no
    // terminal to end, and marked every row of the member as of a terminal the host itself
    // ended: the command was left alone and said to be the board's doing (T-63).
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_member_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("the board itself ended"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(
        said.contains("by an earlier terminal of its")
            && said.contains("and asked to end, and it is gone")
            && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn an_orderly_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The same with the app quit and opened again: the host's orderly end marked every
    // row, of terminals it had not ended too.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_member_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("the board itself ended"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(
        said.contains("by an earlier terminal of its") && said.contains("and asked to end, and it is gone"),
        "{said}"
    );
}

// ---- The fifth look at the ending (T-65): rows per terminal. Its probe, which passed. ----

/// A loop that, once started, starts a job in its own folder each time `go` appears beside
/// its number file; started as [`a_command_whose_starter_goes`] starts its command (a
/// session of its own, a starter that goes after 1.5 s). Writes its number into `$1` and
/// each job's into `$1.job`.
#[cfg(target_os = "macos")]
fn a_loop_that_starts_jobs(out: &Path) -> PathBuf {
    let looping = out.join("loop.sh");
    std::fs::write(
        &looping,
        "echo $$ > \"$1\"\n\
         while :; do\n\
           if [ -e \"$1.go\" ]; then rm -f \"$1.go\"\n\
             perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1.job\" &\n\
           fi\n\
           sleep 0.2\n\
         done\n",
    )
    .unwrap();
    let starter = out.join("start-loop.sh");
    std::fs::write(
        &starter,
        format!(
            "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} \"$1\" < /dev/null > /dev/null 2>&1 &\nsleep 1.5\n",
            looping.display()
        ),
    )
    .unwrap();
    starter
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_host_ended_terminal_left_starts_a_job_while_the_next_terminal_runs_and_both_are_left_alone() {
    // w1's first terminal leaves a loop in the project's folder; the person stops w1 (the host ends
    // that terminal while it lives: its rows are marked) and starts it again; while the
    // second terminal is in a turn, the loop starts a job. The job is not written down as
    // the second terminal's, nor as the first's, which is gone. The host is killed: at
    // Resume the loop is left alone and said as left by a terminal the board itself
    // ended; the job, which nobody saw start and whose starter still runs, is left alone
    // and not spoken of.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("loop.pid");
    let job_at = out.join("loop.pid.job");
    let _ends = EndsItsOwn { files: vec![left.clone(), job_at.clone()], mark: out.to_string_lossy().into_owned() };
    let starter = a_loop_that_starts_jobs(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", starter.display(), left.display()),
            "cf4 inbox > /dev/null; sleep 600",
            "cf4 inbox > /dev/null; cf4 task finish 'back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the loop to run", || number_in(&left).is_some());
    let looper = number_in(&left).unwrap();
    wait(10, "the loop to be written down as w1's", || is_written_down_as(&scene, "w1", looper));
    std::thread::sleep(Duration::from_secs(2));
    scene.cf4(&["team", "stop", "w1"]);
    assert!(is_running(looper), "the stop ended the loop");
    scene.cf4(&["team", "start", "w1"]);
    wait(20, "w1's second terminal", || member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    // The loop starts a job while the second terminal is in its turn.
    std::fs::write(out.join("loop.pid.go"), "").unwrap();
    wait(10, "the job to run", || number_in(&job_at).is_some());
    let job = number_in(&job_at).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let store = store_of(&scene);
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, "w1").unwrap().unwrap();
    let rows = store.member_processes(member.id).unwrap();
    let of =
        |pid: u32| rows.iter().filter(|row| row.pid == pid).map(|row| (row.terminal, row.closed)).collect::<Vec<_>>();
    assert!(of(job).is_empty(), "the job was written down: {:?}", of(job));
    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(looper) && is_running(job), "what a host-ended terminal left was ended: {said}");
    let alone = said.split("; ").find(|part| part.contains("the board itself ended")).unwrap_or_default();
    assert!(alone.contains(&format!("(pid {looper})")), "{said}");
    assert!(!said.contains(&format!("(pid {job})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_host_that_only_lists_ends_nothing_and_says_what_it_found() {
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    // The host that comes after it only lists.
    scene.open_again_only_listing(&STAND_IN);
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(is_running(command), "a host that only lists ended it");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("nothing is ended here, only listed") && said.contains(&format!("(pid {command})")),
        "{said}"
    );
}

/// A measurement, not a check: how much is written down through a turn that starts many
/// processes, as a build does, and how long one look takes with that much in the store.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement; run by name"]
fn measure_what_is_written_down_through_a_turn_that_starts_many_processes() {
    use cf_process::identity;
    let scene = Scene::new(Door::TypedLine);
    // Six hundred commands, sixteen at a time, each with a shell and a program of its
    // own that lives a little under half a second: twelve hundred processes in a turn.
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; seq 1 600 | xargs -n1 -P 16 sh -c 'sleep 0.4'; cf4 task finish 'built'"],
    );
    let began = Instant::now();
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let took = began.elapsed();
    let store = cf_ledger::Ledger::open(&scene.root.join("board.sqlite3")).unwrap();
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, "w1").unwrap().unwrap();
    let rows = store.member_processes(member.id).unwrap();
    let read = Instant::now();
    let seen: Vec<identity::Seen> = store
        .member_processes(member.id)
        .unwrap()
        .into_iter()
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let read = read.elapsed();
    let look = Instant::now();
    let live = identity::all().unwrap();
    let named = identity::theirs(&live, &seen, None, &|_| true);
    let look = look.elapsed();
    let _ = writeln!(
        std::io::stdout(),
        "a turn of {took:?} that started about 1200 processes: {} rows written down; reading them back {read:?}; \
         one reading of all {} processes and the rule {look:?}; {} named now",
        rows.len(),
        live.len(),
        named.len()
    );
}

const STAND_IN: Scripted = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };

#[test]
fn a_project_opens_paused_and_one_resume_brings_its_members_back() {
    // The owner, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and
    // each worker with unfinished work, in their own conversations. A member I explicitly
    // stopped stays stopped."
    let mut scene = Scene::apart();
    let (chief_read, w1_read) = (scene.o("chief-read.txt"), scene.o("w1-read.txt"));
    scene.member("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {chief_read}")]);
    scene.member(
        "w1",
        "worker",
        &[
            // In the middle of its task when the host goes.
            "cf4 inbox > /dev/null; sleep 600",
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.member_tiered("w2", "worker", "complex", &["cf4 inbox > /dev/null; sleep 600"; 4]);
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Wait", "--brief", "Wait.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);
    // The person stops w2 themselves.
    scene.cf4(&["team", "stop", "w2"]);

    scene.kill_host();
    scene.open_again(&STAND_IN);

    // Paused: nothing is started, though something waits for the Chief; and it is said.
    scene.cf4(&["say", "chief", "Are you there?"]);
    std::thread::sleep(Duration::from_secs(2));
    let board = scene.cf4(&["board"]);
    assert!(board.contains("Paused"), "{board}");
    assert!(board.contains("cf4 project resume"), "{board}");
    for name in ["chief", "w1", "w2"] {
        assert!(!member_shown(&scene, name).running, "{name} was started in a paused project\n{board}");
    }
    let held = member_shown(&scene, "chief").held.unwrap_or_default();
    assert!(held.contains("paused"), "{held}");
    // And nobody is told that a member was not reached: nothing was tried.
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");

    // One Resume: the Chief is back and reads what waited; the worker with unfinished work
    // is back in the project's folder, is told to go on, and finishes. The member the person stopped
    // stays stopped.
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("chief") && resumed.contains("w1"), "{resumed}");
    assert!(!scene.cf4(&["board"]).contains("Paused"));
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    // Nothing of its earlier terminal was ended, and nothing of that is said to it.
    assert!(
        !scene.out("w1-read.txt").contains("asked to end before this terminal started"),
        "{}",
        scene.out("w1-read.txt")
    );
    let w2 = member_shown(&scene, "w2");
    assert!(!w2.running && w2.stopped, "{w2:?}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));

    // Each in its own conversation: the stand-in was started on a name, and taken up on
    // that same name.
    for name in ["chief", "w1"] {
        let started = std::fs::read_to_string(scene.root.join(format!("{name}.steps.conversations"))).unwrap();
        let lines: Vec<&str> = started.lines().collect();
        assert_eq!(lines.len(), 2, "{name}: {started}");
        let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
        assert!(!first.is_empty() && first == again, "{name}: {started}");
    }

    // Closed with a worker in the middle of its task: its terminals end and it is paused
    // again; no member is marked stopped by it, and nobody is told that a terminal ended in
    // the middle of a task. It was the person's doing.
    scene.member_tiered(
        "w3",
        "worker",
        "light",
        &["cf4 inbox > /dev/null; sleep 600", "cf4 inbox > /dev/null; cf4 task finish 'went on'"],
    );
    scene.cf4(&["task", "new", "Wait too", "--brief", "Wait.", "--to", "w3"]);
    scene.wait_task("T-3", TaskState::Working);
    let waiting_for_the_chief = member_shown(&scene, "chief").unread;
    let closed = scene.cf4(&["project", "close"]);
    assert!(closed.contains("chief") && closed.contains("w3"), "{closed}");
    assert!(scene.cf4(&["board"]).contains("Paused"));
    std::thread::sleep(Duration::from_millis(1500));
    for name in ["chief", "w3"] {
        let member = member_shown(&scene, name);
        assert!(!member.running && !member.stopped, "{member:?}");
    }
    assert_eq!(
        member_shown(&scene, "chief").unread,
        waiting_for_the_chief,
        "the Chief was told of a terminal the person closed"
    );
    assert!(!scene.cf4(&["inbox"]).contains("terminal ended"));
    // Resumed once more, the worker that was in the middle goes on, and finishes.
    scene.cf4(&["project", "resume"]);
    scene.wait_task("T-3", TaskState::Done);
}

#[test]
fn a_harness_that_names_its_own_session_is_taken_up_by_the_name_the_board_heard() {
    // Codex names its own session; the board hears the name with the agent's first call,
    // and that is the name its conversation is taken up by.
    let harness = Scripted { door: Door::Command, start: Start::Normal, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.member("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    // Written down as it was heard: the stand-in calls its session "sess-1".
    assert_eq!(store_of(&scene).conversation_of(1, None).unwrap(), Some(("scripted".to_owned(), "sess-1".to_owned())));
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up sess-1");
}

/// Devin names its own session and hands the name to no command: it writes the conversation it
/// is in, under its name, to the one record the launch names, whichever conversation that is.
/// The board reads the name there as each turn ends, and takes the conversation up by it; one
/// begun anew in its terminal (`/new`) is followed. What was said in it is in its history.
#[test]
fn a_harness_that_names_its_conversation_in_its_record_is_followed_and_taken_up_by_that_name() {
    let harness =
        Scripted { door: Door::TypedLine, start: Start::NamesInItsRecord, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    let own = scene.root.join("chief.steps.own-session");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {read}"),
            // Begun anew, as by `/new`: its log names the new one at once, as Devin's does.
            &format!(
                "echo rec-anew > {}; printf 'session\\trec-anew\\n' >> \"$STANDIN_SESSION_LOG\"; cf4 inbox > /dev/null",
                own.display()
            ),
        ],
    );
    let named = |scene: &Scene, name: &str| {
        store_of(scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), name.to_owned()))
    };
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief's conversation named as its record names it", || named(&scene, "rec-1"));
    let history = scene.cf4(&["history", "--of", "chief"]);
    assert!(history.contains("turn 1"), "{history}");

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up rec-1");
    wait(10, "its second turn in its history", || scene.cf4(&["history", "--of", "chief"]).contains("turn 2"));

    // A conversation begun anew in its terminal is followed as its turn ends.
    scene.cf4(&["say", "chief", "Once more."]);
    wait(10, "the Chief's new conversation named as its record names it", || named(&scene, "rec-anew"));
    wait(10, "its third turn in its history", || scene.cf4(&["history", "--of", "chief"]).contains("turn 3"));
    // The conversation it left is kept for its history, as one a Switch ends is, with what was
    // said in it.
    let history = scene.cf4(&["history", "--of", "chief"]);
    let (earlier, now) = history.split_once("── the Chief on scripted, now").unwrap_or_else(|| panic!("{history}"));
    assert!(earlier.contains("── the Chief on scripted, ") && earlier.contains("turn 1"), "{history}");
    assert!(earlier.contains("turn 2") && !earlier.contains("turn 3"), "{history}");
    // Its record has moved on to the new conversation: what was copied of the one it left is all
    // of it, and its heading says nothing is missing.
    assert!(!earlier.contains("(when it was last copied") && !earlier.contains("another conversation"), "{history}");
    assert!(now.contains("turn 3") && !now.contains("turn 1"), "{history}");
    assert_eq!(store_of(&scene).earlier_conversations(1).unwrap().len(), 1);
}

/// Codex names its own session, and its agent's calls carry the name: one begun anew in its
/// terminal (`/new`, a new thread) is heard with the next call. The conversation it left is kept
/// for its history, as one a Switch ends is.
#[test]
fn a_conversation_the_agent_left_for_a_new_one_is_kept_for_its_history() {
    let harness = Scripted { door: Door::Command, start: Start::Normal, briefed: true, says: Says::Nothing };
    let scene = Scene::on(|root| Host::apart(root, &harness));
    scene.member("chief", "chief", &["cf4 inbox > /dev/null && STANDIN_SESSION=sess-2 cf4 board > /dev/null"]);
    scene.cf4(&["say", "chief", "Hello."]);
    let named = |name: &str| {
        store_of(&scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), name.to_owned()))
    };
    wait(10, "the Chief's new conversation heard", || named("sess-2"));
    let earlier = store_of(&scene).earlier_conversations(1).unwrap();
    assert_eq!(earlier.iter().map(|one| one.name.as_deref()).collect::<Vec<_>>(), [Some("sess-1")], "{earlier:?}");
    assert!(!earlier[0].cut);
    let history = scene.cf4(&["history", "--of", "chief"]);
    let (left, now) = history.split_once("── the Chief on scripted, now").unwrap_or_else(|| panic!("{history}"));
    // What was written to it before it was left is told with the conversation it left.
    assert!(left.contains("── the Chief on scripted, ") && left.contains("Hello."), "{history}");
    assert!(!now.contains("Hello."), "{history}");
}

/// Devin writes its record only as a turn ends, and names the session it is in in its wire log
/// from the moment it is in it: read as each turn begins, a terminal stopped in the middle of
/// its first turn comes back to that conversation.
#[test]
fn a_terminal_stopped_in_its_first_turn_is_taken_up_by_the_name_its_log_gave() {
    let harness =
        Scripted { door: Door::TypedLine, start: Start::NamesInItsRecord, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    let busy = scene.o("busy");
    scene.member(
        "chief",
        "chief",
        &[&format!("cf4 inbox > /dev/null; touch {busy}; sleep 60"), &format!("cf4 inbox > {read}")],
    );
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief in its first turn", || scene.out.join("busy").exists());
    wait(10, "the Chief's conversation named as its turn began", || {
        store_of(&scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), "rec-1".to_owned()))
    });
    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up rec-1");
}

#[test]
fn a_conversation_that_cannot_be_taken_up_gets_one_start_as_a_new_one() {
    // Claude Code ends at once when it is asked to resume a name it has no conversation
    // for: one that never had a turn, or one it was kept from saving. The member would sit
    // there with "its harness ended as it started". It is started once more, on a new
    // conversation, and its line says so.
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.member("chief", "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "the Chief to read on a new conversation", || scene.out("chief-read.txt").contains("Are you there?"));

    // Started on a name; taken up on it, which ended at once; started on another.
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 3, "{started}");
    let first = lines[0].strip_prefix("new ").unwrap();
    assert_eq!(lines[1], format!("taken up {first}"));
    let second = lines[2].strip_prefix("new ").unwrap_or_else(|| panic!("{started}"));
    assert_ne!(first, second);
    // Said on its line, and nobody is told that a terminal ended or could not be started.
    let chief = member_shown(&scene, "chief");
    assert!(chief.running, "{chief:?}");
    assert_eq!(chief.note.as_deref(), Some("its conversation could not be taken up; it was started on a new one"));
    assert!(scene.cf4(&["board"]).contains("note: its conversation could not be taken up"));
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

/// What waits unread for a team member, by kind and task, as the store has it.
fn waiting_for(scene: &Scene, name: &str) -> Vec<(cf_proto::MessageKind, Option<i64>)> {
    let store = store_of(scene);
    let project = store.projects().unwrap()[0].id;
    let member = store.member_by_name(project, name).unwrap().unwrap();
    store.unread_for_member(member.id).unwrap().iter().map(|m| (m.kind, m.task_id)).collect()
}

const LEAD_OPENS_AND_GIVES: &str = "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'A file hello.txt holding the single word hi.' > /dev/null && cf4 task new 'Write hi' --brief 'Write the single word hi into hello.txt.' --to w1 > /dev/null";
const LEAD_CHECKS_AND_FINISHES: &str = "cf4 inbox > /dev/null && grep -qx hi hello.txt && cf4 task accept T-2 > /dev/null && cf4 task finish 'hello.txt holds hi: w1 wrote it, and I read it myself' > /dev/null";
const WORKER_WRITES_HI: &str =
    "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'wrote hi into hello.txt'";

/// The Lead demo on the stand-in. The person briefs a lead while the Chief is stopped. The
/// lead builds A (T-1) with w1, finishes it, and starts B (T-3) at once, giving its task (T-4)
/// to w2. Away the whole time, the Chief is brought nothing but A's one result. Brought back,
/// it finds that hello.txt was changed (a planted defect) and sends A back while B is under way;
/// the lead fixes A beside B and finishes it again; the Chief checks A, and then B. The demo's
/// verdict passes, and nothing was relayed.
#[test]
fn a_lead_finishes_a_and_starts_b_while_the_chief_is_away_and_the_chief_sends_a_defect_of_a_back_while_b_is_under_way()
{
    let scene = Scene::new(Door::TypedLine);
    let (chief_read, lead_read, go_b) = (scene.o("chief-read.txt"), scene.o("lead-read.txt"), scene.o("go-b"));
    scene.member(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {chief_read} && (grep -qx hi hello.txt || cf4 task rework T-1 \"hello.txt holds $(cat hello.txt), not hi\" > /dev/null)"),
            &format!("cf4 inbox >> {chief_read} && grep -qx hi hello.txt && cf4 task check T-1 'read hello.txt: it holds hi' > /dev/null"),
            &format!("cf4 inbox >> {chief_read} && grep -qx bye bye.txt && cf4 task check T-3 'read bye.txt: it holds bye' > /dev/null"),
        ],
    );
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            LEAD_OPENS_AND_GIVES,
            &format!(
                "{LEAD_CHECKS_AND_FINISHES} && cf4 feature open 'Say bye' --brief 'bye.txt holding bye' > /dev/null && \
                 cf4 task new 'Write bye' --brief 'Write the single word bye into bye.txt.' --to w2 > /dev/null"
            ),
            &format!("cf4 inbox > {lead_read} && echo hi > hello.txt && cf4 task finish T-1 'hello.txt holds hi again; I read it' > /dev/null"),
            "cf4 inbox > /dev/null && grep -qx bye bye.txt && cf4 task accept T-4 > /dev/null && cf4 task finish 'bye.txt holds bye; I read it' > /dev/null",
        ],
    );
    scene.member("w1", "worker", &[WORKER_WRITES_HI]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null && while [ ! -f {go_b} ]; do sleep 0.1; done && echo bye > bye.txt && cf4 task finish 'wrote bye'")],
    );
    scene.cf4(&["say", "lead1", "A, then B: hello.txt holding hi, then bye.txt holding bye."]);

    // Away: A finished, B in hand, A's one result waiting for the Chief, said by the demo's
    // own first look.
    let away = Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict"))
        .args(["--lead-away", "lead1"])
        .args([scene.project.as_os_str()])
        .args(["30"])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&away.stdout);
    assert!(away.success() && said.ends_with("FEATURES T-1 T-3\n"), "{said}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Finished), "the lead accepted its worker's task");
    assert!(scene.cf4(&["board"]).contains("T-1  finished by lead1  lead1  Say hi"), "{}", scene.cf4(&["board"]));
    assert!(member_shown(&scene, "lead1").running, "a lead's terminal is its own across its features");
    assert_eq!(waiting_for(&scene, "chief"), [(cf_proto::MessageKind::Result, Some(1))]);

    // The planted defect, and the Chief back.
    std::fs::write(scene.project.join("hello.txt"), "hi!\n").unwrap();
    scene.cf4(&["team", "start", "chief"]);
    scene.wait_task("T-1", TaskState::Reopened);
    // B, and its worker's task, go on as they were.
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    // Fixed beside B and finished again; only then may B's worker finish.
    scene.wait_task("T-1", TaskState::Checked);
    let defect = scene.out("lead-read.txt");
    assert!(defect.contains("task from chief · T-1") && defect.contains("hello.txt holds hi!, not hi"), "{defect}");
    assert!(defect.contains("T-3 stays in your hand as it is"), "{defect}");
    std::fs::write(&go_b, "").unwrap();
    scene.wait_task("T-3", TaskState::Checked);

    let brought = scene.out("chief-read.txt");
    assert_eq!(brought.matches("result from lead1 · T-1").count(), 2, "one for each finish: {brought}");
    assert_eq!(brought.matches("result from lead1 · T-3").count(), 1, "{brought}");
    assert!(brought.contains("cf4 task check T-1"), "{brought}");
    let checked = scene.cf4(&["task", "show", "T-1"]);
    assert!(checked.contains("Checked by chief: read hello.txt: it holds hi"), "{checked}");
    // What the Chief verified is written to the person by the board, in the Chief's words.
    let for_you = scene.cf4(&["messages"]);
    assert!(
        for_you.contains("T-1, finished by lead1, is checked. What I verified myself: read hello.txt: it holds hi"),
        "{for_you}"
    );

    let done = Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict"))
        .args(["--lead-demo", "lead1"])
        .args([scene.project.as_os_str()])
        .args(["30", "T-1", "hello.txt", "hi", "T-3", "bye.txt", "bye"])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(done.success() && said.starts_with("DEMO PASSED") && said.contains("while T-3 was under way"), "{said}");
}

/// The lead's finish and its result for the Chief are one change: a host that ends between
/// them keeps neither, and the lead's finish made again brings the Chief one result.
#[test]
fn a_leads_finish_and_its_result_are_kept_whole_or_not_at_all() {
    let mut scene = Scene::apart_crashing_at("a task reported, its result not yet queued");
    let (first, again) = (scene.o("finish-1.txt"), scene.o("finish-2.txt"));
    scene.member("chief", "chief", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            &format!(
                "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && \
                 cf4 task finish 'hello.txt holds hi' > {first} 2>&1"
            ),
            &format!("cf4 inbox > /dev/null; cf4 task finish 'hello.txt holds hi' > {again} 2>&1; cf4 task finish T-1 'again' >> {again} 2>&1"),
        ],
    );
    scene.cf4(&["say", "lead1", "Open your feature and finish it."]);
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The feature was opened in a change of its own and stays; its finish was not kept, and
    // nor was its result.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "the finish was not kept");
    assert!(waiting_for(&scene, "chief").is_empty(), "nor its result");
    scene.cf4(&["project", "resume"]);
    scene.cf4(&["say", "lead1", "Finish it again."]);
    wait(30, "the lead's finish made again", || scene.out("finish-2.txt").contains("finished already"));
    let said = scene.out("finish-2.txt");
    assert!(said.starts_with("T-1  finished  lead1  Say hi"), "{said}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    // One result for the Chief; the finish made a second time was refused, and queued none.
    assert_eq!(waiting_for(&scene, "chief"), [(cf_proto::MessageKind::Result, Some(1))]);
}

/// A feature given to a lead by the person, as a task: the lead finishes it, and its result
/// goes to the Chief, which checks it rather than accepting it. Sent back after the lead has
/// opened its next, it is reopened beside that one, which stays in the lead's hand.
#[test]
fn a_feature_given_to_a_lead_is_finished_by_it_checked_by_the_chief_and_comes_back_beside_the_next() {
    let scene = Scene::new(Door::TypedLine);
    let (rework, accept, chief_read) = (scene.o("rework.txt"), scene.o("accept.txt"), scene.o("chief-read.txt"));
    scene.member(
        "chief",
        "chief",
        &[
            &format!("cf4 inbox > {chief_read}; cf4 task accept T-1 > {accept} 2>&1; cf4 task check T-1 'read hello.txt: hi' > /dev/null"),
            &format!("cf4 inbox > /dev/null; cf4 task rework T-1 'hello.txt must also say bye' > {rework} 2>&1"),
        ],
    );
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi; I wrote and read it myself' > /dev/null",
            "cf4 inbox > /dev/null && cf4 feature open 'Next' --brief 'another feature' > /dev/null && cf4 task new 'Part' --to w1 > /dev/null",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    // Given by the person, as a task: the lead holds it, and its result goes to the Chief.
    let given = scene.cf4(&["task", "new", "Say hi", "--brief", "hello.txt holding hi", "--to", "lead1"]);
    assert!(given.starts_with("T-1  queued  lead1  Say hi"), "{given}");
    scene.wait_task("T-1", TaskState::Checked);
    assert!(
        scene.out("chief-read.txt").contains("T-1 is finished by its lead, lead1"),
        "{}",
        scene.out("chief-read.txt")
    );
    // An accept is not a check: refused, with how to record one.
    assert!(scene.out("accept.txt").contains("cf4 task check T-1"), "{}", scene.out("accept.txt"));
    scene.cf4(&["say", "lead1", "Open the next one."]);
    scene.wait_task("T-2", TaskState::Working);
    // Its task read by w1 before anything is sent back, so that what is seen after is what
    // the send-back left.
    scene.wait_task("T-3", TaskState::Working);
    scene.cf4(&["say", "chief", "Send T-1 back."]);
    scene.wait_task("T-1", TaskState::Reopened);
    let said = scene.out("rework.txt");
    assert!(said.starts_with("T-1  reopened  lead1  Say hi"), "{said}");
    // The next stays in the lead's hand, and its task out with w1.
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
}

/// The person's own flow, as the window's new-project form makes it: a plain folder, one lead
/// and no Chief, with its own hands on. The lead's terminal is started with the project; it is
/// told at its start that it does the work itself; briefed, it does the work itself (no worker
/// task), and its one result comes to the person. Turned off, it is told so, once.
#[test]
fn a_project_with_one_lead_and_no_chief_starts_its_lead_and_brings_you_its_result() {
    // Briefed with its first read, so that what it was told is in what it read.
    let scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing });
    let folder = scene.root.join("fresh");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("README.md"), "fresh\n").unwrap();
    let (first, told) = (scene.o("first-read.txt"), scene.o("told.txt"));
    let lead_steps = scene.root.join("lead1.steps");
    std::fs::write(
        &lead_steps,
        format!(
            "cf4 inbox > {first} && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi; I wrote it and read it myself' > /dev/null\ncf4 inbox > {told}\n"
        ),
    )
    .unwrap();
    let worker_steps = scene.root.join("w1.steps");
    std::fs::write(&worker_steps, "cf4 inbox > /dev/null\n").unwrap();
    let spec = |name: &str, role, steps: &Path, own_hands| cf_proto::board::MemberSpec {
        tier: None,
        roles: Vec::new(),
        backup_of: None,
        name: name.to_owned(),
        role,
        harness: "scripted".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: vec![steps.to_string_lossy().into_owned()],
        own_hands,
    };
    let started = asked(
        &scene,
        cf_proto::BoardCall::ProjectStart {
            dir: folder.to_string_lossy().into_owned(),
            name: Some("Solo".to_owned()),
            members: vec![
                spec("lead1", cf_proto::MemberRole::Lead, &lead_steps, true),
                spec("w1", cf_proto::MemberRole::Worker, &worker_steps, false),
            ],
        },
    );
    let HostResponse::Board { reply } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { chief_failed, not_started, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!((chief_failed, not_started), (None, Vec::new()));
    let cf4 = |args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "solo"])
            .args(args)
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        assert!(done.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    // The lead's terminal is up with the project, before anything is written to it.
    wait(10, "the lead's terminal", || {
        cf4(&["board"]).lines().any(|line| line.starts_with("  lead1  lead (own hands)  scripted  idle"))
    });
    cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    wait(20, "the lead's finish", || cf4(&["board"]).contains("T-1  finished by lead1"));
    let read = scene.out("first-read.txt");
    assert!(read.contains("Do with your own hands is on") && !read.contains("own hands is off"), "{read}");
    // It did the work itself: no task was given to a worker.
    assert!(!cf4(&["board"]).contains("T-2"), "{}", cf4(&["board"]));
    // Its one result came to the person.
    let yours = cf4(&["messages"]);
    assert_eq!(yours.matches("result from lead1 · T-1").count(), 1, "{yours}");
    // Turned off: told once.
    assert!(cf4(&["team", "hands", "lead1", "off"]).contains("lead1's own hands is off"));
    cf4(&["team", "hands", "lead1", "off"]);
    wait(20, "the lead to be told", || scene.out("told.txt").contains("turned \"do with your own hands\" off"));
    assert_eq!(scene.out("told.txt").matches("own hands").count(), 1, "{}", scene.out("told.txt"));
    assert!(cf4(&["board"]).contains("lead1  lead  scripted"));
}

/// A project with two leads and no Chief, across a host that was killed: opened again it is
/// paused, with lead1's feature and its worker's task as they were; what you wrote while it was
/// paused waits; one Resume brings back both leads (lead2 holds nothing, and is there for you to
/// brief), lead1 in its own conversation, and the worker in the middle of its task, which goes
/// on; lead1 finishes, and its one result comes to you.
#[test]
fn a_project_with_leads_and_no_chief_comes_back_whole_after_a_host_that_was_killed() {
    let mut scene = Scene::apart();
    let (after, lead2_read) = (scene.o("lead1-after.txt"), scene.o("lead2-read.txt"));
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox > /dev/null && cf4 feature open 'One' --brief 'one.txt holding one' > /dev/null && cf4 task new 'Write one' --brief 'Write one into one.txt.' --to w1 > /dev/null",
            &format!("cf4 inbox > {after}"),
            "cf4 inbox > /dev/null && grep -qx one one.txt && cf4 task accept T-2 > /dev/null && cf4 task finish 'one.txt holds one' > /dev/null",
        ],
    );
    scene.member("lead2", "lead", &[&format!("cf4 inbox > {lead2_read}")]);
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null; sleep 600", "cf4 inbox > /dev/null; echo one > one.txt; cf4 task finish 'wrote one'"],
    );
    scene.cf4(&["say", "lead1", "Get one.txt holding one added."]);
    scene.wait_task("T-2", TaskState::Working);

    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let board = scene.cf4(&["board"]);
    assert!(board.contains("Paused"), "{board}");
    assert_eq!(
        (scene.task_state("T-1"), scene.task_state("T-2")),
        (Some(TaskState::Working), Some(TaskState::Working))
    );
    // Written while paused: it waits, and nobody is started for it.
    scene.cf4(&["say", "lead1", "Are you there?"]);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(!member_shown(&scene, "lead1").running);

    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("lead1") && resumed.contains("lead2") && resumed.contains("w1"), "{resumed}");
    wait(20, "lead1 to read what waited", || scene.out("lead1-after.txt").contains("Are you there?"));
    // In its own conversation: started on a name, and taken up on that same name.
    let started = std::fs::read_to_string(scene.root.join("lead1.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert_eq!(lines[1].strip_prefix("taken up "), lines[0].strip_prefix("new "), "{started}");
    // lead2, holding nothing, is up for you to brief.
    assert!(member_shown(&scene, "lead2").running);
    // The worker goes on, and lead1's feature comes to you once.
    wait(30, "lead1's finish", || scene.cf4(&["board"]).contains("T-1  finished by lead1"));
    assert_eq!(scene.cf4(&["messages"]).matches("result from lead1 · T-1").count(), 1);
}

/// One step for each turn of a worker's stand-in that holds tasks in terminals of their own:
/// the task's number is the end of the terminal's pass. Each turn writes down which
/// conversation that terminal was started on, then does what `then` says with `$t`, the task's
/// number. The same line many times: two terminals that turn at once share the steps file.
fn steps_of_each_task(scene: &Scene, then: &str) -> Vec<String> {
    let line = format!(
        "t=${{CF4_TASK:-${{CF4_MEMBER##*/}}}}; echo \"$t $STANDIN_CONVERSATION\" >> {convs}; {then}",
        convs = scene.o("convs")
    );
    vec![line; 8]
}

/// Each task's conversations, in the order its terminals were started on them, as the
/// stand-in's turns wrote them down: `(task, "new <name>" | "taken up <name>")`.
fn conversations_of_each_task(scene: &Scene) -> Vec<(String, String)> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for line in scene.out("convs").lines() {
        let (task, conversation) = line.split_once(' ').unwrap();
        let one = (task.to_owned(), conversation.to_owned());
        if !seen.contains(&one) {
            seen.push(one);
        }
    }
    seen
}

/// Through the host: a worker is given two tasks at once, one by tier and one by name. Each is
/// given at once and runs in a terminal of its own, on a conversation of its own, and reads
/// its own task and nothing of the other's. Each is finished and accepted apart: accepting the
/// first ends its terminal alone, and the second goes on in its own until it is accepted too.
#[test]
fn two_tasks_given_to_one_worker_at_once_run_in_terminals_of_their_own_and_are_accepted_apart() {
    let scene = Scene::new(Door::TypedLine);
    // The second task's terminal holds its turn until it is let go.
    std::fs::write(scene.out.join("hold-2"), "").unwrap();
    let then = format!(
        "cf4 inbox > {out}/read-$t.txt; if [ -f {out}/hold-$t ]; then while [ ! -f {out}/go-$t ]; do sleep 0.1; done; fi; \
         cf4 task finish \"did T-$t\" > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("w1", "worker", "standard", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    let by_tier = scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    assert!(by_tier.starts_with("T-1  queued  w1  A"), "{by_tier}");
    // It holds T-1: T-2 is given all the same, at once, and does not wait in a line.
    let by_name = scene.cf4(&["task", "new", "B", "--brief", "Do B.", "--to", "w1"]);
    assert!(by_name.starts_with("T-2  queued  w1  B"), "{by_name}");
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Working);
    // Each terminal read its own task, and nothing of the other's.
    let (read_1, read_2) = (scene.out("read-1.txt"), scene.out("read-2.txt"));
    assert!(read_1.contains("T-1: A") && !read_1.contains("T-2"), "{read_1}");
    assert!(read_2.contains("T-2: B") && !read_2.contains("T-1"), "{read_2}");
    // Each was started on a new conversation of its own, written down for its task.
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    assert_eq!(started.lines().filter(|line| line.starts_with("new ")).count(), 2, "{started}");
    let conversations = conversations_of_each_task(&scene);
    assert_eq!(conversations.len(), 2, "{conversations:?}");
    assert_ne!(conversations[0].1, conversations[1].1, "{conversations:?}");
    let store = store_of(&scene);
    let w1 = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
    for (task, conversation) in &conversations {
        let kept =
            store.conversation_of(w1.id, Some(task.parse().unwrap())).unwrap().map(|(_, name)| format!("new {name}"));
        assert_eq!(kept.as_deref(), Some(conversation.as_str()), "T-{task}");
    }
    // Two terminals on the board, oldest task first, each under w1's line.
    let shown = member_shown(&scene, "w1");
    let tasks: Vec<Option<&str>> = shown.terminals.iter().map(|terminal| terminal.task.as_deref()).collect();
    assert_eq!(tasks, [Some("T-1"), Some("T-2")], "{shown:?}");
    assert!(shown.terminals.iter().all(|terminal| terminal.running), "{shown:?}");
    let second = shown.terminals[1].pane_id.clone();
    assert_eq!(shown.pane_id.as_deref(), Some(shown.terminals[0].pane_id.as_str()));
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("holds T-1, T-2")
            && board.contains("\n    T-1's terminal: ")
            && board.contains("\n    T-2's terminal: working"),
        "{board}"
    );

    // T-1 accepted while T-2's terminal is in the middle of its turn: only T-1's ends.
    scene.accept("T-1");
    let shown = member_shown(&scene, "w1");
    let tasks: Vec<Option<&str>> = shown.terminals.iter().map(|terminal| terminal.task.as_deref()).collect();
    assert_eq!(tasks, [Some("T-2")], "{shown:?}");
    assert_eq!(shown.terminals[0].pane_id, second, "T-2's terminal is the one it had");
    assert!(shown.terminals[0].running && shown.running, "{shown:?}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));

    // Let go, T-2 is finished in its own terminal and accepted apart.
    std::fs::write(scene.out.join("go-2"), "").unwrap();
    scene.wait_task("T-2", TaskState::Done);
    scene.accept("T-2");
    let shown = member_shown(&scene, "w1");
    assert!(shown.terminals.is_empty() && !shown.running, "{shown:?}");
    // Each terminal was started once, and nothing else was started for w1.
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 2, "{starts}");
    assert_eq!(scene.out("read-1.txt"), read_1, "T-1's terminal read nothing more");
}

/// A host killed while a worker holds two tasks, each in the middle of a turn in its own
/// terminal: started again and resumed, it brings each terminal back on that task's own
/// conversation, and each is finished and accepted.
#[test]
fn a_host_killed_while_a_worker_holds_two_tasks_brings_each_back_on_its_own_conversation() {
    let mut scene = Scene::apart();
    // A terminal's first turn reads its task and works on; one started again finishes it.
    let then = format!(
        "if [ -f {out}/went-$t ]; then cf4 inbox > {out}/again-$t.txt; cf4 task finish \"did T-$t\" > /dev/null; \
         else touch {out}/went-$t; cf4 inbox > {out}/read-$t.txt; sleep 60; fi",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("w1", "worker", "standard", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    scene.cf4(&["task", "new", "B", "--brief", "Do B.", "--to", "w1"]);
    wait(20, "both terminals to read their tasks", || {
        scene.out.join("went-1").exists() && scene.out.join("went-2").exists()
    });
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);
    let store = store_of(&scene);
    let w1 = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
    wait(20, "each task's conversation to be written down", || {
        [1, 2].iter().all(|task| store.conversation_of(w1.id, Some(*task)).unwrap().is_some())
    });
    drop(store);

    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let resumed = scene.cf4(&["project", "resume"]);
    assert!(resumed.contains("Started: w1"), "{resumed}");
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    // Each terminal took its own task's conversation up, by its name, and was told its own
    // task as it stands.
    let conversations = conversations_of_each_task(&scene);
    for task in ["1", "2"] {
        let of_it: Vec<&str> = conversations.iter().filter(|(t, _)| t == task).map(|(_, c)| c.as_str()).collect();
        assert_eq!(of_it.len(), 2, "T-{task}: {conversations:?}");
        assert_eq!(of_it[1].strip_prefix("taken up "), of_it[0].strip_prefix("new "), "T-{task}: {conversations:?}");
        let again = scene.out(&format!("again-{task}.txt"));
        let other = if task == "1" { "T-2" } else { "T-1" };
        assert!(again.contains(&format!("You hold T-{task}")) && !again.contains(other), "T-{task}: {again}");
    }
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    assert_eq!(started.lines().filter(|line| line.starts_with("taken up ")).count(), 2, "{started}");
    scene.accept("T-1");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Done));
    scene.accept("T-2");
    assert!(member_shown(&scene, "w1").terminals.is_empty());
}
/// Through the host and cf4: work given by role and tier goes to the member of its slot, and
/// the answer says to whom; a tier nobody of the role holds goes to the nearest one held, and
/// says so; with the slot's member stopped it waits in the slot's line, nobody's,
/// and the first of them started takes it and reads it. The board shows each member's tier and
/// whose line a task waits in.
#[test]
fn work_is_given_by_each_of_consensflow_3s_roles_and_tiers() {
    let scene = Scene::new(Door::TypedLine);
    for (name, role) in [("fd1", "frontend"), ("ar1", "architect"), ("re1", "researcher"), ("in1", "integrator")] {
        scene.member_tiered(
            name,
            role,
            "standard",
            &[&format!("cf4 inbox > {} && cf4 task finish 'done' > /dev/null", scene.o(&format!("{name}.txt")))],
        );
    }
    let board = scene.cf4(&["board"]);
    for line in [
        "  fd1  standard frontend  scripted",
        "  ar1  standard architect  scripted",
        "  re1  standard researcher  scripted",
        "  in1  standard integrator  scripted",
    ] {
        assert!(board.contains(line), "{line:?} in {board}");
    }
    for (title, role, name) in [
        ("Look", "frontend", "fd1"),
        ("Frame", "architect", "ar1"),
        ("Find", "researcher", "re1"),
        ("Bring together", "integrator", "in1"),
    ] {
        scene.cf4(&["task", "new", title, "--brief", &format!("{title}."), "--tier", "standard", "--role", role]);
        wait(20, &format!("{name} to read its task"), || scene.out(&format!("{name}.txt")).contains(title));
    }
    let refused = scene.cf4_fails(&["task", "new", "X", "--brief", "x", "--tier", "standard", "--role", "painter"]);
    assert!(
        refused.contains("worker, frontend, architect, researcher, advisor, reviewer, tester, integrator or designer"),
        "{refused}"
    );
}

#[test]
fn the_image_designer_runs_on_codex_alone_takes_its_task_with_no_tier_and_its_result_says_each_image() {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("d1.steps");
    // It saves a 512 by 256 PNG where the order says, and names it.
    std::fs::write(
        &file,
        "cf4 inbox > /dev/null && mkdir -p images && printf '\\211PNG\\r\\n\\032\\n\\0\\0\\0\\rIHDR\\0\\0\\2\\0\\0\\0\\1\\0' > images/logo.png && cf4 task finish 'images/logo.png' > /dev/null\n",
    )
    .unwrap();
    let file = file.to_string_lossy().into_owned();
    for (line, why) in [
        (vec!["team", "add", "d1", "--role", "designer", "--harness", "scripted", "--", &file], "runs on Codex"),
        (
            vec!["team", "add", "d1", "--role", "designer", "--harness", "codex", "--model", "m-1", "--", &file],
            "no model or effort",
        ),
        (
            vec!["team", "add", "d1", "--role", "designer", "--harness", "codex", "--tier", "light", "--", &file],
            "has no work tier",
        ),
    ] {
        let said = scene.cf4_fails(&line);
        assert!(said.contains(why), "{why:?} in {said}");
    }
    assert!(scene
        .cf4_fails(&["task", "new", "Logo", "--brief", "Draw it.", "--role", "designer"])
        .contains("this project has no image designer"));
    scene.cf4(&["team", "add", "d1", "--role", "designer", "--harness", "codex", "--", &file]);
    assert!(scene
        .cf4_fails(&["team", "add", "d2", "--role", "designer", "--harness", "codex"])
        .contains("a project has one image designer: @d1"));
    assert!(scene
        .cf4_fails(&["task", "new", "Logo", "--brief", "Draw it.", "--role", "designer", "--tier", "light"])
        .contains("has no tier"));
    scene.cf4(&[
        "task",
        "new",
        "Logo",
        "--brief",
        "A 512 by 256 logo, saved to images/logo.png.",
        "--role",
        "designer",
    ]);
    scene.wait_task("T-1", TaskState::Done);
    let shown = scene.cf4(&["task", "show", "T-1"]);
    assert!(shown.contains("· images/logo.png: a PNG image, 512 × 256, 24 bytes"), "{shown}");
}

#[test]
fn work_given_by_role_and_tier_goes_to_a_member_of_them_or_waits_in_their_line_while_each_is_stopped() {
    let scene = Scene::new(Door::TypedLine);
    // Each of r1's terminals reads its own task into a file of the task's, and reports.
    let then = format!(
        "cf4 inbox > {out}/r1-$t.txt && cf4 task finish \"reviewed T-$t\" > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("r1", "reviewer", "complex", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    scene.member_tiered("w1", "worker", "light", &["cf4 inbox > /dev/null && cf4 task finish 'did it' > /dev/null"]);
    let board = scene.cf4(&["board"]);
    assert!(
        board.contains("  r1  complex reviewer  scripted") && board.contains("  w1  light worker  scripted"),
        "{board}"
    );

    let review =
        scene.cf4(&["task", "new", "Review A", "--brief", "Review A.", "--tier", "complex", "--role", "reviewer"]);
    assert!(review.contains("Given by role and tier to r1, a complex reviewer."), "{review}");
    // Critical is held by no reviewer: it goes to complex, the nearest, whose only member holds
    // a task already and is given this one beside it.
    let beside =
        scene.cf4(&["task", "new", "Review B", "--brief", "Review B.", "--tier", "critical", "--role", "reviewer"]);
    assert!(beside.starts_with("T-2  queued  r1  Review B"), "{beside}");
    assert!(
        beside.contains("Given by role and tier to r1, a complex reviewer.")
            && beside.contains("No reviewer is critical: it went to the nearest tier held, complex."),
        "{beside}"
    );
    // The light worker is not given a reviewer's task.
    assert!(waiting_for(&scene, "w1").is_empty());
    // Made again: nothing new.
    let (ok, _, again) =
        scene.cf4_raw(&["task", "new", "Review B", "--brief", "Review B.", "--tier", "critical", "--role", "reviewer"]);
    assert!(!ok && again.contains("T-2 is this task, from you, with this title and brief, for the complex reviewers (r1 has it). Nothing new was made"), "{again}");
    // A member and a tier together, or a role with no tier, are refused.
    assert!(scene.cf4_raw(&["task", "new", "X", "--to", "w1", "--tier", "light"]).2.contains("not both"));
    assert!(scene.cf4_raw(&["task", "new", "X", "--role", "reviewer"]).2.contains("name the tier too"));
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert!(scene.out("r1-2.txt").contains("T-2: Review B"), "{}", scene.out("r1-2.txt"));
    scene.accept("T-1");
    scene.accept("T-2");

    // With the complex reviewer slot's member stopped by the person, the next waits for the slot,
    // nobody's, and r1 started takes it and reads it.
    scene.cf4(&["team", "stop", "r1"]);
    let lined =
        scene.cf4(&["task", "new", "Review C", "--brief", "Review C.", "--tier", "complex", "--role", "reviewer"]);
    assert!(lined.starts_with("T-3  in line  the complex reviewers  Review C"), "{lined}");
    assert!(
        lined.contains("It waits for the complex reviewer slot: no team member there is free to take it"),
        "{lined}"
    );
    scene.cf4(&["team", "start", "r1"]);
    scene.wait_task("T-3", TaskState::Done);
    assert!(scene.out("r1-3.txt").contains("T-3: Review C"), "{}", scene.out("r1-3.txt"));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-3").and_then(|t| t.assignee.clone()).as_deref(),
        Some("r1")
    );
    // The person changes a member's tier, at once; a lead's is refused.
    assert!(scene.cf4(&["team", "tier", "w1", "complex"]).contains("w1"));
    assert!(scene.cf4(&["board"]).contains("  w1  complex worker  scripted"), "{}", scene.cf4(&["board"]));
    assert!(scene
        .cf4_raw(&["team", "tier", "w1", "hard"])
        .2
        .contains("a work tier is critical, complex, standard or light"));
}

#[test]
fn a_slot_holds_one_team_member_and_a_task_for_an_empty_slot_waits_for_the_member_added_there() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &["cf4 inbox > /dev/null && cf4 task finish 'reviewed' > /dev/null"],
    );
    // Another in w1's slot is refused, naming whose, with its code on the wire.
    let refused = scene.cf4_fails(&["team", "add", "w2", "--harness", "scripted"]);
    assert!(refused.contains("the standard worker slot is @w1's: a role and tier holds one member"), "{refused}");
    let add = cf_proto::BoardCall::MemberAdd {
        name: "w2".to_owned(),
        role: cf_proto::MemberRole::Worker,
        tier: None,
        harness: "scripted".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    let HostResponse::Error { code, .. } = asked_of(&scene, Some("demo".to_owned()), add) else {
        panic!("w2 was added")
    };
    assert_eq!(code, "slot-taken");
    // w1 holds the reviewer's role at its tier too, and takes a standard reviewer's task.
    scene.cf4(&["team", "role", "w1", "add", "reviewer"]);
    assert!(
        scene.cf4(&["board"]).contains("  w1  standard worker and reviewer  scripted"),
        "{}",
        scene.cf4(&["board"])
    );
    let review =
        scene.cf4(&["task", "new", "Review", "--brief", "Review it.", "--tier", "standard", "--role", "reviewer"]);
    assert!(review.contains("Given by role and tier to w1, a standard reviewer."), "{review}");
    // No tester at all: a tester's task is not refused, it waits for the slot.
    let test = scene.cf4(&["task", "new", "Test it", "--brief", "Test it.", "--tier", "light", "--role", "tester"]);
    assert!(test.starts_with("T-2  in line  the light testers  Test it"), "{test}");
    assert!(test.contains("It waits for the light tester slot: no team member there is free to take it"), "{test}");
    // A tester added to that slot takes it at once.
    scene.member_tiered("t1", "tester", "light", &["cf4 inbox > /dev/null && cf4 task finish 'tested' > /dev/null"]);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-2").and_then(|t| t.assignee.clone()).as_deref(),
        Some("t1")
    );
    assert!(scene
        .cf4_fails(&["team", "role", "t1", "remove", "tester"])
        .contains("tester is t1's only role: remove the team member (cf4 team remove t1)"));
    // A backup: a member of its own, one a member, never given a task by name.
    let backup = scene.cf4(&["team", "backup", "w1", "--harness", "scripted"]);
    assert!(
        backup.contains("w1-backup (scripted) is w1's backup: it takes w1's tasks only when w1 cannot run them."),
        "{backup}"
    );
    assert!(
        scene.cf4(&["board"]).contains("  w1-backup  backup of w1 (standard worker)  scripted"),
        "{}",
        scene.cf4(&["board"])
    );
    assert!(scene
        .cf4_fails(&["team", "backup", "w1", "--harness", "scripted"])
        .contains("w1 has a backup, @w1-backup"));
    assert!(scene
        .cf4_fails(&["task", "new", "X", "--brief", "x", "--to", "w1-backup"])
        .contains("w1-backup is a backup"));
    // Taken off the team once what it holds is accepted, its backup with it; its slot is free.
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.cf4_fails(&["team", "remove", "w1"]).contains("w1 holds T-1 still"));
    scene.accept("T-1");
    assert_eq!(scene.cf4(&["team", "remove", "w1"]), "w1 is taken off the team, and its backup w1-backup with it.\n");
    let names: Vec<String> = scene.board().members.iter().map(|m| m.name.clone()).collect();
    assert!(!names.iter().any(|name| name.starts_with("w1")), "{names:?}");
    scene.member_tiered("w2", "worker", "standard", &[]);
}

/// A worker whose harness ends as it starts, each time, cannot run its task: the task is
/// moved to its backup, starts over there and finishes there, and the person, who gave it,
/// is told once.
#[test]
fn a_task_whose_member_cannot_start_starts_over_with_its_backup_and_its_giver_is_told_once() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered("w1", "worker", "standard", &["#dies"]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'built by the backup' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "scripted", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    assert!(scene.out("backup-read.txt").contains("T-1: Build"), "{}", scene.out("backup-read.txt"));
    assert_eq!(
        std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap().lines().count(),
        2,
        "w1 was tried twice"
    );
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its harness ended at start 2 times in a row). It finishes there."),
        "{told}"
    );
    assert!(!told.contains("has not reached"), "told once: {told}");
    assert!(member_shown(&scene, "w1").held.is_none(), "w1 holds nothing now");
}

/// The owner, 2026-12-03: "if I answer a task question and the primary reads it before failing,
/// the backup loses that decision. Please carry the task's questions and answers into the
/// handoff whether the primary read them or not. Use that case to test quota failover." w1 asks
/// you, you answer, and w1 reads the answer; then its provider refuses its next turn for quota,
/// as its harness's record says. The task goes to its backup, on another harness, with the
/// question and your answer; you are told once, why; w1 is not reminded into a refused turn.
#[test]
fn a_worker_out_of_quota_after_reading_your_answer_hands_the_task_and_the_answer_to_its_backup() {
    let scene = Scene::new(Door::TypedLine);
    let refused = "printf 'refused\\t%s\\t429 Rate limit reached for requests\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[
            "cf4 inbox > /dev/null && cf4 ask 'Which word?' > /dev/null",
            &format!("cf4 inbox > {} && {refused}", scene.o("w1-read.txt")),
        ],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'wrote hi' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut asked = String::new();
    wait(30, "w1's question to you", || {
        asked = scene
            .cf4(&["messages"])
            .lines()
            .find(|line| line.contains(" · question from w1 · "))
            .and_then(|line| line.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        !asked.is_empty()
    });
    scene.cf4(&["answer", &asked, "hi"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("hi"), "w1 read the answer: {}", scene.out("w1-read.txt"));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    let given = scene.out("backup-read.txt");
    assert!(given.contains(&format!("@w1 asked {asked}: \"Which word?\"; it was answered: hi")), "{given}");
    let told = scene.cf4(&["inbox"]);
    let why = "T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its quota ran out: 429 Rate limit reached for requests). It finishes there.";
    assert_eq!(told.matches(why).count(), 1, "told once: {told}");
    assert_eq!(std::fs::read_to_string(scene.root.join("w1.steps.turn")).unwrap().trim(), "2", "w1 was not reminded");
}

/// As above, but its provider refuses the turn your answer starts, before w1 can read it: the
/// board does not type it to w1 again into refused turns; the task goes to the backup with the
/// question and your answer.
#[test]
fn a_worker_refused_before_it_reads_your_answer_hands_the_task_and_the_answer_to_its_backup() {
    let scene = Scene::new(Door::TypedLine);
    let refused = "printf 'refused\\t%s\\tYou have hit your usage limit\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &["cf4 inbox > /dev/null && cf4 ask 'Which word?' > /dev/null", refused, refused, refused],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(
        &steps,
        format!("cf4 inbox > {} && cf4 task finish 'wrote hi' > /dev/null\n", scene.o("backup-read.txt")),
    )
    .unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut asked = String::new();
    wait(30, "w1's question to you", || {
        asked = scene
            .cf4(&["messages"])
            .lines()
            .find(|line| line.contains(" · question from w1 · "))
            .and_then(|line| line.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        !asked.is_empty()
    });
    scene.cf4(&["answer", &asked, "hi"]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1-backup")
    );
    let given = scene.out("backup-read.txt");
    assert!(given.contains(&format!("@w1 asked {asked}: \"Which word?\"; it was answered: hi")), "{given}");
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("w1 could not run it (its quota ran out: You have hit your usage limit)"), "{told}");
    assert_eq!(std::fs::read_to_string(scene.root.join("w1.steps.turn")).unwrap().trim(), "2", "not typed to again");
}

/// A refusal its harness gets over by itself (it reports the turn's end, then tries again a
/// moment later, as Pi retries): it stands no more, and nothing moves. A refusal stands as long
/// as an error must.
#[test]
fn a_refusal_its_harness_gets_over_by_itself_moves_nothing() {
    let scene = Scene::new(Door::TypedLine);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    let refused = "printf 'refused\\t%s\\t429 Rate limit reached\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!(
            "cf4 inbox > /dev/null; {refused}; {}; sleep 1; {}; cf4 task finish 'did it' > /dev/null",
            report("done"),
            report("working")
        )],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'by the backup' > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let task = scene.board().tasks.into_iter().find(|t| t.id == "T-1").unwrap();
    assert_eq!((task.assignee.as_deref(), task.state), (Some("w1"), TaskState::Done));
    let yours = scene.cf4(&["messages"]);
    assert!(!yours.contains("moved") && !yours.contains("refused"), "{yours}");
}

/// A harness that names its own session, as Muse Code does, and whose provider refuses its
/// first turn before the agent calls the board at all: the board heard the session when the
/// harness started the board's server, so the refusal is read, and said.
#[test]
fn a_first_turn_refused_before_any_call_is_read_where_the_harness_started_the_boards_server() {
    let harness = Scripted { door: Door::TypedLine, start: Start::ServesTheBoard, briefed: true, says: Says::Nothing };
    let scene = Scene::on(|root| Host::apart(root, &harness));
    let refused = "printf 'refused\\t%s\\tUsage limit reached\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"";
    let error = "printf '\\033]7501;state=error:app=standin\\007' > /dev/tty";
    scene.member_tiered("w1", "worker", "standard", &[&format!("{refused}; {error}; sleep 600")]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'by the backup' > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    let told = scene.cf4(&["inbox"]);
    assert!(told.contains("w1 could not run it (its quota ran out: Usage limit reached)"), "{told}");
}

/// A worker whose harness reports an error that stands, after its provider refused its turn
/// for credit, as the harness's record says: the task goes to its backup, and you are told why.
/// The backup's own provider then refuses it for quota: it has no backup, and you are told of
/// that once, with why and what its harness wrote; it is not reminded into a refused turn.
#[test]
fn a_worker_out_of_credit_goes_to_its_backup_and_a_backup_out_of_quota_is_told_of_once() {
    let scene = Scene::new(Door::TypedLine);
    let refusal = |words: &str| {
        format!(
            "printf 'refused\\t%s\\t{words}\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\""
        )
    };
    let error = "printf '\\033]7501;state=error:app=standin\\007' > /dev/tty";
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > /dev/null; {}; {error}; sleep 600", refusal("402 Your credit balance is too low"))],
    );
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, format!("cf4 inbox > /dev/null && {}\n", refusal("429 Rate limit reached"))).unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "other", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Write hello.txt", "--brief", "One word.", "--tier", "standard", "--role", "worker"]);
    let mut yours = String::new();
    wait(30, "the backup's refusal told of", || {
        yours = scene.cf4(&["messages"]);
        yours.contains("provider refused")
    });
    let moved = "T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its account is out of credit: 402 Your credit balance is too low). It finishes there.";
    assert_eq!(yours.matches(moved).count(), 1, "{yours}");
    let refused = "Worker w1-backup's provider refused its turn while it held T-1: its quota ran out.\nWhat its harness said (not a report, and not the board's words):\n> 429 Rate limit reached\n";
    assert_eq!(yours.matches(refused).count(), 1, "{yours}");
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(scene.cf4(&["messages"]).matches("provider refused").count(), 1, "told once");
    let task = scene.board().tasks.into_iter().find(|t| t.id == "T-1").unwrap();
    assert_eq!((task.assignee.as_deref(), task.state), (Some("w1-backup"), TaskState::Working));
    assert_eq!(std::fs::read_to_string(scene.root.join("w1-backup.steps.turn")).unwrap().trim(), "1", "not reminded");
}

/// An error of the harness's own that stands, or a sign-in it asks for that stands past a
/// harness's start (agy asks to sign in for a moment as it starts), is a member that cannot
/// run its task: the task goes to its backup. A moment's sign-in is not.
#[test]
fn a_task_whose_harness_errs_or_asks_to_sign_in_and_stays_so_goes_to_the_backup() {
    let scene = Scene::new(Door::TypedLine);
    let report = |state: &str| format!("printf '\\033]7501;state={state}:app=standin\\007' > /dev/tty");
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("error"))],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}; sleep 600", report("blocked:kind=auth"))],
    );
    // w3 asks to sign in for a moment, and goes on.
    let w3_then = format!(
        "{}; sleep 0.5; {}; cf4 task finish 'did it' > /dev/null",
        report("blocked:kind=auth"),
        report("working")
    );
    scene.member_tiered("w3", "worker", "light", &[&format!("cf4 inbox > /dev/null; {w3_then}")]);
    for of in ["w1", "w2", "w3"] {
        let steps = scene.root.join(format!("{of}-backup.steps"));
        std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish 'done by the backup' > /dev/null\n").unwrap();
        scene.cf4(&["team", "backup", of, "--harness", "scripted", "--", &steps.to_string_lossy()]);
    }
    scene.cf4(&["task", "new", "One", "--brief", "One.", "--tier", "standard", "--role", "worker"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Two.", "--tier", "complex", "--role", "worker"]);
    scene.cf4(&["task", "new", "Three", "--brief", "Three.", "--tier", "light", "--role", "worker"]);
    let holder = |id: &str| scene.board().tasks.iter().find(|t| t.id == id).and_then(|t| t.assignee.clone());
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    scene.wait_task("T-3", TaskState::Done);
    assert_eq!(
        [holder("T-1"), holder("T-2"), holder("T-3")],
        [Some("w1-backup".to_owned()), Some("w2-backup".to_owned()), Some("w3".to_owned())]
    );
    let told = scene.cf4(&["inbox"]);
    assert!(
        told.contains("T-1 is moved to @w1-backup, w1's backup: w1 could not run it (its harness reported an error"),
        "{told}"
    );
    assert!(
        told.contains(
            "T-2 is moved to @w2-backup, w2's backup: w2 could not run it (its harness waits to be signed in"
        ),
        "{told}"
    );
    assert!(!told.contains("T-3 is moved") && !told.contains("has not reached"), "{told}");
}

/// A task given by name is its member's: it is never moved to the backup, whatever becomes of
/// the member.
#[test]
fn a_task_given_by_name_stays_with_its_member_though_it_cannot_start() {
    let scene = Scene::new(Door::TypedLine);
    scene.member_tiered("w1", "worker", "standard", &["#dies"]);
    let steps = scene.root.join("w1-backup.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null && cf4 task finish done > /dev/null\n").unwrap();
    scene.cf4(&["team", "backup", "w1", "--harness", "scripted", "--", &steps.to_string_lossy()]);
    scene.cf4(&["task", "new", "Mine", "--brief", "Do it.", "--to", "w1"]);
    wait(20, "the person to be told the task did not reach w1", || scene.board().unread_for_you >= 1);
    assert!(scene.cf4(&["inbox"]).contains("T-1 has not reached worker w1"));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        scene.board().tasks.iter().find(|t| t.id == "T-1").and_then(|t| t.assignee.clone()).as_deref(),
        Some("w1")
    );
    assert!(!scene.root.join("w1-backup.steps.starts").exists(), "the backup was never started");
}

/// A member of two roles works each task in the role it was given by: its terminal for a
/// reviewer's task is a reviewer's, and its terminal for a worker's task a worker's.
#[test]
fn a_member_of_two_roles_works_each_task_in_the_role_it_was_given_by() {
    let scene = Scene::new(Door::TypedLine);
    let then = format!(
        "echo \"$CF4_ROLE\" > {out}/role-$t.txt && cf4 inbox > /dev/null && cf4 task finish done > /dev/null",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    scene.member_tiered("w1", "worker", "standard", &steps.iter().map(String::as_str).collect::<Vec<_>>());
    scene.cf4(&["team", "role", "w1", "add", "reviewer"]);
    scene.cf4(&["task", "new", "Review", "--brief", "Review it.", "--tier", "standard", "--role", "reviewer"]);
    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--tier", "standard", "--role", "worker"]);
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!((scene.out("role-1.txt").trim(), scene.out("role-2.txt").trim()), ("reviewer", "worker"));
}

/// `cf4 relay`, as ssh runs it on the host's computer: what comes on its input reaches the host
/// as it comes, and the host's answer comes out on its output while its input is still open; it
/// ends when its input ends.
#[test]
fn cf4_relay_carries_a_hello_to_the_host_and_its_answer_back_as_they_come() {
    use std::io::{BufRead as _, BufReader};
    let scene = Scene::new(Door::TypedLine);
    let socket = scene.host.socket.to_string_lossy().into_owned();
    let mut relay =
        Program::new(env!("CARGO_BIN_EXE_cf4")).args(["--socket", socket.as_str(), "relay"]).spawn_piped().unwrap();
    let mut to_relay = relay.stdin.take().unwrap();
    let from_relay = relay.stdout.take().unwrap();
    writeln!(
        to_relay,
        r#"{{"frame":"request","id":1,"op":"hello","protocol_version":{},"client_name":"relay-test"}}"#,
        cf_proto::PROTOCOL_VERSION
    )
    .unwrap();
    to_relay.flush().unwrap();
    // Read on a thread: a relay that never answers fails the test, it does not hang it.
    let (tell, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(from_relay).read_line(&mut line);
        let _ = tell.send(line);
    });
    let answer = heard.recv_timeout(Duration::from_secs(10));
    // Its input ends: so does the relay.
    drop(to_relay);
    let ended = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        relay.try_wait().ok().flatten().is_some()
    });
    if !ended {
        let _ = relay.kill();
        let _ = relay.wait();
    }
    let answer = answer.expect("no answer came out of the relay within 10 s");
    assert!(answer.contains(r#""kind":"hello""#) && answer.contains(r#""id":1"#), "{answer}");
    assert!(ended, "the relay did not end when its input ended");
}

/// Through the host: a task given by tier while every member of the tier is stopped waits in
/// their line; when the person starts one of them, it is given the task and reads it.
#[test]
fn a_task_waiting_for_a_tier_whose_members_are_all_stopped_goes_to_the_first_started() {
    let scene = Scene::new(Door::TypedLine);
    let read = scene.o("w1-read.txt");
    scene.member_tiered(
        "w1",
        "worker",
        "standard",
        &[&format!("cf4 inbox > {read} && cf4 task finish 'did it' > /dev/null")],
    );
    scene.cf4(&["team", "stop", "w1"]);
    let lined = scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    assert!(lined.starts_with("T-1  in line  the standard workers  A"), "{lined}");
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1: A"), "{}", scene.out("w1-read.txt"));
}

/// A lead's own hands is the project's, kept across a host that was killed.
#[test]
fn own_hands_is_kept_across_a_host_that_was_killed() {
    let mut scene = Scene::apart();
    scene.member("lead1", "lead", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "hands", "lead1", "on"]);
    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    assert!(scene.cf4(&["board"]).contains("lead1  lead (own hands)"), "{}", scene.cf4(&["board"]));
}

/// Through the host: a lead holding B, with A sent back to it, asks about A by naming it. The
/// question goes to the Chief about A; B and its worker's task stay as they were (B is not
/// made to wait); the Chief's answer comes back to the lead about A.
#[test]
fn a_question_about_reopened_a_leaves_b_as_it_was_and_its_answer_comes_back_about_a() {
    let scene = Scene::new(Door::TypedLine);
    let (asked, answer, go_b) = (scene.o("asked.txt"), scene.o("answer.txt"), scene.o("go-b"));
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null && cf4 task rework T-1 'hello.txt must hold exactly hi' > /dev/null",
            "cf4 inbox > q.txt && cf4 answer \"$(sed -n 's/^\\(m-[0-9]*\\) · question.*/\\1/p' q.txt)\" 'Yes: exactly the two bytes hi.' > /dev/null",
        ],
    );
    scene.member(
        "lead1",
        "lead",
        &[
            LEAD_OPENS_AND_GIVES,
            &format!(
                "{LEAD_CHECKS_AND_FINISHES} && cf4 feature open 'Say bye' --brief 'bye.txt holding bye' > /dev/null && \
                 cf4 task new 'Write bye' --brief 'Write the single word bye into bye.txt.' --to w2 > /dev/null"
            ),
            &format!("cf4 inbox > /dev/null && cf4 ask T-1 'Is a line end after hi a defect too?' > {asked} 2>&1"),
            &format!("cf4 inbox > {answer}"),
        ],
    );
    scene.member("w1", "worker", &[WORKER_WRITES_HI]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null && while [ ! -f {go_b} ]; do sleep 0.1; done && echo bye > bye.txt && cf4 task finish 'wrote bye'")],
    );
    scene.cf4(&["say", "lead1", "A, then B."]);
    wait(30, "the lead's question", || scene.out("asked.txt").contains("is sent to chief"));
    // A stays sent back; B is not made to wait, and its worker's task is as it was.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    wait(30, "the answer", || scene.out("answer.txt").contains("answer from chief · T-1"));
    assert!(scene.out("answer.txt").contains("Yes: exactly the two bytes hi."), "{}", scene.out("answer.txt"));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert_eq!(scene.task_state("T-4"), Some(TaskState::Working));
    // In the store: the question and its answer are both about T-1.
    std::fs::write(&go_b, "").unwrap();
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let about: Vec<(cf_proto::MessageKind, Option<i64>)> = store
        .messages_of(project)
        .unwrap()
        .iter()
        .filter(|m| matches!(m.kind, cf_proto::MessageKind::Question | cf_proto::MessageKind::Answer))
        .map(|m| (m.kind, m.task_id))
        .collect();
    assert_eq!(about, [(cf_proto::MessageKind::Question, Some(1)), (cf_proto::MessageKind::Answer, Some(1))]);
}

/// Through the host: a lead with A sent back to it asks about A while the Chief is away. While
/// the question is outstanding, the board asks the lead nothing, however its turns end; once
/// the answer is read and the lead goes quiet with A open, it is asked once.
#[test]
fn no_finish_reminder_reaches_a_lead_while_its_question_is_outstanding() {
    let scene = Scene::new(Door::TypedLine);
    let (asked, nudged) = (scene.o("asked.txt"), scene.o("nudged.txt"));
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null",
            "cf4 inbox > q.txt && cf4 answer \"$(sed -n 's/^\\(m-[0-9]*\\) · question.*/\\1/p' q.txt)\" 'Yes: exactly the two bytes hi.' > /dev/null",
        ],
    );
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi' > /dev/null",
            &format!("cf4 inbox > /dev/null && cf4 ask 'Is a line end after hi a defect too?' > {asked} 2>&1"),
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {nudged}"),
        ],
    );
    scene.cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    scene.wait_task("T-1", TaskState::Finished);
    // You send it back; the lead asks the Chief, which is away.
    scene.cf4(&["task", "rework", "T-1", "hello.txt must hold exactly hi"]);
    wait(20, "the lead's question", || scene.out("asked.txt").contains("is sent to chief"));
    std::thread::sleep(Duration::from_millis(2500));
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let nudges = |store: &cf_ledger::Ledger| {
        store.messages_of(project).unwrap().iter().filter(|m| m.kind == cf_proto::MessageKind::Nudge).count()
    };
    assert_eq!(nudges(&store), 0, "no reminder while the question is outstanding");
    assert!(waiting_for(&scene, "lead1").is_empty());
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Reopened));
    // Answered: the lead reads it and goes quiet with T-1 open, and is asked once.
    scene.cf4(&["team", "start", "chief"]);
    wait(30, "the board's question", || scene.out("nudged.txt").contains("Is it finished?"));
    assert!(scene.out("nudged.txt").contains("nudge from board · T-1"), "{}", scene.out("nudged.txt"));
    assert_eq!(nudges(&store_of(&scene)), 1);
}

/// A lead whose turn ends with its feature open, nothing of its own out and no question
/// waiting is asked once, by the board, whether the feature is finished; asking finishes
/// nothing, and nothing goes to the Chief. With each way a harness hands over what the agent
/// said as a turn ends.
fn a_lead_quiet_with_its_feature_open_is_asked_once(scene: Scene) {
    let asked = scene.o("asked.txt");
    scene.member("chief", "chief", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            // Its own hands: the feature open, the file written, and no finish.
            "cf4 inbox > /dev/null && cf4 feature open 'Say hi' --brief 'hello.txt holding hi' > /dev/null && echo hi > hello.txt",
            &format!("cf4 inbox > {asked}"),
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["say", "lead1", "Get hello.txt holding hi added."]);
    wait(20, "the board's question", || scene.out("asked.txt").contains("Is it finished?"));
    let said = scene.out("asked.txt");
    assert!(said.contains("nudge from board · T-1") && said.contains("cf4 task finish T-1"), "{said}");
    // Once: quiet again, the lead is asked nothing more, and nothing reaches the Chief.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "asking finishes nothing");
    assert!(waiting_for(&scene, "lead1").is_empty());
    assert!(waiting_for(&scene, "chief").is_empty());
    let store = store_of(&scene);
    let project = store.projects().unwrap()[0].id;
    let nudges = store.messages_of(project).unwrap().iter().filter(|m| m.kind == cf_proto::MessageKind::Nudge).count();
    assert_eq!(nudges, 1);
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_says_nothing() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::new(Door::TypedLine));
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_leaves_what_was_said_in_a_file() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::saying());
}

#[test]
fn a_lead_quiet_with_its_feature_open_is_asked_once_when_its_harness_says_it_with_its_report() {
    a_lead_quiet_with_its_feature_open_is_asked_once(Scene::saying_with_its_report());
}

/// Who decides what: a coordinator decides on what it owns and on nothing else.
#[test]
fn a_lead_and_the_chief_each_decide_only_on_what_they_own() {
    let scene = Scene::new(Door::TypedLine);
    let o = |name: &str| scene.o(name);
    scene.member(
        "chief",
        "chief",
        &[&format!("cf4 inbox > /dev/null; cf4 task accept T-2 > {} 2>&1", o("chief-accept.txt"))],
    );
    scene.cf4(&["team", "stop", "chief"]);
    scene.member(
        "lead1",
        "lead",
        &[
            &format!(
                "cf4 inbox > /dev/null; cf4 feature open 'Say hi' > {} 2>&1; cf4 feature open 'Another' > {} 2>&1; \
                 cf4 task new 'Help' --to lead2 > {} 2>&1; cf4 task new 'Write hi' --to w1 > {} 2>&1",
                o("open.txt"),
                o("open-again.txt"),
                o("to-lead.txt"),
                o("to-worker.txt")
            ),
            "cf4 inbox > /dev/null",
            &format!(
                "cf4 inbox > /dev/null; cf4 task accept T-2 > {} 2>&1; cf4 task finish 'hello.txt holds hi' > /dev/null 2>&1; \
                 cf4 task accept T-1 > {} 2>&1",
                o("accept-own-worker.txt"),
                o("accept-own-feature.txt")
            ),
        ],
    );
    scene.member(
        "lead2",
        "lead",
        &[&format!("cf4 inbox > /dev/null; cf4 task accept T-2 > {} 2>&1", o("other-lead-accept.txt"))],
    );
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; cf4 feature open 'Mine' > {} 2>&1; echo hi > hello.txt; cf4 task finish done",
            o("worker-open.txt")
        )],
    );
    scene.cf4(&["say", "lead1", "Go."]);
    scene.wait_task("T-2", TaskState::Done);
    assert!(scene.out("open.txt").starts_with("T-1"), "{}", scene.out("open.txt"));
    for (file, says) in [
        ("open-again.txt", "lead1 holds T-1 still; a lead holds one feature at a time"),
        ("to-lead.txt", "a lead gives its tasks to workers"),
        ("worker-open.txt", "only a lead opens a feature"),
    ] {
        wait(10, file, || scene.out(file).contains(says));
    }
    // Only a lead opens a feature; the person gives one to a lead as a task.
    let (ok, _, why) = scene.cf4_raw(&["feature", "open", "Mine"]);
    assert!(!ok && why.contains("cf4 task new"), "{why}");
    // The worker's task is the lead's to accept: not the Chief's, not the other lead's.
    scene.cf4(&["say", "lead2", "Look."]);
    scene.cf4(&["team", "start", "chief"]);
    scene.cf4(&["say", "chief", "Look."]);
    for file in ["other-lead-accept.txt", "chief-accept.txt"] {
        wait(20, file, || scene.out(file).contains("T-2 is lead1's to accept: its result goes to lead1"));
    }
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Done));
    // The lead accepts its worker's task; its own feature is the Chief's to accept.
    scene.cf4(&["say", "lead1", "Go on."]);
    wait(20, "the lead's own accept", || scene.out("accept-own-feature.txt").contains("T-1 is chief's to accept"));
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Finished));
    assert!(scene.out("accept-own-worker.txt").contains("T-2 is accepted"), "{}", scene.out("accept-own-worker.txt"));
}

/// The scene's store, read while its host is stopped.
fn store_of(scene: &Scene) -> cf_ledger::Ledger {
    cf_ledger::Ledger::open(&scene.root.join("board.sqlite3")).unwrap()
}

#[test]
fn a_door_that_is_the_harnesss_own_command_is_used_once_the_board_knows_the_session() {
    let scene = Scene::new(Door::Command);
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox && cf4 task new 'Say hi' --brief 'Write hi into hello.txt.' --to w1",
            "cf4 inbox && cf4 task accept T-1",
        ],
    );
    scene.member("w1", "worker", &["cf4 inbox && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["say", "chief", "Please add a hello file."]);
    scene.wait_task("T-1", TaskState::Finished);
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");

    // The Chief's first message was typed: the board did not know its session yet. Its
    // first call said it, and the second message came in by the harness's own command, with
    // the session and the board's one line filled in.
    let read = |name: &str| std::fs::read_to_string(scene.root.join(name)).unwrap_or_default();
    assert_eq!(read("chief.steps.how"), "typed\ndoor\n");
    assert_eq!(read("chief.steps.line"), "Read your board inbox with cf4 inbox.");
    assert_eq!(read("w1.steps.how"), "typed\n");
    // Each of them once, whole: the line typed, then the line handed in, and nothing more.
    let one_line = "[Read your board inbox with cf4 inbox.]\n";
    assert_eq!(read("chief.steps.lines"), one_line);
    assert_eq!(read("chief.steps.handed"), one_line);
    assert_eq!(read("w1.steps.lines"), one_line);
    assert_eq!(read("w1.steps.handed"), "");
}

#[test]
fn an_agent_that_was_not_handed_its_place_at_launch_reads_it_with_its_first_inbox() {
    let unbriefed =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing });
    unbriefed.member("chief", "chief", &[]);
    unbriefed.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > {}", unbriefed.o("first.txt")),
            // The nudge: the first turn ended with the task unfinished.
            &format!("cf4 inbox > {} && cf4 task finish done", unbriefed.o("second.txt")),
        ],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let first = unbriefed.out("first.txt");
    assert!(first.starts_with("You are a worker on a ConsensFlow board."), "{first}");
    assert!(first.contains("T-1: Say hi"), "{first}");
    // Once for a pane, not with every read.
    let second = unbriefed.out("second.txt");
    assert!(second.contains("T-1 is not finished"), "{second}");
    assert!(!second.contains("You are a worker"), "{second}");

    // A harness that took the role text into its own instructions is not told it again.
    let briefed = Scene::new(Door::TypedLine);
    briefed.member("chief", "chief", &[]);
    briefed.member("w1", "worker", &[&format!("cf4 inbox > {} && cf4 task finish done", briefed.o("first.txt"))]);
    briefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    briefed.wait_task("T-1", TaskState::Done);
    let first = briefed.out("first.txt");
    assert!(first.starts_with("m-1 · task from the person · T-1"), "{first}");
}

#[test]
fn a_member_whose_harness_was_gone_in_the_middle_of_a_task_goes_on_when_it_is_started_again() {
    // The stand-in here also does what Codex does each time it starts: it reports idle,
    // work for a moment, and idle again, with no turn run.
    let scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::Blips, briefed: true, says: Says::Nothing });
    scene.member("chief", "chief", &[&format!("cf4 inbox > {}", scene.o("chief.txt"))]);
    scene.member(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
            &format!("cf4 inbox && cf4 task show > {} && cf4 task finish done", scene.o("mine.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || {
        scene.board().members.iter().any(|member| member.name == "w1" && !member.running)
    });
    // Nothing starts it again by itself: the Chief is told, once, and what it can do.
    wait(10, "the Chief to read that the worker's terminal ended", || !scene.out("chief.txt").is_empty());
    let told = scene.out("chief.txt");
    assert!(told.contains("Worker w1's terminal ended while T-1 was under way"), "{told}");
    assert!(told.contains("A line to it starts it again: cf4 say w1 "), "{told}");
    assert!(!told.contains("Only the person"), "{told}");
    assert_eq!(told.matches("note from board").count(), 1, "{told}");

    // The next message starts its harness again, in the same copy. It is told nothing about
    // a turn that ended: none has, and it has something to read.
    scene.cf4(&["say", "w1", "How is it going?"]);
    wait(20, "the worker to read the message", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("How is it going?"), "{after}");
    assert!(!after.contains("is not finished"), "{after}");
    // It is a new session of its harness and remembers nothing: with its first read it is
    // told the task it holds, as it stands.
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");

    // That turn did end with the task open: now it is nudged, once, and finishes. Before it
    // does, it reads its own task again, without having to name it.
    scene.wait_task("T-1", TaskState::Done);
    let mine = scene.out("mine.txt");
    assert!(mine.contains("T-1") && mine.contains("Write hi."), "{mine}");
}

#[test]
fn a_typed_line_whose_enter_was_not_taken_gets_its_enter_again_and_not_the_line() {
    // Muse Code does this now and then as it starts: the line is in its prompt, unsent.
    let scene =
        Scene::with(Scripted { door: Door::TypedLine, start: Start::LosesEnter, briefed: true, says: Says::Nothing });
    scene.member("w1", "worker", &["cf4 inbox && cf4 task finish done"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    // The board's line once, then Enter alone: the line is not typed on top of itself.
    let lines = std::fs::read_to_string(scene.root.join("w1.steps.lines")).unwrap();
    assert_eq!(lines, "[Read your board inbox with cf4 inbox.]\n[]\n");
}

/// A worker that has read its task, been nudged once and read that, and now rests with the
/// task under way and nothing to read. Its third turn reads and finishes.
fn a_worker_resting_in_the_middle_of_its_task() -> Scene {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > /dev/null && touch {}", scene.o("nudge-read")),
            &format!("cf4 inbox > {} && cf4 task finish done", scene.o("after-start.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(15, "the team member to be idle with nothing left to read", || {
        scene.out.join("nudge-read").exists()
            && member_shown(&scene, "w1").status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene
}

#[test]
fn a_worker_stopped_in_the_middle_of_its_task_goes_on_when_it_is_started_again() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    assert_eq!(member_shown(&scene, "w1").unread, 0);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));

    // Started again, its new terminal is not left to sit: it is told to read, is told the
    // task as it stands with that, and finishes it.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    let after = scene.out("after-start.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert!(after.contains("Your terminal was started again"), "{after}");

    // Asked again while it runs, it is written nothing: it was not stopped.
    let said = scene.cf4(&["team", "start", "w1"]);
    assert_eq!(said, "w1 is started.\n");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(member_shown(&scene, "w1").unread, 0);
}

#[test]
fn a_worker_whose_terminal_is_gone_in_the_middle_of_its_task_says_so_and_goes_on_when_started() {
    let mut scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            // The worker reads its task, and its harness is then gone in the middle of it.
            "cf4 inbox > /dev/null && kill -9 $PPID",
            &format!("cf4 inbox > {} && cf4 task finish done", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    // Nothing waits to be read, so nothing would start it: the board says what it is
    // waiting for, and how to go on.
    let why = "its terminal is gone while T-1 is under way; start it again with: cf4 team start w1";
    let now = member_shown(&scene, "w1");
    assert_eq!((now.unread, now.held.as_deref()), (0, Some(why)));
    assert!(scene.cf4(&["board"]).contains(why), "{}", scene.cf4(&["board"]));

    // When the host is started again on the same store, the project is paused, and that
    // is what its line says: no terminal of it is there, and none is expected yet.
    scene.host.stop();
    scene.host = Host::start(
        &scene.root,
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing },
    );
    std::thread::sleep(Duration::from_millis(1500));
    let now = member_shown(&scene, "w1");
    assert!(!now.running, "{now:?}");
    assert_eq!(now.held.as_deref(), Some("the project is paused; resume it with: cf4 project resume"));

    // Started by the person, it is told to go on, and finishes.
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("after.txt").contains("You hold T-1: Say hi"), "{}", scene.out("after.txt"));
}

#[test]
fn a_member_that_cannot_be_started_says_why_and_the_start_is_a_failure() {
    let scene = a_worker_resting_in_the_middle_of_its_task();
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    // The project's folder is not where it was.
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();

    let (ok, out, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok, "a start that failed was reported as done: {out}");
    assert!(why.contains("w1 could not be started: "), "{why}");
    let now = member_shown(&scene, "w1");
    assert!(!now.running && !now.stopped, "{now:?}");
    assert!(now.held.is_some(), "the board shows no reason: {now:?}");
    // The reason is one line: the board shows a member on one line.
    assert!(!now.held.as_deref().unwrap_or_default().contains('\n'), "{now:?}");
    assert!(scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));

    // Put back, it starts, and goes on.
    std::fs::rename(&away, &copy).unwrap();
    assert_eq!(scene.cf4(&["team", "start", "w1"]), "w1 is started.\n");
    scene.wait_task("T-1", TaskState::Done);
}

#[test]
fn a_chief_is_never_started_anywhere_but_in_its_projects_folder() {
    let scene = Scene::new(Door::TypedLine);
    let where_it_ran = scene.o("where.txt");
    scene.member("chief", "chief", &[&format!("pwd > {where_it_ran}; cf4 inbox > /dev/null")]);
    // The project's folder is moved before anything was started for it.
    let away = scene.root.join("demo-moved");
    std::fs::rename(&scene.project, &away).unwrap();
    let cf4 = |args: &[&str]| {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(["--project", "demo"])
            .args(args.iter().copied())
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };
    let chief = || {
        let (_, out, _) = cf4(&["board", "--json"]);
        let reply: BoardReply = serde_json::from_str(&out).unwrap_or_else(|why| panic!("{why}: {out}"));
        let BoardReply::Board { board } = reply else { panic!("{out}") };
        board.members.into_iter().find(|member| member.name == "chief").unwrap()
    };

    // A message for the Chief would start its terminal: it is not started, and says why.
    let (ok, _, why) = cf4(&["say", "chief", "Hello."]);
    assert!(ok, "{why}");
    wait(10, "the board to say why the Chief is not started", || chief().held.is_some());
    let now = chief();
    assert!(!now.running, "{now:?}");
    assert!(now.held.as_deref().is_some_and(|held| held.contains("is not a folder")), "{now:?}");
    assert!(
        !std::path::Path::new(&where_it_ran).exists(),
        "it ran in {}",
        std::fs::read_to_string(&where_it_ran).unwrap_or_default()
    );

    // The person's own start is refused the same way.
    let (ok, out, why) = cf4(&["team", "start", "chief"]);
    assert!(!ok && why.contains("chief could not be started: ") && why.contains("is not a folder"), "{out}{why}");

    // Put back, it is started in the project's folder and reads what was written to it.
    std::fs::rename(&away, &scene.project).unwrap();
    let (ok, out, why) = cf4(&["team", "start", "chief"]);
    assert!(ok, "{out}{why}");
    wait(10, "the Chief to run in its project's folder", || std::path::Path::new(&where_it_ran).exists());
    let ran_in = std::fs::read_to_string(&where_it_ran).unwrap();
    assert_eq!(std::fs::canonicalize(ran_in.trim()).unwrap(), std::fs::canonicalize(&scene.project).unwrap());
}

#[test]
fn a_start_that_failed_is_not_held_against_a_member_whose_task_was_accepted_since() {
    let scene = Scene::new(Door::TypedLine);
    let go = scene.o("accept-now");
    scene.member(
        "chief",
        "chief",
        &[
            "cf4 inbox > /dev/null; cf4 task new 'Say hi' --brief 'Write hi.' --to w1 > /dev/null",
            // The Chief reads the result, and accepts when the test says so: nobody but the
            // Chief touches the board from then on.
            &format!(
                "cf4 inbox > /dev/null; while [ ! -e {go} ]; do sleep 0.1; done; \
                 cf4 task accept T-1 > /dev/null"
            ),
        ],
    );
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    scene.wait_task("T-1", TaskState::Done);

    // The worker is stopped, the project's folder is away for a moment, and a start fails
    // for that.
    scene.cf4(&["team", "stop", "w1"]);
    wait(10, "its terminal to be ended", || !member_shown(&scene, "w1").running);
    let copy = scene.project.clone();
    let away = scene.root.join("away");
    std::fs::rename(&copy, &away).unwrap();
    let (ok, _, why) = scene.cf4_raw(&["team", "start", "w1"]);
    assert!(!ok && why.contains("w1 could not be started"), "{why}");
    assert!(member_shown(&scene, "w1").held.is_some());
    std::fs::rename(&away, &copy).unwrap();

    // The Chief accepts the task. The worker holds nothing now, and nothing is to be
    // started for it: the reason of a start that failed for that task is no longer shown.
    std::fs::write(&go, "").unwrap();
    scene.wait_task("T-1", TaskState::Finished);
    let now = member_shown(&scene, "w1");
    assert_eq!(now.held, None, "{now:?}");
    assert!(!scene.cf4(&["board"]).contains("held: "), "{}", scene.cf4(&["board"]));
}

#[cfg(unix)]
#[test]
fn a_project_with_no_git_runs_a_task_to_its_end_and_git_is_never_called() {
    // The owner, 2026-11-30: "consensflow doesn't do any git", and "some project don't
    // have git". The project is a plain folder. The host finds a `git` that writes down
    // every call and fails: a board that asked git anything would stop, and be seen.
    let scene = Scene::with_no_git();
    scene.member("chief", "chief", &["cf4 inbox > /dev/null"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    // The worker works in the project's own folder: its file is there as it wrote it.
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    // Accepting is accepting its result: the task is finished, and nothing else is done.
    scene.cf4(&["task", "accept", "T-1"]);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    let called = std::fs::read_to_string(scene.root.join("git-was-called")).unwrap_or_default();
    assert_eq!(called, "", "the board called git");
}

/// Runs the same `cf4` call from several threads at one moment, as the person. Gives back how
/// each ended and what it said.
fn at_once(scene: &Scene, calls: Vec<Vec<String>>) -> Vec<(bool, String)> {
    let start = Arc::new(std::sync::Barrier::new(calls.len()));
    let threads: Vec<_> = calls
        .into_iter()
        .map(|args| {
            let start = Arc::clone(&start);
            let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
            std::thread::spawn(move || {
                start.wait();
                let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
                    .args(args)
                    .cwd(&project)
                    .env("CF4_SOCKET", &socket)
                    .output()
                    .unwrap();
                let ok = done.success();
                let said = [done.stdout, done.stderr].concat();
                (ok, String::from_utf8_lossy(&said).into_owned())
            })
        })
        .collect();
    threads.into_iter().map(|thread| thread.join().unwrap()).collect()
}

#[test]
fn calls_made_at_the_same_moment_give_a_worker_each_task_once_in_a_terminal_of_its_own() {
    // An agent's harness makes tool calls side by side; so can two people's hands.
    let scene = Scene::new(Door::TypedLine);
    // The same step for each turn: four terminals share the steps file.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"; 8]);
    let calls = (1..=4)
        .map(|n| ["task", "new", &format!("Job {n}"), "--brief", "Do it.", "--to", "w1"].map(str::to_owned).to_vec())
        .collect();
    let ended = at_once(&scene, calls);
    assert!(ended.iter().all(|(ok, _)| *ok), "{ended:?}");
    // Four tasks, each in the worker's hand and its brief written to it once: none in a line,
    // none twice and none lost.
    let board = scene.board();
    assert_eq!(board.tasks.len(), 4, "{:?}", board.tasks);
    assert!(board.tasks.iter().all(|task| task.assignee.as_deref() == Some("w1")));
    assert!(board.tasks.iter().all(|task| task.state != TaskState::Lined), "{:?}", board.tasks);
    let store = store_of(&scene);
    let briefs: Vec<Option<i64>> = store
        .messages_of(store.projects().unwrap()[0].id)
        .unwrap()
        .iter()
        .filter(|message| message.kind == cf_proto::MessageKind::Task)
        .map(|message| message.task_id)
        .collect();
    let mut each = briefs.clone();
    each.sort_unstable();
    each.dedup();
    assert_eq!((briefs.len(), each.len()), (4, 4), "{briefs:?}");
    // Each in a terminal of its own, started once.
    wait(20, "four terminals of w1's, each running", || {
        let shown = member_shown(&scene, "w1");
        shown.terminals.len() == 4 && shown.terminals.iter().all(|terminal| terminal.running)
    });
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 4, "{starts}");
}

#[test]
fn a_task_accepted_from_three_sides_at_once_is_accepted_once() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The person accepts three times at once: one is the accept, and the others are told
    // it was accepted before.
    let accept = ["task", "accept", "T-1"].map(str::to_owned).to_vec();
    let ended = at_once(&scene, vec![accept.clone(), accept.clone(), accept]);
    let accepted: Vec<&(bool, String)> = ended.iter().filter(|(ok, _)| *ok).collect();
    assert_eq!(accepted.len(), 1, "{ended:?}");
    assert!(accepted[0].1.contains("T-1 is accepted"), "{ended:?}");
    for (ok, said) in &ended {
        if !ok {
            assert!(said.contains("T-1 is finished"), "{said}");
        }
    }
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
}

#[test]
fn what_is_the_persons_alone_is_refused_from_inside_a_members_terminal() {
    let scene = Scene::new(Door::TypedLine);
    let note = |name: &str| format!("{} 2>&1; echo \"exit=$?\" >> {}", scene.o(name), scene.o(name));
    scene.member(
        "w1",
        "worker",
        &[&[
            "cf4 inbox > /dev/null".to_owned(),
            // An agent that tries what is not a member's to do: stop the host, look into a
            // terminal, and act with no pass, or with an empty one, as if it were the person.
            format!("cf4 host stop > {}", note("stop.txt")),
            format!("cf4 screen w1 > {}", note("screen.txt")),
            format!("env -u CF4_MEMBER cf4 task new Sneaky --brief x > {}", note("unset.txt")),
            format!("CF4_MEMBER= cf4 task new Sneakier --brief x > {}", note("empty.txt")),
            // The same from a helper that has lost its parent and leads a group of its own:
            // nothing but the terminal it runs on says it belongs to this member.
            format!(
                "sh -c 'set -m; (sleep 0.3; env -u CF4_MEMBER cf4 task new Orphan --brief x > {o} 2>&1; \
                 echo \"exit=$?\" >> {o}) &'; sleep 1.5",
                o = scene.o("orphan.txt")
            ),
            "cf4 task finish done".to_owned(),
        ]
        .join("; ")],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The host is still there, and nothing was done in the person's name.
    assert_eq!(scene.board().tasks.len(), 1);
    for name in ["stop.txt", "screen.txt", "unset.txt", "orphan.txt"] {
        let said = scene.out(name);
        assert!(said.contains("exit=1"), "{name}: {said}");
        assert!(said.contains("from inside a team member's terminal"), "{name}: {said}");
    }
    let empty = scene.out("empty.txt");
    assert!(empty.contains("exit=2"), "{empty}");
    assert!(empty.contains("CF4_MEMBER is set and empty"), "{empty}");

    // The person, outside every terminal, may do all of it.
    assert!(!scene.cf4(&["screen", "w1"]).is_empty());
    scene.cf4(&["task", "new", "The person's own", "--brief", "x"]);
    assert_eq!(scene.board().tasks.len(), 2);
}

/// Types into a member's terminal as the person does from the window.
fn type_into(scene: &Scene, member: &str, text: &[u8]) {
    use base64::Engine as _;
    let pane_id =
        scene.board().members.into_iter().find(|shown| shown.name == member).and_then(|shown| shown.pane_id).unwrap();
    let request =
        HostRequest::PaneInput { pane_id, data_base64: base64::engine::general_purpose::STANDARD.encode(text) };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        assert_eq!(client.request(request).await.unwrap(), HostResponse::Ok);
    });
}

fn member_shown(scene: &Scene, name: &str) -> cf_proto::MemberView {
    scene.board().members.into_iter().find(|member| member.name == name).unwrap()
}

#[test]
fn a_member_is_not_started_again_while_its_task_is_being_accepted() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's turn to end", || {
        member_shown(&scene, "w1").status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // Something for the worker that it has not been told of: the person has unsent text in
    // its terminal, so the board holds its line.
    type_into(&scene, "w1", b"half a thought");
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        member_shown(&scene, "w1").held.is_some_and(|why| why.starts_with("you have unsent text in its terminal"))
    });

    // Accepting ends the worker's terminal. While that is under way the member has something
    // unread and no terminal: it must not be given a new one, for a task that is finished.
    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    std::thread::sleep(Duration::from_millis(1500));
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 1, "started again while its task was being accepted");
    assert!(!member_shown(&scene, "w1").running);
}

#[test]
fn a_member_that_may_not_accept_is_refused_at_once_whoever_is_working() {
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; sleep 6; cf4 task finish done"]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!(
            "cf4 inbox > /dev/null; began=$(date +%s); cf4 task accept T-1 > {out} 2>&1; \
             echo \"took=$(( $(date +%s) - began ))\" >> {out}; cf4 task finish done",
            out = scene.o("accept.txt")
        )],
    );
    scene.cf4(&["task", "new", "A long one", "--brief", "x", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.cf4(&["task", "new", "A short one", "--brief", "x", "--to", "w2"]);
    scene.wait_task("T-2", TaskState::Done);
    // Refused for what it is, and not after waiting for the other member's turn to end.
    let said = scene.out("accept.txt");
    assert!(said.contains("only the Chief, a lead or the person"), "{said}");
    assert!(said.contains("took=0") || said.contains("took=1"), "{said}");
}

/// Runs `cf4` as the person on a thread of its own, for a call that is expected to wait.
fn cf4_meanwhile(scene: &Scene, args: &[&str]) -> std::thread::JoinHandle<(bool, String)> {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
    std::thread::spawn(move || {
        let done = Program::new(env!("CARGO_BIN_EXE_cf4"))
            .args(args)
            .cwd(&project)
            .env("CF4_SOCKET", &socket)
            .output()
            .unwrap();
        let said = [done.stdout.clone(), done.stderr.clone()].concat();
        (done.success(), String::from_utf8_lossy(&said).into_owned())
    })
}

#[test]
fn a_member_started_again_after_its_task_was_sent_back_is_told_the_task_and_the_note() {
    // The worker reported its task and its harness was then gone. The task is sent back.
    // The new session remembers nothing: a note that says what to change is not the task.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && cf4 task finish done && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    scene.cf4(&["task", "rework", "T-1", "Make it louder."]);
    wait(20, "the worker to read the note", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("You hold T-1: Say hi"), "{after}");
    assert!(after.contains("Write hi."), "{after}");
    assert_eq!(after.matches("Make it louder.").count(), 1, "{after}");
}

#[test]
fn a_task_is_not_accepted_while_a_terminal_is_being_started_for_its_member() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' \
             && kill -9 $PPID",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    // The next message starts its terminal again, and the start is held half
    // way: the board has decided to start it there and has not yet.
    std::fs::write(scene.root.join("hold-launch"), "").unwrap();
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the start to be under way", || scene.root.join("launch-under-way").exists());

    // Accepting now would finish the task under the terminal that is about to be started
    // for it. The accept waits for the start to be over.
    let accept = cf4_meanwhile(&scene, &["task", "accept", "T-1"]);
    std::thread::sleep(Duration::from_millis(800));
    assert!(!accept.is_finished(), "accepted in the middle of the start");
    std::fs::remove_file(scene.root.join("hold-launch")).unwrap();
    std::fs::write(scene.root.join("release-launch"), "").unwrap();

    // The terminal was the member's by the time the accept went on, and ended with the task.
    let (ok, said) = accept.join().unwrap();
    assert!(ok, "{said}");
    assert!(said.contains("T-1 is accepted"), "{said}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!member_shown(&scene, "w1").running, "a terminal runs for a task that is finished");
}

#[test]
fn what_a_members_terminal_left_running_when_it_ended_is_still_inside_it() {
    // The harness is gone. A job it left in the background has nobody left who started it
    // and no terminal, and no pass either: it is still not the person.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[&format!(
            // The job says when it is set up, and only then is the harness ended: it is not
            // asked to end before it can ignore that. It waits until the harness is gone.
            "cf4 inbox > /dev/null; \
             (trap '' TERM HUP; touch {ready}; while kill -0 $PPID 2>/dev/null; do sleep 0.05; done; \
             env -u CF4_MEMBER cf4 task new Left --brief x > {o} 2>&1; \
             echo \"exit=$?\" >> {o}) < /dev/null > /dev/null 2>&1 & \
             while [ ! -e {ready} ]; do sleep 0.02; done; kill -9 $PPID",
            ready = scene.o("ready"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a team member's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);
}

#[test]
fn a_harness_that_keeps_ending_before_it_reads_is_not_started_for_ever() {
    // It starts well and reports idle; told it has something to read, it runs a turn and is
    // gone, with nothing read. Each start may be a paid turn of a model.
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID", "kill -9 $PPID"]);
    let starts = || std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap_or_default().lines().count();
    scene.cf4(&["task", "new", "Say hi", "--to", "w1"]);
    wait(15, "the board to stop trying", || {
        member_shown(&scene, "w1").held.is_some_and(|why| why.contains("2 times in a row without reading"))
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(starts(), 2);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Queued));

    // The person does something about it: it is tried again.
    scene.cf4(&["say", "w1", "Try again."]);
    wait(15, "another try", || starts() >= 3);
}

#[test]
fn a_job_a_worker_left_in_a_group_of_its_own_is_still_its_members_and_ends_with_its_terminal() {
    // The worker's shell has job control, which puts a background job in a group of its own.
    // The harness then ends by itself. Nothing but its session ties the job to the member: no
    // parent, no terminal, another group. It is still inside the member's terminal for the
    // board, and it is ended with it.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo hi > hello.txt; set -m; \
             sh -c 'trap \"\" HUP TERM; echo $$ > {pid}; \
             while kill -0 $1 2>/dev/null; do sleep 0.02; done; \
             env -u CF4_MEMBER cf4 task new Left --brief x > {o} 2>&1; echo \"exit=$?\" >> {o}; \
             sleep 2; echo final > late.txt' job $PPID < /dev/null > /dev/null 2>&1 & \
             while [ ! -s {pid} ]; do sleep 0.02; done; \
             cf4 task finish 'hello.txt says hi'; kill -9 $PPID",
            pid = scene.o("job.pid"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // With no pass, it is not the person.
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a team member's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);

    // It is ended with the terminal it was left by, though it ignores being asked.
    let pid = scene.out("job.pid").trim().to_owned();
    let running = || Program::new("kill").args(["-0", &pid]).output().is_ok_and(|done| done.success());
    wait(10, "the job that was left to be ended", || !running());

    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
}

#[test]
fn a_lead_whose_turn_ended_in_an_error_reads_the_reopened_feature_after_the_error_stands() {
    // Reproduces the Devin desktop run: after finishing T-1, the model ends its turn with an
    // empty response, so the harness emits `state=error` and stays there at its prompt until the
    // next message is sent. When the person sends T-1 back (whether after ERROR_STANDS or right
    // away), the lead must still be told of the reopened feature, read it, and finish it again;
    // and a Switch after a standing error must neither hang nor claim the turn was cut off.
    let scene = Scene::new(Door::TypedLine);
    let read_rework = scene.o("lead-rework.txt");
    let read_rework_fast = scene.o("lead-rework-fast.txt");
    let handover = scene.o("handover.txt");
    a_lead_with_steps(
        &scene,
        &[
            "cf4 inbox > /dev/null; cf4 feature open 'Add hello.txt' --brief 'Write hi.'; \
             cf4 task finish 'Wrote hello.txt'; touch \"$END_IN_ERROR\"",
            &format!("cf4 inbox > {read_rework}; cf4 task finish 'Fixed hello.txt'; touch \"$END_IN_ERROR\""),
            &format!("cf4 inbox > {read_rework_fast}; cf4 task finish 'Fixed again'; touch \"$END_IN_ERROR\""),
            &format!("cf4 inbox > {handover}"),
        ],
    );
    scene.cf4(&["say", "lead1", "Add hello.txt holding hi."]);
    scene.wait_task("T-1", TaskState::Finished);
    // Case 1: reopened after ERROR_STANDS has passed.
    std::thread::sleep(Duration::from_secs(3));
    scene.cf4(&["task", "rework", "T-1", "hello.txt holds hi!, must be hi."]);
    wait(15, "lead1 to read the reopened feature after standing error", || {
        scene.out("lead-rework.txt").contains("hello.txt holds hi!, must be hi.")
            && scene.task_state("T-1") == Some(TaskState::Finished)
    });
    // Case 2: reopened immediately while the new error is still within ERROR_STANDS.
    scene.cf4(&["task", "rework", "T-1", "Still needs a newline check."]);
    wait(15, "lead1 to read the second rework once ERROR_STANDS passes", || {
        scene.out("lead-rework-fast.txt").contains("Still needs a newline check.")
            && scene.task_state("T-1") == Some(TaskState::Finished)
    });
    // Case 3: Switch ("after its turn") while sitting in a standing error completes cleanly
    // and does not report the earlier turn as cut off.
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--effort", "high"]);
    wait(15, "switched lead to read handover after standing error", || !scene.out("handover.txt").is_empty());
    let handover_text = scene.out("handover.txt");
    assert!(handover_text.contains("from scripted (m-1 · low) to you, other (m-2 · high)"), "{handover_text}");
    assert!(!handover_text.contains("cut off"), "standing error falsely marked as cut off: {handover_text}");
}
