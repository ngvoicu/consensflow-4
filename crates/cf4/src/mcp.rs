//! The board as an MCP server on stdin and stdout: the same calls as the command line, for a
//! harness that reaches tools through MCP. One JSON-RPC message per line.

use std::io::{BufRead, Write};

use cf_proto::BoardCall;
use serde_json::{json, Value};

const PROTOCOL: &str = "2025-06-18";

/// The tools a seat is offered: the ones its role may use, and no others.
fn tools(chief: bool) -> Value {
    let text = |what: &str| json!({ "type": "string", "description": what });
    let nothing = json!({ "type": "object", "properties": {} });
    let inbox = json!({
        "name": "inbox_read",
        "description": "Read what is new for you on the ConsensFlow board. Call this when you are told to read your board inbox: it does what the command `cf4 inbox` does, and it reaches the board where a sandbox keeps a command from it.",
        "inputSchema": nothing
    });
    let ask = json!({
        "name": "ask",
        "description": if chief { "Ask the person a question." } else { "Ask the Chief a question when you are blocked." },
        "inputSchema": {
            "type": "object",
            "properties": { "question": text("Your question") },
            "required": ["question"]
        }
    });
    let say = json!({
        "name": "say",
        "description": if chief {
            "Write to a seat by its name, or to the person as \"you\"."
        } else {
            "Write to the Chief by its seat name, or to the person as \"you\"."
        },
        "inputSchema": {
            "type": "object",
            "properties": { "to": text("A seat's name, or \"you\""), "body": text("The text") },
            "required": ["to", "body"]
        }
    });
    if !chief {
        return json!([
            inbox,
            {
                "name": "task_show",
                "description": "Read the task you hold again: its brief, its state, its copy.",
                "inputSchema": nothing
            },
            {
                "name": "task_finish",
                "description": "Report the result of the task you hold, in one line. It does what the command `cf4 task finish` does.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "result": text("The result, in one line") },
                    "required": ["result"]
                }
            },
            ask,
            say
        ]);
    }
    let task = |name: &str, what: &str| {
        json!({
            "name": name,
            "description": what,
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text("The task (T-<n>)") },
                "required": ["task_id"]
            }
        })
    };
    json!([
        inbox,
        { "name": "board_show", "description": "See the seats, their live status, and the tasks.", "inputSchema": nothing },
        {
            "name": "task_new",
            "description": "Write a task and, with `to`, give it to a worker. The worker gets its own copy of the project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": text("A short title"),
                    "brief": text("What to do, complete enough to be done alone"),
                    "to": text("The worker's seat name")
                },
                "required": ["title", "brief"]
            }
        },
        {
            "name": "task_assign",
            "description": "Give a task that is in the backlog to a worker.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text("The task (T-<n>)"), "seat": text("The worker's seat name") },
                "required": ["task_id", "seat"]
            }
        },
        task(
            "task_diff",
            "See what a task changed. Look before you accept. The answer ends with the name of the work as it was shown.",
        ),
        {
            "name": "task_accept",
            "description": "Merge a done task into the project: the changes task_diff showed you, and no others. If the work changed since, you are told to look again.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text("The task (T-<n>)"),
                    "shown": text("The name of the work you looked at, from the end of task_diff's answer. Left out: what task_diff last showed you.")
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "task_rework",
            "description": "Send a done task back to its worker with what to change.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text("The task (T-<n>)"), "note": text("What to change") },
                "required": ["task_id", "note"]
            }
        },
        {
            "name": "answer",
            "description": "Answer a question that was put to you.",
            "inputSchema": {
                "type": "object",
                "properties": { "message_id": text("The question (m-<n>)"), "body": text("Your answer") },
                "required": ["message_id", "body"]
            }
        },
        ask,
        say
    ])
}

fn call_for(chief: bool, name: &str, arguments: &Value) -> Result<BoardCall, String> {
    let offered = tools(chief)
        .as_array()
        .is_some_and(|list| list.iter().any(|tool| tool["name"] == name));
    if !offered {
        return Err(format!("the board has no tool named {name} for this seat"));
    }
    let need = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{name} needs {key}"))
    };
    // An argument that may be left out. One that is given and is not text is refused, not
    // taken as left out: a name of work passed as a number would otherwise merge whatever
    // the board last showed.
    let may = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(format!(
            "{name}'s {key} is given as text, in quotes; it was given as {other}. Nothing was done."
        )),
    };
    Ok(match name {
        "inbox_read" => BoardCall::Inbox,
        "board_show" => BoardCall::Show,
        "task_show" => BoardCall::TaskShow { task_id: None },
        "task_finish" => BoardCall::TaskFinish {
            task_id: None,
            result: need("result")?,
        },
        "ask" => BoardCall::Ask {
            question: need("question")?,
        },
        "answer" => BoardCall::Answer {
            message_id: need("message_id")?,
            body: need("body")?,
        },
        "say" => BoardCall::Say {
            to: need("to")?,
            body: need("body")?,
        },
        "task_new" => BoardCall::TaskNew {
            title: need("title")?,
            brief: need("brief")?,
            assignee: may("to")?,
        },
        "task_assign" => BoardCall::TaskAssign {
            task_id: need("task_id")?,
            seat: need("seat")?,
        },
        "task_diff" => BoardCall::TaskDiff {
            task_id: need("task_id")?,
            kept_by_caller: false,
        },
        "task_accept" => BoardCall::TaskAccept {
            task_id: need("task_id")?,
            shown: may("shown")?,
        },
        "task_rework" => BoardCall::TaskRework {
            task_id: need("task_id")?,
            note: need("note")?,
        },
        other => return Err(format!("the board has no tool named {other} for this seat")),
    })
}

/// Whom the server serves, and what its harness needs of it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Served<'a> {
    /// Whose tools are offered: the Chief's, or a worker's.
    pub chief: bool,
    /// For a harness that names the agent's session with each tool call: the name it goes by
    /// in the call's `_meta`. What is found there is handed to the board with the call.
    pub session_key: Option<&'a str>,
    /// The seat's role text, given as the server's own instructions: for a harness that
    /// hands those to its model and has no other way to add to its instructions.
    pub brief: Option<&'a str>,
}

/// Serves until stdin ends. `chief` says whose tools are offered. `board` makes one call and
/// gives back its reply as text, or why it was refused.
pub fn serve(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    chief: bool,
    board: &mut dyn FnMut(BoardCall) -> Result<String, String>,
) -> u8 {
    let served = Served {
        chief,
        ..Served::default()
    };
    serve_as(input, out, &served, &mut |call, _session| board(call))
}

/// As [`serve`], with everything a harness may need of the server.
pub fn serve_as(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    served: &Served<'_>,
    board: &mut dyn FnMut(BoardCall, Option<String>) -> Result<String, String>,
) -> u8 {
    let Served {
        chief,
        session_key,
        brief,
    } = *served;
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
                let mut result = json!({
                    "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "cf-board", "version": env!("CARGO_PKG_VERSION") }
                });
                if let Some(brief) = brief {
                    result["instructions"] = json!(brief);
                }
                Ok(result)
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools(chief) })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let session = session_key
                    .and_then(|key| params.get("_meta")?.get(key)?.as_str())
                    .map(str::to_owned);
                let called =
                    call_for(chief, name, &arguments).and_then(|call| board(call, session));
                let (text, failed) = match called {
                    Ok(text) => (text, false),
                    Err(why) => (why, true),
                };
                Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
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
        talk_as(false, lines, board)
    }

    fn talk_as(
        chief: bool,
        lines: &[Value],
        board: &mut dyn FnMut(BoardCall) -> Result<String, String>,
    ) -> Vec<Value> {
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        assert_eq!(serve(&mut input.as_bytes(), &mut out, chief, board), 0);
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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
        assert_eq!(names, ["inbox_read", "task_show", "task_finish", "ask", "say"]);
        assert_eq!(answers[2]["result"]["isError"], false);
        assert_eq!(answers[2]["result"]["content"][0]["text"], "T-1  done  w1  Say hi");
        assert_eq!(
            seen,
            vec![BoardCall::TaskFinish {
                task_id: None,
                result: "hello.txt says hi".to_owned()
            }]
        );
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
        let codex = Served {
            session_key: Some("threadId"),
            ..Served::default()
        };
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
    fn the_seats_role_text_is_the_servers_own_instructions_only_when_asked_for() {
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
        let input = format!("{hello}\n");
        let answer = |served: &Served<'_>| -> Value {
            let mut out = Vec::new();
            serve_as(&mut input.as_bytes(), &mut out, served, &mut |_, _| Ok(String::new()));
            serde_json::from_slice(&out).unwrap()
        };
        let with = answer(&Served {
            brief: Some("You are a worker."),
            ..Served::default()
        });
        assert_eq!(with["result"]["instructions"], "You are a worker.");
        assert!(answer(&Served::default())["result"].get("instructions").is_none());
    }

    #[test]
    fn a_refusal_and_a_bad_call_come_back_as_the_tools_own_error() {
        let answers = talk(
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"x"}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ask","arguments":{}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dance"}}),
                json!({"jsonrpc":"2.0","id":4,"method":"resources/list"}),
            ],
            &mut |_| Err("this seat holds no such task".to_owned()),
        );
        assert_eq!(answers[0]["result"]["isError"], true);
        assert_eq!(answers[0]["result"]["content"][0]["text"], "this seat holds no such task");
        assert_eq!(answers[1]["result"]["content"][0]["text"], "ask needs question");
        assert_eq!(answers[2]["result"]["isError"], true);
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
        let chief = talk_as(true, &[list.clone(), finish.clone(), accept.clone()], &mut |call| {
            seen.push(call);
            Ok("done".to_owned())
        });
        assert_eq!(
            names(&chief[0]),
            [
                "inbox_read", "board_show", "task_new", "task_assign", "task_diff", "task_accept",
                "task_rework", "answer", "ask", "say"
            ]
        );
        // The Chief holds no task: it is not offered a way to finish one.
        assert_eq!(chief[1]["result"]["isError"], true);
        assert_eq!(chief[2]["result"]["isError"], false);
        assert_eq!(
            seen,
            vec![BoardCall::TaskAccept {
                task_id: "T-1".to_owned(),
                shown: None
            }]
        );

        // A name of work given as a number is refused, and the board is not asked: taken
        // as no name, it merged whatever was last shown. Given as text, it is passed on.
        let named = |shown: Value| {
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"task_accept","arguments":{"task_id":"T-1","shown":shown}}})
        };
        let mut seen = Vec::new();
        let answers = talk_as(true, &[named(json!(945_371_446_543_u64)), named(json!("945371446543")), named(Value::Null)], &mut |call| {
            seen.push(call);
            Ok("done".to_owned())
        });
        assert_eq!(answers[0]["result"]["isError"], true, "{answers:?}");
        let why = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(why.contains("task_accept's shown is given as text, in quotes") && why.contains("Nothing was done"), "{why}");
        assert_eq!(
            seen,
            vec![
                BoardCall::TaskAccept { task_id: "T-1".to_owned(), shown: Some("945371446543".to_owned()) },
                BoardCall::TaskAccept { task_id: "T-1".to_owned(), shown: None },
            ]
        );

        // A worker is not offered the Chief's tools; the board would refuse them anyway.
        let mut asked = 0;
        let worker = talk_as(false, &[list, accept], &mut |_| {
            asked += 1;
            Ok("done".to_owned())
        });
        assert!(!names(&worker[0]).contains(&"task_accept".to_owned()));
        assert_eq!(worker[1]["result"]["isError"], true);
        assert_eq!(asked, 0);
    }
}
