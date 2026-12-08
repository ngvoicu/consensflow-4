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

/// JSON-RPC's code for a line that is not JSON.
const PARSE_ERROR: i64 = -32700;
/// JSON-RPC's code for JSON that is not one request object (a batch, too, is not taken).
const INVALID_REQUEST: i64 = -32600;

/// Answers a message that cannot be taken with a JSON-RPC error whose id is null. Says whether
/// the answer could be written.
fn answer_error(out: &mut dyn Write, code: i64, message: &str) -> bool {
    let answer = json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": code, "message": message } });
    writeln!(out, "{answer}").and_then(|()| out.flush()).is_ok()
}

/// Whom the server serves, and what its harness needs of it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Served<'a> {
    /// Whose tools are offered: the Chief's, a lead's or a worker's.
    pub role: MemberRole,
    /// For a harness that names the agent's session with each tool call: the name it goes by
    /// in the call's `_meta`. What is found there is handed to the board with the call.
    pub session_key: Option<&'a str>,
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
    let Served { role, session_key } = *served;
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {}
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        // What cannot be read, or is not one request, is answered with JSON-RPC's own error
        // (id null) rather than dropped: a client waiting on it would wait for ever.
        let message = match serde_json::from_str::<Value>(text) {
            Ok(message @ Value::Object(_)) => message,
            Ok(Value::Array(_)) => {
                if !answer_error(out, INVALID_REQUEST, "batches are not supported: send one request per line") {
                    return 0;
                }
                continue;
            }
            Ok(_) => {
                if !answer_error(out, INVALID_REQUEST, "a request is a JSON object") {
                    return 0;
                }
                continue;
            }
            Err(why) => {
                if !answer_error(out, PARSE_ERROR, &format!("not JSON: {why}")) {
                    return 0;
                }
                continue;
            }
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
                Ok(json!({
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "cf-board", "version": env!("CARGO_PKG_VERSION") }
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": catalog::tools_for(role) })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let session = session_key
                    .and_then(|key| params.get("_meta")?.get(key)?.as_str())
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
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
    fn a_line_that_is_not_one_request_is_answered_with_a_json_rpc_error() {
        let input = "{not json\n[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]\n42\n\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
        let mut out = Vec::new();
        assert_eq!(serve(&mut input.as_bytes(), &mut out, MemberRole::Worker, &mut |_| Ok(String::new())), 0);
        let answers: Vec<Value> =
            String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers.len(), 4, "{answers:?}");
        assert_eq!(answers[0]["error"]["code"], -32700, "{}", answers[0]);
        assert_eq!(answers[0]["id"], Value::Null);
        assert_eq!(answers[1]["error"]["code"], -32600, "batch: {}", answers[1]);
        assert_eq!(answers[2]["error"]["code"], -32600, "not an object: {}", answers[2]);
        // What follows is still served.
        assert_eq!(answers[3]["id"], 2);
        assert_eq!(answers[3]["result"], json!({}));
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
            assert!(
                said.contains("up to 5") && said.contains("instances"),
                "the multi-instance slot rule is not said: {said}"
            );
        }
        assert!(told.contains("FIFO queue"), "{told}");
    }

    #[test]
    fn initialize_returns_clean_handshake_without_legacy_cf4_brief_instructions() {
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
        let input = format!("{hello}\n");
        let mut out = Vec::new();
        serve_as(&mut input.as_bytes(), &mut out, &Served::default(), &mut |_, _| Ok(String::new()));
        let answer: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(answer["result"]["protocolVersion"], "2025-06-18");
        assert!(answer["result"].get("instructions").is_none());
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
                "team_use_backup",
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

        // A lead coordinates and holds its feature: the coordinator tools plus task_finish (no feature_open).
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
                "task_new",
                "task_assign",
                "task_show",
                "task_finish",
                "task_accept",
                "task_rework",
                "task_cancel",
                "team_use_backup",
                "answer",
                "ask",
                "say"
            ]
        );
        assert_eq!(lead[1]["result"]["isError"], true);
        assert_eq!(called, vec![BoardCall::TaskFinish { task_id: None, result: "x".to_owned() }]);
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
}
