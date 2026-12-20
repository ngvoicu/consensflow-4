//! The board as an MCP server on stdin and stdout: the same calls as the command line, for a
//! harness that reaches tools through MCP. One JSON-RPC message per line.
//!
//! Tool definitions, role visibility, argument validation, and error codes live in
//! [`crate::catalog`] so CLI and MCP stay in lockstep (`ARCH-18`).

use std::io::{BufRead, Write};

use cf_proto::{BoardCall, MemberRole};
use serde_json::{json, Value};

use crate::catalog::{self, CatalogError, ToolCall};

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
    /// What its harness names sessions by, with each tool call.
    pub session_keys: SessionKeys<'a>,
    /// Whether this session was launched with ConsensFlow Browser Use (`CF4_BROWSER_USE=consensflow`).
    pub browser_use: bool,
    /// Whether this session was launched with ConsensFlow Computer Use (`CF4_COMPUTER_USE=consensflow`).
    pub computer_use: bool,
}

/// For a harness that names sessions with each tool call: the names they go by in the call's
/// `_meta`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionKeys<'a> {
    /// The session the call is made in (`CF4_SESSION_META`): handed to the board with the call.
    pub own: Option<&'a str>,
    /// The session of the terminal's own agent (`CF4_ROOT_SESSION_META`). A call made in another is
    /// a sub-agent's, and is refused here: the server serves them both on one connection.
    pub root: Option<&'a str>,
}

impl<'a> SessionKeys<'a> {
    pub(crate) fn of(env: &'a cf_base::env::Env) -> Self {
        Self { own: env.text("CF4_SESSION_META"), root: env.text("CF4_ROOT_SESSION_META") }
    }
}

/// What a tool call answers with: its words, and an image beside them when its reply carries one
/// (a desktop screenshot's PNG, `T-1929` §3.4), sent as MCP's own image content, never as text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolOutput {
    pub text: String,
    pub image: Option<cf_proto::DesktopImage>,
}

impl From<String> for ToolOutput {
    fn from(text: String) -> Self {
        Self { text, image: None }
    }
}

impl ToolOutput {
    /// Its MCP content blocks: the words, then the image, if any.
    fn content(self) -> Value {
        let mut content = vec![json!({ "type": "text", "text": self.text })];
        if let Some(image) = self.image {
            content.push(json!({ "type": "image", "data": image.data_base64, "mimeType": image.mime_type.as_str() }));
        }
        Value::Array(content)
    }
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
    serve_typed(input, out, served, &mut |request, session| {
        board(request.call, session)
            .map(ToolOutput::from)
            .map_err(|why| CatalogError::new(CatalogError::BOARD_REFUSED, why))
    })
}

/// As [`serve_as`], with `board`'s failure typed: its code goes as `_meta.errorCode`, and a
/// genuine board refusal's own code from the host as `_meta.hostCode` (`crate::CallError::tool_error`).
pub fn serve_typed(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    served: &Served<'_>,
    board: &mut dyn FnMut(ToolCall, Option<String>) -> Result<ToolOutput, CatalogError>,
) -> u8 {
    /// The plain server's board: every call goes, and the handshake is answered alone.
    struct Plain<'b>(&'b mut dyn FnMut(ToolCall, Option<String>) -> Result<ToolOutput, CatalogError>);
    impl Board for Plain<'_> {
        fn call(&mut self, call: ToolCall, session: Option<String>) -> Result<ToolOutput, CatalogError> {
            (self.0)(call, session)
        }
    }
    serve_board_with_capabilities(
        input,
        out,
        Some(served.role),
        served.session_keys,
        served.browser_use,
        served.computer_use,
        &mut Plain(board),
    )
}

/// How far a client's MCP handshake has come, as a server tells its [`Board`] (`BC-04`): each
/// once, in this order, and only once its answer is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handshake {
    /// The client's first `initialize` (JSON-RPC 2.0, with an id and a `protocolVersion`) was
    /// answered, and the answer flushed.
    Initialize,
    /// After that, the client said `notifications/initialized`, or a `tools/list` of its was
    /// answered and the answer flushed: whichever came first.
    Initialized,
}

/// What a server does with the board: the tool calls it makes, and, for a team member's own
/// server, what it does as the client's handshake comes and whether a call may go at all.
pub trait Board {
    /// Makes one call, and gives back its reply as text (with an image, when it carries one), or
    /// why it failed, typed.
    fn call(&mut self, call: ToolCall, session: Option<String>) -> Result<ToolOutput, CatalogError>;

    /// Told of the client's handshake, as it comes ([`Handshake`]). Nothing by default. Never
    /// told of a ping, a line that is not one request, a message out of order, or an answer
    /// that could not be written.
    fn handshake(&mut self, _reached: Handshake) {}

    /// Asked before a tool call is read: why it may not go, when it may not. The call is then
    /// answered with that, and neither read nor made.
    fn refuses(&mut self) -> Option<CatalogError> {
        None
    }
}

/// Whether `message` is JSON-RPC 2.0's.
fn is_json_rpc(message: &Value) -> bool {
    message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
}

/// Whether `message`'s params, if it has any, are an object, as MCP's always are: a step of the
/// handshake is not proved by one whose params are anything else.
fn params_are_structured(message: &Value) -> bool {
    message.get("params").is_none_or(Value::is_object)
}

/// Serves until stdin ends, with `board`. `role` says whose tools are offered and read; with
/// none, `inbox_read` alone is offered, and a call that `board` does not refuse is refused as
/// from no known team member. A sub-agent's call is refused, and `board` hears nothing of it.
pub fn serve_board(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    role: Option<MemberRole>,
    session_keys: SessionKeys<'_>,
    board: &mut dyn Board,
) -> u8 {
    serve_board_with(input, out, role, session_keys, false, board)
}

/// As [`serve_board`], with per-session ConsensFlow Browser Use gating (`browser_use`).
pub fn serve_board_with(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    role: Option<MemberRole>,
    session_keys: SessionKeys<'_>,
    browser_use: bool,
    board: &mut dyn Board,
) -> u8 {
    serve_board_with_capabilities(input, out, role, session_keys, browser_use, false, board)
}

/// As [`serve_board`], with per-session ConsensFlow Browser Use (`browser_use`) and Computer Use
/// (`computer_use`) gating.
pub fn serve_board_with_capabilities(
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    role: Option<MemberRole>,
    session_keys: SessionKeys<'_>,
    browser_use: bool,
    computer_use: bool,
    board: &mut dyn Board,
) -> u8 {
    // How far the client's handshake has come: its `initialize` answered, then initialized.
    let (mut initialize_answered, mut initialized) = (false, false);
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
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        // A message without an id is a notification: nothing is answered. The one that says the
        // client is initialized is told, once its `initialize` was answered.
        let Some(id) = message.get("id").cloned() else {
            if method == "notifications/initialized"
                && is_json_rpc(&message)
                && params_are_structured(&message)
                && initialize_answered
                && !initialized
            {
                initialized = true;
                board.handshake(Handshake::Initialized);
            }
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        // What the client's handshake comes to once this is answered: its first `initialize`,
        // or a list of tools after it. An id is a string or a number in a request.
        // Its params, if any, an object: as JSON-RPC and MCP have them.
        let well_formed =
            is_json_rpc(&message) && (id.is_string() || id.is_number()) && params_are_structured(&message);
        let reaches = match method {
            "initialize"
                if well_formed
                    && !initialize_answered
                    && params
                        .get("protocolVersion")
                        .and_then(Value::as_str)
                        .is_some_and(|version| !version.trim().is_empty()) =>
            {
                Some(Handshake::Initialize)
            }
            // A page asked for is named by a cursor, a string.
            "tools/list"
                if well_formed
                    && initialize_answered
                    && !initialized
                    && params.get("cursor").is_none_or(Value::is_string) =>
            {
                Some(Handshake::Initialized)
            }
            _ => None,
        };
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
            // With no role, no role's tools: `inbox_read` alone, the same for every role, so that a
            // client that lists before it calls can reach why its calls are not served.
            "tools/list" => Ok(json!({
                "tools": role.map_or_else(
                    || json!([catalog::inbox_read_tool()]),
                    |role| catalog::tools_for_capabilities(role, browser_use, computer_use),
                )
            })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let named = |key: Option<&str>| {
                    params.get("_meta")?.get(key?)?.as_str().map(str::trim).filter(|id| !id.is_empty())
                };
                let session = named(session_keys.own);
                let refused = if crate::is_a_sub_agents(session, named(session_keys.root)) {
                    Some(crate::sub_agent_refused())
                } else {
                    board.refuses()
                };
                let outcome = match (refused, role) {
                    (Some(refused), _) => Err(refused),
                    (None, None) => Err(CatalogError::new(
                        CatalogError::MEMBER_CONTEXT_MISSING,
                        "this server knows no team member role, so this call was not sent",
                    )),
                    (None, Some(role)) => {
                        match catalog::tool_call_for(role, browser_use, computer_use, name, &arguments) {
                            Ok(call) => board.call(call, session.map(str::to_owned)),
                            Err(err) => Err(err),
                        }
                    }
                };
                match outcome {
                    Ok(output) => Ok(json!({ "content": output.content(), "isError": false })),
                    Err(err) => {
                        let mut meta = json!({ "errorCode": err.code });
                        if let Some(host_code) = err.host_code {
                            meta["hostCode"] = json!(host_code);
                        }
                        Ok(json!({
                            "content": [{ "type": "text", "text": err.display_text() }],
                            "isError": true,
                            "_meta": meta
                        }))
                    }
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
        // Out, and flushed: only now does the handshake come to it.
        match reaches {
            Some(Handshake::Initialize) => {
                initialize_answered = true;
                board.handshake(Handshake::Initialize);
            }
            Some(Handshake::Initialized) => {
                initialized = true;
                board.handshake(Handshake::Initialized);
            }
            None => {}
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
    fn spec_get_schema_and_invalid_display_options_are_checked_before_dispatch() {
        let mut lines = vec![json!({"jsonrpc":"2.0","id":0,"method":"tools/list"})];
        for extra in [
            json!({"section":"PRIVATE","full":true}),
            json!({"section":"   "}),
            json!({"section":""}),
            json!({"section":false}),
            json!({"section":null}),
            json!({"full":"PRIVATE"}),
            json!({"full":null}),
            json!({"unknown":true}),
        ] {
            let mut arguments = extra;
            arguments["slug"] = json!("plan");
            lines.push(json!({"jsonrpc":"2.0","id":lines.len(),"method":"tools/call","params":{"name":"spec_get","arguments":arguments}}));
        }
        let answers = talk(&lines, &mut |_| panic!("invalid options reached the board"));
        assert_eq!(answers.len(), lines.len());
        let schema =
            &answers[0]["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "spec_get").unwrap()
                ["inputSchema"];
        assert_eq!(schema["properties"]["section"]["type"], "string");
        assert_eq!(schema["properties"]["full"]["type"], "boolean");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["slug"]));
        for answer in &answers[1..] {
            assert_eq!(answer["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT");
            assert!(!answer.to_string().contains("PRIVATE"));
        }
        assert!(answers[1].to_string().contains("cannot be combined with full: true"));
        assert!(answers[2].to_string().contains("non-blank heading"));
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
        assert_eq!(
            names,
            [
                "inbox_read",
                "role_read",
                "task_show",
                "task_finish",
                "ask",
                "say",
                "memory_search",
                "memory_save",
                "memory_withdraw",
                "spec_list",
                "spec_get"
            ]
        );
        let say = &answers[1]["result"]["tools"][5]["description"];
        assert!(say.as_str().unwrap().contains(cf_engine::text::NOTES_GO), "{say}");
        assert_eq!(answers[2]["result"]["isError"], false);
        assert_eq!(answers[2]["result"]["content"][0]["text"], "T-1  done  w1  Say hi");
        assert_eq!(
            seen,
            vec![BoardCall::TaskFinish {
                task_id: None,
                result: "hello.txt says hi".to_owned(),
                outcome: None,
                memory: None
            }]
        );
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
        let session_keys = SessionKeys { own: Some("threadId"), root: None };
        let codex = Served { session_keys, ..Served::default() };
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

    /// Codex 0.177.4 names the thread a call is made in and the terminal's own with each call, and
    /// its sub-agents share the parent's server: theirs are refused, each in its answer, and the
    /// parent's before and after go on the same connection (`T-1102`).
    #[test]
    fn a_sub_agents_call_is_refused_and_its_parents_go_on_over_the_same_connection() {
        let call = |id: u64, meta: Value| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"_meta":meta,"name":"inbox_read","arguments":{}}})
        };
        let input: String = [
            call(1, json!({"threadId":"root","sessionId":"root"})),
            call(2, json!({"threadId":"child","sessionId":"root"})),
            call(3, json!({"threadId":"root","sessionId":" root "})),
            // Begun anew in the same terminal (`/new`): both name the new one.
            call(4, json!({"threadId":"new","sessionId":"new"})),
            // A Codex that names one of the two alone cannot say whose call it is.
            call(5, json!({"threadId":"older"})),
            call(6, json!({"threadId":"older","sessionId":""})),
            call(7, json!({"sessionId":"root"})),
        ]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
        let codex = Served {
            session_keys: SessionKeys { own: Some("threadId"), root: Some("sessionId") },
            ..Served::default()
        };
        let (mut seen, mut out) = (Vec::new(), Vec::new());
        serve_as(&mut input.as_bytes(), &mut out, &codex, &mut |_, session| {
            seen.push(session);
            Ok("Nothing new.".to_owned())
        });
        let told = |session: &str| Some(session.to_owned());
        assert_eq!(seen, [told("root"), told("root"), told("new"), told("older"), told("older"), None]);
        let answers: Vec<Value> =
            String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers.len(), 7);
        for answer in &answers {
            let result = &answer["result"];
            assert_eq!(result["isError"], answer["id"] == 2, "{answer}");
            if answer["id"] == 2 {
                assert_eq!(result["_meta"], json!({ "errorCode": CatalogError::BOARD_REFUSED }));
                let text = result["content"][0]["text"].as_str().unwrap();
                assert!(text.contains(cf_harness::session_role::SUB_AGENT_REFUSED), "{text}");
            }
        }
    }

    #[test]
    fn a_coordinator_is_told_a_task_by_role_and_tier_goes_to_its_first_available_member_or_waits() {
        let tools = catalog::tools_for(MemberRole::Chief);
        let task_new = tools.as_array().unwrap().iter().find(|tool| tool["name"] == "task_new").unwrap();
        let told = task_new["description"].as_str().unwrap();
        assert!(told.contains("by `tier` and `role` (defaults to `worker`)"), "{told}");
        assert!(told.contains("to the first available member there, in a stable order"), "{told}");
        assert!(told.contains("Only the user gives a task to a member by name."), "{told}");
        for gone in ["fewest", "instances", "fan-out", "FIFO", "backup"] {
            assert!(!told.contains(gone), "{gone:?} explains the slots: {told}");
        }
        let usage = crate::args::USAGE;
        assert!(!usage.contains("fewest"), "the old rule: {usage}");
        assert!(
            usage.split_whitespace().collect::<Vec<_>>().join(" ").contains("up to 5 independent members"),
            "the role and tier rule is not said: {usage}"
        );
    }

    /// `TEAM-4`, `QM-14` (m-6321): `task assign` says, in the CLI help and in the tools each role is
    /// served, only what the board accepts: by role and tier (its own route when neither is named),
    /// a member named by the user alone; reassigned by its owner (`owner_of`: its giver while that
    /// still coordinates, otherwise the Chief) or the user in line, or under way while its member's
    /// block holds it or its stop was not confirmed. A coordinator's MCP call by role and tier is the
    /// CLI's call; one naming a member, to `task_assign` or `task_new`, is refused and reaches no
    /// board. No backup move is served, nor any of the person's recovery calls, to anyone.
    #[test]
    fn assignment_help_and_calls_say_what_the_board_accepts_on_cli_and_mcp() {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        // A command's help: its own line and the lines continuing it.
        let usage_of = |command: &str| {
            let mut lines = crate::args::USAGE.lines().skip_while(|line| !line.starts_with(&format!("  {command} ")));
            let first = lines.next().unwrap_or_default();
            let rest =
                lines.take_while(|line| line.starts_with(&" ".repeat(38)) || line.starts_with("  cf4 task assign"));
            flat(&std::iter::once(first).chain(rest).collect::<Vec<_>>().join(" "))
        };
        let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let served = |role: MemberRole| -> Vec<Value> {
            let answers =
                talk_as(role, std::slice::from_ref(&list), &mut |call| panic!("a list calls no board: {call:?}"));
            answers[0]["result"]["tools"].as_array().unwrap().clone()
        };
        let tool = |tools: &[Value], name: &str| tools.iter().find(|tool| tool["name"] == name).cloned();
        let said = |tool: &Value| flat(tool["description"].as_str().unwrap());
        // Plain prose, no rest, cooldown, pause, preference or backup, no bare "waiting task", and
        // none of the old wording that tied ownership to the giver alone.
        let promises_nothing_else = |text: &str| {
            assert!(!text.contains(';'), "{text}");
            let lower = text.to_lowercase();
            for old in ["waiting task", "whoever gave it,", "if you gave it", "you only", "backup", "quota or credit"] {
                assert!(!lower.contains(old), "{old:?}: {text}");
            }
            for word in lower.split(|c: char| !c.is_alphanumeric()) {
                assert!(
                    !["rest", "rests", "resting", "cooldown", "paused", "pause", "preference", "preferences"]
                        .contains(&word),
                    "{word:?}: {text}"
                );
            }
        };

        let assign = usage_of("cf4 task assign");
        for says in [
            "cf4 task assign <T-n> [--role <role>] [--tier <tier>]",
            "give a task in the backlog to the first available member of a role and tier (its own route when neither is named)",
            "Only the user names a member.",
            "The task's owner (whoever gave it if still a coordinator, otherwise the Chief) or the user may also reassign it while it is still in line (lined),",
            "or while it is under way (queued, working or waiting) and its member's block holds it (held) or its stop was not confirmed (blocked)",
            "it moves only once its run's end is proven, and its member stays blocked.",
            "A question asked or a rate limit alone never makes a task assignable",
        ] {
            assert!(assign.contains(says), "{says:?}: {assign}");
        }
        promises_nothing_else(&assign);
        for gone in ["cf4 team use-backup", "cf4 team backup"] {
            assert!(!crate::args::USAGE.contains(gone), "{gone}");
        }

        let chief = served(MemberRole::Chief);
        let lead = served(MemberRole::Lead);
        for (role, tools) in [(MemberRole::Chief, &chief), (MemberRole::Lead, &lead)] {
            let assign = tool(tools, "task_assign").unwrap_or_else(|| panic!("{role:?} has no task_assign"));
            let told = said(&assign);
            // A lead owns only what it gave; the Chief also owns what no current lead gave.
            let owner = if role == MemberRole::Chief {
                "As the owner of a task (one you gave, or one no current lead gave), you may also"
            } else {
                "As the owner of a task you gave, you may also"
            };
            for says in [
                "Give a task in the backlog to the first available member of a `role` and `tier`, in a stable order: its own route when neither is named.",
                "Only the user gives a task to a member by name.",
                owner,
                "reassign it while it is still in line (`lined`),",
                "or while it is under way (`queued`, `working` or `waiting`) and its member's block holds it (`held`) or its stop was not confirmed (`blocked`)",
                "A question asked or a rate limit alone never makes a task assignable.",
            ] {
                assert!(told.contains(says), "{role:?} {says:?}: {told}");
            }
            assert_eq!(told.contains("no current lead gave"), role == MemberRole::Chief, "{told}");
            promises_nothing_else(&told);
            let roles = catalog::tools_for(role).as_array().unwrap().iter().find(|t| t["name"] == "task_new").unwrap()
                ["inputSchema"]["properties"]["role"]["enum"]
                .clone();
            assert_eq!(
                assign["inputSchema"],
                json!({
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "The task (T-<n>)" },
                        "role": { "type": "string", "enum": roles, "description": "The role to give it to; its own route's when left out" },
                        "tier": {
                            "type": "string", "enum": ["critical", "complex", "standard", "light"],
                            "description": "The work tier to give it to; its own route's when left out"
                        }
                    },
                    "required": ["task_id"]
                }),
                "{role:?}"
            );
            assert!(assign["inputSchema"]["properties"].get("member").is_none(), "{role:?}");
            let task_new = tool(tools, "task_new").unwrap();
            assert!(task_new["inputSchema"]["properties"].get("to").is_none(), "{role:?}: {task_new}");
            let whole = assign.to_string();
            assert!(!whole.contains("cf4 ") && !whole.contains("--"), "{role:?}: {whole}");
        }

        // By role and tier, served to a coordinator as the same call the CLI makes ...
        let by_slot = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_assign","arguments":{"task_id":"T-9","role":"reviewer","tier":"complex"}}});
        let own_route = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_assign","arguments":{"task_id":"T-9"}}});
        let cli = |line: &[&str]| match crate::args::parse(
            &line.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>(),
            std::path::Path::new("/work/demo"),
        )
        .unwrap()
        .command
        {
            crate::args::Command::Call(call) => call,
            other => panic!("{other:?}"),
        };
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let mut seen = Vec::new();
            let answers = talk_as(role, &[by_slot.clone(), own_route.clone()], &mut |call| {
                seen.push(call);
                Ok("done".to_owned())
            });
            assert!(answers.iter().all(|answer| answer["result"]["isError"] == false), "{role:?}: {answers:?}");
            assert_eq!(
                seen,
                vec![
                    cli(&["task", "assign", "T-9", "--role", "reviewer", "--tier", "complex"]),
                    cli(&["task", "assign", "T-9"]),
                ],
                "{role:?}"
            );
            assert_eq!(
                seen[0],
                BoardCall::TaskAssign {
                    task_id: "T-9".to_owned(),
                    member: None,
                    role: Some(MemberRole::Reviewer),
                    tier: Some(cf_proto::Tier::Complex),
                }
            );
        }

        // ... a member named, or a backup asked for, by an agent reaches no board, whatever else
        // the call says: it is never sent on by role and tier instead.
        let refused_calls = [
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task_assign","arguments":{"task_id":"T-9","member":"w4"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"task_assign","arguments":{"task_id":"T-9","member":"w4","role":"worker"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"t","brief":"b","to":"w4"}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"t","brief":"b","to":"w4","tier":"light"}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"team_use_backup","arguments":{"name":"w3","now":true}}}),
        ];
        for role in [MemberRole::Chief, MemberRole::Lead] {
            let mut asked = 0;
            let answers = talk_as(role, &refused_calls, &mut |_| {
                asked += 1;
                Ok("done".to_owned())
            });
            assert_eq!(asked, 0, "{role:?}: {answers:?}");
            for answer in &answers[..4] {
                assert_eq!(answer["result"]["isError"], true, "{role:?}: {answer}");
                assert_eq!(answer["result"]["_meta"]["errorCode"], CatalogError::INVALID_ARGUMENT, "{answer}");
                let text = answer["result"]["content"][0]["text"].as_str().unwrap();
                assert!(
                    text.contains("only the user gives a task to a member by name")
                        && text.contains("Nothing was done."),
                    "{text}"
                );
            }
            assert_eq!(answers[4]["result"]["_meta"]["errorCode"], CatalogError::UNKNOWN_TOOL, "{role:?}");
        }
        // ... and to no other role: task_assign is not listed, and a call reaches no board.
        for role in std::iter::once(MemberRole::Counsel).chain(MemberRole::TAKING.iter().copied()) {
            let tools = served(role);
            assert!(tool(&tools, "task_assign").is_none(), "{role:?}");
            let mut asked = 0;
            let answers = talk_as(role, &[by_slot.clone(), refused_calls[0].clone()], &mut |_| {
                asked += 1;
                Ok("done".to_owned())
            });
            assert!(answers.iter().all(|answer| answer["result"]["isError"] == true), "{role:?}: {answers:?}");
            assert_eq!(asked, 0, "{role:?}");
        }
        // No role is served a backup move, nor any of the person's recovery calls (Try again, Verify
        // access, Schedule retry, cancel, Retry all, Switch, Change).
        let all_roles =
            [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel].into_iter().chain(MemberRole::TAKING);
        for role in all_roles {
            for listed in catalog::tool_names_for_capabilities(role, true, true) {
                for gone in ["backup", "retry", "verify", "switch", "team_"] {
                    assert!(!listed.contains(gone), "{role:?}: {listed}");
                }
            }
        }
    }

    /// `QM-05`..`QM-07`, `QM-10`, m-6485: every recovery call that carries its block's key, and Retry
    /// all, is the person's on the command line alone. No team member's MCP server offers one, and
    /// a call by any of their names reaches no board.
    #[test]
    fn the_persons_recovery_calls_are_served_to_no_team_member() {
        let names = [
            "team_retry",
            "member_retry",
            "team_verify_access",
            "team_retry_schedule",
            "team_retry_cancel",
            "project_retry_all",
        ];
        let calls: Vec<Value> = names
            .iter()
            .enumerate()
            .map(|(id, name)| {
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":{"name":"w1","key":{"incident":7,"version":3}}}})
            })
            .collect();
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel].into_iter().chain(MemberRole::TAKING) {
            let mut asked = 0;
            let answers = talk_as(role, &calls, &mut |_| {
                asked += 1;
                Ok("done".to_owned())
            });
            assert_eq!(asked, 0, "{role:?}");
            for answer in &answers {
                assert_eq!(answer["result"]["_meta"]["errorCode"], CatalogError::UNKNOWN_TOOL, "{role:?}: {answer}");
            }
        }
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
                "task_edit",
                "task_show",
                "task_accept",
                "task_rework",
                "task_check",
                "task_cancel",
                "answer",
                "ask",
                "say",
                "memory_search",
                "memory_save",
                "memory_withdraw",
                "spec_list",
                "spec_get",
                "spec_create",
                "spec_update",
                "spec_pause",
                "spec_resume",
                "spec_status",
                "spec_accept",
                "spec_link_task",
                "spec_unlink_task",
                "spec_link_memory",
                "spec_unlink_memory",
                "spec_export",
            ]
        );
        // The Chief holds no task: it is not offered a way to finish one.
        assert_eq!(chief[1]["result"]["isError"], true);
        assert_eq!(chief[2]["result"]["isError"], false);
        assert_eq!(seen, vec![BoardCall::TaskAccept { task_id: "T-1".to_owned(), outcome: None }]);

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
                "task_edit",
                "task_show",
                "task_finish",
                "task_accept",
                "task_rework",
                "task_cancel",
                "answer",
                "ask",
                "say",
                "memory_search",
                "memory_save",
                "memory_withdraw",
                "spec_list",
                "spec_get",
                "spec_create",
                "spec_update",
                "spec_pause",
                "spec_resume",
                "spec_status",
                "spec_accept",
                "spec_link_task",
                "spec_unlink_task",
                "spec_link_memory",
                "spec_unlink_memory",
                "spec_export",
            ]
        );
        assert_eq!(lead[1]["result"]["isError"], true);
        assert_eq!(
            called,
            vec![BoardCall::TaskFinish { task_id: None, result: "x".to_owned(), outcome: None, memory: None }]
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
                BoardCall::TaskFinish {
                    task_id: Some("T-1".to_owned()),
                    result: "fixed".to_owned(),
                    outcome: None,
                    memory: None
                }
            ]
        );
    }

    /// `BC-04`: a [`Board`] is told the client's handshake once each, in order, and only once
    /// its answer is out: `Initialize` after the first well-formed `initialize` is answered;
    /// `Initialized` on `notifications/initialized` after it, or after the first list answered
    /// after it. Nothing on a bare start, a ping, a line that is no request, a message out of
    /// order, or an answer not written. A call it refuses is answered so, neither read nor made;
    /// with no role, no tools are offered and no call goes.
    #[test]
    fn the_handshake_is_told_once_each_in_order_once_answered() {
        use std::cell::RefCell;
        use std::rc::Rc;

        /// What the board was told, with how many answers were out by then.
        #[derive(Default)]
        struct Told {
            answers: usize,
            seen: Vec<(Handshake, usize)>,
            calls: Vec<BoardCall>,
            refuse: bool,
        }
        struct Recording(Rc<RefCell<Told>>);
        impl Board for Recording {
            fn call(&mut self, request: ToolCall, _: Option<String>) -> Result<ToolOutput, CatalogError> {
                self.0.borrow_mut().calls.push(request.call);
                Ok("done".to_owned().into())
            }
            fn handshake(&mut self, reached: Handshake) {
                let mut told = self.0.borrow_mut();
                let answers = told.answers;
                told.seen.push((reached, answers));
                // Once initialized, as a member's line is Ready, it takes calls.
                if reached == Handshake::Initialized {
                    told.refuse = false;
                }
            }
            fn refuses(&mut self) -> Option<CatalogError> {
                self.0.borrow().refuse.then(|| CatalogError::new(CatalogError::LINK_NOT_READY, "not ready"))
            }
        }
        /// Where the output fails: never, or on the n-th answer's write, or on its flush once
        /// it is written.
        #[derive(Clone, Copy)]
        enum Fails {
            Never,
            Write(usize),
            Flush(usize),
        }
        /// Keeps what is written, counting the answers, and fails as told.
        struct Out(Rc<RefCell<Told>>, Fails, Vec<u8>);
        impl Write for Out {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let mut told = self.0.borrow_mut();
                if matches!(self.1, Fails::Write(n) if n == told.answers) {
                    return Err(std::io::Error::other("closed"));
                }
                if bytes.ends_with(b"\n") {
                    told.answers += 1;
                }
                self.2.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                match self.1 {
                    Fails::Flush(n) if n + 1 == self.0.borrow().answers => Err(std::io::Error::other("closed")),
                    _ => Ok(()),
                }
            }
        }
        let run_out = |lines: &[Value], role: Option<MemberRole>, fails: Fails| {
            let told = Rc::new(RefCell::new(Told { refuse: true, ..Told::default() }));
            let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
            let mut out = Out(Rc::clone(&told), fails, Vec::new());
            serve_board(
                &mut input.as_bytes(),
                &mut out,
                role,
                SessionKeys::default(),
                &mut Recording(Rc::clone(&told)),
            );
            let written = std::mem::take(&mut out.2);
            drop(out);
            let answers: Vec<Value> =
                String::from_utf8(written).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            (Rc::try_unwrap(told).ok().unwrap().into_inner(), answers)
        };
        let run = |lines: &[Value], role: Option<MemberRole>, fails: Fails| run_out(lines, role, fails).0;
        let initialize =
            |id: i64| json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
        let initialized = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        let list = |id: i64| json!({"jsonrpc":"2.0","id":id,"method":"tools/list"});
        let inbox = |id: i64| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}});
        let worker = Some(MemberRole::Worker);

        // In order, each once, each after its answer; a call refused before, made after.
        let told = run(
            &[
                inbox(1),
                initialize(2),
                inbox(3),
                initialized.clone(),
                initialized.clone(),
                list(4),
                initialize(5),
                inbox(6),
            ],
            worker,
            Fails::Never,
        );
        assert_eq!(told.seen, [(Handshake::Initialize, 2), (Handshake::Initialized, 3)]);
        assert_eq!(told.calls, [BoardCall::Inbox]);
        // The first list after `initialize` answers for the notification.
        let told = run(&[initialize(1), list(2), initialized.clone(), list(3)], worker, Fails::Never);
        assert_eq!(told.seen, [(Handshake::Initialize, 1), (Handshake::Initialized, 2)]);
        // Minimal params, as MCP has them, prove each step as no params do.
        let with_params = |method: &str, params: Value| json!({"jsonrpc":"2.0","method":method,"params":params});
        let told = run(
            &[
                json!({"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
                with_params("notifications/initialized", json!({})),
            ],
            worker,
            Fails::Never,
        );
        assert_eq!(told.seen, [(Handshake::Initialize, 1), (Handshake::Initialized, 1)]);
        for params in [json!({}), json!({"cursor":"next"}), json!({"_meta":{}})] {
            let mut listed = with_params("tools/list", params.clone());
            listed["id"] = json!(2);
            let told = run(&[initialize(1), listed], worker, Fails::Never);
            assert_eq!(told.seen, [(Handshake::Initialize, 1), (Handshake::Initialized, 2)], "{params}");
        }

        // Nothing for a bare start, a ping, what is no request, or out of order.
        let told = run(
            &[
                initialized.clone(),
                list(1),
                json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
                json!({"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}),
                json!({"jsonrpc":"2.0","id":4,"method":"initialize","params":{"protocolVersion":7}}),
                json!({"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"1.0","id":5,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","id":null,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!([initialize(6)]),
                initialized.clone(),
            ],
            worker,
            Fails::Never,
        );
        assert_eq!(told.seen, []);
        assert_eq!(told.answers, 7, "each request is still answered");

        // Nor for an `initialize` whose version is blank, or whose params are not an object:
        // each is answered as before, with the version this server speaks.
        let (told, answers) = run_out(
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":""}}),
                json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":" \t "}}),
                json!({"jsonrpc":"2.0","id":3,"method":"initialize","params":["2025-06-18"]}),
                json!({"jsonrpc":"2.0","id":4,"method":"initialize","params":false}),
                initialized.clone(),
                list(5),
            ],
            worker,
            Fails::Never,
        );
        assert_eq!(told.seen, []);
        for answer in &answers[..4] {
            assert_eq!(answer["result"]["protocolVersion"], PROTOCOL, "{answer}");
        }

        // After a good `initialize`, a notification or a list whose params are not an object, or
        // whose cursor is no string, readies nothing: each list is answered as before, and a call
        // is refused until a later one that is good.
        let mut malformed = Vec::new();
        for params in [json!(false), json!(null), json!([]), json!("x"), json!(1)] {
            malformed.push(with_params("notifications/initialized", params.clone()));
            let mut listed = with_params("tools/list", params);
            listed["id"] = json!(10 + malformed.len());
            malformed.push(listed);
        }
        let mut paged = with_params("tools/list", json!({"cursor":5}));
        paged["id"] = json!(30);
        malformed.push(paged);
        let mut lines = vec![initialize(1)];
        lines.extend(malformed);
        lines.extend([inbox(40), initialized.clone(), inbox(41)]);
        let (told, answers) = run_out(&lines, worker, Fails::Never);
        assert_eq!(told.seen, [(Handshake::Initialize, 1), (Handshake::Initialized, 8)]);
        assert_eq!(told.calls, [BoardCall::Inbox], "only the call after the good notification goes");
        let listed: Vec<&Value> = answers.iter().filter(|answer| answer["result"]["tools"].is_array()).collect();
        assert_eq!(listed.len(), 6, "each list is answered: {answers:?}");
        for answer in listed {
            assert_eq!(answer["result"]["tools"], catalog::tools_for(MemberRole::Worker));
        }
        let refused = answers.iter().find(|answer| answer["id"] == 40).unwrap();
        assert_eq!(refused["result"]["_meta"]["errorCode"], CatalogError::LINK_NOT_READY);
        // And the same for the list: a good one after the bad ones readies.
        let mut lines = vec![initialize(1), with_params("tools/list", json!(false)), list(3)];
        lines[1]["id"] = json!(2);
        assert_eq!(run(&lines, worker, Fails::Never).seen, [(Handshake::Initialize, 1), (Handshake::Initialized, 3)]);

        // An answer that could not be written, or not flushed, proves nothing.
        for fails in [Fails::Write(0), Fails::Flush(0)] {
            assert_eq!(run(&[initialize(1), initialized.clone(), list(2)], worker, fails).seen, []);
        }
        for fails in [Fails::Write(1), Fails::Flush(1)] {
            assert_eq!(
                run(&[initialize(1), list(2), initialized.clone()], worker, fails).seen,
                [(Handshake::Initialize, 1)]
            );
        }

        // With no role: `inbox_read` alone, as every role has it, and a call that is not refused
        // still does not go.
        let told = run(&[initialize(1), initialized.clone(), list(2), inbox(3)], None, Fails::Never);
        assert!(told.calls.is_empty());
        let input: String = [list(1), inbox(2)].iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        struct Open;
        impl Board for Open {
            fn call(&mut self, _: ToolCall, _: Option<String>) -> Result<ToolOutput, CatalogError> {
                panic!("no call goes with no role")
            }
        }
        serve_board(&mut input.as_bytes(), &mut out, None, SessionKeys::default(), &mut Open);
        let answers: Vec<Value> =
            String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers[0]["result"]["tools"], json!([catalog::inbox_read_tool()]));
        for role in MemberRole::ALL {
            assert_eq!(catalog::tools_for(role)[0], catalog::inbox_read_tool(), "{role:?}");
        }
        assert_eq!(answers[1]["result"]["_meta"]["errorCode"], CatalogError::MEMBER_CONTEXT_MISSING);
    }

    /// What a host or a connection may carry that no tool error may show.
    const SECRETS: &[&str] = &["rg-SECRET", "/Users/someone", "s-SECRET", "board.db", "os error"];

    /// `BC-01`: a board call's failure reaches MCP with its code. A genuine board refusal keeps
    /// the board's words and gives its host code (allowlisted); a route, transport, store or
    /// unknown failure gives its own code and fixed words, and nothing of what the host or the
    /// connection said. A bad call is the catalog's error, as before.
    #[test]
    fn mcp_errors_keep_codes() {
        use crate::{CallError, TransportKind};

        let secret = "grant rg-SECRET of /Users/someone/.consensflow4/board.db, session s-SECRET";
        let store = cf_engine::BoardError::Ledger(cf_ledger::LedgerError::Io(std::io::Error::other(
            "/Users/someone/.consensflow4/board.db: disk I/O error",
        )));
        let io = cf_host::ClientError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "connect /Users/someone/.consensflow4/host.sock (os error 61)",
        ));
        let mut failures = vec![
            // (what the board call gives, its errorCode, its hostCode, a word of what it says)
            (
                CallError::from_host("refused", "this team member holds no such task".to_owned()),
                "BOARD_REFUSED",
                Some("refused"),
                "holds no such task",
            ),
            (
                CallError::from_host("not-found", "no task T-9 on this board".to_owned()),
                "BOARD_REFUSED",
                Some("not-found"),
                "no task T-9",
            ),
            (
                CallError::from_host("slot-taken", "the worker slot is full".to_owned()),
                "BOARD_REFUSED",
                Some("slot-taken"),
                "slot is full",
            ),
            (
                CallError::from_host("not-allowed", "only the person may ask it".to_owned()),
                "BOARD_REFUSED",
                Some("not-allowed"),
                "only the person",
            ),
            (CallError::from_host("grant-invalid", secret.to_owned()), "GRANT_INVALID", None, "current one"),
            (
                CallError::from_host("member-context-missing", secret.to_owned()),
                "MEMBER_CONTEXT_MISSING",
                None,
                "no team member's pass",
            ),
            (CallError::from_host("scope-mismatch", secret.to_owned()), "SCOPE_MISMATCH", None, "task or role"),
            (CallError::from_host("pane-gone", secret.to_owned()), "PANE_GONE", None, "has ended"),
            (CallError::from_host("peer-unverified", secret.to_owned()), "PEER_UNVERIFIED", None, "could not confirm"),
            (
                CallError::from_host("connection-replaced", secret.to_owned()),
                "CONNECTION_REPLACED",
                None,
                "newer board connection",
            ),
            (CallError::from_host("link-not-ready", secret.to_owned()), "LINK_NOT_READY", None, "not ready yet"),
            (CallError::from_host(store.code(), store.to_string()), "BOARD_FAILED", None, "records"),
            (
                CallError::from_host("board-failed", "task 7 panicked at board/tasks.rs:42".to_owned()),
                "BOARD_FAILED",
                None,
                "is not known",
            ),
            (CallError::from_host("no-board", secret.to_owned()), "NO_BOARD", None, "runs no board"),
            (CallError::from_host("teapot", secret.to_owned()), "BOARD_FAILED", None, "does not know"),
            (CallError::from_host("", secret.to_owned()), "BOARD_FAILED", None, "does not know"),
            (CallError::from_host("REFUSED", secret.to_owned()), "BOARD_FAILED", None, "does not know"),
            (CallError::no_answer(&io, ""), "HOST_UNAVAILABLE", None, "connection to the host failed"),
            (CallError::no_answer(&cf_host::ClientError::Closed, ""), "HOST_CLOSED", None, "host connection closed"),
            (
                CallError::no_answer(&cf_host::ClientError::Timeout(std::time::Duration::from_secs(30)), ""),
                "HOST_TIMEOUT",
                None,
                "timed out",
            ),
            (
                CallError::transport(TransportKind::Unsupported, "this host does not take revised drafts"),
                "HOST_UNSUPPORTED",
                None,
                "revised drafts",
            ),
        ]
        .into_iter();
        let mut lines = Vec::new();
        let count = failures.len();
        for id in 0..count {
            lines.push(
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}),
            );
        }
        // A bad call: the catalog's error, the board never asked.
        lines.push(json!({"jsonrpc":"2.0","id":count,"method":"tools/call","params":{"name":"ask","arguments":{}}}));
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut expected = Vec::new();
        let mut out = Vec::new();
        let served = Served::default();
        serve_typed(&mut input.as_bytes(), &mut out, &served, &mut |_, _| {
            let (failed, code, host_code, says) = failures.next().unwrap();
            expected.push((code, host_code, says));
            Err(failed.tool_error())
        });
        let written = String::from_utf8(out).unwrap();
        for secret in SECRETS {
            assert!(!written.contains(secret), "{secret} shown: {written}");
        }
        let answers: Vec<Value> = written.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(answers.len(), count + 1);
        assert_eq!(expected.len(), count, "the bad call never reached the board");
        for (answer, (code, host_code, says)) in answers.iter().zip(&expected) {
            let result = &answer["result"];
            assert_eq!(result["isError"], true, "{answer}");
            assert_eq!(result["_meta"]["errorCode"], *code, "{answer}");
            match host_code {
                Some(host_code) => assert_eq!(result["_meta"]["hostCode"], *host_code, "{answer}"),
                None => assert!(result["_meta"].get("hostCode").is_none(), "{answer}"),
            }
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(text.starts_with(&format!("[{code}] ")) && text.contains(says), "{text}");
        }
        let bad = &answers[count]["result"];
        assert_eq!(bad["_meta"], json!({ "errorCode": CatalogError::MISSING_ARGUMENT }));
        assert_eq!(bad["content"][0]["text"], "[MISSING_ARGUMENT] ask needs question");

        // The plain server's refusal is as it was: BOARD_REFUSED, its words, no host code.
        let answers = talk(&lines[..1], &mut |_| Err("this team member holds no such task".to_owned()));
        assert_eq!(answers[0]["result"]["_meta"], json!({ "errorCode": CatalogError::BOARD_REFUSED }));
        assert_eq!(answers[0]["result"]["content"][0]["text"], "[BOARD_REFUSED] this team member holds no such task");
    }

    /// `QM-15`, `QM-14`, `QM-A19`: over MCP a coordinator is given the very words the command line
    /// gives it for the same reply, read off the wire as a host sends it (`render::reply_for_call`,
    /// as `cf4 mcp` and a member's own server make them): `task_assign` by role and tier, moved and
    /// its old member still blocked; `task_assign` whose stop was not confirmed, as blocked and still
    /// with its member; `board_show` with a blocked member, its next retry and a held task. None is
    /// a tool error, nor names `cf4`, a provider's words, a key or the person's commands. A host's
    /// refusal of a `task_assign` is one, with its words (`BOARD_REFUSED`), and says no move.
    #[test]
    fn an_assign_and_the_board_over_mcp_say_what_the_command_line_says() {
        use cf_engine::text::Channel;
        use cf_proto::BoardReply;

        let member = |name: &str, extra: Value| {
            let mut member = json!({
                "name": name, "role": "worker", "tier": "standard", "harness": "pi", "model": null, "args": [],
                "paneId": null, "running": true, "status": null, "unread": 0, "held": null, "stopped": false,
                "availability": {"state": "available"}
            });
            member.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            member
        };
        let reply = |wire: Value| serde_json::from_value::<BoardReply>(wire).unwrap();
        let task = |assignee: &str, coverage: Value| {
            reply(json!({
                "reply": "task",
                "task": {
                    "id": "T-9", "title": "Fix", "state": "queued", "assignee": assignee, "result": null,
                    "changedAtMs": 0, "checked": null, "routed": null,
                    "refusal": {"member": "w3", "heading": "On hold", "atMs": 1_797_343_320_000_u64, "coverage": coverage}
                }
            }))
        };
        let moved = task("w4", json!({"state": "moved", "to": "w4", "by": "chief"}));
        let blocked = task("w3", json!({"state": "blocked", "to": "w4"}));
        // A host never sends an agent the person's actions or limit; were it to, nothing of them is said.
        let board = reply(json!({
            "reply": "board",
            "board": {
                "project": {"slug": "demo", "name": "Demo", "dir": "/work/demo", "paused": false},
                "members": [
                    member("w3", json!({"availability": {
                        "state": "blocked", "kind": "usage", "key": {"incident": 7, "version": 3}, "task": "T-9",
                        "sinceMs": 1_797_343_320_000_u64, "retryAtMs": 1_797_350_400_000_u64,
                        "actions": ["tryAgain", "scheduleRetry"]
                    }, "limit": {"kind": "usage", "heading": "quota exceeded for key sk-SECRET", "task": "T-9"}})),
                    member("w4", json!({}))
                ],
                "tasks": [{
                    "id": "T-9", "title": "Fix", "state": "queued", "assignee": "w3", "result": null,
                    "changedAtMs": 0, "checked": null, "routed": null,
                    "refusal": {"member": "w3", "heading": "On hold", "atMs": 1_797_343_320_000_u64,
                                "coverage": {"state": "held"}}
                }],
                "unreadForYou": 0, "change": 0
            }
        }));
        let assign = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_assign","arguments":{"task_id":"T-9","role":"worker","tier":"standard"}}});
        let lines = [
            assign.clone(),
            assign.clone(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"board_show","arguments":{}}}),
            assign,
        ];
        let replies = [&moved, &blocked, &board];
        let mut calls = Vec::new();
        let answers = talk_as(MemberRole::Chief, &lines, &mut |call| {
            // The fourth: the host refuses it, as it does a task whose run's end is not proven.
            let Some(reply) = replies.get(calls.len()).map(|reply| (*reply).clone()) else {
                calls.push(call);
                return Err("its run's end is not proven".to_owned());
            };
            let text = crate::render::reply_for_call(Channel::Mcp, Some(MemberRole::Chief), &call, &reply);
            calls.push(call);
            if crate::not_done(&reply) {
                Err(text)
            } else {
                Ok(text)
            }
        });
        assert_eq!(answers.len(), 4, "{answers:?}");
        let said: Vec<String> = calls
            .iter()
            .zip(replies)
            .map(|(call, reply)| crate::render::reply_for_call(Channel::Mcp, Some(MemberRole::Chief), call, reply))
            .collect();
        for (answer, rendered) in answers.iter().zip(&said).take(3) {
            assert_eq!(answer["result"]["isError"], false, "{answer}");
            assert_eq!(answer["result"]["content"][0]["text"], rendered.as_str(), "{answer}");
            for unsaid in ["cf4 ", "sk-SECRET", "quota exceeded", "--incident", "backup", "rests"] {
                assert!(!rendered.contains(unsaid), "{unsaid}: {rendered}");
            }
        }
        assert!(said[0].starts_with("T-9  queued  w4  Fix  (moved from @w3 · moved by @chief)\n"), "{}", said[0]);
        assert!(said[0].contains("@w3 stays blocked until the user retries it"), "{}", said[0]);
        assert!(
            said[1].contains("Move of T-9 to @w4 blocked: its terminal did not confirm its stop")
                && !said[1].contains("moved to"),
            "{}",
            said[1]
        );
        assert!(
            said[2].contains("  w3  standard worker  blocked: usage limit · holds T-9 · retry ")
                && said[2].contains("T-9 · on hold with @w3 (@w3 is blocked)")
                && said[2].contains("  w4  standard worker  available\n")
                && !said[2].contains("  pi  "),
            "{}",
            said[2]
        );
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls[3],
            cf_proto::BoardCall::TaskAssign {
                task_id: "T-9".to_owned(),
                member: None,
                role: Some(MemberRole::Worker),
                tier: Some(cf_proto::Tier::Standard),
            }
        );
        let refused = &answers[3]["result"];
        assert_eq!(refused["isError"], true, "{refused}");
        assert_eq!(refused["_meta"], json!({ "errorCode": CatalogError::BOARD_REFUSED }), "{refused}");
        assert_eq!(refused["content"][0]["text"], "[BOARD_REFUSED] its run's end is not proven", "{refused}");
    }

    /// `QM-02`, `QM-13` (m-6321): a note to a blocked member is a note: its reply says it was sent,
    /// and never that a retry was taken or scheduled, over MCP as on the command line.
    #[test]
    fn mcp_say_to_a_blocked_member_never_says_a_retry() {
        use cf_engine::text::Channel;
        use cf_proto::BoardReply;

        let sent: BoardReply = serde_json::from_value(json!({
            "reply": "message",
            "message": {
                "id": "m-9", "from": "chief", "to": "w1", "kind": "note",
                "body": "Retry please", "taskId": "T-7", "createdAtMs": 1_000, "read": false
            }
        }))
        .unwrap();
        // Retry feedback from a message is no field of protocol 27: were a host to send it, nothing of it is kept.
        let older: BoardReply = serde_json::from_value(json!({
            "reply": "message",
            "message": {"id": "m-9", "from": "chief", "to": "w1", "kind": "note", "body": "Retry please",
                        "taskId": "T-7", "createdAtMs": 1_000, "read": false},
            "held_retry": { "state": "taken" }
        }))
        .unwrap();
        assert_eq!(older, sent);
        let lines = [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"say","arguments":{"to":"w1","task_id":"T-7","body":"Retry please"}}}),
        ];
        let answers = talk_as(MemberRole::Chief, &lines, &mut |call| {
            Ok(crate::render::reply_for_call(Channel::Mcp, Some(MemberRole::Chief), &call, &sent))
        });
        let text = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, "m-9 is sent to w1.\n");
        let cli = crate::render::reply_for_call(
            Channel::Cli,
            Some(MemberRole::Chief),
            &cf_proto::BoardCall::Say {
                to: "w1".to_owned(),
                body: "Retry please".to_owned(),
                task_id: Some("T-7".to_owned()),
            },
            &sent,
        );
        assert_eq!(cli, text);
        assert!(!text.to_lowercase().contains("retry"), "{text}");
    }

    #[test]
    fn t1506_b5_mcp_jsonrpc_w2b_validation_errors_never_echo_canaries() {
        let canaries = ["PRIVATE_KEY_CANARY", "SECRET_KEY", "VALUE_CANARY"];
        let lines = [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"history":{"PRIVATE_KEY_CANARY":"VALUE_CANARY"}}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"limit":["VALUE_CANARY"]}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"t","brief":"b","checks":{"SECRET_KEY":"VALUE_CANARY"}}}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"t","brief":"b","blind":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"task_edit","arguments":{"task_id":"T-1","checks":{"SECRET_KEY":"VALUE_CANARY"}}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"memory_search","arguments":{"id":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"memory_search","arguments":{"task_id":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"memory_save","arguments":{"kind":"finding","topic":"risk","supersedes":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"memory_save","arguments":{"kind":"finding","topic":"risk","task_id":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"t","brief":"b","checks":["VALUE_CANARY"]}}}),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"task_edit","arguments":{"task_id":"T-1","checks":["VALUE_CANARY"]}}}),
            json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"memory_withdraw","arguments":{"handle":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"memory_withdraw","arguments":{"handle":"M-1","PRIVATE_KEY_CANARY":"VALUE_CANARY"}}}),
            json!({"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"memory_withdraw","arguments":["VALUE_CANARY"]}}),
            json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"memory_withdraw","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"task_check","arguments":{"task_id":"T-1","what":"ok","memory":{"kind":"finding","topic":"risk","supersedes":"VALUE_CANARY"}}}}),
        ];
        let answers = talk_as(MemberRole::Chief, &lines, &mut |call| {
            panic!("invalid W2B MCP call should fail before reaching board: {call:?}");
        });
        assert_eq!(answers.len(), lines.len());
        for (idx, answer) in answers.iter().enumerate() {
            assert_eq!(answer["result"]["isError"], json!(true), "call {idx} must return MCP tool error");
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            for canary in canaries {
                assert!(!text.contains(canary), "MCP error {idx} leaked canary {canary:?}: {text}");
            }
        }

        // Counsel MCP server hides and refuses `memory_withdraw` locally before reaching the board.
        let counsel_answers = talk_as(
            MemberRole::Counsel,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_withdraw","arguments":{"handle":"M-1"}}}),
            ],
            &mut |call| panic!("Counsel memory_withdraw must fail before reaching board: {call:?}"),
        );
        let counsel_names: Vec<&str> = counsel_answers[0]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(!counsel_names.contains(&"memory_withdraw"), "Counsel must hide memory_withdraw: {counsel_names:?}");
        assert_eq!(counsel_answers[1]["result"]["isError"], json!(true));
        assert_eq!(counsel_answers[1]["result"]["_meta"]["errorCode"], json!("UNKNOWN_TOOL"));

        // Explicit `memory.supersedes: null` and misplaced top-level `supersedes` on BOTH
        // `task_finish` and `task_check` MUST fail before reaching the board (0 calls) with zero echo.
        let finish_rejected = talk_as(
            MemberRole::Worker,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"done","memory":{"kind":"finding","topic":"risk","supersedes":null}}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"done","supersedes":"M-1","memory":{"kind":"finding","topic":"risk"}}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_finish","arguments":{"result":"done","supersedes":"VALUE_CANARY"}}}),
            ],
            &mut |call| panic!("invalid task_finish supersedes must fail before reaching board: {call:?}"),
        );
        for ans in &finish_rejected {
            assert_eq!(ans["result"]["isError"], json!(true), "{ans}");
            assert_eq!(ans["result"]["_meta"]["errorCode"], json!("INVALID_ARGUMENT"), "{ans}");
            assert!(!ans.to_string().contains("VALUE_CANARY"), "{ans}");
        }
        let check_rejected = talk_as(
            MemberRole::Chief,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"task_check","arguments":{"task_id":"T-1","what":"ok","memory":{"kind":"finding","topic":"risk","supersedes":null}}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_check","arguments":{"task_id":"T-1","what":"ok","supersedes":"M-1","memory":{"kind":"finding","topic":"risk"}}}}),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_check","arguments":{"task_id":"T-1","what":"ok","supersedes":"VALUE_CANARY"}}}),
            ],
            &mut |call| panic!("invalid task_check supersedes must fail before reaching board: {call:?}"),
        );
        for ans in &check_rejected {
            assert_eq!(ans["result"]["isError"], json!(true), "{ans}");
            assert_eq!(ans["result"]["_meta"]["errorCode"], json!("INVALID_ARGUMENT"), "{ans}");
            assert!(!ans.to_string().contains("VALUE_CANARY"), "{ans}");
        }
    }

    #[test]
    fn browser_tool_is_only_served_when_enabled_and_never_to_counsel() {
        let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let inspect = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"browser","arguments":{"action":"inspect"}}});
        let diag = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser","arguments":{"action":"diagnose","diagnosticKind":"internalTraceMetrics"}}});
        let run = |role: MemberRole, browser_use: bool, reqs: &[Value]| -> (Vec<Value>, Vec<BoardCall>) {
            let input: String = reqs.iter().map(|line| format!("{line}\n")).collect();
            let mut out = Vec::new();
            let mut seen = Vec::new();
            let served = Served { role, browser_use, ..Served::default() };
            serve_typed(&mut input.as_bytes(), &mut out, &served, &mut |request, _| {
                seen.push(request.call);
                Ok("ok".to_owned().into())
            });
            let answers =
                String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            (answers, seen)
        };
        let tool_names = |answer: &Value| -> Vec<String> {
            answer["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned())
                .collect()
        };

        // Native / default (`browser_use: false`): hidden & refused locally before board call.
        for role in [MemberRole::Chief, MemberRole::Worker, MemberRole::Counsel] {
            let (answers, seen) = run(role, false, &[list.clone(), inspect.clone()]);
            assert!(!tool_names(&answers[0]).contains(&"browser".to_owned()), "{role:?}");
            assert_eq!(answers[1]["result"]["isError"], true, "{role:?}");
            assert_eq!(answers[1]["result"]["_meta"]["errorCode"], CatalogError::UNKNOWN_TOOL, "{role:?}");
            assert!(seen.is_empty(), "{role:?}");
        }

        // Counsel with `browser_use: true`: STILL hidden & refused locally before board call.
        let (answers, seen) = run(MemberRole::Counsel, true, &[list.clone(), inspect.clone()]);
        assert!(!tool_names(&answers[0]).contains(&"browser".to_owned()));
        assert_eq!(answers[1]["result"]["isError"], true);
        assert_eq!(answers[1]["result"]["_meta"]["errorCode"], CatalogError::UNKNOWN_TOOL);
        assert!(seen.is_empty());

        // Non-Counsel with `browser_use: true`: strictly ONE `browser` tool and both calls decode.
        for role in [MemberRole::Chief, MemberRole::Worker] {
            let (answers, seen) = run(role, true, &[list.clone(), inspect.clone(), diag.clone()]);
            let names = tool_names(&answers[0]);
            let browser_count = names.iter().filter(|n| n.contains("browser") || n.contains("devtools")).count();
            assert_eq!(browser_count, 1, "{role:?}: {names:?}");
            assert!(names.contains(&"browser".to_owned()), "{role:?}");
            assert_eq!(answers[1]["result"]["isError"], false, "{role:?}");
            assert_eq!(answers[2]["result"]["isError"], false, "{role:?}");
            assert_eq!(
                seen,
                vec![
                    BoardCall::BrowserRun {
                        target: cf_proto::BrowserTarget::Isolated,
                        action: cf_proto::BrowserAction::Inspect,
                    },
                    BoardCall::BrowserDiagnose {
                        target: cf_proto::BrowserTarget::Isolated,
                        kind: cf_proto::BrowserDiagnosticKind::InternalTraceMetrics,
                        url: None,
                    },
                ],
                "{role:?}"
            );
        }
    }

    /// `T-1929` §3.4: a reply carrying an image is answered with its words, then MCP's own image
    /// block holding the PNG; the words never hold its bytes. A reply with none is its words
    /// alone, as ever.
    #[test]
    fn an_image_goes_as_its_own_block_beside_the_words_never_as_text() {
        const DATA: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
        let call = |id: i64, op: &str, extra: Value| {
            let mut arguments = json!({ "op": op });
            arguments.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"desktop","arguments":arguments}})
        };
        let lines = [call(1, "screenshot", json!({ "windowHandle": "win-1" })), call(2, "status", json!({}))];
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        let served = Served { role: MemberRole::Worker, computer_use: true, ..Served::default() };
        serve_typed(&mut input.as_bytes(), &mut out, &served, &mut |request, _| match request.call {
            BoardCall::DesktopRun { op: cf_proto::DesktopOp::Screenshot { .. } } => Ok(ToolOutput {
                text: "Frame: f-1 (1x1, image/png attached)\n".to_owned(),
                image: Some(cf_proto::DesktopImage {
                    mime_type: cf_proto::DesktopImageMime::ImagePng,
                    data_base64: DATA.to_owned(),
                }),
            }),
            other => Ok(format!("{other:?}").into()),
        });
        let answers: Vec<Value> =
            String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(
            answers[0]["result"],
            json!({
                "content": [
                    { "type": "text", "text": "Frame: f-1 (1x1, image/png attached)\n" },
                    { "type": "image", "data": DATA, "mimeType": "image/png" }
                ],
                "isError": false
            })
        );
        assert_eq!(answers[0]["result"]["content"].to_string().matches(DATA).count(), 1);
        assert_eq!(
            answers[1]["result"],
            json!({ "content": [{ "type": "text", "text": "DesktopStatus" }], "isError": false })
        );
    }
}
