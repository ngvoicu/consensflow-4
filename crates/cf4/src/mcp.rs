//! The board as an MCP server on stdin and stdout: the same calls as the command line, for a
//! harness that reaches tools through MCP. One JSON-RPC message per line.
//!
//! Tool definitions, role visibility, argument validation, and error codes live in
//! [`crate::catalog`] so CLI and MCP stay in lockstep (`ARCH-18`).

use std::io::{BufRead, Write};

use cf_proto::{BoardCall, MemberRole};
use serde_json::{json, Value};

use crate::catalog::{self, CatalogError};

const PROTOCOL: &str = "2025-06-18";
const SUPPORTED_PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Negotiates the MCP protocol version: echoes the client's requested version when supported,
/// otherwise returns the server's preferred [`PROTOCOL`].
fn negotiate_protocol(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|version| SUPPORTED_PROTOCOLS.iter().copied().find(|supported| *supported == version))
        .unwrap_or(PROTOCOL)
}

/// Whom the server serves, and what its harness needs of it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Served<'a> {
    /// Whose tools are offered: the Chief's, a lead's or a worker's.
    pub role: MemberRole,
    /// For a harness that names the agent's session with each tool call: the name it goes by
    /// in the call's `_meta`. What is found there is handed to the board with the call.
    pub session_key: Option<&'a str>,
    /// The member's role text, given as the server's own instructions: for a harness that
    /// hands those to its model and has no other way to add to its instructions.
    pub brief: Option<&'a str>,
    /// When true, `initialize` asks the host for the member's live role brief via
    /// `BoardCall::RoleBrief`, falling back to `brief` if unavailable (`ARCH-15`).
    pub live_brief: bool,
}

/// Serves until stdin ends. `role` says whose tools are offered. `board` makes one call and
/// gives back its reply as text, or why it was refused.
pub fn serve(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    role: MemberRole,
    board: &mut dyn FnMut(BoardCall) -> Result<String, String>,
) -> u8 {
    let served = Served { role, ..Served::default() };
    serve_as(input, out, &served, &mut |call, _session| board(call))
}

/// As [`serve`], with everything a harness may need of the server.
pub fn serve_as(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    served: &Served<'_>,
    board: &mut dyn FnMut(BoardCall, Option<String>) -> Result<String, String>,
) -> u8 {
    let Served { role, session_key, brief, live_brief } = *served;
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {}
        }
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        // A message without an id is a notification: nothing is answered.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let protocol = negotiate_protocol(params.get("protocolVersion").and_then(Value::as_str));
                let mut result = json!({
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "cf-board", "version": env!("CARGO_PKG_VERSION") }
                });
                let instructions = if live_brief {
                    board(BoardCall::RoleBrief, None)
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| brief.map(str::to_owned))
                } else {
                    brief.map(str::to_owned)
                };
                if let Some(instructions) = instructions {
                    result["instructions"] = json!(instructions);
                }
                Ok(result)
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": catalog::tools_for(role) })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let session = session_key.and_then(|key| params.get("_meta")?.get(key)?.as_str()).map(str::to_owned);
                let outcome = match catalog::call_for(role, name, &arguments) {
                    Ok(call) => board(call, session).map_err(|why| CatalogError::new(CatalogError::BOARD_REFUSED, why)),
                    Err(err) => Err(err),
                };
                match outcome {
                    Ok(text) => Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
                    Err(err) => Ok(json!({
                        "content": [{ "type": "text", "text": err.display_text() }],
                        "isError": true,
                        "_meta": { "errorCode": err.code }
                    })),
                }
            }
            other => Err(json!({ "code": -32601, "message": format!("no method {other}") })),
        };
        let answer = match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        };
        if writeln!(out, "{answer}").and_then(|()| out.flush()).is_err() {
            return 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn talk(lines: &[Value], board: &mut dyn FnMut(BoardCall) -> Result<String, String>) -> Vec<Value> {
        talk_as(MemberRole::Worker, lines, board)
    }

    fn talk_as(
        role: MemberRole,
        lines: &[Value],
        board: &mut dyn FnMut(BoardCall) -> Result<String, String>,
    ) -> Vec<Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        assert_eq!(serve(&mut input.as_bytes(), &mut out, role, board), 0);
        String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    #[test]
    fn a_client_shakes_hands_lists_the_tools_and_calls_one() {
        let mut seen = Vec::new();
        let answers = talk(
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"hello.txt says hi"}}}),
            ],
            &mut |call| {
                seen.push(call);
                Ok("T-1  done  w1  Say hi".to_owned())
            },
        );
        // The notification got no answer.
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(answers[0]["result"]["serverInfo"]["name"], "cf-board");
        let names: Vec<&str> = answers[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["inbox_read", "role_read", "task_show", "task_finish", "ask", "say"]);
        let say = &answers[1]["result"]["tools"][5]["description"];
        assert!(say.as_str().unwrap().contains(cf_engine::text::NOTES_GO), "{say}");
        assert_eq!(answers[2]["result"]["isError"], false);
        assert_eq!(answers[2]["result"]["content"][0]["text"], "T-1  done  w1  Say hi");
        assert_eq!(seen, vec![BoardCall::TaskFinish { task_id: None, result: "hello.txt says hi".to_owned() }]);
    }

    #[test]
    fn unsupported_protocol_version_negotiates_to_server_preferred_version() {
        let answers = talk(
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
                json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
            ],
            &mut |_| Ok(String::new()),
        );
        assert_eq!(answers[0]["result"]["protocolVersion"], PROTOCOL);
        assert_eq!(answers[1]["result"]["protocolVersion"], "2024-11-05");
    }

    #[test]
    fn a_harness_that_names_the_session_with_each_call_is_heard() {
        // Codex 0.172.0 sends this with every tool call.
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "_meta":{"threadId":"01a21e3c-6045","progressToken":1},
            "name":"inbox_read","arguments":{}}});
        let plain = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}});
        let input = format!("{call}\n{plain}\n");
        let mut seen = Vec::new();
        let mut out = Vec::new();
        let codex = Served { session_key: Some("threadId"), ..Served::default() };
        serve_as(&mut input.as_bytes(), &mut out, &codex, &mut |_, session| {
            seen.push(session);
            Ok("Nothing new.".to_owned())
        });
        assert_eq!(seen, vec![Some("01a21e3c-6045".to_owned()), None]);

        // A harness that was not said to name one is not searched for one.
        let mut seen = Vec::new();
        serve_as(&mut input.as_bytes(), &mut Vec::new(), &Served::default(), &mut |_, session| {
            seen.push(session);
            Ok(String::new())
        });
        assert_eq!(seen, vec![None, None]);
    }

    #[test]
    fn a_coordinator_is_told_a_task_by_role_and_tier_goes_to_its_slots_member_or_waits_for_it() {
        let tools = catalog::tools_for(MemberRole::Chief);
        let task_new = tools.as_array().unwrap().iter().find(|tool| tool["name"] == "task_new").unwrap();
        let told = task_new["description"].as_str().unwrap();
        for said in [told, crate::args::USAGE] {
            assert!(!said.contains("fewest"), "the old rule: {said}");
            assert!(said.contains("holds one team member"), "the slot rule is not said: {said}");
        }
        assert!(told.contains("waits for it"), "{told}");
    }

    #[test]
    fn the_members_role_text_is_the_servers_own_instructions_only_when_asked_for() {
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
        let input = format!("{hello}\n");
        let answer = |served: &Served<'_>| -> Value {
            let mut out = Vec::new();
            serve_as(&mut input.as_bytes(), &mut out, served, &mut |_, _| Ok(String::new()));
            serde_json::from_slice(&out).unwrap()
        };
        let with = answer(&Served { brief: Some("You are a worker."), ..Served::default() });
        assert_eq!(with["result"]["instructions"], "You are a worker.");
        assert!(answer(&Served::default())["result"].get("instructions").is_none());
    }

    #[test]
    fn a_refusal_and_a_bad_call_come_back_as_structured_tool_errors() {
        let answers = talk(
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"x"}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ask","arguments":{}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dance"}}),
                json!({"jsonrpc":"2.0","id":4,"method":"resources/list"}),
            ],
            &mut |_| Err("this team member holds no such task".to_owned()),
        );
        assert_eq!(answers[0]["result"]["isError"], true);
        assert_eq!(answers[0]["result"]["_meta"]["errorCode"], CatalogError::BOARD_REFUSED);
        assert!(answers[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("this team member holds no such task"));
        assert_eq!(answers[1]["result"]["_meta"]["errorCode"], CatalogError::MISSING_ARGUMENT);
        assert!(answers[1]["result"]["content"][0]["text"].as_str().unwrap().contains("ask needs question"));
        assert_eq!(answers[2]["result"]["isError"], true);
        assert_eq!(answers[2]["result"]["_meta"]["errorCode"], CatalogError::UNKNOWN_TOOL);
        assert_eq!(answers[3]["error"]["code"], -32601);
    }

    #[test]
    fn each_role_is_offered_its_own_tools_and_no_others() {
        let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let finish = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"x"}}});
        let accept = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_accept","arguments":{"task_id":"T-1"}}});
        let names = |answer: &Value| -> Vec<String> {
            answer["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap().to_owned())
                .collect()
        };

        let mut seen = Vec::new();
        let chief = talk_as(MemberRole::Chief, &[list.clone(), finish.clone(), accept.clone()], &mut |call| {
            seen.push(call);
            Ok("done".to_owned())
        });
        assert_eq!(
            names(&chief[0]),
            [
                "inbox_read",
                "role_read",
                "board_show",
                "history",
                "task_new",
                "task_assign",
                "task_show",
                "task_accept",
                "task_rework",
                "task_check",
                "task_cancel",
                "answer",
                "ask",
                "say"
            ]
        );
        // The Chief holds no task: it is not offered a way to finish one.
        assert_eq!(chief[1]["result"]["isError"], true);
        assert_eq!(chief[2]["result"]["isError"], false);
        assert_eq!(seen, vec![BoardCall::TaskAccept { task_id: "T-1".to_owned() }]);

        // A worker is not offered the Chief's tools; the board would refuse them anyway.
        let mut asked = 0;
        let worker = talk_as(MemberRole::Worker, &[list, accept], &mut |_| {
            asked += 1;
            Ok("done".to_owned())
        });
        assert!(!names(&worker[0]).contains(&"task_accept".to_owned()));
        assert_eq!(worker[1]["result"]["isError"], true);
        assert_eq!(asked, 0);

        // A lead coordinates and holds its feature: the coordinator tools plus feature_open and task_finish.
        let open = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"feature_open","arguments":{"title":"Say hi","brief":"hello.txt"}}});
        let mut called = Vec::new();
        let lead = talk_as(
            MemberRole::Lead,
            &[json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), open, finish],
            &mut |call| {
                called.push(call);
                Ok("done".to_owned())
            },
        );
        assert_eq!(
            names(&lead[0]),
            [
                "inbox_read",
                "role_read",
                "board_show",
                "history",
                "feature_open",
                "task_new",
                "task_assign",
                "task_show",
                "task_finish",
                "task_accept",
                "task_rework",
                "task_cancel",
                "answer",
                "ask",
                "say"
            ]
        );
        assert_eq!(
            called,
            vec![
                BoardCall::FeatureOpen { title: "Say hi".to_owned(), brief: "hello.txt".to_owned() },
                BoardCall::TaskFinish { task_id: None, result: "x".to_owned() }
            ]
        );
        // A lead's question names the feature it is about, and its finish names the feature.
        let mut called = Vec::new();
        let ask = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ask","arguments":{"question":"Line end?","task_id":"T-1"}}});
        let finish = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"fixed","task_id":"T-1"}}});
        talk_as(MemberRole::Lead, &[ask, finish], &mut |call| {
            called.push(call);
            Ok("done".to_owned())
        });
        assert_eq!(
            called,
            vec![
                BoardCall::Ask { question: "Line end?".to_owned(), task_id: Some("T-1".to_owned()) },
                BoardCall::TaskFinish { task_id: Some("T-1".to_owned()), result: "fixed".to_owned() }
            ]
        );
    }

    #[test]
    fn initialize_fetches_live_role_brief_when_enabled_and_falls_back_on_error() {
        let init =
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}});
        let wire = format!("{init}\n");
        let served =
            Served { role: MemberRole::Chief, session_key: None, brief: Some("FROZEN BRIEF"), live_brief: true };
        let mut out = Vec::new();
        let mut saw = Vec::new();
        serve_as(&mut std::io::Cursor::new(&wire), &mut out, &served, &mut |call, _| {
            saw.push(call);
            Ok("LIVE BRIEF WITH OWN_HANDS".to_owned())
        });
        assert_eq!(saw, vec![BoardCall::RoleBrief]);
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["result"]["instructions"], "LIVE BRIEF WITH OWN_HANDS");

        // Falls back to frozen brief if the live RoleBrief call fails.
        let mut out_fallback = Vec::new();
        serve_as(&mut std::io::Cursor::new(&wire), &mut out_fallback, &served, &mut |_, _| {
            Err("host unavailable".to_owned())
        });
        let reply: Value = serde_json::from_slice(&out_fallback).unwrap();
        assert_eq!(reply["result"]["instructions"], "FROZEN BRIEF");
    }
}
