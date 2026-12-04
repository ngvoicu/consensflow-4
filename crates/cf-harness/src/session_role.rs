//! The member's role text as standing instructions, by a hook of the harness's own that runs
//! as a session starts: `cf4 session-role <role file>`, for Devin and Muse Code, which take
//! no instructions for a run any other way.
//!
//! Each takes the hook for one run only in a way that replaces the person's own settings for
//! that run (Devin's `--config <file>`, Muse Code's `-c hooks=<json>`), so the launch carries
//! the person's own with it: read at each launch, never written (the owner's yes of
//! 2026-12-03). What cannot be read as it is meant, the launch does not replace: the role
//! is then read with the first inbox, as before.
//!
//! Both read the answer Claude Code's hooks give (`hookSpecificOutput.additionalContext`): a
//! word only such a hook held was answered by Devin 3000.16.11, and Muse Code 1.4.25 kept
//! the text alone as a developer block of the session (2026-12-03).

use std::path::Path;

use serde_json::{Map, Value};

use crate::OwnSettings;

/// The most of a hook's event read; past it, nothing is said.
pub const EVENT_MOST: u64 = 1 << 20;

/// The most of an answer given: Muse Code takes 16,384 bytes of a hook's output and refuses
/// one byte more (ConsensFlow 3, measured on Muse 1.4.14); a little under, for a Muse that
/// counts a byte more.
pub const ANSWER_MOST: usize = 16_000;

/// The seconds a harness gives the hook.
const HOOK_SECONDS: u64 = 5;

/// What the hook prints to give `role` as the context a session starts with.
pub fn answer(role: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": { "hookEventName": "SessionStart", "additionalContext": role }
    })
    .to_string()
}

/// What the hook prints for the event it was handed: the role's answer for a session of the
/// terminal's own, as it starts, comes back, is cleared or compacted; nothing for any other
/// event, for a helper agent's session (an `agent_id` or a `parent_session_id`), for an event
/// that is no JSON, or for an empty role.
pub fn answer_to(event: &[u8], role: &str) -> Option<String> {
    if role.trim().is_empty() || event.len() as u64 > EVENT_MOST {
        return None;
    }
    let event: Value = serde_json::from_slice(event).ok()?;
    let given = |key: &str| match event.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    };
    let starts = event.get("hook_event_name").and_then(Value::as_str) == Some("SessionStart");
    (starts && !given("agent_id") && !given("parent_session_id")).then(|| answer(role))
}

/// The hook's command, as a shell reads it: this launch's `cf4`, and the role's file.
pub fn command(cf4: &Path, role_file: &Path) -> String {
    format!(
        "{} session-role {}",
        crate::sh_quoted(&cf4.to_string_lossy()),
        crate::sh_quoted(&role_file.to_string_lossy())
    )
}

/// The hook's group, as both harnesses read a SessionStart hook.
pub fn group(cf4: &Path, role_file: &Path) -> Value {
    serde_json::json!({
        "matcher": "",
        "hooks": [{ "type": "command", "command": command(cf4, role_file), "timeout": HOOK_SECONDS }],
    })
}

/// Extracts ONLY the `hooks` object from the person's settings, verifies none of the copied
/// user hooks hold a credential-shaped string, and inserts `group` into `SessionStart` first or
/// last. Returns `None` if settings cannot be parsed safely or if any existing hook entry looks
/// like it contains a secret (in which case the launch falls back to first-inbox role delivery
/// rather than placing user secrets onto command-line arguments).
pub fn hooks_only_with(own: OwnSettings<'_>, group: Value, first: bool, commented: bool) -> Option<Value> {
    let mut settings = match own {
        OwnSettings::None => Map::new(),
        OwnSettings::Unread => return None,
        OwnSettings::Read(text) => {
            let text = if commented { uncommented(text) } else { text.to_owned() };
            match serde_json::from_str(&text).ok()? {
                Value::Object(settings) => settings,
                _ => return None,
            }
        }
    };
    let mut hooks = match settings.remove("hooks") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(hooks)) => {
            let serialized = Value::Object(hooks.clone()).to_string();
            if crate::models::may_hold_a_credential(&serialized) {
                return None;
            }
            hooks
        }
        Some(_) => return None,
    };
    let mut starts = match hooks.remove("SessionStart") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(starts)) => starts,
        Some(_) => return None,
    };
    if first {
        starts.insert(0, group);
    } else {
        starts.push(group);
    }
    hooks.insert("SessionStart".to_owned(), Value::Array(starts));
    Some(Value::Object(hooks))
}

/// The person's settings with `group` added to their SessionStart hooks, first or last; none
/// where they cannot be read as they are meant (a file that could not be read, text that is
/// no object, hooks that are no object, SessionStart hooks that are no list). `commented`:
/// the text may hold comments and commas before a closer, as Devin's config may.
pub fn with_hook(own: OwnSettings<'_>, group: Value, first: bool, commented: bool) -> Option<Map<String, Value>> {
    let mut settings = match own {
        OwnSettings::None => Map::new(),
        OwnSettings::Unread => return None,
        OwnSettings::Read(text) => {
            let text = if commented { uncommented(text) } else { text.to_owned() };
            match serde_json::from_str(&text).ok()? {
                Value::Object(settings) => settings,
                _ => return None,
            }
        }
    };
    let mut hooks = match settings.remove("hooks") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(hooks)) => hooks,
        Some(_) => return None,
    };
    let mut starts = match hooks.remove("SessionStart") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(starts)) => starts,
        Some(_) => return None,
    };
    if first {
        starts.insert(0, group);
    } else {
        starts.push(group);
    }
    hooks.insert("SessionStart".to_owned(), Value::Array(starts));
    settings.insert("hooks".to_owned(), Value::Object(hooks));
    Some(settings)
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

    const ROLE: &str = "You are a lead on a ConsensFlow board.\nSay \"hi\".";

    #[test]
    fn a_session_of_the_terminals_own_is_answered_with_the_role_and_nothing_else_is() {
        for source in ["startup", "resume", "clear", "compact"] {
            let event = json!({ "hook_event_name": "SessionStart", "source": source, "session_id": "s-1" });
            let said = answer_to(event.to_string().as_bytes(), ROLE).expect(source);
            assert!(!said.ends_with('\n'));
            let said: Value = serde_json::from_str(&said).unwrap();
            assert_eq!(said["hookSpecificOutput"]["hookEventName"], "SessionStart");
            assert_eq!(said["hookSpecificOutput"]["additionalContext"], ROLE);
        }
        // Devin's event names no source; an empty helper field is none.
        let plain = json!({ "hook_event_name": "SessionStart", "session_id": "s-1", "agent_id": "", "parent_session_id": null });
        assert_eq!(answer_to(plain.to_string().as_bytes(), ROLE), Some(answer(ROLE)));
        // A helper agent's session, another event, no JSON, an empty role: nothing.
        for event in [
            json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "agent_id": "a-1" }).to_string(),
            json!({ "hook_event_name": "SessionStart", "session_id": "s-2", "parent_session_id": "s-1" }).to_string(),
            json!({ "hook_event_name": "Stop", "session_id": "s-1" }).to_string(),
            "not json".to_owned(),
            String::new(),
        ] {
            assert_eq!(answer_to(event.as_bytes(), ROLE), None, "{event}");
        }
        let start = json!({ "hook_event_name": "SessionStart", "session_id": "s-1" }).to_string();
        assert_eq!(answer_to(start.as_bytes(), " \n"), None);
    }

    #[test]
    fn the_hook_is_this_launchs_cf4_with_the_roles_file_each_quoted() {
        assert_eq!(
            command(Path::new("/Applications/ConsensFlow 4.app/cf4"), Path::new("/launch/it's/role.md")),
            r"'/Applications/ConsensFlow 4.app/cf4' session-role '/launch/it'\''s/role.md'"
        );
        let group = group(Path::new("/bin/cf4"), Path::new("/launch/w1/role.md"));
        assert_eq!(
            group,
            json!({ "matcher": "", "hooks": [{ "type": "command", "command": "'/bin/cf4' session-role '/launch/w1/role.md'", "timeout": 5 }] })
        );
    }

    #[test]
    fn the_persons_own_hooks_are_kept_with_the_boards_put_first_or_last() {
        let ours = json!({ "matcher": "", "hooks": [{ "type": "command", "command": "ours" }] });
        let his = json!({ "matcher": "", "hooks": [{ "type": "command", "command": "his" }] });
        let own = json!({
            "schema_version": 1,
            "model": "m",
            "hooks": { "SessionStart": [his.clone()], "Stop": [{ "hooks": [{ "type": "command", "command": "his stop" }] }] },
        })
        .to_string();
        let first = with_hook(OwnSettings::Read(&own), ours.clone(), true, false).unwrap();
        assert_eq!(first["model"], "m");
        assert_eq!(first["schema_version"], 1);
        assert_eq!(first["hooks"]["SessionStart"], json!([ours.clone(), his.clone()]));
        assert_eq!(first["hooks"]["Stop"][0]["hooks"][0]["command"], "his stop");
        let last = with_hook(OwnSettings::Read(&own), ours.clone(), false, false).unwrap();
        assert_eq!(last["hooks"]["SessionStart"], json!([his, ours.clone()]));
        // None of the person's, or hooks of none: the board's alone.
        for own in [OwnSettings::None, OwnSettings::Read("{}"), OwnSettings::Read(r#"{"hooks":null}"#)] {
            let made = with_hook(own, ours.clone(), true, false).unwrap();
            assert_eq!(made["hooks"], json!({ "SessionStart": [ours.clone()] }), "{own:?}");
        }
        // What cannot be read as it is meant is not replaced.
        for own in [
            OwnSettings::Unread,
            OwnSettings::Read("not json"),
            OwnSettings::Read("[1]"),
            OwnSettings::Read(r#"{"hooks":[]}"#),
            OwnSettings::Read(r#"{"hooks":{"SessionStart":{}}}"#),
            OwnSettings::Read("{} // a comment, where none is read"),
        ] {
            assert_eq!(with_hook(own, ours.clone(), true, false), None, "{own:?}");
        }
    }

    #[test]
    fn a_config_with_comments_is_read_as_its_json_and_its_strings_stay_as_they_are() {
        let text = "{\n  // the model\n  \"model\": \"a//b /* c */\", /* a block\n over lines */\n  \"list\": [1, 2,],\n  \"quote\": \"say \\\"x,}\\\"\",\n}\n";
        let read: Value = serde_json::from_str(&uncommented(text)).unwrap();
        assert_eq!(read, json!({ "model": "a//b /* c */", "list": [1, 2], "quote": "say \"x,}\"" }));
        let ours = json!({ "matcher": "" });
        let made = with_hook(OwnSettings::Read(text), ours.clone(), false, true).unwrap();
        assert_eq!(made["model"], "a//b /* c */");
        assert_eq!(made["hooks"]["SessionStart"], json!([ours]));
    }
}
