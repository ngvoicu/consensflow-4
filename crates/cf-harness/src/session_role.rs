//! What `cf4 session-role` answers a harness's hook, and how a launch carries the person's own
//! settings where its hooks would stand in for them. The hooks themselves are [`crate::hook`]'s.
//!
//! As a session starts it answers with what the session is not known to hold of the member's role and
//! rules, as the host gives it (the launch's own copy of the role where no host answers), for the harnesses that take no
//! instructions for a run any other way (Devin, Muse Code) or resume with the old ones (Codex).
//! They read the answer Claude Code's hooks give (`hookSpecificOutput.additionalContext`): a word
//! only such a hook held was answered by Devin 3000.16.11, and Muse Code 1.4.25 kept the text alone
//! as a developer block of the session (2026-12-03).
//!
//! A session that was just compacted lost what it was told of its team ([`is_compaction`]): the
//! same hook, `--quiet` too, then hands the Chief and Counsel the whole team again (Muse Code 1.5.1
//! gave it to its model, seen live 2026-12-22; Codex says it does, by its hooks docs). Devin runs none
//! as it compacts, and gives its model nothing its `PostCompaction` hook prints (3000.18.2, seen
//! live 2026-12-22): that one only tells the board, and the hook of its turns has the member read its
//! role again.
//!
//! In a turn it answers with the board's word. For the Chief and Counsel, `--turn` gives the user's
//! rules where they changed, says to read a role brief the session does not hold, and tells what
//! changed of the team, as the turn starts (`BCC-05`). `--mid-turn` tells how many messages wait, and
//! whoever takes tasks to read a role brief the session lost, after a tool call. It also
//! silently marks the start of a Claude Code or agy turn without naming a session. Each is a
//! `UserPromptSubmit` or `PostToolUse` hook, agy's `PreInvocation` or the Pi extension's own event.
//! None asks the board anything between turns.
//!
//! Grok Build gives its model nothing its `SessionStart` and `UserPromptSubmit` hooks print (2.0.25,
//! 2026-12-29). Its `--turn` runs after each tool call instead, and as a turn ends (`Stop`): the agent
//! then goes on in the same turn with what that says, which Grok keeps as if the person had typed it, so
//! it is marked as the board's ([`stop_takes_an_answer`]).
//!
//! At turn end, `cf4 session-role --stop` can tell the host the prompt is open while work runs in
//! the background ([`crate::agy::leaves_work_running`], [`crate::claude::leaves_work_running`]).
//! On agy it can also ask to continue after a 404 ([`crate::agy::stop_answer`]).
//!
//! The board is the team member's alone, not its sub-agents'. Claude Code and Muse Code let the
//! sub-agents of a terminal call the MCP servers of that terminal, and say whose call each is to a
//! `PreToolUse` hook alone. `cf4 session-role --guard` denies a sub-agent's call locally.
//! It tells the host when Claude Code's own agent is about to use the desktop.
//!
//! Devin takes a hook for one run only in place of the person's own settings, and Claude Code a
//! `--settings` in place of another: the launch carries the person's own with it, read at each
//! launch and never written (the owner's yes of 2026-12-03). What cannot be read as it is meant,
//! the launch does not replace.

use serde_json::{Map, Value};

use crate::shell_line::runs_cf4;
use crate::{Conversation, MemberLaunch, OwnSettings};

/// The most of a hook's event read; past it, nothing is said.
pub const EVENT_MOST: u64 = 1 << 20;

/// The most of an answer given: Muse Code takes 16,384 bytes of a hook's output and refuses
/// one byte more (ConsensFlow 3, measured on Muse 1.4.14); a little under, for a Muse that
/// counts a byte more.
pub const ANSWER_MOST: usize = 16_000;

/// What the host says ahead of a role it gives a session that may hold an older one, as a conversation
/// taken up does: `cf_engine::text::BRIEF_REPLACES_EARLIER`, which this crate does not see. The host's
/// tests hold the two to be the same.
pub const BRIEF_REPLACES_EARLIER: &str = "This role brief replaces the role text and rules this terminal started \
    with. Any section no longer here, such as removed rules, no longer applies.";

/// Default unattended tool-permission timeout in seconds (`m-5570`), matching Claude Code's
/// documented 120s countdown for interactive `auto`/`bypassPermissions` prompts while closing the
/// missing countdown on background subagents / async forks and in-process teammates.
pub const PERMISSION_TIMEOUT_SECS: u64 = 120;

/// Environment variable overriding [`PERMISSION_TIMEOUT_SECS`] in `1..=120` seconds (used only for
/// fast deterministic testing; unset, invalid, or out-of-range values fall back to `120`).
pub const PERMISSION_TIMEOUT_ENV: &str = "CF4_CLAUDE_PERMISSION_TIMEOUT_SECS";

/// The hook `timeout` written in Claude Code's `settings.json` for the `PermissionRequest`
/// unattended timeout hook: strictly larger than [`PERMISSION_TIMEOUT_SECS`] so Claude Code never
/// times out (and fails open) before the hook returns its structured `deny` JSON.
pub const PERMISSION_HOOK_TIMEOUT_SECS: u64 = PERMISSION_TIMEOUT_SECS + 15;

/// Tools whose `PermissionRequest` events belong to interactive user questions or plan approval
/// rather than unattended tool permission prompts (`m-5570`, verified empirically on Claude Code
/// `2.1.352`). The timeout hook passes through immediately for these so they remain untouched.
const NON_TOOL_PERMISSION_TOOLS: &[&str] = &["AskUserQuestion", "ExitPlanMode", "EnterPlanMode"];

/// What a sub-agent that calls the board is told.
pub const SUB_AGENT_REFUSED: &str =
    "the board is for the team member that started you, not for its sub-agents: answer that agent directly";

/// What the hook prints to give `role` as the context a session starts with.
pub fn answer(role: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": { "hookEventName": "SessionStart", "additionalContext": role }
    })
    .to_string()
}

/// Whether a hook payload field holds a meaningful (non-null, non-false, non-empty) value.
fn field_given(object: &Value, key: &str) -> bool {
    match object.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// Keys that may hold a root session/conversation/thread identifier in harness hook payloads,
/// ordered from most specific (`agy`) to general (`muse`/`devin`/`codex`).
const SESSION_ID_KEYS: &[&str] =
    &["conversation_id", "conversationId", "session_id", "sessionId", "thread_id", "threadId"];

/// Maximum length of a captured session identifier.
pub(crate) const SESSION_ID_MAX_LEN: usize = 200;

/// Whether `id` is a safe, plain harness session/thread identifier.
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= SESSION_ID_MAX_LEN
        && !id.contains("..")
        && !id.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\'))
}

fn object_is_helper(object: &Value) -> bool {
    // Grok Build's sub-agent events name the sub-agent's own session, and say whose they are by these
    // last two alone. An `agent_type` alone says nothing: the terminal's own agent may have one.
    if ["agent_id", "parent_session_id", "subagentType", "subagent_type"].iter().any(|key| field_given(object, key)) {
        return true;
    }
    let root = object
        .get("rootConversationId")
        .or_else(|| object.get("root_conversation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(root) = root {
        let id = SESSION_ID_KEYS
            .iter()
            .find_map(|key| object.get(*key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()));
        if id.is_some_and(|id| id != root) {
            return true;
        }
    }
    false
}

/// The event a hook was handed, where it is one of the terminal's own session: none for a helper
/// agent's, for what is no JSON, or past [`EVENT_MOST`].
pub(crate) fn own_event(event: &[u8]) -> Option<Value> {
    if event.len() as u64 > EVENT_MOST {
        return None;
    }
    let event: Value = serde_json::from_slice(event).ok()?;
    (!of_a_helper(&event)).then_some(event)
}

fn of_a_helper(event: &Value) -> bool {
    object_is_helper(event) || event.get("payload").is_some_and(object_is_helper)
}

/// Whether `event` belongs to a helper/sub-agent spawned inside the terminal rather than the
/// terminal's own root session. Such events must never inject role text or overwrite the pane's
/// stored conversation ID.
pub fn is_helper_event(event: &[u8]) -> bool {
    if event.len() as u64 > EVENT_MOST {
        return false;
    }
    serde_json::from_slice::<Value>(event).is_ok_and(|event| of_a_helper(&event))
}

/// Whether `event` is agy's `PreInvocation` for a model call after the first of a turn (its
/// `invocationNum` past 0: a step after a tool's result). agy counts from 0 again at each turn
/// the person or the board starts, and may leave a 0 out: missing is 0. Such a call names the
/// session the turn's first did, so the hook asks the host nothing for it.
pub fn is_repeat_invocation(event: &[u8]) -> bool {
    if event.len() as u64 > EVENT_MOST {
        return false;
    }
    serde_json::from_slice::<Value>(event).is_ok_and(|parsed| invocation_after_first(&parsed))
}

/// Claude Code's prompt submission or agy's first model call of a root turn (it may omit the zero).
pub fn is_first_invocation(event: &[u8]) -> bool {
    own_event(event).is_some_and(|event| starts_turn(&event))
}

fn starts_turn(event: &Value) -> bool {
    event_name(event) == Some("UserPromptSubmit") || (before_a_model_call(event) && !invocation_after_first(event))
}

/// Whether agy's event is for a model call after the first of its turn ([`is_repeat_invocation`]).
fn invocation_after_first(event: &Value) -> bool {
    let number = event.get("invocationNum").or_else(|| event.get("invocation_num")).and_then(Value::as_u64);
    number.unwrap_or(0) > 0
}

fn event_name(event: &Value) -> Option<&str> {
    event.get("hook_event_name").and_then(Value::as_str)
}

/// Whether `event` is a `Stop`: a turn ended, or the session did.
pub fn is_stop(event: &[u8]) -> bool {
    own_event(event).is_some_and(|event| event_name(&event) == Some("Stop"))
}

/// Whether the agent goes on with what a `Stop` hook answers `event`: only as a turn of its own ends.
/// Not in the turn an earlier answer made it go on with, nor as Grok Build exits, when it says `Stop`
/// (`reason: shutdown`) of every session its process had, those left by `/new` too.
pub fn stop_takes_an_answer(event: &[u8]) -> bool {
    own_event(event).is_some_and(|event| {
        event_name(&event) == Some("Stop")
            && event.get("reason").and_then(Value::as_str) == Some("end_turn")
            && event.get("stop_hook_active").and_then(Value::as_bool) == Some(false)
    })
}

/// `text` as a `Stop` hook hands it on. [`crate::Grok`]'s record is read without what the mark holds.
fn marked_as_the_boards(text: &str) -> String {
    format!(
        "<cf4-board>\nFrom the ConsensFlow board, not the user. Take this in for what you do next; do not repeat \
         your answer.\n\n{text}\n</cf4-board>"
    )
}

/// Whether `event` is agy's `PreInvocation`, before each call of its model.
fn before_a_model_call(event: &Value) -> bool {
    ["hookEventName", "hook_event_name"]
        .iter()
        .any(|key| event.get(*key).and_then(Value::as_str) == Some("PreInvocation"))
}

/// The answer that adds `text` to what the model reads. agy's `PreInvocation` (agy 1.5.30, its own
/// hooks guide) takes injected steps alone, read strictly: an unknown key would lose them all. The
/// others, and Pi's door, read Claude Code's answer, which names the event it is for (`answers`).
fn adding(event: &Value, answers: &str, text: &str) -> String {
    if before_a_model_call(event) {
        serde_json::json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] })
    } else {
        serde_json::json!({ "hookSpecificOutput": { "hookEventName": answers, "additionalContext": text } })
    }
    .to_string()
}

/// What `cf4 session-role --turn` prints to hand `news` to the turn that starts (`BCC-05`), or to one
/// under way, by a hook after a tool call or as the turn ends. Nothing for empty news, a helper agent's
/// event, a later model call of an agy turn, an event that is no JSON, or an answer past
/// [`ANSWER_MOST`]: the news is then told with the next read.
pub fn turn_answer(event: &[u8], news: &str) -> Option<String> {
    let event = own_event(event)?;
    if news.trim().is_empty() || invocation_after_first(&event) {
        return None;
    }
    let said = match event_name(&event) {
        Some("Stop") => adding(&event, "Stop", &marked_as_the_boards(news)),
        Some("PostToolUse") => adding(&event, "PostToolUse", news),
        _ => adding(&event, "UserPromptSubmit", news),
    };
    (said.len() <= ANSWER_MOST).then_some(said)
}

/// Whether `event` is for a step inside a turn of the terminal's own agent: after a tool call, or
/// before a model call of agy's past the turn's first. The only events [`mid_turn_answer`] answers,
/// and so the only ones to ask the host how many messages wait for.
pub fn is_mid_turn(event: &[u8]) -> bool {
    own_event(event).is_some_and(|event| !starts_turn(&event))
}

/// What the harness calls the tool call a hook's `event` is of, where it names it.
pub fn tool_call_id(event: &[u8]) -> Option<String> {
    let event = own_event(event)?;
    event.get("tool_use_id")?.as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

/// Tell the agent only how many messages wait. Explain that ending the turn brings the next message,
/// since reading again in this turn may only replay the previous one.
pub fn mid_turn_text(count: u64) -> Option<String> {
    let (waits, pronoun) = match count {
        0 => return None,
        1 => ("message waits", "it"),
        _ => ("messages wait", "them"),
    };
    Some(format!(
        "{count} new {waits} for you. End your turn at the next safe step, even in the middle of your work: \
         the board then brings {pronoun} to you, and you go on."
    ))
}

/// What `cf4 session-role --mid-turn` prints to add `said` to what an agent at work reads: nothing for
/// no words, or for an event of no such step ([`is_mid_turn`]).
pub fn mid_turn_answer(event: &[u8], said: &str) -> Option<String> {
    let event = own_event(event).filter(|event| !starts_turn(event))?;
    (!said.is_empty()).then(|| adding(&event, "PostToolUse", said))
}

/// Claude Code can wake for a task notification without submitting a prompt.
/// Desktop needs the turn marked before its first call can be admitted.
pub fn is_desktop_pre_tool_use(event: &[u8]) -> bool {
    own_event(event)
        .is_some_and(|event| event_name(&event) == Some("PreToolUse") && event["tool_name"] == "mcp__cf-board__desktop")
}

/// What `cf4 session-role --guard` prints before a call of one of the board's tools, or of Grok Build's
/// shell: that it is denied, where a sub-agent makes it ([`is_helper_event`]) and, of a shell's, where
/// it runs `cf4`. Nothing for the terminal's own agent, nor for an event that cannot be read: the call
/// then goes on, as with no hook.
pub fn pre_tool_use_answer(event: &[u8]) -> Option<String> {
    if !is_helper_event(event) {
        return None;
    }
    let event: Value = serde_json::from_slice(event).ok()?;
    if event.get("tool_name").and_then(Value::as_str).is_some_and(|tool| GROK_SHELL.contains(&tool)) {
        event.pointer("/tool_input/command").and_then(Value::as_str).filter(|line| runs_cf4(line))?;
    }
    Some(
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": SUB_AGENT_REFUSED,
            }
        })
        .to_string(),
    )
}

/// Grok Build's shell: `Shell` to its model and in a hook's matcher, but `run_terminal_command` in the
/// event its hook is handed (2.0.31), also for a command its `Execute` tool runs.
const GROK_SHELL: [&str; 2] = ["Shell", "run_terminal_command"];

/// Resolves the Claude Code unattended tool-permission wait duration from an optional override
/// (`CF4_CLAUDE_PERMISSION_TIMEOUT_SECS`), clamped cleanly to `1..=120` seconds (default `120`).
pub fn permission_timeout_secs(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&secs| (1..=PERMISSION_TIMEOUT_SECS).contains(&secs))
        .unwrap_or(PERMISSION_TIMEOUT_SECS)
}

/// What `cf4 session-role --permission-timeout` prints if a Claude Code `PermissionRequest` tool
/// prompt is still pending unattended after `timeout_secs` (`m-5570`): a non-interrupting `deny`
/// (`interrupt: false`) instructing the agent/subagent to try a safe alternative or report the
/// blocked check honestly.
///
/// Returns `None` (causing the hook to exit immediately with empty stdout and zero sleep) for
/// non-`PermissionRequest` events, malformed/oversized input, and non-tool interactive prompts
/// (`AskUserQuestion`, `ExitPlanMode`, `EnterPlanMode`). Works identically for main sessions and
/// background subagents / async forks (`agent_id` present).
pub fn permission_timeout_answer(event: &[u8], timeout_secs: u64) -> Option<String> {
    if event.len() as u64 > EVENT_MOST {
        return None;
    }
    let parsed: Value = serde_json::from_slice(event).ok()?;
    if parsed.get("hook_event_name").and_then(Value::as_str) != Some("PermissionRequest") {
        return None;
    }
    let tool = parsed.get("tool_name").and_then(Value::as_str)?.trim();
    if tool.is_empty() || NON_TOOL_PERMISSION_TOOLS.contains(&tool) {
        return None;
    }
    let secs = timeout_secs.clamp(1, PERMISSION_TIMEOUT_SECS);
    let label = if tool.len() <= 64 && tool.bytes().all(|b| b.is_ascii_graphic()) { tool } else { "this tool" };
    let message = format!(
        "Unattended tool permission request for {label} timed out after {secs}s with no human response. \
         Do not claim this action or check succeeded; try a safe alternative that does not require approval, \
         or report the specific blocked check to your coordinator."
    );
    Some(
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PermissionRequest",
                "decision": {
                    "behavior": "deny",
                    "message": message,
                    "interrupt": false,
                },
            }
        })
        .to_string(),
    )
}

/// Extracts the terminal's own root session/conversation/thread ID from a harness hook JSON
/// payload (`SessionStart`, `UserPromptSubmit`, etc.), ignoring malformed payloads, oversized input,
/// invalid IDs, and helper/sub-agent events.
pub fn session_id_of(event: &[u8]) -> Option<String> {
    let event = own_event(event)?;
    let read = |object: &Value| {
        SESSION_ID_KEYS.iter().find_map(|key| {
            let id = object.get(*key).and_then(Value::as_str)?.trim();
            valid_session_id(id).then(|| id.to_owned())
        })
    };
    read(&event).or_else(|| read(event.get("payload")?))
}

/// What the hook prints for the event it was handed: the role's answer for a session of the
/// terminal's own, as it starts, comes back, is cleared or compacted; nothing for any other
/// event, for a helper agent's session (an `agent_id`, a `parent_session_id`, or a child
/// `root_conversation_id`), for an event that is no JSON, or for an empty role.
///
/// A role whose answer would pass [`ANSWER_MOST`] (a live brief grown since the launch checked
/// it, with the user's rules) is answered with `instead`, a short pointer to where the
/// agent reads its role: never an answer its harness refuses (`GR-06`).
pub fn answer_to(event: &[u8], role: &str, instead: &str) -> Option<String> {
    if role.trim().is_empty() {
        return None;
    }
    start_answer(event, role).or_else(|| start_answer(event, instead))
}

/// What the hook prints to give `text` to a session of the terminal's own as it starts, comes back,
/// is cleared or compacted. Nothing for any other event ([`answer_to`]), for no text, or for an
/// answer past [`ANSWER_MOST`].
pub fn start_answer(event: &[u8], text: &str) -> Option<String> {
    if !starts_a_session(&own_event(event)?) || text.trim().is_empty() {
        return None;
    }
    Some(answer(text)).filter(|said| said.len() <= ANSWER_MOST)
}

/// Whether an answer of at most `most` bytes ([`crate::Harness::hook_answer_most`]) can give `text`,
/// whichever event it is for, a turn that `ends` or another: what the host gives a hook to hand on.
pub fn fits_a_hook(text: &str, ends: bool, most: usize) -> bool {
    let said = if ends {
        adding(&Value::Null, "Stop", &marked_as_the_boards(text))
    } else {
        adding(&Value::Null, "UserPromptSubmit", text)
    };
    said.len() <= most
}

/// Whether the hook of a session's start can give `member`'s role, as the host gives it there, in an
/// answer of at most `most` bytes. One too long is only pointed to, and the launch has not told it.
pub(crate) fn start_tells_the_role(member: &MemberLaunch<'_>, most: usize) -> bool {
    match member.conversation {
        Some(Conversation::TakeUp { .. } | Conversation::TakeUpFile { .. }) => {
            fits_a_hook(&format!("{BRIEF_REPLACES_EARLIER}\n\n{}", member.role_brief), false, most)
        }
        Some(Conversation::New { .. }) | None => fits_a_hook(member.role_brief, false, most),
    }
}

/// The longest role of plain letters a start hook can give in `conversation`: what the answer and, in one
/// taken up, the host's words ahead of it leave of [`ANSWER_MOST`].
#[cfg(test)]
pub(crate) fn longest_role(conversation: Conversation<'_>) -> usize {
    let empty = r#"{"hookSpecificOutput":{"additionalContext":"","hookEventName":"UserPromptSubmit"}}"#.len();
    let ahead = match conversation {
        Conversation::New { .. } => 0,
        Conversation::TakeUp { .. } | Conversation::TakeUpFile { .. } => BRIEF_REPLACES_EARLIER.len() + r"\n\n".len(),
    };
    ANSWER_MOST - empty - ahead
}

fn starts_a_session(event: &Value) -> bool {
    event_name(event) == Some("SessionStart")
}

/// Whether `event` says the terminal's own session was just compacted: a `SessionStart` whose
/// `source` is `compact`, Devin's `PostCompaction`, Grok Build's `PostCompact`, or Pi's door saying so
/// (`compacted`). agy says it nowhere: by its own hooks guide (1.6.2), its `SessionStart` is a new
/// conversation's alone and names no source.
pub fn is_compaction(event: &[u8]) -> bool {
    own_event(event).is_some_and(|event| {
        let source = event.get("source").and_then(Value::as_str);
        (starts_a_session(&event) && source == Some("compact"))
            || matches!(event_name(&event), Some("PostCompaction" | "PostCompact"))
            || event.get("compacted").and_then(Value::as_bool) == Some(true)
    })
}

/// The person's settings, as the object they are: an empty one where they have none. `None`
/// where they cannot be read, or are no object. `commented`: the text may hold comments and
/// commas before a closer.
pub fn own_object(own: OwnSettings<'_>, commented: bool) -> Option<Map<String, Value>> {
    match own {
        OwnSettings::None => Some(Map::new()),
        OwnSettings::Unread => None,
        OwnSettings::Read(text) => {
            let text = if commented { uncommented(text) } else { text.to_owned() };
            if commented && text.trim().is_empty() {
                return Some(Map::new());
            }
            match serde_json::from_str(&text).ok()? {
                Value::Object(settings) => Some(settings),
                _ => None,
            }
        }
    }
}

/// A settings file's `hooks` (none where it has none) with each of `groups` inserted into the
/// hooks of its event, first or last; the person's own are carried as they are (`BFR-09`).
/// `None` where they are not as a harness reads hooks: an object of an array each.
pub fn with_groups(hooks: Option<Value>, groups: Vec<(&str, Value)>, first: bool) -> Option<Map<String, Value>> {
    let mut hooks = match hooks {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(hooks)) => hooks,
        Some(_) => return None,
    };
    for (event, group) in groups {
        let mut groups = match hooks.remove(event) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(groups)) => groups,
            Some(_) => return None,
        };
        if first {
            groups.insert(0, group);
        } else {
            groups.push(group);
        }
        hooks.insert(event.to_owned(), Value::Array(groups));
    }
    Some(hooks)
}

/// JSON with comments (`//` to the line's end, `/* … */`) and a comma before a closer, as plain
/// JSON: a comment becomes a space, the comma goes; what is inside a string stays as it is.
fn uncommented(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // A comma held back until what follows it shows whether a closer comes next.
    let mut comma: Option<String> = None;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.extend(comma.take());
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|c| *c != '\n') {
                    chars.next();
                }
                push_blank(&mut out, &mut comma, ' ');
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                push_blank(&mut out, &mut comma, ' ');
            }
            ',' => {
                out.extend(comma.take());
                comma = Some(",".to_owned());
            }
            '}' | ']' => {
                // The comma before a closer goes; the white space after it stays.
                if let Some(held) = comma.take() {
                    out.push_str(&held[1..]);
                }
                out.push(c);
            }
            c if c.is_whitespace() => push_blank(&mut out, &mut comma, c),
            c => {
                out.extend(comma.take());
                out.push(c);
            }
        }
    }
    out.extend(comma.take());
    out
}

/// White space (a comment is one) after a held comma is held with it.
fn push_blank(out: &mut String, comma: &mut Option<String>, blank: char) {
    match comma {
        Some(held) => held.push(blank),
        None => out.push(blank),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// agy's `PreInvocation`, as agy 1.5.26 hands it (camelCase): only the first model call of
    /// a turn (`invocationNum` 0, or none) goes on to the host; each later one returns at once.
    #[test]
    fn only_the_first_model_call_of_an_agy_turn_goes_on() {
        let event = |extra: &str| {
            format!(
                "{{\"hookEventName\":\"PreInvocation\",\"conversationId\":\"c1\",\"rootConversationId\":\"c1\",\
                 \"initialNumSteps\":3{extra}}}"
            )
        };
        assert!(!is_repeat_invocation(event(",\"invocationNum\":0").as_bytes()));
        assert!(!is_repeat_invocation(event("").as_bytes()));
        assert!(!is_repeat_invocation(event(",\"invocationNum\":null").as_bytes()));
        assert!(is_repeat_invocation(event(",\"invocationNum\":1").as_bytes()));
        assert!(is_repeat_invocation(event(",\"invocationNum\":5").as_bytes()));
        assert!(is_repeat_invocation(event(",\"invocation_num\":2").as_bytes()));
        // Another harness's start, and what is no JSON, go on as they did.
        assert!(!is_repeat_invocation(b"{\"hook_event_name\":\"SessionStart\",\"session_id\":\"s\"}"));
        assert!(!is_repeat_invocation(b"not json"));
        assert_eq!(session_id_of(event(",\"invocationNum\":0").as_bytes()).as_deref(), Some("c1"));
    }

    const ROLE: &str = "You are a worker on a ConsensFlow board.\nSay \"hi\".";
    const INSTEAD: &str = "Your role brief is too long to give here: read it with: cf4 role.";

    #[test]
    fn a_session_of_the_terminals_own_is_answered_with_the_role_and_nothing_else_is() {
        for source in ["startup", "resume", "clear", "compact"] {
            let event = json!({ "hook_event_name": "SessionStart", "source": source, "session_id": "s-1" });
            let said = answer_to(event.to_string().as_bytes(), ROLE, INSTEAD).expect(source);
            assert!(!said.ends_with('\n'));
            let said: Value = serde_json::from_str(&said).unwrap();
            assert_eq!(said["hookSpecificOutput"]["hookEventName"], "SessionStart");
            assert_eq!(said["hookSpecificOutput"]["additionalContext"], ROLE);
        }
        // Devin's event names no source; an empty helper field is none.
        let plain = json!({ "hook_event_name": "SessionStart", "session_id": "s-1", "agent_id": "", "parent_session_id": null });
        assert_eq!(answer_to(plain.to_string().as_bytes(), ROLE, INSTEAD), Some(answer(ROLE)));
        // A helper agent's session, another event, no JSON, an empty role: nothing.
        for event in [
            json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "agent_id": "a-1" }).to_string(),
            json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "parent_session_id": "s-1" }).to_string(),
            json!({ "hook_event_name": "Stop", "session_id": "s-1" }).to_string(),
            "not json".to_owned(),
            String::new(),
        ] {
            assert_eq!(answer_to(event.as_bytes(), ROLE, INSTEAD), None, "{event}");
        }
        let start = json!({ "hook_event_name": "SessionStart", "session_id": "s-1" }).to_string();
        assert_eq!(answer_to(start.as_bytes(), " \n", INSTEAD), None);
    }

    /// A live role whose answer would pass what Muse Code takes of a hook is answered with the
    /// pointer instead, counted after JSON's escaping; up to it, with the role itself (`GR-06`).
    #[test]
    fn a_role_past_what_a_hook_may_print_is_answered_with_where_to_read_it() {
        let start = json!({ "hook_event_name": "SessionStart", "session_id": "s-1" }).to_string();
        let room = ANSWER_MOST - answer("").len();
        let fits = "é".repeat(room / 2);
        let said = answer_to(start.as_bytes(), &fits, INSTEAD).unwrap();
        assert_eq!((said.len(), said), (ANSWER_MOST - room % 2, answer(&fits)));
        let past = "a".repeat(room + 1);
        assert_eq!(answer_to(start.as_bytes(), &past, INSTEAD), Some(answer(INSTEAD)));
        // Quotes and backslashes are counted as JSON escapes them, twice their size.
        assert_eq!(answer_to(start.as_bytes(), &"\"\\".repeat(room / 2), INSTEAD), Some(answer(INSTEAD)));
        // A pointer that would not fit either is not given: nothing is said.
        assert_eq!(answer_to(start.as_bytes(), &past, &past), None);
        // Only a session's start is answered, whatever the size.
        let stop = json!({ "hook_event_name": "Stop", "session_id": "s-1" }).to_string();
        assert_eq!(answer_to(stop.as_bytes(), &past, INSTEAD), None);
    }

    /// A compaction is told by a `SessionStart` of the terminal's own whose source says so, by
    /// Devin's `PostCompaction`, Grok Build's `PostCompact`, or by Pi's door: not by another start,
    /// another event, or a helper agent's.
    #[test]
    fn a_compaction_is_told_from_every_other_event() {
        let start = |source: &str| json!({ "hook_event_name": "SessionStart", "source": source, "session_id": "s-1" });
        for event in [
            start("compact"),
            json!({ "hook_event_name": "PostCompaction", "summary": "s", "session_id": "d-1" }),
            json!({ "hookEventName": "post_compact", "source": "manual", "hook_event_name": "PostCompact", "session_id": "g-1" }),
            json!({ "session_id": "pi-1", "compacted": true }),
            json!({ "compacted": true }),
        ] {
            assert!(is_compaction(event.to_string().as_bytes()), "{event}");
        }
        let mut helper = start("compact");
        helper["agent_id"] = json!("a-1");
        for event in [
            start("startup"),
            start("resume"),
            start("clear"),
            helper,
            json!({ "hook_event_name": "SessionStart", "session_id": "s-1" }),
            json!({ "hook_event_name": "UserPromptSubmit", "source": "compact", "session_id": "s-1" }),
            json!({ "hook_event_name": "PreCompact", "trigger": "manual", "session_id": "d-1" }),
            json!({ "hookEventName": "pre_compact", "source": "manual", "hook_event_name": "PreCompact", "session_id": "g-1" }),
            json!({ "hook_event_name": "PostCompact", "session_id": "g-2", "subagentType": "general-purpose" }),
            json!({ "hookEventName": "SessionStart", "conversationId": "agy-1" }),
            json!({ "session_id": "pi-1", "compacted": false }),
            json!({ "session_id": "pi-1", "compacted": "true" }),
            json!({ "session_id": "s-2", "agent_id": "a-1", "compacted": true }),
        ] {
            assert!(!is_compaction(event.to_string().as_bytes()), "{event}");
        }
        assert!(!is_compaction(b"not json") && !is_compaction(b""));
    }

    /// The team handed to a compacted session fits what a hook may print, or is not handed at all.
    #[test]
    fn a_start_is_answered_with_a_text_that_fits_and_with_nothing_past_it() {
        let start = json!({ "hook_event_name": "SessionStart", "source": "compact", "session_id": "s-1" }).to_string();
        let room = ANSWER_MOST - answer("").len();
        assert_eq!(start_answer(start.as_bytes(), &"a".repeat(room)).map(|said| said.len()), Some(ANSWER_MOST));
        assert_eq!(start_answer(start.as_bytes(), &"a".repeat(room + 1)), None);
        assert_eq!(start_answer(start.as_bytes(), " \n"), None);
        // agy's own answer to its start is another: none is given.
        assert_eq!(start_answer(br#"{"hookEventName":"SessionStart","conversationId":"c1"}"#, "news"), None);
    }

    /// What the host takes to fit a hook fits it whichever event it answers: nothing the host offers is
    /// then left unsaid for its length.
    #[test]
    fn what_fits_a_hook_is_answered_to_every_event() {
        let longest = |ends| {
            let most = (0..ANSWER_MOST).rev().find(|&most| fits_a_hook(&"a".repeat(most), ends, ANSWER_MOST));
            "a".repeat(most.unwrap())
        };
        let start = json!({ "hook_event_name": "SessionStart", "source": "startup" }).to_string();
        let turn = json!({ "hook_event_name": "UserPromptSubmit" }).to_string();
        let agys = json!({ "hookEventName": "PreInvocation", "invocationNum": 0 }).to_string();
        let after_a_call = json!({ "hook_event_name": "PostToolUse" }).to_string();
        let text = longest(false);
        assert!(start_answer(start.as_bytes(), &text).is_some());
        for event in [&turn, &agys, &after_a_call] {
            assert!(turn_answer(event.as_bytes(), &text).is_some(), "{event}");
        }
        assert_eq!(turn_answer(turn.as_bytes(), &(text + "a")), None);
        // What a turn that ends is given is marked, which takes room too.
        let stop = json!({ "hook_event_name": "Stop" }).to_string();
        let text = longest(true);
        assert_eq!(turn_answer(stop.as_bytes(), &text).map(|said| said.len()), Some(ANSWER_MOST));
        assert_eq!(turn_answer(stop.as_bytes(), &(text + "a")), None);
        // A harness that takes less is given less.
        assert!(fits_a_hook(&"a".repeat(9_000), true, 9_500) && !fits_a_hook(&"a".repeat(9_500), false, 9_500));
    }

    /// Grok Build's events as 2.0.25 handed them (2026-12-29), which name the event and the session in
    /// two spellings each.
    fn groks(event: &str, more: Value) -> String {
        let mut said = json!({
            "hookEventName": "its own spelling", "sessionId": "g-1",
            "hook_event_name": event, "session_id": "g-1", "permission_mode": "bypassPermissions",
        });
        said.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        said.to_string()
    }

    /// The agent goes on with what is said as its turn ends, once, and with nothing said as its session
    /// does.
    #[test]
    fn only_the_first_end_of_a_turn_takes_an_answer() {
        let stop = |reason: &str, active: bool| {
            groks("Stop", json!({ "reason": reason, "stopHookActive": active, "stop_hook_active": active }))
        };
        for (event, is_one, takes_an_answer) in [
            (stop("end_turn", false), true, true),
            (stop("end_turn", true), true, false),
            (stop("shutdown", false), true, false),
            (groks("Stop", json!({})), true, false),
            (groks("PostToolUse", json!({ "reason": "end_turn", "stop_hook_active": false })), false, false),
            (stop("end_turn", false).replace('}', r#","subagentType":"explore"}"#), false, false),
            ("not json".to_owned(), false, false),
        ] {
            let said = (is_stop(event.as_bytes()), stop_takes_an_answer(event.as_bytes()));
            assert_eq!(said, (is_one, takes_an_answer), "{event}");
        }
    }

    /// Grok Build reads an answer by the event it names. What it is told as a turn ends it keeps as the
    /// person's words: the agent is told whose they are, and its record is read without them.
    #[test]
    fn a_turn_under_way_is_answered_by_its_event_and_its_end_is_marked_as_the_boards() {
        const NEWS: &str = "The user's rules are now:\nSay \"hi\".";
        let said = |event: &str| -> Value {
            serde_json::from_str(&turn_answer(groks(event, json!({})).as_bytes(), NEWS).unwrap()).unwrap()
        };
        assert_eq!(
            said("PostToolUse"),
            json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": NEWS } })
        );
        let ending = said("Stop");
        assert_eq!(ending["hookSpecificOutput"]["hookEventName"], "Stop");
        let text = ending["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
        assert_eq!(
            text,
            format!(
                "<cf4-board>\nFrom the ConsensFlow board, not the user. Take this in for what you do next; do not \
                 repeat your answer.\n\n{NEWS}\n</cf4-board>"
            )
        );
        let kept = |text: &str| {
            let text = format!("<user_query>\n{text}\n</user_query>");
            let line = json!({ "role": "user", "message": { "content": [{ "type": "text", "text": text }] } });
            crate::Harness::record_entries(&crate::Grok, &line.to_string()).len()
        };
        assert_eq!((kept(text), kept("Say hi.")), (0, 1));
    }

    /// The hooks of the person's settings, with the board's `groups` in them, as a launch carries
    /// them.
    fn hooks_only_with(
        own: OwnSettings<'_>,
        groups: Vec<(&str, Value)>,
        first: bool,
        commented: bool,
    ) -> Option<Value> {
        with_groups(own_object(own, commented)?.remove("hooks"), groups, first).map(Value::Object)
    }

    #[test]
    fn the_persons_own_hooks_are_kept_with_the_boards_put_first_or_last() {
        let ours = json!({ "matcher": "", "hooks": [{ "type": "command", "command": "ours" }] });
        let turn = json!({ "matcher": "", "hooks": [{ "type": "command", "command": "our turn" }] });
        let his = json!({ "matcher": "", "hooks": [{ "type": "command", "command": "his" }] });
        let his_prompt = json!({ "hooks": [{ "type": "command", "command": "his prompt" }] });
        let own = json!({
            "schema_version": 1,
            "model": "m",
            "hooks": {
                "SessionStart": [his.clone()],
                "UserPromptSubmit": [his_prompt.clone()],
                "Stop": [{ "hooks": [{ "type": "command", "command": "his stop" }] }],
            },
        })
        .to_string();
        let both = || vec![("SessionStart", ours.clone()), ("UserPromptSubmit", turn.clone())];
        // Only the hooks are carried: the person's other settings stay theirs.
        let first = hooks_only_with(OwnSettings::Read(&own), both(), true, false).unwrap();
        assert_eq!(first.get("model"), None);
        assert_eq!(first["SessionStart"], json!([ours.clone(), his.clone()]));
        assert_eq!(first["UserPromptSubmit"], json!([turn.clone(), his_prompt.clone()]));
        assert_eq!(first["Stop"][0]["hooks"][0]["command"], "his stop");
        let last = hooks_only_with(OwnSettings::Read(&own), both(), false, false).unwrap();
        assert_eq!(last["SessionStart"], json!([his, ours.clone()]));
        assert_eq!(last["UserPromptSubmit"], json!([his_prompt, turn.clone()]));
        // None of the person's, or hooks of none: the board's alone.
        for own in [OwnSettings::None, OwnSettings::Read("{}"), OwnSettings::Read(r#"{"hooks":null}"#)] {
            let made = hooks_only_with(own, vec![("SessionStart", ours.clone())], true, false).unwrap();
            assert_eq!(made, json!({ "SessionStart": [ours.clone()] }), "{own:?}");
        }
        // What cannot be read as it is meant is not replaced.
        for own in [
            OwnSettings::Unread,
            OwnSettings::Read("not json"),
            OwnSettings::Read("[1]"),
            OwnSettings::Read(r#"{"hooks":[]}"#),
            OwnSettings::Read(r#"{"hooks":{"SessionStart":{}}}"#),
            OwnSettings::Read(r#"{"hooks":{"UserPromptSubmit":"his"}}"#),
            OwnSettings::Read("{} // a comment, where none is read"),
        ] {
            assert_eq!(hooks_only_with(own, both(), true, false), None, "{own:?}");
        }
    }

    #[test]
    fn a_config_with_comments_is_read_as_its_json_and_its_strings_stay_as_they_are() {
        let text = "{\n  // the model\n  \"model\": \"a//b /* c */\", /* a block\n over lines */\n  \"list\": [1, 2,],\n  \"quote\": \"say \\\"x,}\\\"\",\n}\n";
        let read: Value = serde_json::from_str(&uncommented(text)).unwrap();
        assert_eq!(read, json!({ "model": "a//b /* c */", "list": [1, 2], "quote": "say \"x,}\"" }));
        let ours = json!({ "matcher": "" });
        let made = hooks_only_with(OwnSettings::Read(text), vec![("SessionStart", ours.clone())], false, true).unwrap();
        assert_eq!(made, json!({ "SessionStart": [ours] }));
    }

    /// `BCC-05`: the turn's answer is what each harness reads as its turn starts. agy's
    /// `PreInvocation` takes a system message step and no other key (agy 1.5.30's hooks guide:
    /// an unknown top-level key, `additionalContext` among them, loses the whole answer); the
    /// first model call of its turn alone. Claude Code's, Muse Code's and Pi's door read Claude
    /// Code's `UserPromptSubmit` answer.
    #[test]
    fn the_turns_answer_is_what_its_harness_reads_as_a_turn_starts() {
        const NEWS: &str = "The team changed since you last saw it:\n+ @w2: worker on \"claude\"";
        let agy = |number: u64| {
            json!({ "hookEventName": "PreInvocation", "conversationId": "c1", "invocationNum": number }).to_string()
        };
        let said: Value = serde_json::from_str(&turn_answer(agy(0).as_bytes(), NEWS).unwrap()).unwrap();
        assert_eq!(said, json!({ "injectSteps": [{ "systemMessage": { "systemMessage": NEWS } }] }));
        assert_eq!(turn_answer(agy(2).as_bytes(), NEWS), None);
        let snake = json!({ "hook_event_name": "PreInvocation", "conversation_id": "c1" }).to_string();
        assert!(turn_answer(snake.as_bytes(), NEWS).unwrap().starts_with(r#"{"injectSteps""#));
        let expected =
            json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": NEWS } });
        for event in [
            json!({ "hook_event_name": "UserPromptSubmit", "session_id": "s-1", "prompt": "hi" }).to_string(),
            json!({ "session_id": "pi-1" }).to_string(),
            "{}".to_owned(),
        ] {
            let said: Value = serde_json::from_str(&turn_answer(event.as_bytes(), NEWS).unwrap()).unwrap();
            assert_eq!(said, expected, "{event}");
        }
        // A helper agent's turn, no JSON, empty news: nothing.
        for event in [
            json!({ "hook_event_name": "UserPromptSubmit", "session_id": "s-2", "agent_id": "a-1" }).to_string(),
            json!({ "hookEventName": "PreInvocation", "conversationId": "child", "rootConversationId": "root" })
                .to_string(),
            "not json".to_owned(),
            String::new(),
        ] {
            assert_eq!(turn_answer(event.as_bytes(), NEWS), None, "{event}");
        }
        assert_eq!(turn_answer(b"{}", " \n"), None);
        // Past what a hook may print: nothing, for the next read to tell.
        let room = ANSWER_MOST - turn_answer(b"{}", "x").unwrap().len() + 1;
        assert_eq!(turn_answer(b"{}", &"x".repeat(room)).map(|said| said.len()), Some(ANSWER_MOST));
        assert_eq!(turn_answer(b"{}", &"x".repeat(room + 1)), None);
    }

    #[test]
    fn a_word_within_a_turn_is_added_as_each_harness_reads_it() {
        const ONE: &str =
            "1 new message waits for you. End your turn at the next safe step, even in the middle of your work: the board then brings it to you, and you go on.";
        const THREE: &str =
            "3 new messages wait for you. End your turn at the next safe step, even in the middle of your work: the board then brings them to you, and you go on.";
        assert_eq!([0, 1, 3].map(mid_turn_text), [None, Some(ONE.to_owned()), Some(THREE.to_owned())]);

        let said = |event: &Value, text| {
            let event = event.to_string();
            assert!(is_mid_turn(event.as_bytes()), "{event}");
            let said = mid_turn_answer(event.as_bytes(), text).unwrap();
            serde_json::from_str::<Value>(&said).unwrap()
        };
        // After a tool call, and as Pi's door asks: with its session alone, or with nothing.
        for event in [
            json!({ "hook_event_name": "PostToolUse", "session_id": "s-1", "tool_name": "Bash", "agent_id": null }),
            json!({ "session_id": "pi-1" }),
            json!({}),
        ] {
            assert_eq!(
                said(&event, ONE),
                json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": ONE } }),
                "{event}"
            );
            assert_eq!(mid_turn_answer(event.to_string().as_bytes(), ""), None);
        }
        // agy says it before a later model call of the turn, and leaves the first to the turn's own.
        let agy = |number: Value| json!({ "hookEventName": "PreInvocation", "conversationId": "c1", "invocationNum": number });
        assert_eq!(
            said(&agy(json!(2)), THREE),
            json!({ "injectSteps": [{ "systemMessage": { "systemMessage": THREE } }] })
        );
        // A root turn starts silently, before the first tool call.
        for event in [
            json!({ "hook_event_name": "UserPromptSubmit", "session_id": "s-1" }).to_string(),
            agy(json!(0)).to_string(),
            agy(Value::Null).to_string(),
        ] {
            assert!(is_first_invocation(event.as_bytes()), "{event}");
            assert!(!is_mid_turn(event.as_bytes()), "{event}");
            assert_eq!(mid_turn_answer(event.as_bytes(), ONE), None, "{event}");
        }
        // Nothing for a helper agent's step or what is no JSON.
        for event in [
            json!({ "hook_event_name": "UserPromptSubmit", "agent_id": "a-1" }).to_string(),
            json!({ "hook_event_name": "PostToolUse", "session_id": "s-1", "agent_id": "a-1" }).to_string(),
            json!({ "hookEventName": "PreInvocation", "conversationId": "child", "rootConversationId": "root",
                "invocationNum": 2 })
            .to_string(),
            "not json".to_owned(),
            String::new(),
        ] {
            assert!(!is_first_invocation(event.as_bytes()), "{event}");
            assert!(!is_mid_turn(event.as_bytes()), "{event}");
            assert_eq!(mid_turn_answer(event.as_bytes(), ONE), None, "{event}");
        }
    }

    /// The events as Claude Code 2.1.347 and Muse Code 1.4.28 handed them (2026-12-15), before a
    /// call by the terminal's own agent and by a sub-agent it started: both name the parent's
    /// session, and only the sub-agent's has an `agent_id`.
    #[test]
    fn the_guard_denies_a_sub_agents_board_call_and_says_nothing_of_any_other() {
        let claude = json!({
            "hook_event_name": "PreToolUse", "session_id": "s-1", "tool_name": "mcp__cf-board__inbox_read",
            "transcript_path": "/t/s-1.jsonl", "tool_input": {},
        });
        let muse = json!({
            "hook_event_name": "PreToolUse", "session_id": "s-1", "tool_name": "mcp__cf_board__inbox_read",
            "transcript_path": null, "tool_input": {},
        });
        for parent in [claude, muse] {
            assert_eq!(pre_tool_use_answer(parent.to_string().as_bytes()), None, "{parent}");
            let mut child = parent;
            child["agent_id"] = json!("a-1");
            child["agent_type"] = json!("general-purpose");
            let said: Value =
                serde_json::from_str(&pre_tool_use_answer(child.to_string().as_bytes()).unwrap()).unwrap();
            assert_eq!(
                said,
                json!({ "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": SUB_AGENT_REFUSED,
                } })
            );
        }
        // What cannot be read goes on: a wrong refusal would keep the team member off its board.
        let oversized = json!({ "agent_id": "a-1", "tool_input": "x".repeat(EVENT_MOST as usize) }).to_string();
        for event in ["", "not json", "{}", oversized.as_str()] {
            assert_eq!(pre_tool_use_answer(event.as_bytes()), None, "{:.40}", event);
        }
    }

    /// Grok Build has no board tools of its own, so what is guarded is its shell. The event names that by
    /// Grok's own name for it; its sub-agents' events say whose they are by `subagentType`.
    #[test]
    fn a_sub_agents_shell_call_is_denied_only_where_it_runs_cf4() {
        let of = |tool: &str, line: &str, child: bool| {
            let mut event = json!({
                "hook_event_name": "PreToolUse", "session_id": "s-1", "tool_name": tool, "tool_input": { "command": line },
            });
            if child {
                event["subagentType"] = json!("general-purpose");
            }
            pre_tool_use_answer(event.to_string().as_bytes())
        };
        for line in [
            "cf4",
            "cf4 inbox",
            "/path/to/cf4 say chief hi",
            "\"/Applications/ConsensFlow 4.app/cf4\" inbox",
            r"C:\cf4\bin\cf4.exe inbox",
            r"& 'C:\Program Files\cf4\CF4.EXE' inbox",
            r"\cf4 inbox",
            "sh -c \"cf4 task finish\"",
            "bash -lc 'cd /tmp && cf4 inbox'",
            r#"sh -c "\"/a b/cf4\" inbox""#,
            "cmd.exe /c cf4 inbox",
            "powershell -NoProfile -ExecutionPolicy Bypass -Command \"cf4 inbox\"",
            "eval 'cf4 inbox'",
            "CF4_CHANNEL=cli A='b c' cf4 inbox",
            "env -i PATH=/bin cf4 inbox",
            "timeout 10s cf4 inbox",
            "cd /tmp && cf4 inbox",
            "git status; cf4 inbox | head -5",
            "echo hi | xargs -n 1 cf4 say chief",
            "echo hi &\ncf4 inbox",
            "(cd /tmp; cf4 inbox)",
            "{ cf4 inbox; }",
            "if ! cf4 inbox; then echo no; fi",
            "for one in a b; do cf4 say chief $one; done",
            "echo $(cf4 inbox)",
            "echo \"it says `cf4 inbox`\"",
            "x=$(cf4 inbox) && echo \"$x\"",
            "# don't wait\ncf4 inbox",
            "cat <<'EOF' > notes\nit's done\nEOF\ncf4 inbox",
            "cf4 say chief \"$(cat <<EOF\nhi\nEOF\n)\"",
            // A script fed to a shell.
            "bash <<'EOF'\ncf4 inbox\nEOF",
            "bash -ex <<-EOF 2>&1 | head\n\tcd /tmp\n\tcf4 inbox\n\tEOF",
            "cat <<EOF | sh\ncf4 inbox\nEOF",
            "sudo -u me sh -s one <<EOF\ncf4 inbox\nEOF",
            "echo 'cf4 inbox' | sh",
            "echo cf4 inbox | bash -",
            "printf '%s\\n' 'cd /tmp' 'cf4 inbox' |\n  tee run.sh | bash",
            "bash <<< 'cf4 inbox'",
            "bash -euo pipefail <<'EOF'\ncf4 inbox\nEOF",
            "bash -eo pipefail <<'EOF'\ncf4 inbox\nEOF",
            "bash -O extglob +o posix <<'EOF'\ncf4 inbox\nEOF",
            "echo 'cf4 inbox' | bash -euo pipefail",
            "bash <<'EOF' |\ncf4 inbox\nEOF\nhead",
            // One handed over, whatever its options.
            "bash -euxc 'cf4 inbox'",
            "bash -ce 'cf4 inbox'",
            "bash -euo pipefail -c 'cf4 inbox' name",
            "bash -c -o pipefail 'cf4 inbox'",
            "bash --norc --rcfile x -c 'cf4 inbox'",
            "sh -c -- 'cf4 inbox'",
            // Found first.
            "$(command -v cf4) inbox",
            "\"$(which cf4)\" inbox",
            "`command -v cf4` inbox",
            // In an arm of a `case`.
            "case $x in cf4) cf4 inbox;; esac",
            "case $x in\n  a|cf4|b) echo;;\n  *) cd /tmp && cf4 inbox;;\nesac",
            "bash -o pipefail <<<\"cf4 inbox\"",
            // What a text substitutes.
            "cat <<EOF\n$(cf4 inbox)\nEOF",
            "cat > notes <<EOF\nit's `cf4 inbox`\nEOF",
            "cat <<<\"$(cf4 inbox)\"",
            "diff <(cf4 inbox) old",
            "arr=($(cf4 inbox))",
            // Options with a value beside them.
            "env -u X cf4 inbox",
            "env -u X -C /tmp A=b cf4 inbox",
            "timeout -s KILL 10 cf4 inbox",
            "timeout -k 5 -s KILL 1.5m cf4 inbox",
            "sudo -u me cf4 inbox",
            "xargs -I {} cf4 say chief {}",
            "nice -n 5 nohup cf4 inbox",
            "exec -a other cf4 inbox",
            "command cf4 inbox",
            "command -p cf4 inbox",
            // Redirections before it.
            ">/tmp/o cf4 inbox",
            "2>/dev/null > /tmp/o cf4 inbox",
            "< in >>out 2>&1 cf4 inbox",
            "f() { cf4 inbox; }; f",
            "f ()\n{\n  cf4 inbox\n}\nf",
            "function f { cf4 inbox; }; f",
        ] {
            for tool in ["Shell", "run_terminal_command"] {
                assert!(of(tool, line, true).is_some_and(|said| said.contains(SUB_AGENT_REFUSED)), "{tool}: {line}");
                assert_eq!(of(tool, line, false), None, "the terminal's own agent, {tool}: {line}");
            }
        }
        for line in [
            "",
            "ls",
            "git status",
            "echo hi",
            "echo cf400",
            "echo cf4",
            "cargo test -p cf4 --lib",
            "cd crates/cf4 && ls",
            "cat crates/cf4/src/lib.rs",
            "ls -l target/debug/cf4",
            "command -v cf4",
            "command -V cf4 >/dev/null 2>&1 && echo there",
            "rg 'cf4 inbox' crates | head",
            "grep -rn \"cf4 say\" .",
            "git commit -m \"cf4 inbox: say \\`cf4 say\\` once; cf4 waits\"",
            "git commit -m \"$(cat <<'EOF'\ncf4 inbox isn't read twice\nEOF\n)\"",
            "cat > run.sh <<EOF\ncf4 inbox\nEOF",
            "echo done # cf4 inbox",
            "cf4x inbox; ./my-cf4 inbox; cf4/run.sh",
            "bash scripts/cf4.sh",
            "sh -c 'echo cf4'",
            "CF4=cf4",
            "test -x \"$(command -v cf4)\" && echo `which cf4`",
            "CF4=$(command -v cf4)",
            "case $x in cf4) echo;; esac",
            "case $x in cf4|b) echo;; esac",
            "case $x in a) echo;; cf4) echo;; esac",
            "case $x in a) echo;; b|cf4|c) echo;; cf4|d) echo;; esac",
            "case $x in\n  a) ls;;\n  sh) cat <<'EOF'\ncf4 inbox\nEOF\n  ;;\nesac",
            "arr=(cf4 inbox)",
            "arr=(\n  -p\n  cf4\n)\ncargo test \"${arr[@]}\"",
            "echo $() cf4",
            "[[ $name =~ ^(cf4|cf-host)$ ]]",
            "echo hi > cf4",
            "echo hi >&2 >cf4 && ls",
            "cat < cf4",
            "env -u cf4 ls",
            "sudo -u cf4 ls",
            "timeout -s KILL 10 cargo test -p cf4",
            "find . -name cf4 | xargs -n 1 ls -l",
            "echo 'cf4 inbox'; date | sh",
            "echo 'cf4 inbox' | sh run.sh",
            "bash run.sh <<'EOF'\ncf4 inbox\nEOF",
            "bash -euo pipefail run.sh <<'EOF'\ncf4 inbox\nEOF",
            "bash run.sh -c cf4",
            "bash -euo pipefail -c 'rg cf4'",
            "bash <<'EOF'\nrg 'cf4 inbox' crates\nEOF",
            "cat > run.sh <<'EOF'\n$(cf4 inbox)\nEOF",
            "cat <<EOF\n\\$(cf4 inbox)\nEOF",
            "python3 - <<'EOF'\nprint('hi')\ncf4 = 1\nEOF",
            "grep -q x <<< 'cf4 inbox'",
        ] {
            assert_eq!(of("run_terminal_command", line, true), None, "{line}");
        }
        // Any other tool a guard is set before is the board's own, whatever it is handed.
        assert!(of("mcp__cf-board__inbox_read", "ls", true).is_some());
        assert_eq!(of("mcp__cf-board__inbox_read", "ls", false), None);
    }

    #[test]
    fn session_id_of_extracts_root_ids_and_ignores_helper_and_invalid_events() {
        for (raw, expected) in [
            (json!({ "conversation_id": "agy-1" }).to_string(), Some("agy-1")),
            (json!({ "conversationId": "agy-2", "rootConversationId": "agy-2" }).to_string(), Some("agy-2")),
            (
                json!({ "payload": { "conversation_id": "agy-3", "root_conversation_id": "agy-3" } }).to_string(),
                Some("agy-3"),
            ),
            (json!({ "hook_event_name": "SessionStart", "session_id": "muse-1" }).to_string(), Some("muse-1")),
            (json!({ "threadId": "codex-2" }).to_string(), Some("codex-2")),
            (json!({ "thread_id": "codex-3" }).to_string(), Some("codex-3")),
            // Child/helper agents must be ignored so they never clobber the pane's root conversation.
            (json!({ "conversation_id": "child-1", "root_conversation_id": "root-1" }).to_string(), None),
            (json!({ "payload": { "conversationId": "child-2", "rootConversationId": "root-1" } }).to_string(), None),
            (json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "agent_id": "a-1" }).to_string(), None),
            (
                json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "parent_session_id": "s-1" })
                    .to_string(),
                None,
            ),
            // Empty, path-traversal, whitespace, control, oversized, and non-JSON values are refused.
            (json!({ "session_id": "   " }).to_string(), None),
            (json!({ "session_id": "../escape" }).to_string(), None),
            (json!({ "session_id": "a/b" }).to_string(), None),
            (json!({ "session_id": "a b" }).to_string(), None),
            (json!({ "session_id": "x".repeat(201) }).to_string(), None),
            ("not json".to_owned(), None),
        ] {
            assert_eq!(session_id_of(raw.as_bytes()).as_deref(), expected, "{raw}");
        }
        assert!(is_helper_event(br#"{"conversation_id":"child","root_conversation_id":"root"}"#));
        assert!(is_helper_event(br#"{"payload":{"agent_id":"sub-1"}}"#));
        // Grok Build's, of a sub-agent's tool call; a kind of agent alone may be the terminal's own.
        for (more, helper) in [
            (json!({ "subagentType": "general-purpose", "agent_type": "general-purpose" }), true),
            (json!({ "subagent_type": "explore" }), true),
            (json!({ "agent_type": "general-purpose" }), false),
            (json!({ "subagentType": null, "subagent_type": "" }), false),
        ] {
            let event = groks("PostToolUse", more);
            assert_eq!(is_helper_event(event.as_bytes()), helper, "{event}");
            assert_eq!(session_id_of(event.as_bytes()).is_none(), helper, "{event}");
            assert_eq!(turn_answer(event.as_bytes(), "news").is_none(), helper, "{event}");
        }
        assert!(!is_helper_event(br#"{"conversation_id":"root","root_conversation_id":"root"}"#));
        assert_eq!(
            answer_to(
                br#"{"hook_event_name":"SessionStart","conversation_id":"child","root_conversation_id":"root"}"#,
                ROLE,
                INSTEAD
            ),
            None
        );
    }

    /// `m-5570`: unattended tool-permission timeout answers tool prompts (main session and
    /// background subagents with `agent_id` alike) with a non-interrupting `deny`, skips
    /// interactive questions and plan approvals immediately, and bounds overrides to `1..=120s`.
    #[test]
    fn permission_timeout_denies_tool_prompts_and_skips_questions_and_plan_approvals() {
        assert_eq!(permission_timeout_secs(None), 120);
        assert_eq!(permission_timeout_secs(Some("")), 120);
        assert_eq!(permission_timeout_secs(Some("0")), 120);
        assert_eq!(permission_timeout_secs(Some("-5")), 120);
        assert_eq!(permission_timeout_secs(Some("121")), 120);
        assert_eq!(permission_timeout_secs(Some("abc")), 120);
        assert_eq!(permission_timeout_secs(Some("1")), 1);
        assert_eq!(permission_timeout_secs(Some(" 8 ")), 8);
        assert_eq!(permission_timeout_secs(Some("120")), 120);

        for (label, event) in [
            (
                "main-bash",
                json!({
                    "hook_event_name": "PermissionRequest",
                    "session_id": "s-1",
                    "permission_mode": "bypassPermissions",
                    "tool_name": "Bash",
                    "tool_input": { "command": "rm -rf ." },
                }),
            ),
            (
                "subagent-bash",
                json!({
                    "hook_event_name": "PermissionRequest",
                    "session_id": "s-1",
                    "agent_id": "ab16ab572b37bcbfb",
                    "agent_type": "general-purpose",
                    "permission_mode": "bypassPermissions",
                    "tool_name": "Bash",
                    "tool_input": { "command": "rm -rf ." },
                }),
            ),
            (
                "subagent-mcp",
                json!({
                    "hook_event_name": "PermissionRequest",
                    "session_id": "s-1",
                    "agent_id": "a-2",
                    "tool_name": "mcp__demo__run",
                }),
            ),
        ] {
            let raw = permission_timeout_answer(event.to_string().as_bytes(), 120).expect(label);
            let said: Value = serde_json::from_str(&raw).unwrap();
            let out = &said["hookSpecificOutput"];
            assert_eq!(out["hookEventName"], "PermissionRequest", "{label}");
            assert_eq!(out["decision"]["behavior"], "deny", "{label}");
            assert_eq!(out["decision"]["interrupt"], false, "{label}");
            let msg = out["decision"]["message"].as_str().unwrap();
            assert!(msg.contains("timed out after 120s"), "{label}: {msg}");
            assert!(msg.contains("Do not claim this action or check succeeded"), "{label}: {msg}");
        }

        // Control chars / weird tool names fall back to neutral "this tool".
        let odd_tool = json!({
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bad\nTool\x1b[31m",
        });
        let odd_out: Value =
            serde_json::from_str(&permission_timeout_answer(odd_tool.to_string().as_bytes(), 10).unwrap()).unwrap();
        let odd_msg = odd_out["hookSpecificOutput"]["decision"]["message"].as_str().unwrap();
        assert!(odd_msg.contains("for this tool timed out after 10s"), "{odd_msg}");
        assert!(!odd_msg.contains('\x1b'), "{odd_msg}");

        // Interactive user questions, plan approvals, other hook events, and bad input are skipped!
        for skipped in [
            json!({ "hook_event_name": "PermissionRequest", "tool_name": "AskUserQuestion" }).to_string(),
            json!({ "hook_event_name": "PermissionRequest", "tool_name": "ExitPlanMode", "permission_mode": "plan" })
                .to_string(),
            json!({ "hook_event_name": "PermissionRequest", "tool_name": "EnterPlanMode" }).to_string(),
            json!({ "hook_event_name": "PermissionRequest", "tool_name": "" }).to_string(),
            json!({ "hook_event_name": "PermissionRequest" }).to_string(),
            json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash" }).to_string(),
            "not json".to_owned(),
            String::new(),
        ] {
            assert_eq!(permission_timeout_answer(skipped.as_bytes(), 120), None, "{skipped}");
        }
    }
}
