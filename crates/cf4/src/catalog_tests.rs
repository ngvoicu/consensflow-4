use std::path::Path;

use super::*;
use cf_proto::{MemoryTopic, Tier};

/// Every catalog operation must have a valid CLI parser counterpart and produce the same
/// [`BoardCall`] variant across CLI and MCP (`ARCH-18`, `ARCH-22`).
#[test]
fn cli_and_mcp_catalog_have_full_parity_for_every_operation() {
    let cwd = Path::new("/work/demo");
    let cases: Vec<(&str, MemberRole, Vec<&str>, Value)> = vec![
        ("inbox_read", MemberRole::Worker, vec!["inbox"], json!({})),
        ("role_read", MemberRole::Worker, vec!["role"], json!({})),
        ("board_show", MemberRole::Chief, vec!["board"], json!({})),
        ("board_show", MemberRole::Chief, vec!["board", "--active"], json!({ "tasks": "active" })),
        ("board_show", MemberRole::Counsel, vec!["board", "--waiting"], json!({ "tasks": "waiting" })),
        (
            "history",
            MemberRole::Chief,
            vec!["history", "--page", "2", "--find", "sql", "--tools"],
            json!({ "page": 2, "find": "sql", "tools": true }),
        ),
        (
            "history",
            MemberRole::Chief,
            vec!["history", "--participant", "user", "--dialogue"],
            json!({ "participant": "user", "dialogue": true }),
        ),
        (
            "history",
            MemberRole::Counsel,
            vec!["history", "--of", "chief", "--participant", "user", "--dialogue"],
            json!({ "of": "chief", "participant": "user", "dialogue": true }),
        ),
        ("history", MemberRole::Counsel, vec!["history", "--message", "m-7"], json!({ "message_id": "m-7" })),
        (
            "history",
            MemberRole::Counsel,
            vec!["history", "--of", "chief", "--message", "m-7"],
            json!({ "of": "chief", "message_id": "m-7" }),
        ),
        (
            "task_new",
            MemberRole::Chief,
            vec![
                "task",
                "new",
                "Build API",
                "--brief",
                "Expose /health",
                "--tier",
                "standard",
                "--role",
                "worker",
                "--needs",
                "T-1,T-2",
            ],
            json!({
                "title": "Build API",
                "brief": "Expose /health",
                "tier": "standard",
                "role": "worker",
                "needs": ["T-1", "T-2"]
            }),
        ),
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--brief", "Fixed", "--needs", "T-3,T-4"],
            json!({ "task_id": "T-2", "brief": "Fixed", "needs": ["T-3", "T-4"] }),
        ),
        // `none` and `[]` clear every need; a brief left out stays as it is.
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--needs", "none"],
            json!({ "task_id": "T-2", "needs": [] }),
        ),
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--needs", ""],
            json!({ "task_id": "T-2", "needs": [] }),
        ),
        // Needs left out (or null) stay as they are.
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--brief", "Only this"],
            json!({ "task_id": "T-2", "brief": "Only this", "needs": null }),
        ),
        ("task_show", MemberRole::Chief, vec!["task", "show", "T-1"], json!({ "task_id": "T-1" })),
        ("task_show", MemberRole::Worker, vec!["task", "show"], json!({})),
        (
            "task_finish",
            MemberRole::Worker,
            vec!["task", "finish", "All tests pass"],
            json!({ "result": "All tests pass" }),
        ),
        (
            "task_finish",
            MemberRole::Worker,
            vec!["task", "finish", "--outcome", "blocked", "Blocked on registry"],
            json!({ "result": "Blocked on registry", "outcome": "blocked" }),
        ),
        (
            "task_finish",
            MemberRole::Designer,
            vec!["task", "finish", "T-2", "--outcome", "partial", "Core done"],
            json!({ "task_id": "T-2", "result": "Core done", "outcome": "partial" }),
        ),
        (
            "task_finish",
            MemberRole::Video,
            vec!["task", "finish", "Saved videos/demo.mp4"],
            json!({ "result": "Saved videos/demo.mp4" }),
        ),
        ("task_accept", MemberRole::Chief, vec!["task", "accept", "T-1"], json!({ "task_id": "T-1" })),
        (
            "task_accept",
            MemberRole::Chief,
            vec!["task", "accept", "T-1", "--outcome", "partial"],
            json!({ "task_id": "T-1", "outcome": "partial" }),
        ),
        (
            "task_rework",
            MemberRole::Chief,
            vec!["task", "rework", "T-1", "Handle empty input"],
            json!({ "task_id": "T-1", "note": "Handle empty input" }),
        ),
        (
            "task_cancel",
            MemberRole::Chief,
            vec!["task", "cancel", "T-1", "Superseded"],
            json!({ "task_id": "T-1", "reason": "Superseded" }),
        ),
        (
            "answer",
            MemberRole::Chief,
            vec!["answer", "m-3", "Use SQLite"],
            json!({ "message_id": "m-3", "body": "Use SQLite" }),
        ),
        ("ask", MemberRole::Worker, vec!["ask", "Which port?"], json!({ "question": "Which port?" })),
        ("messages_log", MemberRole::Counsel, vec!["messages", "--all"], json!({})),
        ("messages_log", MemberRole::Counsel, vec!["messages", "--all", "--compact"], json!({ "compact": true })),
        (
            "messages_log",
            MemberRole::Counsel,
            vec!["messages", "--all", "--message", "m-12"],
            json!({ "message_id": "m-12" }),
        ),
        (
            "say",
            MemberRole::Chief,
            vec!["say", "w1", "--task", "T-1", "Use tabs"],
            json!({ "to": "w1", "task_id": "T-1", "body": "Use tabs" }),
        ),
        (
            "message_revise",
            MemberRole::Counsel,
            vec!["message", "revise", "m-4", "Check auth.rs first."],
            json!({ "message_id": "m-4", "body": "Check auth.rs first." }),
        ),
        (
            "memory_search",
            MemberRole::Counsel,
            vec![
                "memory",
                "search",
                "sqlite",
                "snapshot",
                "--task",
                "T-4",
                "--kind",
                "decision",
                "--topic",
                "choice",
                "--id",
                "M-2",
                "--history",
                "--limit",
                "10",
            ],
            json!({
                "query": "sqlite snapshot",
                "task_id": "T-4",
                "kind": "decision",
                "topic": "choice",
                "id": "M-2",
                "history": true,
                "limit": 10
            }),
        ),
        (
            "memory_save",
            MemberRole::Worker,
            vec![
                "memory",
                "save",
                "--kind",
                "verification",
                "--topic",
                "test",
                "--summary",
                "Auth suite passes on macOS",
                "--limitation",
                "environment",
                "--verdict",
                "pass",
                "--task",
                "T-5",
                "--supersedes",
                "M-1",
            ],
            json!({
                "kind": "verification",
                "topic": "test",
                "summary": "Auth suite passes on macOS",
                "limitation": "environment",
                "verdict": "pass",
                "task_id": "T-5",
                "supersedes": "M-1"
            }),
        ),
        ("memory_withdraw", MemberRole::Chief, vec!["memory", "withdraw", "M-2"], json!({ "handle": "M-2" })),
        (
            "task_new",
            MemberRole::Chief,
            vec![
                "task",
                "new",
                "Blind audit",
                "--brief",
                "Review neutral criteria",
                "--role",
                "reviewer",
                "--tier",
                "standard",
                "--checks",
                "T-1,T-2",
                "--spec",
                "release, gate",
                "--spec",
                "release",
                "--blind",
            ],
            json!({
                "title": "Blind audit",
                "brief": "Review neutral criteria",
                "role": "reviewer",
                "tier": "standard",
                "checks": ["T-1", "T-2"],
                "specs": ["release", "gate"],
                "blind": true
            }),
        ),
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--checks", "T-4,T-5"],
            json!({ "task_id": "T-2", "checks": ["T-4", "T-5"] }),
        ),
        (
            "task_edit",
            MemberRole::Chief,
            vec!["task", "edit", "T-2", "--checks", "none"],
            json!({ "task_id": "T-2", "checks": [] }),
        ),
        (
            "task_finish",
            MemberRole::Worker,
            vec![
                "task",
                "finish",
                "--outcome",
                "partial",
                "--memory",
                "finding",
                "--topic",
                "gap",
                "--summary",
                "Retry loop timed out on mock",
                "--limitation",
                "sample",
                "--supersedes",
                "M-2",
                "Partial progress recorded",
            ],
            json!({
                "result": "Partial progress recorded",
                "outcome": "partial",
                "memory": {
                    "kind": "finding",
                    "topic": "gap",
                    "summary": "Retry loop timed out on mock",
                    "limitation": "sample",
                    "supersedes": "M-2"
                }
            }),
        ),
        ("spec_list", MemberRole::Worker, vec!["spec", "list"], json!({})),
        ("spec_list", MemberRole::Counsel, vec!["spec", "list", "--status", "paused"], json!({ "status": "paused" })),
        ("spec_get", MemberRole::Reviewer, vec!["spec", "get", "native-specs"], json!({ "slug": "native-specs" })),
        (
            "spec_create",
            MemberRole::Chief,
            vec![
                "spec",
                "create",
                "native-specs",
                "--title",
                "Native Specs",
                "--priority",
                "high",
                "--objective",
                "Host-stored specs",
                "--body",
                "## Design",
                "--criterion",
                "Isolated per project",
                "--criterion",
                "Ratio 3:1 holds",
                "--milestone",
                "m1:Schema:done:Layout 46: shipped",
                "--milestone",
                "m2:CLI",
            ],
            json!({
                "slug": "native-specs",
                "title": "Native Specs",
                "priority": "high",
                "objective": "Host-stored specs",
                "body_md": "## Design",
                "criteria": ["Isolated per project", "Ratio 3:1 holds"],
                "milestones": [
                    { "id": "m1", "title": "Schema", "status": "done", "summary": "Layout 46: shipped" },
                    { "id": "m2", "title": "CLI" }
                ]
            }),
        ),
        (
            "spec_create",
            MemberRole::Chief,
            vec!["spec", "create", "auth", "--title", "Auth"],
            json!({ "slug": "auth", "title": "Auth" }),
        ),
        (
            "spec_update",
            MemberRole::Chief,
            vec![
                "spec",
                "update",
                "native-specs",
                "--revision",
                "4",
                "--priority",
                "low",
                "--criterion",
                "1:Isolated per project and per folder",
                "--criterion",
                "New: exported offline",
                "--recheck",
                "2,3",
            ],
            json!({
                "slug": "native-specs",
                "revision": 4,
                "priority": "low",
                "criteria": [
                    { "seq": 1, "text": "Isolated per project and per folder" },
                    { "text": "New: exported offline" }
                ],
                "recheck_seqs": [2, 3]
            }),
        ),
        (
            "spec_update",
            MemberRole::Chief,
            vec![
                "spec",
                "update",
                "native-specs",
                "--revision",
                "4",
                "--title",
                "Specs",
                "--milestone",
                "m1:Schema:done",
            ],
            json!({
                "slug": "native-specs",
                "revision": 4,
                "title": "Specs",
                "milestones": [{ "id": "m1", "title": "Schema", "status": "done" }]
            }),
        ),
        (
            "spec_status",
            MemberRole::Chief,
            vec!["spec", "status", "native-specs", "completed"],
            json!({ "slug": "native-specs", "status": "completed" }),
        ),
        (
            "spec_accept",
            MemberRole::Chief,
            vec!["spec", "accept", "native-specs", "2"],
            json!({ "slug": "native-specs", "seq": 2 }),
        ),
        (
            "spec_accept",
            MemberRole::Chief,
            vec!["spec", "accept", "native-specs", "2", "--undo"],
            json!({ "slug": "native-specs", "seq": 2, "accepted": false }),
        ),
        (
            "spec_link",
            MemberRole::Chief,
            vec!["spec", "link", "native-specs", "T-7"],
            json!({ "slug": "native-specs", "id": "T-7" }),
        ),
        (
            "spec_link",
            MemberRole::Chief,
            vec!["spec", "link", "native-specs", "T-7", "--remove"],
            json!({ "slug": "native-specs", "id": "T-7", "remove": true }),
        ),
        (
            "spec_link",
            MemberRole::Chief,
            vec!["spec", "link", "native-specs", "M-4"],
            json!({ "slug": "native-specs", "id": "M-4" }),
        ),
        (
            "spec_link",
            MemberRole::Chief,
            vec!["spec", "link", "native-specs", "M-4", "--remove"],
            json!({ "slug": "native-specs", "id": "M-4", "remove": true }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec![
                "browser",
                "open",
                "http://127.0.0.1:3000/login",
                "--target",
                "authenticated",
                "--viewport",
                "1280x720",
                "--color-scheme",
                "dark",
            ],
            json!({
                "action": "open",
                "url": "http://127.0.0.1:3000/login",
                "target": "authenticated",
                "viewport": "1280x720",
                "colorScheme": "dark"
            }),
        ),
        ("browser", MemberRole::Worker, vec!["browser", "inspect"], json!({ "action": "inspect" })),
        (
            "browser",
            MemberRole::Chief,
            vec!["browser", "click", "el-3"],
            json!({ "action": "click", "elementRef": "el-3" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "fill", "el-4", "hello"],
            json!({ "action": "fill", "elementRef": "el-4", "value": "hello" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "press", "Enter"],
            json!({ "action": "press", "key": "Enter" }),
        ),
        ("browser", MemberRole::Worker, vec!["browser", "press", " "], json!({ "action": "press", "key": " " })),
        (
            "browser",
            MemberRole::Tester,
            vec!["browser", "press", "Enter", "--element-ref", "el-1-2"],
            json!({ "action": "press", "key": "Enter", "elementRef": "el-1-2" }),
        ),
        (
            "browser",
            MemberRole::Tester,
            vec!["browser", "wait", "--text", "Ready", "--selector", "#ok", "--timeout-ms", "2000"],
            json!({ "action": "wait", "text": "Ready", "selector": "#ok", "timeoutMs": 2000 }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "select-tab", "tab-2"],
            json!({ "action": "selectTab", "tabRef": "tab-2" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "close-tab", "tab-2"],
            json!({ "action": "closeTab", "tabRef": "tab-2" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "close-session", "--target", "authenticated"],
            json!({ "action": "closeSession", "target": "authenticated" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "request-login", "--url", "https://staging.example.com/login", "--reason", "Check staging"],
            json!({ "action": "requestLogin", "url": "https://staging.example.com/login", "reason": "Check staging" }),
        ),
        (
            "browser",
            MemberRole::Tester,
            vec!["browser", "request-login", "--reason", "Check staging", "--url", "http://127.0.0.1:3000/"],
            json!({
                "action": "requestLogin",
                "target": "authenticated",
                "url": "http://127.0.0.1:3000/",
                "reason": "Check staging"
            }),
        ),
        (
            "browser",
            MemberRole::Reviewer,
            vec!["browser", "diagnose", "lighthouse", "--url", "https://example.com"],
            json!({ "action": "diagnose", "diagnosticKind": "lighthousePerformanceSeo", "url": "https://example.com" }),
        ),
        (
            "browser",
            MemberRole::Worker,
            vec!["browser", "diagnose", "trace-metrics"],
            json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics" }),
        ),
        ("desktop", MemberRole::Worker, vec!["desktop", "list-apps"], json!({ "op": "listApps" })),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "list-windows", "--app", "Safari"],
            json!({ "op": "listWindows", "app": "Safari" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "inspect-window", "win-1", "--max-depth", "4", "--max-nodes", "50"],
            json!({ "op": "inspectWindow", "windowHandle": "win-1", "maxDepth": 4, "maxNodes": 50 }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "inspect", "win-1", "--max-depth", "4", "--max-nodes", "50"],
            json!({ "op": "inspectWindow", "windowHandle": "win-1", "maxDepth": 4, "maxNodes": 50 }),
        ),
        (
            "desktop",
            MemberRole::Chief,
            vec!["desktop", "invoke-control", "el-2"],
            json!({ "op": "invokeControl", "elementHandle": "el-2" }),
        ),
        (
            "desktop",
            MemberRole::Chief,
            vec!["desktop", "invoke", "el-2"],
            json!({ "op": "invokeControl", "elementHandle": "el-2" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "set-text", "el-3", "hello", "--mode", "insert"],
            json!({ "op": "setText", "elementHandle": "el-3", "text": "hello", "mode": "insert" }),
        ),
        (
            "desktop",
            MemberRole::Tester,
            vec!["desktop", "scroll", "el-4", "down", "--amount", "3"],
            json!({ "op": "scroll", "elementHandle": "el-4", "direction": "down", "amount": 3 }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "inspect", "win-1", "--surface", "menu", "--root", "el-5"],
            json!({ "op": "inspectWindow", "windowHandle": "win-1", "surface": "menu", "rootHandle": "el-5" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "find", "win-1", "--role", "button", "--name", "Usage", "--exact", "--limit", "3"],
            json!({
                "op": "find", "windowHandle": "win-1", "role": "button", "name": "Usage",
                "exact": true, "limit": 3
            }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "focus-control", "el-6"],
            json!({ "op": "focusControl", "elementHandle": "el-6" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "focus-window", "win-1"],
            json!({ "op": "focusWindow", "windowHandle": "win-1" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "press-key", "win-1", "tab"],
            json!({ "op": "pressKey", "windowHandle": "win-1", "key": "tab" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "hotkey", "win-1", "shift+tab"],
            json!({ "op": "hotkey", "windowHandle": "win-1", "modifiers": ["shift"], "key": "tab" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["--json", "desktop", "screenshot", "win-1"],
            json!({ "op": "screenshot", "windowHandle": "win-1" }),
        ),
        (
            "desktop",
            MemberRole::Worker,
            vec!["desktop", "pointer", "win-1", "f-1", "drag", "1", "2", "--to-x", "3", "--to-y", "4"],
            json!({
                "op": "pointer", "windowHandle": "win-1", "frameHandle": "f-1", "gesture": "drag",
                "x": 1, "y": 2, "toX": 3, "toY": 4
            }),
        ),
        ("desktop", MemberRole::Worker, vec!["desktop", "status"], json!({ "op": "status" })),
        ("desktop", MemberRole::Worker, vec!["desktop", "done"], json!({ "op": "done" })),
    ];

    let (coordinator, participant) = (BriefRole::ConsensusCoordinator, BriefRole::ConsensusParticipant);
    let of_the_group: Vec<(&str, BriefRole, Vec<&str>, Value)> = vec![
        (
            "consensus_ask",
            coordinator,
            vec![
                "consensus",
                "ask",
                "Which store?",
                "--title",
                "Store",
                "--context",
                "Offline",
                "--to",
                "c1, c2",
                "--parent",
                "1",
                "--replace",
            ],
            json!({
                "kind": "first", "question": "Which store?", "title": "Store", "context": "Offline",
                "to": ["c1", "c2"], "parent": 1, "replace": true
            }),
        ),
        ("consensus_ask", coordinator, vec!["consensus", "ask", "--round", "#3"], json!({ "round": 3 })),
        (
            "consensus_ask",
            coordinator,
            vec!["consensus", "ask", "--followup", "And", "backups?"],
            json!({ "kind": "followup", "question": "And backups?" }),
        ),
        (
            "consensus_ask",
            coordinator,
            vec!["consensus", "ask", "--verify", "It works offline", "--to", "c3"],
            json!({ "kind": "verify", "question": "It works offline", "to": ["c3"] }),
        ),
        (
            "consensus_amend",
            coordinator,
            vec!["consensus", "amend", "Two users at most", "--round", "2"],
            json!({ "body": "Two users at most", "round": 2 }),
        ),
        (
            "consensus_note",
            coordinator,
            vec!["consensus", "note", "Backups", "--question", "How often?", "--context", "Offline"],
            json!({ "title": "Backups", "question": "How often?", "context": "Offline" }),
        ),
        ("consensus_close", coordinator, vec!["consensus", "close", "SQLite."], json!({ "synthesis": "SQLite." })),
        ("consensus_close", coordinator, vec!["consensus", "close"], json!({})),
        ("consensus_list", coordinator, vec!["consensus", "list"], json!({})),
        ("consensus_list", coordinator, vec!["consensus", "list", "--before", "#7"], json!({ "before": 7 })),
        (
            "consensus_list",
            coordinator,
            vec!["consensus", "list", "--find", "which store", "--before", "7", "--limit", "5"],
            json!({ "find": "which store", "before": 7, "limit": 5 }),
        ),
        ("consensus_show", coordinator, vec!["consensus", "show"], json!({})),
        ("consensus_show", participant, vec!["consensus", "show", "2"], json!({ "round": 2 })),
        (
            "consensus_reply",
            participant,
            vec!["consensus", "reply", "--round", "2", "SQLite"],
            json!({ "body": "SQLite", "round": 2 }),
        ),
        (
            "consensus_clarify",
            participant,
            vec!["consensus", "clarify", "How many users?"],
            json!({ "body": "How many users?" }),
        ),
        ("routine_list", participant, vec!["routine", "list"], json!({})),
        (
            "routine_draft",
            participant,
            vec![
                "routine",
                "draft",
                "--name",
                "Morning",
                "--prompt",
                "What changed?",
                "--members",
                "c1",
                "--days",
                "mon,Thu",
                "--times",
                "09:00",
                "--timezone",
                "UTC",
            ],
            json!({
                "name": "Morning", "prompt": "What changed?", "members": ["c1"], "days": ["mon", "thu"],
                "times": ["09:00"], "timezone": "UTC"
            }),
        ),
        (
            "routine_draft",
            coordinator,
            vec![
                "routine",
                "draft",
                "--coordinated",
                "--timeout=90",
                "--name=Evening",
                "--prompt=Which tests fail?",
                "--members=c1, c2",
                "--days=sat",
                "--times=18:00, 21:30",
                "--timezone=Europe/Bucharest",
            ],
            json!({
                "name": "Evening", "prompt": "Which tests fail?", "members": ["c1", "c2"], "days": ["sat"],
                "times": ["18:00", "21:30"], "timezone": "Europe/Bucharest", "coordinated": true,
                "timeout_minutes": 90
            }),
        ),
        (
            "routine_draft",
            participant,
            vec!["routine", "draft", "--name", "Audit", "--prompt", "What is unsafe?", "--members", "c1"],
            json!({ "name": "Audit", "prompt": "What is unsafe?", "members": ["c1"] }),
        ),
    ];
    let cases: Vec<_> = cases
        .into_iter()
        .map(|(name, role, words, args)| (name, BriefRole::from(role), words, args))
        .chain(of_the_group)
        .collect();

    // Every operation declared in OPERATIONS must be covered in the parity matrix above.
    for op in OPERATIONS {
        assert!(
            cases.iter().any(|(name, _, _, _)| *name == op.mcp_name),
            "catalog operation {} missing from CLI/MCP parity test",
            op.mcp_name
        );
    }
    // So is every desktop operation, and `status` and `done` (`T-1929` §4.2).
    for op in cf_proto::DesktopOpKind::ALL.iter().map(|kind| kind.word()).chain(["status", "done"]) {
        assert!(
            cases.iter().any(|(name, _, _, args)| *name == "desktop" && args["op"] == op),
            "desktop {op} missing from CLI/MCP parity test"
        );
    }

    for (mcp_name, role, cli_words, mcp_args) in cases {
        let cli_args: Vec<String> = cli_words.iter().map(|s| (*s).to_owned()).collect();
        let cli_inv =
            crate::args::parse(&cli_args, cwd).unwrap_or_else(|e| panic!("CLI parse failed for {mcp_name}: {e}"));
        let cli_call = match cli_inv.command {
            crate::args::Command::Call(call) => call,
            crate::args::Command::Board { watch: false, tasks } => BoardCall::Show { tasks },
            other => panic!("unexpected command for {mcp_name}: {other:?}"),
        };
        let mcp_call = call_for_capabilities(role, mcp_name == "browser", mcp_name == "desktop", mcp_name, &mcp_args)
            .unwrap_or_else(|e| panic!("MCP call_for failed for {mcp_name}: {e:?}"));
        assert_eq!(cli_call, mcp_call, "CLI vs MCP mismatch for {mcp_name}");
    }

    // `messages_log` filters paginate identically on CLI and MCP.
    let cli_args: Vec<String> = ["messages", "--all", "--task", "T-3", "--before", "m-9", "--limit", "25"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let cli_inv = crate::args::parse(&cli_args, cwd).unwrap();
    let crate::args::Command::Call(cli_call) = cli_inv.command else { panic!("{:?}", cli_inv.command) };
    let mcp_call =
        call_for(MemberRole::Counsel, "messages_log", &json!({ "task_id": "T-3", "before_id": "m-9", "limit": 25 }))
            .unwrap();
    assert_eq!(cli_call, mcp_call);
    assert_eq!(
        cli_call,
        BoardCall::LogPage {
            task_id: Some("T-3".to_owned()),
            before_id: Some("m-9".to_owned()),
            limit: Some(25),
            find: None,
            compact: false,
            message_id: None,
        }
    );
    // `messages_log` with `find` matches identically on CLI and MCP.
    let cli_args: Vec<String> =
        ["messages", "--all", "--find", "Hello World", "--limit", "5"].iter().map(|s| s.to_string()).collect();
    let cli_inv = crate::args::parse(&cli_args, cwd).unwrap();
    let crate::args::Command::Call(cli_call) = cli_inv.command else { panic!("{:?}", cli_inv.command) };
    let mcp_call =
        call_for(MemberRole::Counsel, "messages_log", &json!({ "find": "Hello World", "limit": 5 })).unwrap();
    assert_eq!(cli_call, mcp_call);
    assert_eq!(
        cli_call,
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: Some(5),
            find: Some("Hello World".to_owned()),
            compact: false,
            message_id: None,
        }
    );
    // `limit: 0` is refused on MCP with INVALID_ARGUMENT.
    let err = call_for(MemberRole::Counsel, "messages_log", &json!({ "limit": 0 })).unwrap_err();
    assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{err:?}");
    // `screen_read` is gone for every role.
    let err = call_for(MemberRole::Counsel, "screen_read", &json!({ "member": "chief" })).unwrap_err();
    assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{err:?}");
    // Counsel `task_show` requires `task_id` like the Chief does.
    let err = call_for(MemberRole::Counsel, "task_show", &json!({})).unwrap_err();
    assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{err:?}");
    assert_eq!(
        call_for(MemberRole::Counsel, "task_show", &json!({ "task_id": "T-1" })).unwrap(),
        BoardCall::TaskShow { task_id: Some("T-1".to_owned()) }
    );
}

/// `BCC-03`: an edit of nothing is kept back on both channels, before the host is asked; a
/// need that is no task ID is refused on MCP as `--needs` refuses an empty one.
#[test]
fn task_edit_of_nothing_is_refused_on_cli_and_mcp() {
    let cwd = Path::new("/work/demo");
    let cli = |words: &[&str]| crate::args::parse(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>(), cwd);
    let err = cli(&["task", "edit", "T-2"]).unwrap_err();
    assert!(err.starts_with("say what to edit: --brief"), "{err}");
    assert!(cli(&["task", "edit", "T-2", "--needs", "T-3,"]).is_err());
    let err = call_for(MemberRole::Chief, "task_edit", &json!({ "task_id": "T-2" })).unwrap_err();
    assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{err:?}");
    assert!(err.message.contains("brief, needs, checks"), "{err:?}");
    let err = call_for(MemberRole::Chief, "task_edit", &json!({ "task_id": "T-2", "needs": [""] })).unwrap_err();
    assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{err:?}");
    // The person's `--brief -` and `--file` are read as `task new`'s are.
    let piped = cli(&["task", "edit", "T-2", "--brief", "-"]).unwrap();
    assert_eq!(piped.text_source, Some(crate::args::TextSource::Stdin));
    let filed = cli(&["task", "edit", "T-2", "--file", "brief.md", "--needs", "none"]).unwrap();
    assert_eq!(filed.text_source, Some(crate::args::TextSource::File("brief.md".into())));
    assert_eq!(
        filed.command,
        crate::args::Command::Call(BoardCall::TaskEdit {
            task_id: "T-2".to_owned(),
            brief: Some(String::new()),
            needs: Some(Vec::new()),
            checks: None,
        })
    );
    // Neither channel offers it to a role that does not coordinate.
    for role in std::iter::once(MemberRole::Counsel).chain(MemberRole::TAKING.iter().copied()) {
        assert!(!tool_names_for(role).contains(&"task_edit"), "{role:?}");
    }
}

#[test]
fn task_cancel_help_explains_blocked_dependents_on_both_channels() {
    let usage = crate::args::USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    let cli = usage.split("cf4 task cancel").nth(1).unwrap().split("cf4 spec create").next().unwrap();
    let role = MemberRole::Chief;
    let tools = tools_for(role);
    let cancel = tools.as_array().unwrap().iter().find(|t| t["name"] == "task_cancel").unwrap();
    let mcp = cancel["description"].as_str().unwrap();
    for (channel, text, edit) in [("cli", cli, "cf4 task edit"), ("mcp", mcp, "`task_edit`")] {
        for says in [
            "stays blocked, and reassigning that task does not release it, until its needs are edited",
            "or it is cancelled",
            edit,
        ] {
            assert!(text.contains(says), "{role:?} {channel} lacks {says:?}: {text}");
        }
        assert!(!text.contains("until cancelled or reassigned"), "{channel}: {text}");
    }
}

#[test]
fn every_role_has_accurate_descriptions_without_stale_wording() {
    let all_roles = MemberRole::ALL;
    for role in all_roles {
        let tools = tools_for(role);
        let list = tools.as_array().unwrap();
        assert!(list.iter().any(|t| t["name"] == "task_show"), "{role:?} missing task_show");
        assert!(list.iter().any(|t| t["name"] == "role_read"), "{role:?} missing role_read");
        if role.coordinates() {
            assert!(list.iter().any(|t| t["name"] == "history"), "{role:?} missing history");
            assert!(list.iter().any(|t| t["name"] == "task_cancel"), "{role:?} missing task_cancel");
        }
        assert!(!list.iter().any(|t| t["name"] == "screen_read"), "{role:?} must not expose screen_read");
        if role.is_counsel() {
            assert_eq!(
                tool_names_for(role),
                vec![
                    "inbox_read",
                    "role_read",
                    "board_show",
                    "history",
                    "messages_log",
                    "task_show",
                    "say",
                    "message_revise",
                    "consensus_show",
                    "consensus_reply",
                    "routine_list",
                    "routine_draft",
                    "memory_search",
                    "memory_save",
                    "memory_withdraw",
                    "spec_list",
                    "spec_get",
                ]
            );
        } else {
            assert!(!list.iter().any(|t| t["name"] == "messages_log"), "{role:?} must not expose messages_log");
            assert!(!list.iter().any(|t| t["name"] == "message_revise"), "{role:?} must not expose message_revise");
            assert!(list.iter().any(|t| t["name"] == "memory_search"), "{role:?} must expose memory_search");
            assert!(list.iter().any(|t| t["name"] == "memory_save"), "{role:?} must expose memory_save");
            assert!(list.iter().any(|t| t["name"] == "memory_withdraw"), "{role:?} must expose memory_withdraw");
        }
        for browser_use in [false, true] {
            for tool in tools_for_with(role, browser_use).as_array().unwrap() {
                let desc = tool["description"].as_str().unwrap();
                assert!(!desc.contains("its copy"), "{role:?} {} still mentions stale git copy: {desc}", tool["name"]);
                assert!(!desc.contains("in one line"), "{role:?} {} still enforces one line: {desc}", tool["name"]);
                // MCP agents get tools, not the CLI: no tool says what `cf4 …` does (`T-118` #7).
                let whole = tool.to_string();
                assert!(
                    !whole.contains("cf4 ") && !whole.contains("It does what"),
                    "{role:?} {}: {whole}",
                    tool["name"]
                );
                assert!(!whole.contains("the person"), "{role:?} {} says 'the person': {whole}", tool["name"]);
            }
        }
        let say_desc = list.iter().find(|t| t["name"] == "say").unwrap()["description"].as_str().unwrap();
        // Chief and Counsel `say` explicitly link `person` to the user's Inbox (`m-4331`).
        assert_eq!(
            say_desc.contains(cf_engine::text::SAY_PERSON_INBOX),
            matches!(role, MemberRole::Chief | MemberRole::Counsel),
            "{role:?} say desc: {say_desc}"
        );
        if !role.is_counsel() {
            let ask = list.iter().find(|t| t["name"] == "ask").unwrap()["description"].as_str().unwrap();
            if role.takes_tasks() {
                assert!(ask.contains("the Chief"), "{role:?} ask desc: {ask}");
            }
        }
    }
}

/// Every member reads specs on demand; only the Chief maintains them (`[NS-02]`).
#[test]
fn every_member_reads_specs_and_only_the_chief_keeps_them() {
    const KEEP: [&str; 5] = ["spec_create", "spec_update", "spec_status", "spec_accept", "spec_link"];
    let roles = MemberRole::ALL;
    for role in roles {
        let specs: Vec<&str> = tool_names_for(role).into_iter().filter(|name| name.starts_with("spec_")).collect();
        if role.coordinates() {
            assert_eq!(specs, [&["spec_list", "spec_get"][..], &KEEP].concat(), "{role:?}");
        } else {
            assert_eq!(specs, ["spec_list", "spec_get"], "{role:?}");
            for name in KEEP {
                let refused = call_for(role, name, &json!({ "slug": "native-specs" })).unwrap_err();
                assert_eq!(refused.code, CatalogError::UNKNOWN_TOOL, "{role:?} {name}");
            }
        }
        // Each schema is the tool's own, and says nothing of the command line.
        for tool in tools_for(role)
            .as_array()
            .unwrap()
            .iter()
            .filter(|tool| tool["name"].as_str().unwrap().starts_with("spec_"))
        {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            assert!(!tool.to_string().contains("--"), "{tool}");
        }
    }
}

/// A `spec_*` argument of the wrong type or value is refused, naming the field and never what
/// was in it; nothing is sent.
#[test]
fn spec_tool_arguments_are_strict_and_never_echoed() {
    const CANARY: &str = "VALUE_CANARY";
    let refused = |name: &str, args: Value| {
        let err = call_for(MemberRole::Chief, name, &args).unwrap_err();
        assert!(!err.message.contains(CANARY) && !err.message.contains("PRIVATE"), "{name}: {err:?}");
        err
    };
    for (name, args) in [
        ("spec_list", json!({ "status": CANARY })),
        ("spec_list", json!({ "status": [CANARY] })),
        ("spec_get", json!({ "slug": "../VALUE_CANARY" })),
        ("spec_get", json!({ "slug": { "PRIVATE": CANARY } })),
        ("spec_create", json!({ "slug": "ok", "title": "   " })),
        ("spec_create", json!({ "slug": "ok", "title": "T", "priority": CANARY })),
        ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": CANARY })),
        ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": [{ "text": CANARY }] })),
        ("spec_create", json!({ "slug": "ok", "title": "T", "criteria": [" "] })),
        ("spec_create", json!({ "slug": "ok", "title": "T", "milestones": [{ "id": CANARY }] })),
        (
            "spec_create",
            json!({ "slug": "ok", "title": "T", "milestones": [{ "id": "m", "title": "t", "PRIVATE": CANARY }] }),
        ),
        ("spec_create", json!({ "slug": "ok", "title": "T", "body_md": [CANARY] })),
        ("spec_update", json!({ "slug": "ok", "criteria": [{ "seq": 0, "text": CANARY }] })),
        ("spec_update", json!({ "slug": "ok", "criteria": [{ "seq": "1", "text": CANARY }] })),
        ("spec_update", json!({ "slug": "ok", "criteria": [{ "seq": 1, "text": "a" }, { "seq": 1, "text": CANARY }] })),
        ("spec_update", json!({ "slug": "ok", "criteria": [CANARY] })),
        ("spec_update", json!({ "slug": "ok", "recheck_seqs": [0] })),
        ("spec_update", json!({ "slug": "ok", "title": "T", "revision": 0 })),
        ("spec_update", json!({ "slug": "ok", "title": "T", "revision": CANARY })),
        ("spec_update", json!({ "slug": "ok", "recheck_seqs": [CANARY] })),
        ("spec_status", json!({ "slug": "ok", "status": CANARY })),
        ("spec_accept", json!({ "slug": "ok", "seq": -1 })),
        ("spec_accept", json!({ "slug": "ok", "seq": CANARY })),
        ("spec_accept", json!({ "slug": "ok", "seq": 1, "accepted": CANARY })),
        ("spec_link", json!({ "slug": "ok", "id": CANARY })),
        ("spec_link", json!({ "slug": "ok", "id": "T-1,M-2" })),
        ("spec_link", json!({ "slug": "ok", "id": "T-1", "remove": CANARY })),
    ] {
        assert_eq!(refused(name, args.clone()).code, CatalogError::INVALID_ARGUMENT, "{name} {args}");
    }
    for (name, args) in [
        ("spec_get", json!({})),
        ("spec_create", json!({ "slug": "ok" })),
        ("spec_status", json!({ "slug": "ok" })),
        ("spec_accept", json!({ "slug": "ok" })),
        ("spec_link", json!({ "slug": "ok" })),
        ("spec_link", json!({ "id": "T-1" })),
        ("spec_update", json!({ "slug": "ok" })),
        ("spec_update", json!({ "slug": "ok", "title": "T" })),
    ] {
        assert_eq!(refused(name, args.clone()).code, CatalogError::MISSING_ARGUMENT, "{name} {args}");
    }
    // `accepted` defaults to true; an empty list is given as it is (it empties the spec's list).
    assert_eq!(
        call_for(MemberRole::Chief, "spec_accept", &json!({ "slug": "ok", "seq": 3 })).unwrap(),
        BoardCall::NativeSpecCriterionAccept { slug: "ok".to_owned(), seq: 3, accepted: true }
    );
    assert!(matches!(
        call_for(MemberRole::Chief, "spec_update", &json!({ "slug": "ok", "revision": 1, "milestones": [] })).unwrap(),
        BoardCall::NativeSpecUpdate { milestones: Some(list), criteria: None, .. } if list.is_empty()
    ));
}

/// `[T-1568 #8]`: a `spec_*` tool takes no field its schema does not list, and a field given
/// as `null` is refused rather than taken for one left out. Neither is ever said back.
#[test]
fn spec_tools_take_only_their_own_fields_and_never_null() {
    let slugged = |extra: Value| {
        let mut args = json!({ "slug": "ok" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        args
    };
    let mut cases = vec![
        ("spec_accept", json!({ "slug": "x", "seq": 1, "undo": true }), "takes no field but accepted, seq, slug"),
        ("spec_accept", json!({ "slug": "x", "seq": 1, "accepted": null }), "accepted: must be a boolean, not null"),
        ("spec_link", slugged(json!({"id": null})), "id: must be a string, not null"),
        ("spec_link", slugged(json!({"id": "M-3", "remove": null})), "remove: must be a boolean, not null"),
        ("spec_link", slugged(json!({"id": 123})), "id: must be a string, not number"),
        ("spec_list", json!({ "status": null }), "status: must be a string, not null"),
        ("spec_list", json!(["active"]), "arguments must be an object, not array"),
        ("spec_get", json!({ "slug": null }), "slug: must be a string, not null"),
        ("spec_create", slugged(json!({ "title": "T", "priority": null })), "must be a string, not null"),
        ("spec_create", slugged(json!({ "title": "T", "criteria": null })), "must be an array, not null"),
        ("spec_create", slugged(json!({ "title": "T", "milestones": [{ "id": "m", "title": null }] })), "null"),
        ("spec_update", slugged(json!({ "body_md": null })), "body_md: must be a string, not null"),
        ("spec_update", slugged(json!({ "criteria": [{ "seq": null, "text": "a" }] })), "positive integer"),
        ("spec_update", slugged(json!({ "criteria": [{ "text": "a", "PRIVATE_KEY": 1 }] })), "other than seq"),
        ("spec_update", slugged(json!({ "recheck_seqs": null })), "must be an array, not null"),
    ];
    // Every tool refuses a field it does not list.
    for name in OPERATIONS.iter().map(|op| op.mcp_name).filter(|name| name.starts_with("spec_")) {
        cases.push((name, json!({ "PRIVATE_KEY": "VALUE_CANARY" }), "takes no field but"));
    }
    for (name, args, says) in cases {
        let err = call_for(MemberRole::Chief, name, &args).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{name} {args}: {err:?}");
        assert!(err.message.contains(says) && err.message.ends_with("Nothing was done."), "{name} {args}: {err:?}");
        assert!(!err.message.contains("PRIVATE_KEY") && !err.message.contains("CANARY"), "{err:?}");
    }
    // Each schema says so; a call with no arguments at all is one with no fields.
    for name in OPERATIONS.iter().map(|op| op.mcp_name).filter(|name| name.starts_with("spec_")) {
        assert_eq!(tool_schema(MemberRole::Chief, name)["inputSchema"]["additionalProperties"], false, "{name}");
    }
    for retired in [
        "spec_export",
        "spec_pause",
        "spec_resume",
        "spec_link_task",
        "spec_unlink_task",
        "spec_link_memory",
        "spec_unlink_memory",
    ] {
        assert_eq!(call_for(MemberRole::Chief, retired, &Value::Null).unwrap_err().code, CatalogError::UNKNOWN_TOOL);
    }
    assert_eq!(
        call_for(MemberRole::Chief, "spec_list", &json!({})).unwrap(),
        BoardCall::NativeSpecList { status: None }
    );
}

#[test]
fn task_new_specs_are_checked_without_echoing_input() {
    let task = |specs: Value| call_for(MemberRole::Chief, "task_new", &json!({"title":"t","brief":"b","specs":specs}));
    assert!(matches!(task(json!(["a"," b ", "a"])), Ok(BoardCall::TaskNew { specs: Some(v), .. }) if v == ["a","b"]));
    for malformed in [json!("CANARY"), json!([{"CANARY":1}]), json!(["a", " "]), json!(["CANARY"])] {
        let error = task(malformed).unwrap_err();
        assert_eq!(error.code, CatalogError::INVALID_ARGUMENT);
        assert!(!error.message.contains("CANARY"), "{error:?}");
    }
}

/// `task_new`'s schema says which of its fields go together (`T-415`), so that an MCP caller
#[test]
fn task_new_schema_says_what_cannot_be_combined() {
    let role = MemberRole::Chief;
    let schema = tool_schema(role, "task_new");
    let props = &schema["inputSchema"]["properties"];
    let said = |field: &str| props[field]["description"].as_str().unwrap().to_owned();
    // Only the person gives a task to a member by name (`TEAM-4`): no agent is offered `to`.
    assert!(props.get("to").is_none(), "{role:?}: {schema}");
    assert_eq!(props["specs"]["type"], "array");
    assert_eq!(props["specs"]["items"]["type"], "string");
    assert!(said("tier").contains("Cannot be combined with `after`."), "{}", said("tier"));
    let after = said("after");
    assert!(after.contains("Cannot be combined with `tier`"), "{after}");
    assert!(after.contains("bound to that member, never another"), "{after}");
    assert!(after.contains("optional `role` and `needs`"), "{after}");
    assert!(props.get("for_feature").is_none());
    assert!(props.get("assignee").is_none());
    // No CLI flag reaches the MCP schema.
    assert!(!schema.to_string().contains("--"), "{schema}");
}

#[test]
fn memory_tools_offer_only_current_fields_and_reject_retired_inputs() {
    for tool in ["memory_search", "memory_save", "task_finish"] {
        let schema = tool_schema(MemberRole::Worker, tool);
        let input = &schema["inputSchema"];
        let nested = tool == "task_finish";
        let memory = if nested { &input["properties"]["memory"] } else { input };
        let props = &memory["properties"];
        assert_eq!(props["kind"]["enum"], json!(["decision", "finding", "verification"]));
        assert_eq!(memory["additionalProperties"], false);
        if tool != "memory_search" {
            assert_eq!(memory["required"], json!(["kind", "topic"]));
        }
        for (key, value) in [("kind", "attempt"), ("basis", "observed"), ("attempt", "failed")] {
            if key != "kind" {
                assert!(props.get(key).is_none());
            }
            let mut args = json!({"kind":"finding", "topic":"risk"});
            args[key] = json!(value);
            if nested {
                let misplaced = json!({"result": "done", key: value});
                assert_eq!(
                    call_for(MemberRole::Worker, tool, &misplaced).unwrap_err().code,
                    CatalogError::INVALID_ARGUMENT
                );
                args = json!({"result":"done", "memory":args});
            }
            let error = call_for(MemberRole::Worker, tool, &args).unwrap_err();
            assert_eq!(error.code, CatalogError::INVALID_ARGUMENT, "{tool}: {args}");
        }
    }
}

#[test]
fn counsel_and_coordinator_can_save_and_withdraw_only_project_memory_through_the_catalog() {
    for seat in [MemberRole::Counsel.into(), BriefRole::ConsensusParticipant, BriefRole::ConsensusCoordinator] {
        let tools = tools_for(seat);
        let tool = |name| tools.as_array().unwrap().iter().find(|t| t["name"] == name).unwrap();
        let save = tool("memory_save");
        let properties = &save["inputSchema"]["properties"];
        assert_eq!(properties["kind"]["enum"], json!(["decision", "finding"]));
        assert!(properties.get("task_id").is_none() && properties.get("verdict").is_none());
        assert!(properties.get("supersedes").is_some());
        assert_eq!(
            tool("memory_search")["inputSchema"]["properties"]["kind"]["enum"],
            json!(["decision", "finding", "verification"])
        );
        for op in ["memory_save", "memory_withdraw"] {
            let description = tool(op)["description"].as_str().unwrap();
            assert!(description.contains("your own") && description.contains("active Consensus or Routine rounds"));
        }
        let args = json!({"kind":"decision", "topic":"choice", "supersedes":"M-1"});
        assert!(matches!(call_for(seat, "memory_save", &args).unwrap(),
            BoardCall::MemorySave { task_id: None, supersedes: Some(handle), .. } if handle == "M-1"));
        assert_eq!(
            call_for(seat, "memory_withdraw", &json!({"handle":"M-2"})).unwrap(),
            BoardCall::MemoryWithdraw { handle: "M-2".to_owned() },
        );
        for invalid in [
            json!({"kind":"finding", "topic":"risk", "task_id":"T-1"}),
            json!({"kind":"verification", "topic":"test"}),
            json!({"kind":"verification", "topic":"test", "verdict":"pass"}),
        ] {
            assert_eq!(call_for(seat, "memory_save", &invalid).unwrap_err().code, CatalogError::INVALID_ARGUMENT);
        }
    }
}

#[test]
fn memory_cli_hints_list_all_kinds_and_topics() {
    let kinds = "decision|finding|verification";
    let topics = MemoryTopic::ALL.map(MemoryTopic::word).join("|");
    for (op, flag) in [("memory_search", "--kind"), ("memory_save", "--kind"), ("task_finish", "--memory")] {
        let cmd = cf_engine::text::commands(MemberRole::Worker).into_iter().find(|c| c.op == op).unwrap();
        let usage = crate::args::USAGE.split_once(&format!("  cf4 {} ", op.replace('_', " "))).unwrap().1;
        let usage = usage.split("\n  cf4 ").next().unwrap();
        for hint in [format!("{flag} {kinds}"), format!("--topic {topics}")] {
            assert!(cmd.cli.contains(&hint) && usage.contains(&hint), "{op} missing {hint}");
        }
    }
}

#[test]
fn text_commands_match_catalog_operations_for_every_role() {
    assert_eq!(OPERATIONS.len(), 38);
    let of_the_group = [BriefRole::ConsensusCoordinator, BriefRole::ConsensusParticipant];
    for role in MemberRole::ALL.into_iter().map(BriefRole::from).chain(of_the_group) {
        for computer_use in [false, true] {
            for browser_use in [false, true] {
                let expected = tool_names_for_capabilities(role, browser_use, computer_use);
                let commands = cf_engine::text::commands_for_capabilities(role, browser_use, computer_use);
                let actual: Vec<_> = commands.iter().map(|cmd| cmd.op).collect();
                assert_eq!(actual, expected, "{role:?} browser={browser_use} desktop={computer_use}");
                let tools = tools_for_capabilities(role, browser_use, computer_use);
                let served: Vec<_> =
                    tools.as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
                assert_eq!(served, expected);
                // Each command's CLI form is `cf4 <cli_verb>` of its catalog operation (`T-118` #14c).
                for cmd in &commands {
                    let op = OPERATIONS.iter().find(|op| op.mcp_name == cmd.op).unwrap();
                    let verb = format!("cf4 {}", op.cli_verb.join(" "));
                    assert!(
                        cmd.cli == verb || cmd.cli.starts_with(&format!("{verb} ")),
                        "{role:?} {}: CLI form {:?} does not start with {verb:?}",
                        cmd.op,
                        cmd.cli
                    );
                }
            }
        }
    }
}

/// The Consensus Group's tools are its Coordinator's and its participants'. A Counsel outside it is
/// offered what a routine's round takes, and any other team member none: what is not offered is not
/// served either, on neither channel.
#[test]
fn consensus_tools_are_offered_to_the_counsels_a_round_may_ask() {
    let of = |seat: BriefRole| {
        let names = tool_names_for_capabilities(seat, true, true);
        names.into_iter().filter(|name| name.starts_with("consensus_")).collect::<Vec<_>>()
    };
    assert_eq!(
        of(BriefRole::ConsensusCoordinator),
        ["consensus_ask", "consensus_amend", "consensus_note", "consensus_close", "consensus_list", "consensus_show"]
    );
    assert_eq!(of(BriefRole::ConsensusParticipant), ["consensus_show", "consensus_reply", "consensus_clarify"]);
    for role in MemberRole::ALL {
        let offered = of(role.into());
        let expected: &[&str] = if role.is_counsel() { &["consensus_show", "consensus_reply"] } else { &[] };
        assert_eq!(offered, expected, "{role:?}");
        let rounds = OPERATIONS.iter().filter(|op| op.mcp_name.starts_with("consensus_"));
        for op in rounds.filter(|op| !offered.contains(&op.mcp_name)) {
            let refused = call_for(role, op.mcp_name, &json!({})).unwrap_err();
            assert_eq!(refused.code, CatalogError::UNKNOWN_TOOL, "{role:?} {}", op.mcp_name);
        }
    }
    // Whom to go on without is the person's to say: no tool does it.
    assert!(!OPERATIONS.iter().any(|op| op.mcp_name.contains("skip") || op.mcp_name.contains("summarize")));
}

/// Every Counsel, the Coordinator too, lists routines and drafts one; nobody else is offered either,
/// and nobody any other tool of a routine.
#[test]
fn routine_tools_are_the_counsels() {
    const TOOLS: [&str; 2] = ["routine_list", "routine_draft"];
    let group = [BriefRole::ConsensusCoordinator, BriefRole::ConsensusParticipant];
    for seat in MemberRole::ALL.into_iter().map(BriefRole::from).chain(group) {
        let mut offered = tool_names_for(seat);
        offered.retain(|name| name.starts_with("routine_"));
        assert_eq!(offered, if seat.role().is_counsel() { &TOOLS[..] } else { &[] }, "{seat:?}");
        for name in TOOLS.into_iter().filter(|_| offered.is_empty()).chain(["routine_save", "routine_set_enabled"]) {
            assert_eq!(call_for(seat, name, &json!({})).unwrap_err().code, CatalogError::UNKNOWN_TOOL, "{name}");
        }
    }
}

/// `BC-01`: each code the host may give a board call is served by its own code, matched
/// exactly; only the board's genuine refusals keep the host's words, and only theirs go on
/// as `hostCode`. Every other code is said in fixed words, and an unknown one is
/// `BOARD_FAILED`.
#[test]
fn every_host_code_is_served_by_its_own_code_and_only_refusals_keep_their_words() {
    use cf_engine::BoardError;
    use cf_proto::HostErrorCode;

    // The board's refusals, as the engine names them.
    let refusals = [
        BoardError::NotAllowed(String::new()).code(),
        BoardError::NotFound(String::new()).code(),
        BoardError::Refused(String::new()).code(),
        BoardError::UnreadBeforeFinish(String::new()).code(),
        BoardError::SlotTaken(String::new()).code(),
    ];
    for wire in refusals {
        let reason = host_reason(wire).unwrap_or_else(|| panic!("{wire}"));
        assert_eq!((reason.code, reason.says), (CatalogError::BOARD_REFUSED, None), "{wire}");
    }
    // The route codes, as the board-connection plan spells them, and the store's and host's.
    let store = BoardError::Ledger(cf_ledger::LedgerError::Unknown(String::new())).code();
    let fixed = [
        (HostErrorCode::MemberContextMissing.as_str(), CatalogError::MEMBER_CONTEXT_MISSING),
        (HostErrorCode::GrantInvalid.as_str(), CatalogError::GRANT_INVALID),
        (HostErrorCode::ScopeMismatch.as_str(), CatalogError::SCOPE_MISMATCH),
        (HostErrorCode::PaneGone.as_str(), CatalogError::PANE_GONE),
        (HostErrorCode::PeerUnverified.as_str(), CatalogError::PEER_UNVERIFIED),
        (HostErrorCode::ConnectionReplaced.as_str(), CatalogError::CONNECTION_REPLACED),
        (HostErrorCode::LinkNotReady.as_str(), CatalogError::LINK_NOT_READY),
        (store, CatalogError::BOARD_FAILED),
        (HostErrorCode::BoardFailed.as_str(), CatalogError::BOARD_FAILED),
        (HostErrorCode::NoBoard.as_str(), CatalogError::NO_BOARD),
        (HostErrorCode::HandshakeRequired.as_str(), CatalogError::HOST_PROTOCOL),
        (HostErrorCode::ProtocolMismatch.as_str(), CatalogError::HOST_PROTOCOL),
        (HostErrorCode::InvalidFrame.as_str(), CatalogError::HOST_PROTOCOL),
        (HostErrorCode::FrameTooLarge.as_str(), CatalogError::HOST_PROTOCOL),
        ("proxy-disconnected", CatalogError::HOST_CLOSED),
    ];
    // Each is said of this attempt alone: not taken, or not known to have been, with the board
    // to be looked at first. None names a remedy that may not be the one.
    let unknown = ["store-failed", "board-failed", "proxy-disconnected"];
    for (wire, code) in fixed {
        let reason = host_reason(wire).unwrap_or_else(|| panic!("{wire}"));
        assert_eq!(reason.code, code, "{wire}");
        let says = reason.says.unwrap_or_else(|| panic!("{wire} keeps the host's words"));
        if unknown.contains(&wire) {
            assert!(says.contains("this attempt was done is not known: look at the board"), "{wire}: {says}");
        } else {
            assert!(says.contains("did not take this attempt"), "{wire}: {says}");
        }
        for remedy in ["Nothing was done", "started again", "restart", "call again", "calling again", "made again"] {
            assert!(!says.contains(remedy), "{wire}: {says}");
        }
        assert!(says.starts_with(|c: char| c.is_lowercase()) && says.ends_with('.'), "{wire}: {says}");
    }
    assert!(UNKNOWN_HOST_CODE.says.unwrap().contains("not known: look at the board"));
    // Exactly these, each once.
    assert_eq!(HOST_REASONS.len(), refusals.len() - 1 + fixed.len());
    for (at, reason) in HOST_REASONS.iter().enumerate() {
        assert!(HOST_REASONS[at + 1..].iter().all(|other| other.wire != reason.wire), "{}", reason.wire);
    }
    // Unknown, empty or malformed: not passed on; said as the board having failed.
    let long = "refused".repeat(4096);
    for wire in ["", " ", "REFUSED", " refused", "refused\n", "grant_invalid", "GRANT_INVALID", "teapot", &long] {
        assert_eq!(host_reason(wire), None, "{wire:?}");
    }
    assert_eq!(UNKNOWN_HOST_CODE.code, CatalogError::BOARD_FAILED);
    assert!(UNKNOWN_HOST_CODE.says.is_some());
}

/// `TO-03`: MCP tool schemas for `task_finish` and `task_accept` expose the
/// structured `outcome` enum and reject invalid values with `INVALID_ARGUMENT`.
#[test]
fn mcp_outcome_schema_and_validation_match_cli() {
    let expected_enum = json!(["success", "partial", "blocked"]);
    for (role, tool) in [(MemberRole::Worker, "task_finish"), (MemberRole::Chief, "task_accept")] {
        let schema = tool_schema(role, tool);
        let outcome = &schema["inputSchema"]["properties"]["outcome"];
        assert_eq!(outcome["enum"], expected_enum, "{role:?} {tool}: {schema}");
    }
    for (role, tool, args) in [
        (MemberRole::Worker, "task_finish", json!({ "result": "x", "outcome": "failed" })),
        (MemberRole::Chief, "task_accept", json!({ "task_id": "T-1", "outcome": "nope" })),
    ] {
        let err = call_for(role, tool, &args).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
        assert!(err.message.contains("success, partial or blocked"), "{tool}: {err:?}");
    }
}

/// `ITCS-02`: MCP schemas and argument validation for `board_show` (`tasks`), `messages_log`
/// (`compact`, `message_id`), and `history` (`participant`, `dialogue`, Counsel `message_id`
/// without `of`).
#[test]
fn mcp_inspection_tools_schemas_and_validation_match_cli() {
    // `board_show`: enum ["active", "waiting"] on every standing role, invalid value refused.
    for role in [MemberRole::Chief, MemberRole::Counsel] {
        let schema = tool_schema(role, "board_show");
        assert_eq!(schema["inputSchema"]["properties"]["tasks"]["enum"], json!(["active", "waiting"]), "{role:?}");
        assert_eq!(
            call_for(role, "board_show", &json!({ "tasks": "active" })).unwrap(),
            BoardCall::Show { tasks: Some(BoardTaskFilter::Active) }
        );
        assert_eq!(
            call_for(role, "board_show", &json!({ "tasks": "waiting" })).unwrap(),
            BoardCall::Show { tasks: Some(BoardTaskFilter::Waiting) }
        );
        for bad in [json!({ "tasks": "all" }), json!({ "tasks": "done" }), json!({ "tasks": 42 })] {
            let err = call_for(role, "board_show", &bad).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{role:?} {bad}: {err:?}");
        }
    }

    // `messages_log`: `compact` and `message_id` schema, valid calls, and invalid combinations.
    let log_schema = tool_schema(MemberRole::Counsel, "messages_log");
    assert_eq!(log_schema["inputSchema"]["properties"]["compact"]["type"], "boolean");
    assert_eq!(log_schema["inputSchema"]["properties"]["message_id"]["type"], "string");
    assert_eq!(
        call_for(MemberRole::Counsel, "messages_log", &json!({ "compact": true, "find": "alpha", "limit": 20 }))
            .unwrap(),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: Some(20),
            find: Some("alpha".to_owned()),
            compact: true,
            message_id: None,
        }
    );
    assert_eq!(
        call_for(MemberRole::Counsel, "messages_log", &json!({ "message_id": "m-9" })).unwrap(),
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: None,
            compact: false,
            message_id: Some("m-9".to_owned()),
        }
    );
    for bad in [
        json!({ "compact": "yes" }),
        json!({ "message_id": 9 }),
        json!({ "message_id": "m-9", "compact": true }),
        json!({ "message_id": "m-9", "task_id": "T-1" }),
        json!({ "message_id": "m-9", "before_id": "m-10" }),
        json!({ "message_id": "m-9", "limit": 1 }),
        json!({ "message_id": "m-9", "find": "x" }),
    ] {
        let err = call_for(MemberRole::Counsel, "messages_log", &bad).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{bad}: {err:?}");
    }

    // `history`: `participant` and `dialogue` on BOTH Counsel and non-Counsel standing roles;
    // Counsel's `message_id` description says `of` is optional.
    for role in [MemberRole::Chief, MemberRole::Counsel] {
        let schema = tool_schema(role, "history");
        let props = &schema["inputSchema"]["properties"];
        assert_eq!(props["participant"]["type"], "string", "{role:?}");
        assert_eq!(props["dialogue"]["type"], "boolean", "{role:?}");
        if role.is_counsel() {
            let msg_desc = props["message_id"]["description"].as_str().unwrap();
            assert!(msg_desc.contains("Omit `of`"), "{msg_desc}");
        }
        for bad in [
            json!({ "dialogue": true, "tools": true }),
            json!({ "message_id": "m-1", "participant": "user" }),
            json!({ "message_id": "m-1", "dialogue": true }),
            json!({ "message_id": "m-1", "page": 1 }),
            json!({ "message_id": "m-1", "find": "hi" }),
            json!({ "message_id": "m-1", "tools": true }),
            json!({ "dialogue": "yes" }),
            json!({ "participant": 123 }),
            json!({ "of": 123 }),
        ] {
            let err = call_for(role, "history", &bad).unwrap_err();
            assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{role:?} {bad}: {err:?}");
        }
        // NB-1 (`T-1380`): non-Counsel `of` is passed through to `BoardCall::History` (never
        // silently dropped to `None`) so the host refuses identically to CLI/raw RPC.
        if !role.is_counsel() {
            assert_eq!(
                call_for(role, "history", &json!({ "of": "chief" })).unwrap(),
                BoardCall::History {
                    message_id: None,
                    of: Some("chief".to_owned()),
                    page: None,
                    find: None,
                    tools: false,
                    before: None,
                    limit: None,
                    participant: None,
                    dialogue: false,
                },
                "{role:?} must forward `of` instead of silently dropping it"
            );
        }
    }
}

#[test]
fn cli_and_mcp_route_every_task_role_at_every_tier() {
    for role in MemberRole::TAKING {
        for tier in Tier::ALL {
            let args = ["task", "new", "Logo", "--brief", "Draw", "--role", role.word(), "--tier", tier.word()]
                .map(str::to_owned);
            let cli = crate::args::parse(&args, Path::new("/work/demo")).unwrap().command;
            let mcp = call_for(
                MemberRole::Chief,
                "task_new",
                &json!({
                    "title":"Logo", "brief":"Draw", "role":role.word(), "tier":tier.word()
                }),
            )
            .unwrap();
            assert_eq!(cli, crate::args::Command::Call(mcp));
        }
    }
}

/// `task_new` offers the roles a task may be given by, from the selectable ones alone: the
/// Architect / Advisor once, as `architect`. A call that names
/// `advisor` all the same is refused with where its work went, and nothing is sent.
#[test]
fn task_new_offers_the_selectable_roles_and_refuses_advisor_with_where_it_went() {
    let offered = |role: MemberRole| -> Vec<String> {
        let tools = tools_for(role);
        let task_new = tools.as_array().unwrap().iter().find(|tool| tool["name"] == "task_new").unwrap().clone();
        let words = task_new["inputSchema"]["properties"]["role"]["enum"].as_array().unwrap().clone();
        let description = task_new["inputSchema"]["properties"]["role"]["description"].as_str().unwrap().to_owned();
        assert!(description.contains("Architect / Advisor is read-only by default"), "{description}");
        assert!(description.contains("Video generates videos."), "{description}");
        assert!(!description.contains("advisor researches"), "{description}");
        words.iter().map(|word| word.as_str().unwrap().to_owned()).collect()
    };
    let taking: Vec<String> = MemberRole::TAKING.iter().map(|role| role.word().to_owned()).collect();
    assert_eq!(taking, ["worker", "frontend", "architect", "reviewer", "tester", "designer", "video"]);
    assert_eq!(offered(MemberRole::Chief), taking);

    let asked =
        |role: &str| call_for(MemberRole::Chief, "task_new", &json!({"title": "t", "brief": "b", "role": role}));
    let refused = asked("advisor").unwrap_err();
    assert_eq!(refused.code, CatalogError::INVALID_ARGUMENT);
    assert_eq!(
        refused.message,
        "the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead"
    );
    for not_a_task_role in ["chief", "counsel", "lead", "painter"] {
        let refused = asked(not_a_task_role).unwrap_err();
        assert_eq!(refused.message, format!("a task's role is {}, not {not_a_task_role}", MemberRole::taking_words()));
    }
    assert!(matches!(asked("architect"), Ok(BoardCall::TaskNew { role: Some(MemberRole::Architect), .. })));
    // `@advisor` stays a name the person may give a task to; an agent names nobody (`TEAM-4`).
    let named = call_for(MemberRole::Chief, "task_new", &json!({"title": "t", "brief": "b", "to": "advisor"}));
    assert_eq!(named.unwrap_err().code, CatalogError::INVALID_ARGUMENT);
    assert!(matches!(
        crate::args::parse(
            &["task", "new", "t", "--to", "advisor"].map(str::to_owned),
            std::path::Path::new("/work/demo")
        )
        .unwrap()
        .command,
        crate::args::Command::Call(BoardCall::TaskNew { assignee: Some(ref to), role: None, .. }) if to == "advisor"
    ));
}

/// Blocker 5 & Polish 11 (`T-1500`): malformed MCP memory/summary payloads NEVER echo raw
/// malformed values in error messages, and `memory_search` explicitly documents `--history` as
/// superseded and cancelled memory entries alongside current memory (never raw board history).
#[test]
fn t1500_b5_p11_mcp_memory_validation_never_echoes_values_and_history_wording_is_explicit() {
    let sentinel = "SECRET_CANARY_DO_NOT_ECHO_999";
    let bad_calls = [
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "summary": [sentinel] })),
        (
            MemberRole::Chief,
            "memory_save",
            json!({ "kind": "finding", "topic": "risk", "summary": { "leak": sentinel } }),
        ),
        (MemberRole::Chief, "memory_save", json!({ "kind": sentinel, "topic": "risk" })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": sentinel })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "basis": sentinel })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "limitation": sentinel })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "attempt", "topic": "change", "attempt": sentinel })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "verification", "topic": "test", "verdict": sentinel })),
        (MemberRole::Worker, "task_finish", json!({ "result": "done", "memory": sentinel })),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "summary": [sentinel] } }),
        ),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "SECRET_KEY_CANARY": sentinel } }),
        ),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": sentinel } }),
        ),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": [sentinel] } }),
        ),
        (MemberRole::Chief, "memory_withdraw", json!(sentinel)),
        (MemberRole::Chief, "memory_withdraw", json!([sentinel])),
        (MemberRole::Chief, "memory_withdraw", json!({ "handle": sentinel })),
        (MemberRole::Chief, "memory_withdraw", json!({ "handle": [sentinel] })),
        (MemberRole::Chief, "memory_withdraw", json!({ "handle": "M-1", "SECRET_KEY_CANARY": sentinel })),
    ];
    for (role, tool, args) in bad_calls {
        let err = call_for(role, tool, &args).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
        assert!(!err.message.contains(sentinel), "{tool} echoed malformed value: {}", err.message);
        assert!(!err.message.contains("SECRET_KEY_CANARY"), "{tool} echoed unknown key: {}", err.message);
    }
    // Missing or null `handle` on `memory_withdraw` is rejected cleanly with `MISSING_ARGUMENT`.
    for missing in [json!({}), json!({ "handle": null })] {
        let err = call_for(MemberRole::Chief, "memory_withdraw", &missing).unwrap_err();
        assert_eq!(err.code, CatalogError::MISSING_ARGUMENT, "{missing}: {err:?}");
    }
    // Verify `memory_search` MCP schema explicitly states `--history` semantics.
    let tools = tools_for(MemberRole::Chief);
    let mem_search = tools.as_array().unwrap().iter().find(|t| t["name"] == "memory_search").unwrap();
    let hist_desc = mem_search["inputSchema"]["properties"]["history"]["description"].as_str().unwrap();
    assert!(
        hist_desc.contains("superseded, withdrawn, and cancelled memory entries alongside current memory")
            && hist_desc.contains("never raw board history"),
        "unexpected history schema description: {hist_desc}"
    );
    // Verify `memory_withdraw` schema enforces `additionalProperties: false` and required `handle`.
    let mem_withdraw = tools.as_array().unwrap().iter().find(|t| t["name"] == "memory_withdraw").unwrap();
    assert_eq!(mem_withdraw["inputSchema"]["additionalProperties"], json!(false));
    assert_eq!(mem_withdraw["inputSchema"]["required"], json!(["handle"]));
}

/// Finding 3 (`T-1506`): ALL W2B MCP arguments (`memory_search.{history,limit}`,
/// `task_new.{checks,blind}`, `task_edit.checks`, plus `memory_save`, `task_finish.memory`) must use type-only no-echo validation so malformed raw JSON keys/values
/// never leak into MCP error messages.
#[test]
fn t1506_b5_all_w2b_mcp_arguments_validate_without_echoing_canaries() {
    let canaries = ["PRIVATE_KEY_CANARY", "SECRET_KEY", "VALUE_CANARY"];
    let bad_calls = [
        (MemberRole::Chief, "memory_search", json!({ "history": { "PRIVATE_KEY_CANARY": "VALUE_CANARY" } })),
        (MemberRole::Chief, "memory_search", json!({ "limit": ["VALUE_CANARY"] })),
        (MemberRole::Chief, "memory_search", json!({ "limit": 0 })),
        (MemberRole::Chief, "memory_search", json!({ "limit": -7 })),
        (
            MemberRole::Chief,
            "task_new",
            json!({ "title": "t", "brief": "b", "checks": { "SECRET_KEY": "VALUE_CANARY" } }),
        ),
        (
            MemberRole::Chief,
            "task_new",
            json!({ "title": "t", "brief": "b", "checks": [{ "SECRET_KEY": "VALUE_CANARY" }] }),
        ),
        (MemberRole::Chief, "task_new", json!({ "title": "t", "brief": "b", "blind": "VALUE_CANARY" })),
        (MemberRole::Chief, "task_edit", json!({ "task_id": "T-1", "checks": { "SECRET_KEY": "VALUE_CANARY" } })),
        (
            MemberRole::Chief,
            "task_edit",
            json!({ "task_id": "T-1", "checks": [{ "PRIVATE_KEY_CANARY": "VALUE_CANARY" }] }),
        ),
        (MemberRole::Chief, "memory_search", json!({ "id": "VALUE_CANARY" })),
        (MemberRole::Chief, "memory_search", json!({ "task_id": "VALUE_CANARY" })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "supersedes": "VALUE_CANARY" })),
        (MemberRole::Chief, "memory_save", json!({ "kind": "finding", "topic": "risk", "task_id": "VALUE_CANARY" })),
        (MemberRole::Chief, "task_new", json!({ "title": "t", "brief": "b", "checks": ["VALUE_CANARY"] })),
        (MemberRole::Chief, "task_edit", json!({ "task_id": "T-1", "checks": ["VALUE_CANARY"] })),
        (MemberRole::Chief, "memory_withdraw", json!({ "handle": "VALUE_CANARY" })),
        (MemberRole::Chief, "memory_withdraw", json!({ "handle": "M-1", "PRIVATE_KEY_CANARY": "VALUE_CANARY" })),
        (MemberRole::Chief, "memory_withdraw", json!(["VALUE_CANARY"])),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": "VALUE_CANARY" } }),
        ),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "memory": { "kind": "finding", "topic": "risk", "supersedes": null } }),
        ),
        (
            MemberRole::Worker,
            "task_finish",
            json!({ "result": "done", "supersedes": "M-1", "memory": { "kind": "finding", "topic": "risk" } }),
        ),
        (MemberRole::Worker, "task_finish", json!({ "result": "done", "supersedes": "VALUE_CANARY" })),
    ];
    for (role, tool, args) in bad_calls {
        let err = call_for(role, tool, &args).unwrap_err();
        assert_eq!(err.code, CatalogError::INVALID_ARGUMENT, "{tool}: {err:?}");
        for canary in canaries {
            assert!(!err.message.contains(canary), "{tool} echoed canary {canary:?}: {}", err.message);
        }
    }
}

#[test]
fn browser_tool_is_strictly_one_tool_gated_on_browser_use_for_every_role() {
    let all_roles = MemberRole::ALL;
    for role in all_roles {
        // Default (`browser_use = false`): NEVER present.
        assert!(!tool_names_for(role).contains(&"browser"), "{role:?} must hide browser by default");
        assert!(!tool_names_for_with(role, false).contains(&"browser"), "{role:?}");
        let err = call_for_with(role, false, "browser", &json!({ "action": "inspect" })).unwrap_err();
        assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{role:?}: {err:?}");

        // Enabled (`browser_use = true`): strictly ONE `browser` tool.
        let names = tool_names_for_with(role, true);
        let browser_tools: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| name.contains("browser") || name.contains("devtools") || name.contains("cdp"))
            .collect();
        assert_eq!(browser_tools, vec!["browser"], "{role:?} must see strictly one `browser` tool");
        assert!(call_for_with(role, true, "browser", &json!({ "action": "inspect" })).is_ok(), "{role:?}");
    }
}

#[test]
fn desktop_tool_is_strictly_one_tool_gated_on_computer_use_for_every_role() {
    let all_roles = MemberRole::ALL;
    for role in all_roles {
        assert!(!tool_names_for(role).contains(&"desktop"), "{role:?} must hide desktop by default");
        assert!(!tool_names_for_capabilities(role, true, false).contains(&"desktop"), "{role:?}");
        let err = call_for_capabilities(role, false, false, "desktop", &json!({ "op": "status" })).unwrap_err();
        assert_eq!(err.code, CatalogError::UNKNOWN_TOOL, "{role:?}: {err:?}");

        let names = tool_names_for_capabilities(role, false, true);
        let desktop_tools: Vec<&str> = names.iter().copied().filter(|name| name.contains("desktop")).collect();
        assert_eq!(desktop_tools, vec!["desktop"], "{role:?} must see strictly one `desktop` tool");
        assert!(call_for_capabilities(role, false, true, "desktop", &json!({ "op": "status" })).is_ok(), "{role:?}");
    }
}

#[test]
fn m5019_architect_advisor_wording_is_synced_in_catalog_and_cli_help() {
    let snippets = [
        "Worker does the work: code with its tests, writing, analysis.",
        "Frontend builds and tests UI.",
        "Architect / Advisor is read-only by default",
        "writes design files only when asked.",
        "Worker and Frontend handle implementation",
    ];
    let role = MemberRole::Chief;
    let schema = tool_schema(role, "task_new");
    assert!(schema["inputSchema"]["properties"]["tier"]["description"].as_str().unwrap().contains("lowest tier"));
    let desc = schema["inputSchema"]["properties"]["role"]["description"].as_str().unwrap();
    for snippet in snippets {
        assert!(desc.contains(snippet), "{role:?} task_new role desc missing {snippet:?}: {desc}");
    }
    let usage = crate::args::USAGE.split_whitespace().collect::<Vec<_>>().join(" ");
    for snippet in snippets {
        assert!(usage.contains(snippet), "USAGE missing {snippet:?}: {usage}");
    }
}
