//! Shared stand-in harness, host lifecycle, and scene helpers for `cf4` integration suites.

#![allow(dead_code, unused_imports, clippy::unwrap_used, clippy::expect_used)]

pub use std::io::Write as _;
pub use std::path::{Path, PathBuf};
pub use std::sync::Arc;
pub use std::time::{Duration, Instant};

pub use cf_base::env::Env;
pub use cf_harness::{DeliveryDoor, Flag, Harness, LaunchFile, LaunchSpec, MemberLaunch, StatusSource};
pub use cf_host::{BoardConfig, HostClient, HostServer};
pub use cf_process::Program;
pub use cf_proto::{BoardReply, BoardView, HostRequest, HostResponse, TaskState, TaskView};

pub const STANDIN: &str = r#"#!/bin/sh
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
  if [ -n "$STANDIN_RECORDS_SAID" ]; then
    if [ -f "$SAY" ]; then
      record agent "$(tr '\n' '\037' < "$SAY")"
      rm -f "$SAY"
    fi
  elif [ -z "$STANDIN_SAYS_WITH_REPORT" ]; then
    # One that says only with its report keeps none of what the agent said in its record.
    record agent "turn $turn_no"
  fi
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
# Which of the two stand-ins it was started as.
echo "${STANDIN_HARNESS:-scripted}" >> "$steps.harnesses"
# What it was started on: its model and its effort.
echo "$STANDIN_MODEL $STANDIN_EFFORT" >> "$steps.models"
# The conversation it was started on, as a harness that keeps its conversations has it: a
# new one under a name, or an earlier one taken up by its name.
if [ -n "$STANDIN_CONVERSATION" ]; then echo "$STANDIN_CONVERSATION" >> "$steps.conversations"; fi
# Readers use this line as the barrier for all three launch records above.
echo started >> "$steps.starts"
# One that names its own session: the one it takes up, or one it names now, by its starts.
if [ -n "$STANDIN_NAMES_IN_RECORD" ]; then
  if [ -n "$STANDIN_TAKES_UP" ]; then echo "$STANDIN_TAKES_UP" > "$steps.own-session"
  else echo "rec-$(wc -l < "$steps.starts" | tr -d ' ')" > "$steps.own-session"; fi
fi
if [ -n "$STANDIN_DIES" ] || [ "$(sed -n 1p "$steps")" = '#dies' ]; then
  # A harness that ends as soon as it starts: not installed properly, or not signed in.
  # (One member's alone, where its steps begin so.)
  while [ -f "$steps.hold-die" ]; do sleep 0.05; done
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
pub enum Door {
    TypedLine,
    File,
    /// A command of the harness's own, once its session is known; a typed line until then.
    Command,
}

/// How the stand-in behaves when it is started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Start {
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
    /// Is told its role by its start hook alone, as Devin and Muse Code are: a step runs the hook.
    ToldByItsHook,
}

pub struct Scripted {
    pub door: Door,
    pub start: Start,
    /// Whether the launch is taken to have handed the agent its place on the board.
    pub briefed: bool,
    /// Whether, and how, the stand-in hands over what the agent said as a turn ends: a
    /// step leaves its words in the file `$SAY` names.
    pub says: Says,
}

impl Scripted {
    /// As words, for a host that runs as a process of its own to be told which stand-in.
    pub fn words(&self) -> String {
        format!("{:?} {:?} {} {:?}", self.door, self.start, self.briefed, self.says)
    }

    pub fn from_words(words: &str) -> Self {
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
                "ToldByItsHook" => Start::ToldByItsHook,
                other => panic!("no such start: {other}"),
            },
            briefed: briefed == "true",
            says: match says {
                "Nothing" => Says::Nothing,
                "FromRecord" => Says::FromRecord,
                "WithItsReport" => Says::WithItsReport,
                other => panic!("no such way of saying: {other}"),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Says {
    /// Its record says only that a turn was had (`turn <n>`), and its report says nothing.
    Nothing,
    /// Read from the harness's own transcript record as the turn ends (`ARCH-14`).
    FromRecord,
    /// Sent with its own report that the turn ended, and not in its record: what the board
    /// reads where a record has no reply yet.
    WithItsReport,
}

/// The stand-in's models, as `sh` prints them: a model and its efforts a line.
pub const SCRIPTED_MODELS: &str = "m-1 low,high\nm-2 low,high\nm-3\n";

pub fn scripted_models(text: &str, at: i64) -> Result<cf_proto::ModelListing, String> {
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

/// All stand-ins can draw images. Only `scripted` can also take video tasks.
fn standin_meta(id: &'static str, program: &'static str) -> cf_harness::HarnessMeta {
    cf_harness::HarnessMeta {
        id,
        display_name: id,
        program,
        capabilities: cf_harness::HarnessCapabilities {
            can_generate_images: true,
            can_generate_videos: id == "scripted",
            ..Default::default()
        },
        install: cf_harness::InstallPaths::default(),
        asks_folder_trust: false,
        login_args: &[],
    }
}

impl Harness for Scripted {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn program(&self) -> &'static str {
        "sh"
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        standin_meta(self.id(), self.program())
    }

    fn tells_role_by_hook(&self) -> bool {
        self.start == Start::ToldByItsHook
    }

    /// As Muse Code's: a file in the person's config folder, carried along.
    fn own_settings(&self, env: &cf_harness::HostEnv<'_>, _own_args: &[String]) -> Option<PathBuf> {
        Some(env.config_home().join("scripted").join("settings.json"))
    }

    fn model_read(&self, _place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        Some(cf_harness::models::ModelRead {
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
                Some(cf_harness::record::Entry { who, text: parts.next()?.replace('\x1f', "\n"), at_ms })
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
            Start::Normal | Start::NamesInItsRecord | Start::ToldByItsHook => {}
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
        match self.says {
            Says::Nothing => {}
            Says::FromRecord => env.push(("STANDIN_RECORDS_SAID".to_owned(), "1".to_owned())),
            Says::WithItsReport => env.push(("STANDIN_SAYS_WITH_REPORT".to_owned(), "1".to_owned())),
        }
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
            let record = if self.start == Start::ServesTheBoard {
                format!("sess-{name}")
            } else if self.door == Door::Command {
                "sess-1".to_owned()
            } else {
                name.to_owned()
            };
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
            Some(cf_harness::Conversation::TakeUp { name } | cf_harness::Conversation::TakeUpFile { name, .. }) => {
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
            status: StatusSource { settle_ms: 100, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: self.briefed,
        }
    }
}

/// The one record of a stand-in that names its session in its record, beside the terminal's
/// launch folder, which is made fresh at each start.
pub fn record_beside(launch_dir: &Path) -> PathBuf {
    launch_dir.with_file_name(format!("{}.record.txt", launch_dir.file_name().unwrap().to_string_lossy()))
}

/// The stand-in under another harness name, for switching and multi-harness tests.
pub struct Other(pub &'static str, pub Scripted);

impl Harness for Other {
    fn id(&self) -> &'static str {
        self.0
    }

    fn program(&self) -> &'static str {
        self.1.program()
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        standin_meta(self.id(), self.program())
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

pub struct Host {
    pub socket: PathBuf,
    /// On a thread of this process: how it is asked to stop, and the thread.
    pub here: Option<(tokio::sync::watch::Sender<bool>, std::thread::JoinHandle<()>)>,
    /// A process of its own: its number, and the stand-in it runs. `None` once it is gone.
    pub apart: Option<(u32, String)>,
}

/// What a host needs to run a board in `root`.
pub fn board_config(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> BoardConfig {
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
pub fn scene_env(root: &Path) -> Env {
    Env::from_pairs([("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".into()), ("HOME", root.join("home").into_os_string())])
}

/// A `Program` with every inherited `CF4_*` variable removed, so a test's `cf4` (or test host)
/// does not inherit the outer ConsensFlow session's socket/member/etc. The test's own
/// `CF4_*`/`CF4_TEST_*` values are attached afterwards via `env`, which wins over `without`
/// (`Program` applies removals before additions).
pub fn without_inherited_cf4(program: Program) -> Program {
    let env = Env::from_process();
    env.iter()
        .filter(|(key, _)| key.to_string_lossy().starts_with("CF4_"))
        .fold(program, |program, (key, _)| program.without(key))
}

/// Whether a process is there.
pub fn is_running(pid: u32) -> bool {
    Program::new("kill").args(["-0", &pid.to_string()]).output().is_ok_and(|done| done.success())
}

/// The body of a host that runs as a process of its own: this test program, started again
/// by [`Host::apart`] with where to run. A test can kill such a host outright, as a crash
/// does, which a host on a thread of the test cannot be. Run by itself it does nothing.
pub fn run_host_as_a_process_of_its_own() {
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
    // The stand-in comes with another harness for switching standing seats.
    let harnesses: Vec<Arc<dyn Harness>> = match words.strip_prefix("real ") {
        Some(_) => vec![
            harness,
            Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing }),
        ],
        None => vec![
            harness,
            Arc::new(Other("other", Scripted::from_words(&words))),
            Arc::new(Other("codex", Scripted::from_words(&words))),
            Arc::new(Other("agy", Scripted::from_words(&words))),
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
    pub fn start(root: &Path, harness: Scripted) -> Self {
        let other = Other("other", Scripted::from_words(&harness.words()));
        let codex = Other("codex", Scripted::from_words(&harness.words()));
        let agy = Other("agy", Scripted::from_words(&harness.words()));
        Self::start_all(root, vec![Arc::new(harness), Arc::new(other), Arc::new(codex), Arc::new(agy)], scene_env(root))
    }

    /// A host that is a process of its own, as the app's is. It is this test program
    /// started again as [`the_host_as_a_process_of_its_own`], and belongs to nobody: when
    /// it is killed, nothing of the test is there to clean up after it, as after a crash.
    pub fn apart(root: &Path, harness: &Scripted) -> Self {
        Self::apart_as(root, &harness.words())
    }

    /// As [`Host::apart`], by the harness's words: the stand-in's, or "real <name>" for a
    /// real harness on the person's own login (a live test). A host started from inside a
    /// Claude Code session would hand that session's mark to its members, and Claude Code
    /// saves no conversation then: the mark is left out, as it is for the app's own host.
    pub fn apart_as(root: &Path, words: &str) -> Self {
        Self::apart_with(root, words, false)
    }

    /// As [`Host::apart_as`]; with `only_lists`, a host that ends nothing of what a killed
    /// host's terminals left and says what it found. Said to that host alone, in its own
    /// environment: the hosts of other tests are started at the same time.
    pub fn apart_with(root: &Path, words: &str, only_lists: bool) -> Self {
        Self::apart_finding_first(root, words, only_lists, None)
    }

    /// As [`Host::apart_with`]; with `first`, a folder whose programs the host finds before
    /// any other of the same name.
    pub fn apart_finding_first(root: &Path, words: &str, only_lists: bool, first: Option<&Path>) -> Self {
        Self::apart_all(root, words, only_lists, first, None)
    }

    /// As [`Host::apart`], a host that ends at once, as a crash does, when a change reaches
    /// the step named `crash_at`.
    pub fn apart_crashing_at(root: &Path, words: &str, crash_at: &str) -> Self {
        Self::apart_all(root, words, false, None, Some(crash_at))
    }

    pub fn apart_all(root: &Path, words: &str, only_lists: bool, first: Option<&Path>, crash_at: Option<&str>) -> Self {
        let socket = root.join("host.sock");
        let path = Env::from_process().text("PATH").unwrap_or_default().to_owned();
        let path = first.map_or(path.clone(), |first| format!("{}:{path}", first.display()));
        let started = without_inherited_cf4(Program::new("/bin/sh"))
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
            without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
                .args(["harnesses"])
                .env("CF4_SOCKET", &socket)
                .output()
                .is_ok_and(|done| done.success())
        });
        Self { socket, here: None, apart: Some((pid, words.to_owned())) }
    }

    /// Waits until a host that is a process of its own has ended by itself, as one a test
    /// stopped at a step of a change does.
    pub fn wait_ended(&mut self) {
        let (pid, _) = self.apart.take().expect("only a host that is a process of its own ends by itself");
        wait(10, "the host to end", || !is_running(pid));
    }

    /// Ends a host that is a process of its own as a crash does: at once, with nothing
    /// run on its way out.
    pub fn kill(&mut self) {
        let (pid, _) = self.apart.take().expect("only a host that is a process of its own is killed");
        let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
        wait(10, "the killed host to be gone", || !is_running(pid));
    }

    pub fn start_with(root: &Path, harness: Arc<dyn Harness>, env: Env) -> Self {
        Self::start_all(root, vec![harness], env)
    }

    /// A host that knows several harnesses: a real one beside the stand-in, say.
    pub fn start_all(root: &Path, harnesses: Vec<Arc<dyn Harness>>, env: Env) -> Self {
        let socket = root.join("host.sock");
        let server = HostServer::new(&socket).with_board(board_config(root, harnesses, env));
        let shutdown = server.shutdown_handle();
        let bound = server.bound();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async move {
                server.run().await.unwrap();
            });
        });
        wait(5, "the host to listen", || *bound.borrow());
        Self { socket, here: Some((shutdown, thread)), apart: None }
    }

    pub fn stop(&mut self) {
        if let Some((shutdown, thread)) = self.here.take() {
            let _ = shutdown.send(true);
            let _ = thread.join();
        }
        // A process of its own is asked to stop as the person asks it; one that does not
        // is ended, so that no test leaves a host behind.
        if let Some((pid, _)) = self.apart.take() {
            let _ = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
                .args(["host", "stop"])
                .env("CF4_SOCKET", &self.socket)
                .output();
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
pub const LOADED: u32 = 3;

pub fn wait(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs) * LOADED;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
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
pub struct Scene {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub project: PathBuf,
    /// Where the stand-ins leave what they saw, outside every copy.
    pub out: PathBuf,
    pub host: Host,
    /// The repository the project is a worktree of, and its branch, when it is one.
    pub borrowed: Option<(PathBuf, String)>,
}

impl Drop for Scene {
    fn drop(&mut self) {
        // Release any held launch before stopping the host so `Host::stop()` never blocks on
        // `Scripted::launch`'s wait loop, and always stop the host BEFORE `_tmp` deletes
        // `self.root` (and its SQLite store, socket, and `release-launch` sentinel).
        if self.root.join("hold-launch").exists() || self.root.join("launch-under-way").exists() {
            let _ = std::fs::remove_file(self.root.join("hold-launch"));
            let _ = std::fs::write(self.root.join("release-launch"), "");
        }
        self.host.stop();
        let Some((repo, branch)) = self.borrowed.take() else {
            return;
        };
        // Everything the scene put into the repository it borrowed is taken out again.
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
    pub fn new(door: Door) -> Self {
        Self::with(Scripted { door, start: Start::Normal, briefed: true, says: Says::Nothing })
    }

    /// A scene whose project is created atomically with a live Chief running `steps`.
    pub fn new_chief(door: Door, steps: &[&str]) -> Self {
        Self::with_chief(Scripted { door, start: Start::Normal, briefed: true, says: Says::Nothing }, steps)
    }

    /// A bare scene (host running, project folder ready, no project added yet) on `door`.
    pub fn bare_new(door: Door) -> Self {
        Self::bare_with(Scripted { door, start: Start::Normal, briefed: true, says: Says::Nothing })
    }

    /// A bare scene on `door` whose stand-in is told its role by its start hook alone.
    pub fn bare_told_by_its_hook(door: Door) -> Self {
        Self::bare_with(Scripted { door, start: Start::ToldByItsHook, briefed: true, says: Says::Nothing })
    }

    /// A bare scene (host running, project folder ready, no project added yet) on `harness`.
    pub fn bare_with(harness: Scripted) -> Self {
        Self::make(None, |root| Host::start(root, harness))
    }

    /// A bare scene whose host is a separate process (no project added yet).
    pub fn bare_apart() -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::make(None, |root| Host::apart(root, &harness))
    }

    /// A bare scene whose stand-in records what the agent said in its conversation transcript.
    pub fn bare_saying() -> Self {
        Self::bare_with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::FromRecord })
    }

    /// A bare scene whose stand-in sends what the agent said with its report of the turn's end.
    pub fn bare_saying_with_its_report() -> Self {
        Self::bare_with(Scripted {
            door: Door::TypedLine,
            start: Start::Normal,
            briefed: true,
            says: Says::WithItsReport,
        })
    }

    /// A scene whose stand-in records what the agent said in its conversation transcript (`ARCH-14`).
    pub fn saying() -> Self {
        Self::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::FromRecord })
    }

    /// A scene whose stand-in sends what the agent said with its report of the turn's end.
    pub fn saying_with_its_report() -> Self {
        Self::with(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::WithItsReport })
    }

    pub fn with(harness: Scripted) -> Self {
        Self::on(|root| Host::start(root, harness))
    }

    /// As [`Self::with`], creating the project atomically with a live Chief running `steps`.
    pub fn with_chief(harness: Scripted, steps: &[&str]) -> Self {
        Self::on_chief(|root| Host::start(root, harness), steps)
    }

    /// A scene whose host is a process of its own: it can be killed outright and opened
    /// again on the same store.
    pub fn apart() -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on(|root| Host::apart(root, &harness))
    }

    /// As [`Self::apart`], creating the project atomically with a live Chief running `steps`.
    pub fn apart_chief(steps: &[&str]) -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on_chief(|root| Host::apart(root, &harness), steps)
    }

    /// A scene whose host is a process of its own that ends at once, as a crash does, when a
    /// change reaches the step named `step`.
    pub fn apart_crashing_at(step: &str) -> Self {
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Self::on(|root| Host::apart_crashing_at(root, &harness.words(), step))
    }

    /// Kills the host as a crash does. The scene's folder and store stay.
    pub fn kill_host(&mut self) {
        self.host.kill();
    }

    /// A new host, a process of its own, on the store the killed one left.
    pub fn open_again(&mut self, harness: &Scripted) {
        self.open_again_as(&harness.words());
    }

    pub fn open_again_as(&mut self, words: &str) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_as(&self.root, words);
    }

    /// As [`Scene::open_again`], with a host that only lists what the killed one's
    /// terminals left.
    pub fn open_again_only_listing(&mut self, harness: &Scripted) {
        assert!(self.host.apart.is_none() && self.host.here.is_none(), "the host is still there");
        self.host = Host::apart_with(&self.root, &harness.words(), true);
    }

    pub fn on(host: impl FnOnce(&Path) -> Host) -> Self {
        let scene = Self::make(None, host);
        let init = scene.root.join("chief-gate.steps");
        std::fs::write(&init, "\n").unwrap();
        scene.cf4(&["project", "add", "--harness", "scripted", "--", &init.to_string_lossy()]);
        scene.cf4(&["team", "stop", "chief"]);
        scene
    }

    /// As [`Self::on`], creating the project atomically with a live Chief running `steps`.
    pub fn on_chief(host: impl FnOnce(&Path) -> Host, steps: &[&str]) -> Self {
        let scene = Self::make(None, host);
        scene.start_chief(steps);
        scene
    }

    /// Creates the scene's project atomically with a live scripted Chief running `steps`.
    pub fn start_chief(&self, steps: &[&str]) {
        let file = self.root.join("chief.steps");
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        self.cf4(&["project", "add", "--harness", "scripted", "--", &file.to_string_lossy()]);
    }

    /// A scene whose project is a plain folder, with no git in it, and whose host finds a
    /// `git` that writes down every call made of it and fails. The calls are in
    /// `<root>/git-was-called`.
    #[cfg(unix)]
    pub fn with_no_git(chief_steps: &[&str]) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = cf_base::paths::canonical(tmp.path()).unwrap();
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
        scene.start_chief(chief_steps);
        scene
    }

    /// With `worktree_of`, the project is a worktree of that repository, on a branch of its
    /// own, in the scene's temporary folder. Claude Code has no flag that trusts a folder for
    /// one launch; it trusts a worktree of a project its owner has trusted.
    /// Does not register a project on the board yet; callers run `cf4 project add --harness ...`.
    pub fn make(worktree_of: Option<&Path>, host: impl FnOnce(&Path) -> Host) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = cf_base::paths::canonical(tmp.path()).unwrap();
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
        Self { _tmp: tmp, root, project, out, host, borrowed }
    }

    /// Runs the real `cf4` as the person, in the project's folder.
    pub fn cf4_raw(&self, args: &[&str]) -> (bool, String, String) {
        // In the project's folder, as the person is. Where a test has moved that folder
        // away, from the scene's own folder, with the project named.
        let run = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")));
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

    pub fn cf4(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(ok, "cf4 {args:?} failed: {err}");
        out
    }

    /// Runs `cf4` authenticated as active member `name` (requires `name`'s terminal to be live
    /// for mutations; ensures a Chief is present when called via [`Self::cf4_as_chief`]).
    pub fn cf4_as_raw(&self, name: &str, args: &[&str]) -> (bool, String, String) {
        let store = store_of(self);
        let project_id = store.projects().unwrap()[0].id;
        let member = store
            .member_by_name(project_id, name)
            .unwrap()
            .unwrap_or_else(|| panic!("no member named {name} in test store"));
        let run = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")));
        let run = if self.project.is_dir() {
            run.args(args.iter().copied()).cwd(&self.project)
        } else {
            run.args(["--project", "demo"]).args(args.iter().copied()).cwd(&self.root)
        };
        // The host takes a member's call only with a per-run grant, as its terminal is issued
        // one (`A11-08`): one of the member's own, of no task, is issued for this call.
        static ISSUED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let at_ms = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
        let n = ISSUED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let grant = format!("rg-test-{}-{at_ms}-{n}", member.id);
        store.run_grant_issue(&grant, member.id, None, 0, at_ms).unwrap();
        let done = run.env("CF4_SOCKET", &self.host.socket).env("CF4_MEMBER", &grant).output().unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    }

    /// Runs `cf4` as the project's Chief, adding an idle Chief seat first if the test scene did
    /// not already hire one.
    pub fn cf4_as_chief(&self, args: &[&str]) -> String {
        let has_chief = {
            let store = store_of(self);
            let pid = store.projects().unwrap()[0].id;
            store.chief(pid).unwrap().is_some()
        };
        if !has_chief {
            self.member("chief", "chief", &[]);
            wait(10, "chief terminal live", || member_shown(self, "chief").running);
        } else if !member_shown(self, "chief").running {
            self.cf4(&["team", "start", "chief"]);
            wait(10, "chief terminal live", || member_shown(self, "chief").running);
        }
        let (ok, out, err) = self.cf4_as_raw("chief", args);
        assert!(ok, "cf4 (as chief) {args:?} failed: {err}");
        out
    }

    /// Ensures the project has a stopped Chief seat so worker-only recovery scenes satisfy the
    /// mandatory-Chief `ProjectResume` gate without spawning an extra terminal.
    pub fn ensure_stopped_chief(&self) {
        let store = store_of(self);
        let pid = store.projects().unwrap()[0].id;
        if store.chief(pid).unwrap().is_none() {
            let file = self.root.join("chief-gate.steps");
            std::fs::write(&file, "\n").unwrap();
            self.cf4(&[
                "team",
                "add",
                "chief",
                "--role",
                "chief",
                "--harness",
                "scripted",
                "--",
                &file.to_string_lossy(),
            ]);
            self.cf4(&["team", "stop", "chief"]);
        }
    }

    /// What cf4 says when it refuses `args`.
    pub fn cf4_fails(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.cf4_raw(args);
        assert!(!ok, "cf4 {args:?} was not refused: {out}");
        err
    }

    /// The person accepts a task's result.
    pub fn accept(&self, id: &str) -> String {
        self.cf4(&["task", "accept", id])
    }

    /// Adds a member whose stand-in runs one of `steps` on each turn.
    pub fn member(&self, name: &str, role: &str, steps: &[&str]) {
        let file = self.root.join(format!("{name}.steps"));
        std::fs::write(&file, steps.join("\n") + "\n").unwrap();
        self.cf4(&["team", "add", name, "--role", role, "--harness", "scripted", "--", &file.to_string_lossy()]);
    }

    /// A member of a role and work tier, as `member` adds one.
    pub fn member_tiered(&self, name: &str, role: &str, tier: &str, steps: &[&str]) {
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

    pub fn board(&self) -> BoardView {
        let text = self.cf4(&["--json", "board"]);
        match serde_json::from_str::<BoardReply>(&text).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("{other:?}"),
        }
    }

    /// One task in full, its brief and result too, as `cf4 --json task show` gives it: the
    /// board's JSON leaves both out.
    pub fn task(&self, id: &str) -> TaskView {
        let text = self.cf4(&["--json", "task", "show", id]);
        match serde_json::from_str::<BoardReply>(&text).unwrap() {
            BoardReply::Task { task } => task,
            other => panic!("{other:?}"),
        }
    }

    pub fn task_state(&self, id: &str) -> Option<TaskState> {
        self.board().tasks.iter().find(|task| task.id == id).map(|task| task.state)
    }

    pub fn wait_task(&self, id: &str, state: TaskState) {
        self.wait_task_for(30, id, state);
    }

    /// Event-driven board wait: subscribes to `HostEvent::BoardChanged` over IPC so board
    /// transitions wake immediately without spawning `cf4` subprocesses in a sleep loop.
    pub fn wait_board(&self, secs: u64, what: &str, mut ready: impl FnMut(&BoardView) -> bool) -> BoardView {
        let deadline = Instant::now() + Duration::from_secs(secs) * LOADED;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let Ok((client, _)) = HostClient::connect(&self.host.socket, "test-waiter").await else {
                loop {
                    let board = self.board();
                    if ready(&board) {
                        return board;
                    }
                    assert!(Instant::now() < deadline, "timed out waiting for {what}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            };
            let mut rx = client.subscribe();
            loop {
                let project =
                    if self.project.is_dir() { self.project.to_string_lossy().into_owned() } else { "demo".to_owned() };
                let req = HostRequest::Board {
                    member: None,
                    project: Some(project),
                    call: cf_proto::BoardCall::Show { tasks: None },
                    session: None,
                    op_id: None,
                };
                if let Ok(HostResponse::Board { reply, .. }) = client.request(req).await {
                    if let BoardReply::Board { board } = *reply {
                        if ready(&board) {
                            return board;
                        }
                    }
                }
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    panic!("timed out waiting for {what}");
                };
                let slice_end = Instant::now() + rem.min(Duration::from_millis(250));
                while let Some(wait_for) = slice_end.checked_duration_since(Instant::now()) {
                    match tokio::time::timeout(wait_for, rx.recv()).await {
                        Ok(Ok(cf_proto::HostEvent::BoardChanged { .. } | cf_proto::HostEvent::PaneExited { .. }))
                        | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_)))
                        | Err(_) => break,
                        Ok(Ok(_)) => continue,
                        Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            break;
                        }
                    }
                }
            }
        })
    }

    pub fn wait_task_for(&self, secs: u64, id: &str, state: TaskState) {
        self.wait_board(secs, &format!("{id} to be {state:?}"), |board| {
            board.tasks.iter().any(|task| task.id == id && task.state == state)
        });
    }

    /// As [`Scene::wait_task_for`], for a real harness: when the time is up, the board and
    /// the member's terminal are shown, since nothing else says where a real agent stopped.
    pub fn wait_live(&self, secs: u64, id: &str, state: TaskState) {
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

    pub fn out(&self, name: &str) -> String {
        std::fs::read_to_string(self.out.join(name)).unwrap_or_default()
    }

    pub fn o(&self, name: &str) -> String {
        self.out.join(name).to_string_lossy().into_owned()
    }
}

/// Asks the host one thing as the person, with no project named.
pub fn asked(scene: &Scene, call: cf_proto::BoardCall) -> HostResponse {
    asked_of(scene, None, call)
}

pub fn asked_of(scene: &Scene, project: Option<String>, call: cf_proto::BoardCall) -> HostResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        client.request(HostRequest::Board { member: None, project, call, session: None, op_id: None }).await.unwrap()
    })
}

/// Counsel on the stand-in at m-1 and low effort, with its steps.
pub fn counsel_with_steps(scene: &Scene, steps: &[&str]) -> String {
    let file = scene.root.join("counsel1.steps");
    std::fs::write(&file, steps.join("\n") + "\n").unwrap();
    let file = file.to_string_lossy().into_owned();
    scene.cf4(&[
        "team",
        "add",
        "counsel1",
        "--role",
        "counsel",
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

/// A fresh git repository at `dir`, with one commit.
pub fn a_folder(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("README.md"), "start\n").unwrap();
}

/// Messages written to the project's Chief, in chronological order.
pub fn messages_to_chief(scene: &Scene) -> Vec<cf_ledger::Message> {
    let store = store_of(scene);
    let project = store.projects().unwrap()[0].id;
    let chief = store.chief(project).unwrap().expect("project has Chief");
    store.messages_of(project).unwrap().into_iter().filter(|m| m.to == cf_ledger::Party::Member(chief.id)).collect()
}

/// What waits unread for a team member, by kind and task, as the store has it.
pub fn waiting_for(scene: &Scene, name: &str) -> Vec<(cf_proto::MessageKind, Option<i64>)> {
    let store = store_of(scene);
    let project = store.projects().unwrap()[0].id;
    let member = store.member_by_name(project, name).unwrap().unwrap();
    store.unread_for_member(member.id).unwrap().iter().map(|m| (m.kind, m.task_id)).collect()
}

/// One step for each turn of a worker's stand-in that holds tasks in terminals of their own:
/// the task's number is the end of the terminal's pass. Each turn writes down which
/// conversation that terminal was started on, then does what `then` says with `$t`, the task's
/// number. The same line many times: two terminals that turn at once share the steps file.
pub fn steps_of_each_task(scene: &Scene, then: &str) -> Vec<String> {
    let line = format!(
        "t=${{CF4_TASK:-${{CF4_MEMBER##*/}}}}; echo \"$t $STANDIN_CONVERSATION\" >> {convs}; {then}",
        convs = scene.o("convs")
    );
    vec![line; 8]
}

/// Each task's conversations, in the order its terminals were started on them, as the
/// stand-in's turns wrote them down: `(task, "new <name>" | "taken up <name>")`.
pub fn conversations_of_each_task(scene: &Scene) -> Vec<(String, String)> {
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

/// The scene's store, read or written beside its host, whether that host runs or is stopped.
/// It is never opened as a host's own: that would claim a new host generation, and the running
/// host would then have every protected stop of its own refused.
pub fn store_of(scene: &Scene) -> cf_ledger::Ledger {
    cf_ledger::Ledger::open_beside_its_host(&scene.root.join("board.sqlite3")).unwrap()
}

/// A worker that has read its task, been nudged once and read that, and now rests with the
/// task under way and nothing to read. Its third turn reads and finishes.
pub fn a_worker_resting_in_the_middle_of_its_task() -> Scene {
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

/// The person's environment for a real harness: their logins, with nothing of the board this test
/// may itself run under, and a ConsensFlow home of the scene's own.
pub fn live_env(root: &Path) -> Env {
    let process = Env::from_process();
    let mut env = Env::from_pairs(process.iter().filter(|(name, _)| !name.to_string_lossy().starts_with("CF4_")));
    env.set("CONSENSFLOW4_HOME", root.join("cf4-home"));
    env
}

/// Everything written on the board, oldest first.
pub fn messages(scene: &Scene) -> Vec<cf_proto::MessageView> {
    let output = scene.cf4(&["--json", "messages", "--all"]);
    let BoardReply::LogPage { messages, .. } = serde_json::from_str(&output).unwrap() else {
        panic!("unexpected message log: {output}");
    };
    messages
}

/// Types into a member's terminal as the person does from the window.
pub fn type_into(scene: &Scene, member: &str, text: &[u8]) {
    use base64::Engine as _;
    let pane_id =
        scene.board().members.into_iter().find(|shown| shown.name == member).and_then(|shown| shown.pane_id).unwrap();
    let request =
        HostRequest::PaneInput { pane_id, data_base64: base64::engine::general_purpose::STANDARD.encode(text) };
    assert_eq!(from_the_window(scene, request), HostResponse::Ok);
}

/// Asks in the member's own terminal. A board message would bring the role with it.
pub fn type_question(scene: &Scene, name: &str, question: &str) {
    type_into(scene, name, question.as_bytes());
    // Codex takes keys arriving in a burst for a paste, so Enter waits it out.
    std::thread::sleep(Duration::from_millis(300));
    type_into(scene, name, b"\r");
}

pub fn has_reported_idle(scene: &Scene, name: &str) -> bool {
    member_shown(scene, name)
        .status
        .is_some_and(|s| matches!(s.state, cf_proto::ProgramState::Idle | cf_proto::ProgramState::Done))
}

/// Left alone until all have stayed out of a turn for five seconds: any role request of the
/// board's has begun by then, and ended.
pub fn wait_settled(scene: &Scene, names: &[&str]) {
    let mut resting_since = None;
    wait(120, &format!("{names:?} to settle"), || {
        if !names.iter().all(|name| has_reported_idle(scene, name)) {
            resting_since = None;
            return false;
        }
        resting_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5)
    });
}

/// What the agent said after `question`, by its harness's own record.
pub fn said_after(scene: &Scene, name: &str, question: &str) -> String {
    let output = scene.cf4(&["--json", "history", "--of", name, "--dialogue"]);
    let BoardReply::History { items, .. } = serde_json::from_str(&output).unwrap() else {
        panic!("unexpected history: {output}");
    };
    let asked = items
        .iter()
        .rposition(|item| item.kind == cf_proto::HistoryItemKind::Prompt && item.text.contains(question))
        .unwrap_or(items.len());
    let texts = items[asked..].iter().filter(|item| item.kind == cf_proto::HistoryItemKind::Text);
    texts.map(|item| item.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// [`said_after`], once its turn is over. A harness may report that before it has written its last words
/// down, so they are read until they stay the same.
pub fn answer_to(scene: &Scene, name: &str, question: &str) -> String {
    let asked = Instant::now();
    let mut last = String::new();
    loop {
        if has_reported_idle(scene, name) {
            let said = said_after(scene, name, question);
            if !said.is_empty() && said == last {
                let _ = writeln!(std::io::stdout(), "{name}: {said}");
                return said;
            }
            last = said;
            std::thread::sleep(Duration::from_millis(800));
        }
        assert!(
            asked.elapsed() < Duration::from_secs(60),
            "{name}, {:?}, has not answered; last read {last:?}:\n{}",
            member_shown(scene, name).status,
            scene.cf4(&["screen", name])
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn ask_as_soon_as_idle(scene: &Scene, name: &str, question: &str) {
    wait(60, &format!("{name} to report idle"), || has_reported_idle(scene, name));
    type_question(scene, name, question);
}

/// Types `line` and presses Enter until it has `begun`. Grok Build on Windows was seen to lose an Enter
/// that comes as it loads a session (2.0.31), which a person would press again.
pub fn type_until(scene: &Scene, name: &str, line: &str, begun: impl Fn() -> bool) {
    type_question(scene, name, line);
    for _ in 0..3 {
        let pressed = Instant::now();
        while pressed.elapsed() < Duration::from_secs(10) {
            if begun() {
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        let _ = writeln!(std::io::stdout(), "{name} did not take the Enter after {line:?}: pressed again");
        type_into(scene, name, b"\r");
    }
    panic!("{name} did not take {line:?}:\n{}", scene.cf4(&["screen", name]));
}

/// Asks in the member's own terminal, and gives what it said in that turn.
pub fn answer_typed(scene: &Scene, name: &str, question: &str) -> String {
    wait(60, &format!("{name} to report idle"), || has_reported_idle(scene, name));
    type_until(scene, name, question, || !has_reported_idle(scene, name));
    answer_to(scene, name, question)
}

/// The conversation the host has a member in, by its harness's name for it: a standing one's, or that of
/// a member's task. None before its harness has said it, and between two.
pub fn conversation_held(scene: &Scene, name: &str, task: Option<i64>) -> Option<String> {
    let store = store_of(scene);
    let id = store.member_by_name(1, name).unwrap().unwrap().id;
    store.conversation_of(id, task).unwrap().map(|(_, conversation)| conversation)
}

/// Types `/new` in a member's terminal, and waits until the session before is off its screen. Grok Build
/// begins the next one only with what is typed then.
pub fn leaves_its_session(scene: &Scene, name: &str) {
    let screen = || scene.cf4(&["screen", name]);
    let words = |line: &str| line.chars().filter(|letter| letter.is_alphabetic()).count();
    let mut before = screen();
    // A session that is still being loaded loses what is typed, and draws itself anew.
    wait(60, &format!("{name} to rest in its session"), || {
        std::thread::sleep(Duration::from_secs(2));
        let earlier = std::mem::replace(&mut before, screen());
        has_reported_idle(scene, name) && earlier == before
    });
    let seen = before.lines().max_by_key(|line| words(line)).unwrap().trim();
    type_until(scene, name, "/new", || !screen().contains(seen));
}

/// The rules a standing member's conversation is written down to have been given, by their revision.
pub fn rules_given(scene: &Scene, name: &str) -> Option<u64> {
    let store = store_of(scene);
    let id = store.member_by_name(1, name).unwrap().unwrap().id;
    store.conversation_acked(id, None).unwrap().rules
}

/// Grok Build's options for a live test: the least effort of its own default model, given in the launch's
/// environment and saved nowhere.
pub const GROK_LEAST: [&str; 2] = ["--effort", "low"];

/// A model named for the live tests of Grok Build in the environment, or its own default.
pub fn grok_model() -> Option<String> {
    Env::from_process().text("CF4_LIVE_GROK_MODEL").map(str::to_owned)
}

/// Asks the host as the person's window does.
pub fn from_the_window(scene: &Scene, request: HostRequest) -> HostResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "the person's window").await.unwrap();
        client.request(request).await.unwrap()
    })
}

pub fn member_shown(scene: &Scene, name: &str) -> cf_proto::MemberView {
    scene.board().members.into_iter().find(|member| member.name == name).unwrap()
}

/// Runs `cf4` as the person on a thread of its own, for a call that is expected to wait.
pub fn cf4_meanwhile(scene: &Scene, args: &[&str]) -> std::thread::JoinHandle<(bool, String)> {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
    std::thread::spawn(move || {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(args)
            .cwd(&project)
            .env("CF4_SOCKET", &socket)
            .output()
            .unwrap();
        let said = [done.stdout.clone(), done.stderr.clone()].concat();
        (done.success(), String::from_utf8_lossy(&said).into_owned())
    })
}
