//! The board as an MCP server on stdin and stdout: the same calls as the command line, for a
//! harness that reaches tools through MCP. One JSON-RPC message per line.

use std::io::{BufRead, Write};

use cf_proto::BoardCall;
use serde_json::{json, Value};

const PROTOCOL: &str = "2025-06-18";

fn tools() -> Value {
    let text = |what: &str| json!({ "type": "string", "description": what });
    json!([
        {
            "name": "inbox_read",
            "description": "Read what is new for you on the ConsensFlow board. Reading a task starts it.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "task_finish",
            "description": "Report the result of the task you hold, in one line.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "result": text("The result, in one line"),
                    "task_id": text("The task (T-<n>); leave out for the task you hold")
                },
                "required": ["result"]
            }
        },
        {
            "name": "ask",
            "description": "Ask a question when you are blocked. A worker's goes to the Chief; the Chief's goes to the person.",
            "inputSchema": {
                "type": "object",
                "properties": { "question": text("Your question") },
                "required": ["question"]
            }
        },
        {
            "name": "answer",
            "description": "Answer a question that was put to you.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "message_id": text("The question (m-<n>)"),
                    "body": text("Your answer")
                },
                "required": ["message_id", "body"]
            }
        },
        {
            "name": "say",
            "description": "Write to a seat by its name, or to the person as \"you\".",
            "inputSchema": {
                "type": "object",
                "properties": { "to": text("A seat's name, or \"you\""), "body": text("The text") },
                "required": ["to", "body"]
            }
        },
        {
            "name": "board_show",
            "description": "See the seats, their live status, and the tasks.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn call_for(name: &str, arguments: &Value) -> Result<BoardCall, String> {
    let need = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{name} needs {key}"))
    };
    let may = |key: &str| arguments.get(key).and_then(Value::as_str).map(str::to_owned);
    match name {
        "inbox_read" => Ok(BoardCall::Inbox),
        "task_finish" => Ok(BoardCall::TaskFinish {
            task_id: may("task_id"),
            result: need("result")?,
        }),
        "ask" => Ok(BoardCall::Ask {
            question: need("question")?,
        }),
        "answer" => Ok(BoardCall::Answer {
            message_id: need("message_id")?,
            body: need("body")?,
        }),
        "say" => Ok(BoardCall::Say {
            to: need("to")?,
            body: need("body")?,
        }),
        "board_show" => Ok(BoardCall::Show),
        other => Err(format!("the board has no tool named {other}")),
    }
}

/// Serves until stdin ends. `board` makes one call and gives back its reply as text, or why
/// it was refused.
pub fn serve(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    board: &mut dyn FnMut(BoardCall) -> Result<String, String>,
) -> u8 {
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
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "cf-board", "version": env!("CARGO_PKG_VERSION") }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let (text, failed) = match call_for(name, &arguments).and_then(&mut *board) {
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
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        assert_eq!(serve(&mut input.as_bytes(), &mut out, board), 0);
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
        assert_eq!(names, ["inbox_read", "task_finish", "ask", "answer", "say", "board_show"]);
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
}
