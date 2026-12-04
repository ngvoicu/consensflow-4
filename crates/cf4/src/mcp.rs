//! The board as an MCP server on stdin and stdout: the same calls as the command line, for a
//! harness that reaches tools through MCP. One JSON-RPC message per line.

use std::io::{BufRead, Write};

use cf_proto::{BoardCall, MemberRole, Tier};
use serde_json::{json, Value};

const PROTOCOL: &str = "2025-06-18";

/// The tools a member is offered: the ones its role may use, and no others.
fn tools(role: MemberRole) -> Value {
    let chief = role == MemberRole::Chief;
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
        "inputSchema": if role == MemberRole::Lead {
            json!({
                "type": "object",
                "properties": {
                    "question": text("Your question"),
                    "task_id": text("The feature it is about (T-<n>): needed when one was sent back to you; without it, the one you hold")
                },
                "required": ["question"]
            })
        } else {
            json!({
                "type": "object",
                "properties": { "question": text("Your question") },
                "required": ["question"]
            })
        }
    });
    let say = json!({
        "name": "say",
        "description": if role.coordinates() {
            "Write to a team member by its name, or to the person as \"you\".".to_owned()
        } else {
            format!("Write to whoever gave you your task something that needs no answer. {}", cf_engine::text::NOTES_GO)
        },
        "inputSchema": {
            "type": "object",
            "properties": { "to": text("A team member's name, or \"you\""), "body": text("The text") },
            "required": ["to", "body"]
        }
    });
    if role.takes_tasks() {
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
    let held = [
        json!({
            "name": "task_show",
            "description": "Read the feature you hold again: its brief and its state.",
            "inputSchema": nothing
        }),
        json!({
            "name": "task_finish",
            "description": "Finish a feature of yours, in one line: what was asked, what changed, what you checked and how, any gap you know of. Its one result goes to the Chief, and you are free for your next. It does what the command `cf4 task finish` does.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": text("The feature (T-<n>): needed when one was sent back to you; without it, the one you hold"),
                    "result": text("The result, in one line")
                },
                "required": ["result"]
            }
        }),
    ];
    let open = json!({
        "name": "feature_open",
        "description": "Put the feature you were briefed on onto the board: you hold it, and its one result goes to the Chief when you finish it. It does what the command `cf4 feature open` does.",
        "inputSchema": {
            "type": "object",
            "properties": { "title": text("A short title"), "brief": text("What was asked, complete") },
            "required": ["title", "brief"]
        }
    });
    let mut list = vec![
        inbox,
        json!({ "name": "board_show", "description": "See the team members, their live status, and the tasks.", "inputSchema": nothing }),
        json!({
            "name": "task_new",
            "description": "Write a task and give it: by `tier` (and `role`, a worker when none is named), where a role and tier holds one team member and the task goes to it (to the nearest tier of the role held where that one is not, never into critical unless asked), or waits for it while there is none or it is stopped; or with `to`, to one member by name. A task its member cannot run goes to that member's backup. A member is given each task at once, beside what it holds, in a terminal of its own. Members work in the project's folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": text("A short title"),
                    "brief": text("What to do, complete enough to be done alone"),
                    "tier": { "type": "string", "enum": ["critical", "complex", "standard", "light"], "description": "The work tier it needs" },
                    "role": { "type": "string", "enum": ["worker", "frontend", "architect", "researcher", "advisor", "reviewer", "tester", "integrator", "designer"], "description": "Who does it: a worker changes the project's files; a frontend designer decides and builds how screens look; an architect designs before it is built; a researcher finds what is asked and says where; an advisor answers a question; a reviewer reviews and reports; a tester runs and tests; an integrator brings accepted work together; the image designer draws an image to a drawing order (no tier). A worker when none is named" },
                    "to": text("A member's name, to give it to that member instead")
                },
                "required": ["title", "brief"]
            }
        }),
        json!({
            "name": "task_assign",
            "description": "Give a task that is in the backlog to a worker.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text("The task (T-<n>)"), "member": text("The worker's name") },
                "required": ["task_id", "member"]
            }
        }),
        task(
            "task_accept",
            "Accept a done task's result: the task is finished. The work is in the project's folder already, and accepting changes nothing there.",
        ),
        json!({
            "name": "task_rework",
            "description": "Send a done task back to its worker with what to change; or, for the Chief, a lead's finished feature back to its lead with the defect, beside what it holds now.",
            "inputSchema": {
                "type": "object",
                "properties": { "task_id": text("The task (T-<n>)"), "note": text("What to change") },
                "required": ["task_id", "note"]
            }
        }),
        json!({
            "name": "answer",
            "description": "Answer a question that was put to you.",
            "inputSchema": {
                "type": "object",
                "properties": { "message_id": text("The question (m-<n>)"), "body": text("Your answer") },
                "required": ["message_id", "body"]
            }
        }),
        ask,
        say,
    ];
    if role == MemberRole::Lead {
        list.insert(2, open);
        list.extend(held);
    }
    if role == MemberRole::Chief {
        list.insert(
            6,
            json!({
                "name": "task_check",
                "description": "Record what you verified yourself of a lead's finished feature: it is shown checked, and the person is told. It does what the command `cf4 task check` does.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "task_id": text("The feature (T-<n>)"), "what": text("What you verified yourself, and how") },
                    "required": ["task_id", "what"]
                }
            }),
        );
    }
    Value::Array(list)
}

fn call_for(role: MemberRole, name: &str, arguments: &Value) -> Result<BoardCall, String> {
    let offered = tools(role).as_array().is_some_and(|list| list.iter().any(|tool| tool["name"] == name));
    if !offered {
        return Err(format!("the board has no tool named {name} for this team member"));
    }
    let need = |key: &str| {
        arguments.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("{name} needs {key}"))
    };
    // An argument that may be left out. One that is given and is not text is refused, not
    // taken as left out: a name of work passed as a number would otherwise merge whatever
    // the board last showed.
    let may = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => {
            Err(format!("{name}'s {key} is given as text, in quotes; it was given as {other}. Nothing was done."))
        }
    };
    Ok(match name {
        "inbox_read" => BoardCall::Inbox,
        "board_show" => BoardCall::Show,
        "task_show" => BoardCall::TaskShow { task_id: None },
        "task_finish" => BoardCall::TaskFinish { task_id: may("task_id")?, result: need("result")? },
        "task_check" => BoardCall::TaskCheck { task_id: need("task_id")?, what: need("what")? },
        "ask" => BoardCall::Ask { question: need("question")?, task_id: may("task_id")? },
        "answer" => BoardCall::Answer { message_id: need("message_id")?, body: need("body")? },
        "say" => BoardCall::Say { to: need("to")?, body: need("body")? },
        "task_new" => BoardCall::TaskNew {
            title: need("title")?,
            brief: need("brief")?,
            assignee: may("to")?,
            tier: may("tier")?
                .map(|word| {
                    Tier::from_word(&word)
                        .ok_or(format!("a work tier is critical, complex, standard or light, not {word}"))
                })
                .transpose()?,
            role: may("role")?
                .map(|word| {
                    MemberRole::from_word(&word)
                        .filter(|role| role.takes_tasks())
                        .ok_or(format!("a task's role is {}, not {word}", MemberRole::taking_words()))
                })
                .transpose()?,
        },
        "task_assign" => BoardCall::TaskAssign { task_id: need("task_id")?, member: need("member")? },
        "task_accept" => BoardCall::TaskAccept { task_id: need("task_id")? },
        "feature_open" => BoardCall::FeatureOpen { title: need("title")?, brief: need("brief")? },
        "task_rework" => BoardCall::TaskRework { task_id: need("task_id")?, note: need("note")? },
        other => return Err(format!("the board has no tool named {other} for this team member")),
    })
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
                let mut result = json!({
                    "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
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
            "tools/list" => Ok(json!({ "tools": tools(role) })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let session = session_key.and_then(|key| params.get("_meta")?.get(key)?.as_str()).map(str::to_owned);
                let called = call_for(role, name, &arguments).and_then(|call| board(call, session));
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
        assert_eq!(names, ["inbox_read", "task_show", "task_finish", "ask", "say"]);
        let say = &answers[1]["result"]["tools"][4]["description"];
        assert!(say.as_str().unwrap().contains(cf_engine::text::NOTES_GO), "{say}");
        assert_eq!(answers[2]["result"]["isError"], false);
        assert_eq!(answers[2]["result"]["content"][0]["text"], "T-1  done  w1  Say hi");
        assert_eq!(seen, vec![BoardCall::TaskFinish { task_id: None, result: "hello.txt says hi".to_owned() }]);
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
        let tools = tools(MemberRole::Chief);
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
    fn a_refusal_and_a_bad_call_come_back_as_the_tools_own_error() {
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
        assert_eq!(answers[0]["result"]["content"][0]["text"], "this team member holds no such task");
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
        let chief = talk_as(MemberRole::Chief, &[list.clone(), finish.clone(), accept.clone()], &mut |call| {
            seen.push(call);
            Ok("done".to_owned())
        });
        assert_eq!(
            names(&chief[0]),
            [
                "inbox_read",
                "board_show",
                "task_new",
                "task_assign",
                "task_accept",
                "task_rework",
                "task_check",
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

        // A lead coordinates and holds its feature: the Chief's tools, opening a feature, and
        // reading and finishing the one it holds.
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
                "board_show",
                "feature_open",
                "task_new",
                "task_assign",
                "task_accept",
                "task_rework",
                "answer",
                "ask",
                "say",
                "task_show",
                "task_finish"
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
