use cf_proto::{BoardView, MemberRole, ProjectView, TaskOutcome, TaskState, TaskView, Tier};

use super::*;

#[test]
fn claude_quota_hooks_are_private_bounded_and_silent() {
    let tmp = tempfile::tempdir().unwrap();
    let status = tmp.path().join("statusline-quota.json");
    let failure = tmp.path().join("stop-failure.json");
    let mut env =
        Env::from_pairs([("CF4_QUOTA_SIDECAR", status.as_os_str()), ("CF4_STOP_FAILURE_SIDECAR", failure.as_os_str())]);
    let profile = "claude:sub:0123456789abcdef";
    env.set("CF4_CLAUDE_SCOPE_KEY", profile);
    #[cfg(unix)]
    env.set(cf_harness::claude::USER_STATUSLINE_CMD, "printf 'line: '; cat; printf 'ignored' >&2");
    let invoke = |mode: &str, data: &[u8]| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &["session-role".into(), mode.into()],
            &env,
            tmp.path(),
            &mut std::io::Cursor::new(data),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        assert!(err.is_empty());
        out
    };
    let input = br#"{"rate_limits":{"five_hour":{"used_percentage":93}},"prompt":"private!"}"#;
    let output = invoke("--status-line", input);
    #[cfg(unix)]
    assert_eq!(output, [b"line: ".as_slice(), input].concat());
    #[cfg(windows)]
    assert!(output.is_empty());
    let saved = std::fs::read_to_string(&status).unwrap();
    let row: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(row["scope_key"], profile);
    assert_eq!(row["windows"][0]["usedPct"], 93.0);
    assert_eq!(row.as_object().unwrap().len(), 6);
    assert!(!saved.contains("private!"));
    let event = br#"{"hook_event_name":"StopFailure","error_type":"rate_limit","error_message":"You've hit your weekly limit |private!"}"#;
    assert!(invoke("--stop-failure", event).is_empty());
    let saved = std::fs::read_to_string(&failure).unwrap();
    let row: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(row["refused"], "usage");
    assert_eq!(row.as_object().unwrap().len(), 4);
    assert!(!saved.contains("private!"));
    #[cfg(unix)]
    for file in [&status, &failure] {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    for (mode, file, n) in [("--status-line", status, 256), ("--stop-failure", failure, 64)] {
        std::fs::remove_file(&file).unwrap();
        assert!(invoke(mode, &vec![b' '; n * 1024 + 1]).is_empty());
        assert!(!file.exists());
    }
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}

/// `T-606`: the text of a draft revised, of the person's edit at approval and of a decline's
/// reason, from stdin or a file, is what goes to the host; an approval given no text there
/// is refused rather than sent as the draft it did not edit.
#[test]
fn a_drafts_text_from_stdin_or_a_file_is_what_is_sent() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("edit.txt"), "The person's edit.\n").unwrap();
    let read = |line: &[&str], stdin: &str| -> Result<BoardCall, String> {
        let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
        let mut invocation = args::parse(&words, tmp.path())?;
        apply_text_source(&mut invocation, tmp.path(), &mut std::io::Cursor::new(stdin.as_bytes().to_vec()))?;
        match invocation.command {
            Command::Call(call) => Ok(call),
            other => Err(format!("{other:?}")),
        }
    };
    let id = || "m-4".to_owned();
    assert_eq!(
        read(&["message", "revise", "m-4", "-"], "Line one.\nLine two.\n").unwrap(),
        BoardCall::MessageRevise { message_id: id(), body: "Line one.\nLine two.".to_owned() }
    );
    assert!(read(&["message", "revise", "m-4", "-"], "  \n").unwrap_err().contains("empty"));
    assert_eq!(
        read(&["message", "approve", "m-4", "--reviewed", "1", "--file", "edit.txt"], "").unwrap(),
        BoardCall::MessageApprove { message_id: id(), body: Some("The person's edit.".to_owned()), reviewed: Some(1) }
    );
    assert_eq!(
        read(&["message", "approve", "m-4", "-"], "Edited.\n").unwrap(),
        BoardCall::MessageApprove { message_id: id(), body: Some("Edited.".to_owned()), reviewed: None }
    );
    assert!(read(&["message", "approve", "m-4", "-"], "\n").unwrap_err().contains("empty"));
    assert_eq!(
        read(&["message", "decline", "m-4", "-"], "Covered already.\n").unwrap(),
        BoardCall::MessageDecline { message_id: id(), reason: Some("Covered already.".to_owned()) }
    );
    assert_eq!(
        read(&["message", "decline", "m-4", "-"], "").unwrap(),
        BoardCall::MessageDecline { message_id: id(), reason: None }
    );
    // What the Consensus Group writes, as its guidance tells a terminal without the tools to.
    let (round, body) = (Some(2), || "The person's edit.".to_owned());
    for (line, call) in [
        (vec!["reply", "--round", "2"], BoardCall::ConsensusReply { round, body: body() }),
        (vec!["clarify", "--round", "2"], BoardCall::ConsensusClarify { round, body: body() }),
        (vec!["amend", "--round", "2"], BoardCall::ConsensusAmend { round, body: body() }),
        (vec!["close", "--round", "2"], BoardCall::ConsensusClose { round, synthesis: Some(body()) }),
    ] {
        let with = |source: &[&'static str]| [&["consensus"], line.as_slice(), source].concat();
        assert_eq!(read(&with(&["-"]), "The person's edit.\n").unwrap(), call);
        assert_eq!(read(&with(&["--file", "edit.txt"]), "").unwrap(), call);
        assert!(read(&with(&["-"]), "\n").unwrap_err().contains("empty"), "{line:?}");
    }
    let draft = "routine draft --name N --members c1 --days mon --times 09:00 --timezone UTC";
    for (source, stdin) in [(["--prompt", "-"], "The person's edit.\n"), (["--file", "edit.txt"], "")] {
        let line: Vec<&str> = draft.split(' ').chain(source).collect();
        let BoardCall::RoutineDraft { routine } = read(&line, stdin).unwrap() else { panic!("not a draft") };
        assert_eq!(routine.prompt, "The person's edit.");
    }
    let empty: Vec<&str> = draft.split(' ').chain(["--prompt", "-"]).collect();
    assert!(read(&empty, "\n").unwrap_err().contains("the prompt is empty"));
    let BoardCall::ConsensusAsk { question, .. } = read(&["consensus", "ask", "-"], "Which store?\n").unwrap() else {
        panic!("not an ask")
    };
    assert_eq!(question.as_deref(), Some("Which store?"));
}

fn message(n: i64) -> cf_proto::MessageView {
    cf_proto::MessageView {
        id: cf_proto::board::message_label(n),
        from: "chief".to_owned(),
        from_role: None,
        to: "w1".to_owned(),
        task_id: None,
        kind: cf_proto::MessageKind::Note,
        body: format!("body {n}"),
        reply_to: None,
        created_at_ms: 0,
        withheld: None,
        read_at_ms: None,
        unreached: false,
        revision: None,
        truncated: false,
    }
}

/// A host's log of `m-1`..`m-<count>`, paged `size` at a time as `Board::log_page` pages it.
fn paged_host(count: i64, size: usize) -> impl FnMut(BoardCall) -> Result<BoardReply, String> {
    move |call| {
        let BoardCall::LogPage { task_id: None, before_id, limit: None, find: None, .. } = call else {
            return Err(format!("not a whole-log page: {call:?}"));
        };
        let before = before_id.map_or(count + 1, |id| cf_proto::board::parse_label('m', &id).unwrap());
        let older: Vec<i64> = (1..before.min(count + 1)).collect();
        let page = &older[older.len().saturating_sub(size)..];
        Ok(BoardReply::LogPage {
            messages: page.iter().copied().map(message).collect(),
            has_more: older.len() > page.len(),
        })
    }
}

fn ids(reply: &BoardReply) -> Vec<String> {
    let BoardReply::LogPage { messages, has_more: false } = reply else {
        panic!("not one whole page: {reply:?}");
    };
    messages.iter().map(|m| m.id.clone()).collect()
}

#[test]
fn the_whole_log_is_read_page_by_page_back_to_its_start_oldest_first() {
    let mut asked = Vec::new();
    let mut host = paged_host(5, 2);
    let whole = read_whole_log(|call| {
        if let BoardCall::LogPage { before_id, .. } = &call {
            asked.push(before_id.clone());
        }
        host(call)
    })
    .unwrap();
    assert_eq!(ids(&whole), ["m-1", "m-2", "m-3", "m-4", "m-5"]);
    assert_eq!(asked, [None, Some("m-4".to_owned()), Some("m-2".to_owned())]);
    // One page, or none written yet: one call.
    assert_eq!(ids(&read_whole_log(paged_host(3, 50)).unwrap()), ["m-1", "m-2", "m-3"]);
    assert!(ids(&read_whole_log(paged_host(0, 50)).unwrap()).is_empty());
}

#[test]
fn a_host_that_pages_badly_is_refused_never_looped_on() {
    // Older messages remain, and the page is empty.
    let empty = read_whole_log(|_| Ok(BoardReply::LogPage { messages: Vec::new(), has_more: true }));
    assert!(empty.unwrap_err().contains("empty page"));
    // The same page again and again: asked twice, then refused.
    let mut calls = 0;
    let stuck = read_whole_log(|_| {
        calls += 1;
        Ok(BoardReply::LogPage { messages: vec![message(4), message(5)], has_more: true })
    });
    assert!(stuck.unwrap_err().contains("not older"));
    assert_eq!(calls, 2);
    // Older is said by number, not text: `m-9` after `m-10` is read on, `m-11` after it refused.
    let mut pages = vec![vec![message(10)], vec![message(9)], vec![message(11)]].into_iter();
    let forward = read_whole_log(|_| Ok(BoardReply::LogPage { messages: pages.next().unwrap(), has_more: true }));
    assert!(forward.unwrap_err().contains("began at m-11"));
    // An id that is no message's: refused in fixed words, naming no id as the host gave it
    // (`BC-01`); one that reads back is named as made anew from its number.
    for id in ["x", "rg-SECRET /Users/someone/board.db", "m-1\u{1b}[2J"] {
        let odd = read_whole_log(|_| {
            Ok(BoardReply::LogPage {
                messages: vec![cf_proto::MessageView { id: id.to_owned(), ..message(1) }],
                has_more: true,
            })
        })
        .unwrap_err();
        assert_eq!(odd, "the host gave a message id cf4 cannot read back from; the log was not read whole");
    }
    let mut pages =
        vec![vec![message(10)], vec![cf_proto::MessageView { id: " M-0011 ".to_owned(), ..message(1) }]].into_iter();
    let forward = read_whole_log(|_| Ok(BoardReply::LogPage { messages: pages.next().unwrap(), has_more: true }));
    assert_eq!(
        forward.unwrap_err(),
        "the host's page before m-10 began at m-11, which is not older; the log was not read whole"
    );
    // Another reply, or a refusal: given back as it is.
    assert!(read_whole_log(|_| Ok(BoardReply::Heard)).unwrap_err().contains("something else"));
    assert_eq!(read_whole_log(|_| Err("not allowed".to_owned())).unwrap_err(), "not allowed");
}

#[test]
fn a_call_that_changes_the_board_carries_an_op_id_and_one_that_only_looks_does_not() {
    let name = || "w1".to_owned();
    let changes = [
        BoardCall::ProjectThreadStart { name: name(), description: None, fork: false, rules: None },
        BoardCall::ProjectRename { name: name(), workspace: false },
        BoardCall::ProjectDescribe { description: "Mine".to_owned() },
        BoardCall::ProjectRemove { expected_store_id: None, allow_delete_store: None },
        BoardCall::RuleSetSave {
            id: None,
            expected_revision: None,
            name: name(),
            rules: cf_proto::GlobalRules::default(),
        },
        BoardCall::RuleSetDelete { id: name(), expected_revision: String::new() },
        BoardCall::ThreadRulesSet {
            expected_revision: None,
            all: String::new(),
            roles: Vec::new(),
            consensus_coordinator: String::new(),
        },
        BoardCall::MemberChange {
            name: name(),
            new_name: None,
            harness: "claude".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
        BoardCall::MemberTier { name: name(), tier: Tier::Standard },
        BoardCall::MemberRetry { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
        BoardCall::MemberVerifyAccess { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
        BoardCall::MemberRetrySchedule {
            name: name(),
            key: cf_proto::RetryKey { incident: 1, version: 1 },
            at_ms: None,
        },
        BoardCall::MemberRetryCancel { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
        BoardCall::ProjectRetryQuota,
        BoardCall::TaskAssign { task_id: "T-1".to_owned(), member: None, role: None, tier: Some(Tier::Light) },
        BoardCall::TaskDelete { task_id: "T-1".to_owned() },
        BoardCall::TasksDeleteFinished,
        BoardCall::Inbox,
        BoardCall::QuestionDismiss { message_id: "m-1".to_owned() },
        BoardCall::MessageApprove { message_id: "m-1".to_owned(), body: None, reviewed: None },
        BoardCall::MessageRevise { message_id: "m-1".to_owned(), body: "Revised.".to_owned() },
        BoardCall::MessageDecline { message_id: "m-1".to_owned(), reason: None },
    ];
    for call in &changes {
        assert!(call.is_durable_mutation(), "{call:?} changes the board");
    }
    let looks = [
        BoardCall::Show { tasks: None },
        BoardCall::LogPage {
            task_id: None,
            before_id: None,
            limit: None,
            find: None,
            compact: false,
            message_id: None,
        },
        BoardCall::ForYou,
        BoardCall::ProjectList,
        BoardCall::RuleSetsList,
        BoardCall::ThreadRulesGet,
    ];
    for call in &looks {
        assert!(!call.is_durable_mutation() && call.is_read_only(), "{call:?} only looks");
    }
}

/// What a made-up host does with each board call it reads.
#[derive(Clone, Copy)]
enum Does {
    /// Closes the whole connection, the call unanswered.
    Drops,
    Refuses,
    Answers,
    /// Answers with this error code and these words.
    Errs {
        code: &'static str,
        message: &'static str,
    },
    /// Answers with something that is not the board's reply.
    Pongs,
    /// Answers an ask for team news with this news, under the revision `r-1`, or with none where it
    /// is empty; any other call with no news.
    News {
        news: &'static str,
    },
    /// Answers the hook between tool calls that this many messages wait, and says it beside any
    /// other call's reply: for an action of the browser's, that it was not done.
    #[cfg(unix)]
    Waits {
        count: u32,
    },
    /// Answers the hook between tool calls that one message waits and that the session lost its role.
    #[cfg(unix)]
    LostItsRole,
    /// Greets, and answers no call.
    #[cfg(unix)]
    Hangs,
    /// Answers with a page of the log whose one message has this id, older ones remaining.
    /// Only the socket tests use it, and they run on Unix alone.
    #[cfg(unix)]
    Pages {
        id: &'static str,
    },
}

/// A made-up host on an in-memory connection: it greets, hands each board call to `heard`,
/// then does with it what `does` says.
async fn made_up_host(
    does: Does,
    heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
) -> Result<HostClient, String> {
    made_up_host_named(does, "h1", "b1", heard).await
}

/// As [`made_up_host`], of this host and boot id.
async fn made_up_host_named(
    does: Does,
    host_id: &'static str,
    boot_id: &'static str,
    heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
) -> Result<HostClient, String> {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    tokio::spawn(serve_made_up(theirs, does, host_id, boot_id, heard));
    let (session, _) =
        HostSession::from_stream(ours, HelloOptions::local("cf4-test")).await.map_err(|e| e.to_string())?;
    Ok(HostClient::from_session(session))
}

/// A made-up host's side of one connection `theirs`.
async fn serve_made_up<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static>(
    theirs: S,
    does: Does,
    host_id: &'static str,
    boot_id: &'static str,
    heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
) {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let (read, mut write) = tokio::io::split(theirs);
    let mut lines = tokio::io::BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Some(frame) = made_up_answer(&line, does, host_id, boot_id, &heard) else {
            return;
        };
        if write.write_all(frame.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A made-up host's answer to the frame `line`, as a line to write; none where it closes
/// the connection.
fn made_up_answer(
    line: &str,
    does: Does,
    host_id: &'static str,
    boot_id: &'static str,
    heard: &tokio::sync::mpsc::UnboundedSender<HostRequest>,
) -> Option<String> {
    let Ok(cf_host::server::WireFrame::Request { id, req }) = serde_json::from_str(line) else {
        return None;
    };
    let res = match req {
        HostRequest::Hello { .. } => serde_json::from_value(serde_json::json!({
            "kind": "hello",
            "protocol_version": cf_proto::PROTOCOL_VERSION,
            "min_protocol": cf_proto::PROTOCOL_VERSION,
            "max_protocol": cf_proto::PROTOCOL_VERSION,
            "host_id": host_id,
            "boot_id": boot_id,
            "host_version": "4.0.0",
            "host_pid": 1,
        }))
        .unwrap(),
        req @ HostRequest::Board { .. } => {
            let asks_news = matches!(&req, HostRequest::Board { call: BoardCall::TeamNews { told: None, .. }, .. });
            let gives_news = asks_news && !matches!(does, Does::News { news: "" });
            #[cfg(unix)]
            let mid_turn = matches!(&req, HostRequest::Board { call: BoardCall::MidTurnCheck, .. });
            #[cfg(unix)]
            let browses = matches!(&req, HostRequest::Board { call: BoardCall::BrowserRun { .. }, .. });
            let _ = heard.send(req);
            match does {
                Does::Drops => return None,
                Does::Refuses => HostResponse::Error { code: "refused".to_owned(), message: "not yours".to_owned() },
                Does::Answers => HostResponse::Board { reply: Box::new(BoardReply::Heard), waiting: 0 },
                Does::Errs { code, message } => {
                    HostResponse::Error { code: code.to_owned(), message: message.to_owned() }
                }
                Does::Pongs => HostResponse::Pong,
                Does::News { news } => HostResponse::Board {
                    reply: Box::new(BoardReply::TeamNews {
                        news: gives_news.then(|| news.to_owned()),
                        revision: gives_news.then(|| "r-1".to_owned()),
                    }),
                    waiting: 0,
                },
                #[cfg(unix)]
                Does::Waits { count } if mid_turn => {
                    HostResponse::Board { reply: Box::new(BoardReply::MidTurn { count, read_role: false }), waiting: 0 }
                }
                #[cfg(unix)]
                Does::LostItsRole => HostResponse::Board {
                    reply: Box::new(if mid_turn {
                        BoardReply::MidTurn { count: 1, read_role: true }
                    } else {
                        BoardReply::Heard
                    }),
                    waiting: 0,
                },
                #[cfg(unix)]
                Does::Waits { count } => {
                    let reply = if browses {
                        BoardReply::BrowserAction { result: cf_proto::BrowserActionResult::default() }
                    } else {
                        BoardReply::Heard
                    };
                    HostResponse::Board { reply: Box::new(reply), waiting: count }
                }
                // An empty line, which a client passes over.
                #[cfg(unix)]
                Does::Hangs => return Some("\n".to_owned()),
                #[cfg(unix)]
                Does::Pages { id } => HostResponse::Board {
                    reply: Box::new(BoardReply::LogPage {
                        messages: vec![cf_proto::MessageView { id: id.to_owned(), ..message(1) }],
                        has_more: true,
                    }),
                    waiting: 0,
                },
            }
        }
        other => HostResponse::Error { code: "unknown".to_owned(), message: format!("{other:?}") },
    };
    Some(serde_json::to_string(&cf_host::server::WireFrame::Response { id, res }).unwrap() + "\n")
}

/// A line on a host that does `first`, made anew on one that does `then`; how many times it
/// was made anew; and every board call either host heard.
async fn line_on(
    first: Does,
    then: Does,
) -> (Line, Rc<std::cell::Cell<u32>>, tokio::sync::mpsc::UnboundedReceiver<HostRequest>) {
    line_between((first, "h1", "b1"), (then, "h1", "b1")).await
}

/// As [`line_on`], each host with its host and boot id.
async fn line_between(
    (first, host, boot): (Does, &'static str, &'static str),
    (then, next_host, next_boot): (Does, &'static str, &'static str),
) -> (Line, Rc<std::cell::Cell<u32>>, tokio::sync::mpsc::UnboundedReceiver<HostRequest>) {
    let (tell, heard) = tokio::sync::mpsc::unbounded_channel();
    let made = Rc::new(std::cell::Cell::new(0));
    let counted = Rc::clone(&made);
    let client = made_up_host_named(first, host, boot, tell.clone()).await.unwrap();
    let reconnect: Reconnect = Box::new(move || {
        counted.set(counted.get() + 1);
        let made = made_up_host_named(then, next_host, next_boot, tell.clone());
        Box::pin(
            async move { made.await.map_err(|_| CallError::transport(TransportKind::Unavailable, "no made-up host")) },
        )
    });
    let line =
        Line { member: Some("w1".to_owned()), project: Some("demo".to_owned()), ..Line::new(client, Some(reconnect)) };
    (line, made, heard)
}

fn approve(reviewed: Option<u32>) -> BoardCall {
    BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: None, reviewed }
}

#[tokio::test]
async fn draft_retry_refuses_a_replacement_host() {
    for call in [
        approve(Some(1)),
        approve(None),
        BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: Some("Edit.".to_owned()), reviewed: None },
        BoardCall::MessageDecline { message_id: "m-7".to_owned(), reason: None },
        BoardCall::MessageRevise { message_id: "m-7".to_owned(), body: "New.".to_owned() },
    ] {
        let (mut line, made, mut heard) = line_between((Does::Drops, "h1", "b1"), (Does::Answers, "h2", "b2")).await;
        line.member = matches!(call, BoardCall::MessageRevise { .. }).then(|| "counsel".to_owned());
        let original = line.client();
        let reply = within(&line, call.clone()).await;
        let asked = all(&mut heard);
        assert_eq!(made.get(), 1);
        assert_eq!(asked.len(), 1, "{reply:?}: {asked:?}");
        assert!(matches!(&asked[0], HostRequest::Board { call: sent, op_id: Some(_), .. } if sent == &call));
        assert!(Rc::ptr_eq(&original, &line.client()));
        let failed = reply.unwrap_err();
        assert!(failed.contains("different host") && failed.contains("is not known"), "{failed}");
        assert!(failed.contains("original host") && failed.contains("cf4 history --message m-7"), "{failed}");
    }
}

#[tokio::test]
async fn draft_retry_needs_a_known_host_id_on_both_connections() {
    for (host, next_host) in [("", "h2"), ("h1", ""), ("", ""), (" ", " ")] {
        let (mut line, _, mut heard) = line_between((Does::Drops, host, "b1"), (Does::Answers, next_host, "b2")).await;
        line.member = None;
        let original = line.client();
        let reply = within(&line, approve(None)).await;
        let asked = all(&mut heard);
        assert_eq!(asked.len(), 1, "{reply:?}: {asked:?}");
        assert!(Rc::ptr_eq(&original, &line.client()));
        let failed = reply.unwrap_err();
        assert!(failed.contains("identity") && failed.contains("is not known"), "{failed}");
        assert!(failed.contains("original host") && failed.contains("cf4 history --message m-7"), "{failed}");
    }
}

/// Every host of this protocol takes every call of it: each goes to one that advertises nothing.
#[tokio::test]
async fn a_call_goes_to_any_host_of_this_protocol() {
    let (line, _, mut heard) = line_on(Does::Answers, Does::Answers).await;
    let inspect = cf_proto::BrowserAction::Inspect;
    let calls = [
        approve(Some(1)),
        BoardCall::ProjectArchive,
        BoardCall::TaskFinish {
            task_id: None,
            result: "Partial".to_owned(),
            outcome: Some(TaskOutcome::Partial),
            memory: None,
        },
        BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        BoardCall::NativeSpecList { status: None },
        BoardCall::ProjectThreadStart { name: "Billing".to_owned(), description: None, fork: true, rules: None },
        BoardCall::ProjectRename { name: "Site".to_owned(), workspace: true },
        BoardCall::ConsensusSearch { query: Some("SQLite".to_owned()), before: None, limit: None },
        BoardCall::RoutineList,
        routine_on_demand_drafted(),
        BoardCall::BrowserRun { target: cf_proto::BrowserTarget::Isolated, action: inspect },
        BoardCall::DesktopRun { op: cf_proto::DesktopOp::Screenshot { window_handle: "win-1".to_owned() } },
    ];
    for call in calls {
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: sent, .. }] if *sent == call));
    }
}

/// Closed under, it is sent once more, as it was, to the same host started anew.
#[tokio::test]
async fn draft_retry_after_a_reboot_keeps_the_op_id() {
    let (mut line, made, mut heard) = line_between((Does::Drops, "h1", "b1"), (Does::Answers, "h1", "b2")).await;
    line.member = None;
    assert_eq!(within(&line, approve(Some(2))).await, Ok(BoardReply::Heard));
    assert_eq!(made.get(), 1);
    let asked = all(&mut heard);
    assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]), "{asked:?}");
    assert_eq!(asked[0], asked[1]);
}

/// A Counsel's draft of a routine that only the person runs.
fn routine_on_demand_drafted() -> BoardCall {
    let schedule = cf_proto::RoutineSchedule::on_demand();
    routines_cmd::draft("Audit".to_owned(), "What?".to_owned(), vec!["c1".to_owned()], false, schedule, None)
}

/// `m-4335`: a project's archiving or restoring, closed under, goes again with its `op_id`.
#[tokio::test]
async fn a_project_archived_or_restored_goes_again_with_its_op_id() {
    let archiving = [BoardCall::ProjectArchive, BoardCall::ProjectRestore];
    for call in archiving {
        let (line, made, mut heard) = line_between((Does::Drops, "h1", "b1"), (Does::Answers, "h1", "b2")).await;
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]), "{asked:?}");
        assert_eq!(asked[0], asked[1], "the same call, the same op_id");
    }
}

/// Blocker 4 (`T-1500`): ALL W2B reads (`MemorySearch`) and writes (`MemorySave`,
/// `TaskFinish` with `memory`, `TaskNew` with `checks`/`blind`, `TaskEdit` with
/// `checks`, a thread started, a routine drafted) require matching non-empty `host_id` across
/// reconnect; different `host_id` OR absent/empty `host_id` on either connection refuses retry
/// cleanly without sending a second request.
#[tokio::test]
async fn t1500_b4_w2b_reads_and_writes_require_matching_non_empty_host_id_on_retry() {
    use cf_proto::{MemoryContribution, MemoryKind, MemoryTopic};

    let contrib = MemoryContribution {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Gap,
        summary: Some("Found gap".to_owned()),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        supersedes: None,
    };
    let w2b_calls = [
        BoardCall::MemorySearch {
            query: Some("gap".to_owned()),
            task_id: None,
            kind: None,
            topic: None,
            handle: None,
            history: false,
            limit: None,
        },
        BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("Save gap".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            task_id: None,
            supersedes: None,
        },
        BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
        BoardCall::TaskFinish {
            task_id: None,
            result: "Done".to_owned(),
            outcome: None,
            memory: Some(contrib.clone()),
        },
        BoardCall::TaskNew {
            title: "Review".to_owned(),
            brief: "Check".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: Some(vec!["T-1".to_owned()]),
            specs: None,
            blind: false,
        },
        BoardCall::TaskNew {
            title: "Blind".to_owned(),
            brief: "Criteria".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: true,
        },
        BoardCall::TaskEdit {
            task_id: "T-2".to_owned(),
            brief: None,
            needs: None,
            checks: Some(vec!["T-1".to_owned()]),
        },
        BoardCall::ProjectThreadStart { name: "Billing".to_owned(), description: None, fork: true, rules: None },
        routine_on_demand_drafted(),
    ];

    for call in &w2b_calls {
        // Different host_id -> MUST refuse retry.
        let (line, made, mut heard) =
            line_between((Does::Drops, "host-a", "b1"), (Does::Answers, "host-b", "b2")).await;
        let err = within_typed(&line, call.clone()).await.unwrap_err();
        assert_eq!(err.code(), "HOST_CLOSED", "{call:?}: {err:?}");
        assert!(err.message().contains("different host"), "{call:?}: {}", err.message());
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 1, "{call:?}: must NOT retry on different host");

        // Absent/empty host_id on fresh OR original connection -> MUST refuse retry.
        for (h_orig, h_fresh) in [("host-a", ""), ("", "host-a")] {
            let (line, made, mut heard) =
                line_between((Does::Drops, h_orig, "b1"), (Does::Answers, h_fresh, "b2")).await;
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_CLOSED", "{call:?} ({h_orig:?}->{h_fresh:?}): {err:?}");
            assert!(err.message().contains("host identity could not be verified"), "{call:?}: {}", err.message());
            assert_eq!(made.get(), 1);
            assert_eq!(all(&mut heard).len(), 1, "{call:?}: must NOT retry with absent host_id");
        }

        // Same non-empty host_id across reboot (different boot_id) -> retries cleanly!
        let (line, made, mut heard) =
            line_between((Does::Drops, "host-a", "b1"), (Does::Answers, "host-a", "b2")).await;
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 2, "{call:?}: same host_id should retry cleanly");
    }
}

/// Every Native Spec call, the three that only look first (`[NS-02]`, `[NS-04]`).
fn native_spec_calls() -> (Vec<BoardCall>, Vec<BoardCall>) {
    use cf_proto::{NativeSpecPriority, NativeSpecStatus};
    let s = || "native-specs".to_owned();
    let reads = vec![
        BoardCall::NativeSpecList { status: None },
        BoardCall::NativeSpecGet { slug: s() },
        BoardCall::NativeSpecExport { slug: None },
    ];
    let writes = vec![
        BoardCall::NativeSpecCreate {
            slug: s(),
            title: s(),
            priority: NativeSpecPriority::High,
            objective: String::new(),
            body_md: String::new(),
            milestones: Vec::new(),
            criteria: Vec::new(),
        },
        BoardCall::NativeSpecUpdate {
            slug: s(),
            expected_revision: 1,
            title: None,
            priority: None,
            objective: Some(s()),
            body_md: None,
            milestones: None,
            criteria: None,
            recheck_seqs: vec![1],
        },
        BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
        BoardCall::NativeSpecCriterionAccept { slug: s(), seq: 1, accepted: true },
        BoardCall::NativeSpecLinkTask { slug: s(), task_id: "T-1".to_owned() },
        BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: "T-1".to_owned() },
        BoardCall::NativeSpecLinkMemory { slug: s(), handle: "M-1".to_owned() },
        BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: "M-1".to_owned() },
    ];
    (reads, writes)
}

/// `[NS-02]`: the eight Native Spec calls that change specs carry an `op_id`, the same when sent
/// again after the line closed; the three that only look carry none.
#[tokio::test]
async fn only_native_spec_writes_carry_an_op_id() {
    let (reads, writes) = native_spec_calls();
    let every = || reads.iter().chain(&writes);
    let (mut line, _, mut heard) = line_on(Does::Answers, Does::Answers).await;
    line.member = None;
    for call in every() {
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        let sent = all(&mut heard);
        let [HostRequest::Board { call: sent, op_id, .. }] = &sent[..] else { panic!("{sent:?}") };
        assert_eq!(sent, call);
        assert_eq!(op_id.is_some(), writes.contains(call), "{call:?}");
    }
    // Closed under, on the same host: sent once more, as it was.
    for call in every() {
        let (mut line, _, mut heard) = line_on(Does::Drops, Does::Answers).await;
        line.member = None;
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        let sent = all(&mut heard);
        assert_eq!(sent.len(), 2, "{call:?}");
        assert_eq!(sent[0], sent[1], "{call:?}: the same call, the same op_id");
    }
}

/// A spec's body read from stdin or a file is what is sent; read empty, nothing is sent.
#[test]
fn a_specs_body_from_stdin_or_a_file_is_what_is_sent() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("body.md"), "## Design\n\n```mermaid\ngraph TD; A-->B\n```\n").unwrap();
    let read = |line: &[&str], stdin: &str| -> Result<BoardCall, String> {
        let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
        let mut invocation = args::parse(&words, tmp.path())?;
        apply_text_source(&mut invocation, tmp.path(), &mut std::io::Cursor::new(stdin.as_bytes().to_vec()))?;
        match invocation.command {
            Command::Call(call) => Ok(call),
            other => Err(format!("{other:?}")),
        }
    };
    let created = read(&["spec", "create", "native-specs", "--title", "T", "--file", "body.md"], "").unwrap();
    assert!(
        matches!(&created, BoardCall::NativeSpecCreate { body_md, .. } if body_md == "## Design\n\n```mermaid\ngraph TD; A-->B\n```"),
        "{created:?}"
    );
    let updated =
        read(&["spec", "update", "native-specs", "--revision", "1", "--body", "-"], "Line one.\nLine two.\n").unwrap();
    assert!(
        matches!(&updated, BoardCall::NativeSpecUpdate { body_md: Some(body), .. } if body == "Line one.\nLine two."),
        "{updated:?}"
    );
    assert!(read(&["spec", "update", "native-specs", "--revision", "1", "--body", "-"], " \n")
        .unwrap_err()
        .contains("empty"));
}

/// One call on `line`, failing the test rather than hanging it; a failure as its words.
async fn within(line: &Line, call: BoardCall) -> Result<BoardReply, String> {
    within_typed(line, call).await.map_err(|why| why.message().to_owned())
}

/// As [`within`], its failure as it is.
async fn within_typed(line: &Line, call: BoardCall) -> Result<BoardReply, CallError> {
    tokio::time::timeout(std::time::Duration::from_secs(5), line.call(call)).await.unwrap()
}

fn all(heard: &mut tokio::sync::mpsc::UnboundedReceiver<HostRequest>) -> Vec<HostRequest> {
    std::iter::from_fn(|| heard.try_recv().ok()).collect()
}

/// `BC-04`: a member's own line sends the board nothing before its connection is Ready, and
/// no call with no pass: `cf4` keeps it back itself, typed, with no frame on the wire. Once
/// Ready, its call goes.
#[tokio::test]
async fn a_member_line_sends_nothing_until_ready_nor_with_no_pass() {
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let client = made_up_host(Does::Answers, tell).await.unwrap();
    let bound: member_mcp::Bound = Rc::new(std::cell::Cell::new(None));
    let mut line =
        Line { member: Some("rg-pass".to_owned()), bound: Some(Rc::clone(&bound)), ..Line::new(client, None) };
    for call in [BoardCall::Inbox, BoardCall::Show { tasks: None }] {
        let kept = within_typed(&line, call).await.unwrap_err();
        assert_eq!((kept.code(), kept.host_code()), ("LINK_NOT_READY", None), "{kept}");
        assert_eq!(kept.kind, CallErrorKind::Local { code: "LINK_NOT_READY" });
    }
    bound.set(Some(7));
    line.member = None;
    let kept = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
    assert_eq!((kept.code(), kept.host_code()), ("MEMBER_CONTEXT_MISSING", None), "{kept}");
    line.member = Some("rg-pass".to_owned());
    within_typed(&line, BoardCall::Inbox).await.unwrap();
    let asked = all(&mut heard);
    assert_eq!(asked.len(), 1, "only the call made once Ready, with its pass: {asked:?}");
    assert!(matches!(&asked[0], HostRequest::Board { member: Some(pass), .. } if pass == "rg-pass"));
}

/// `TEAM-4`, `QM-05`..`QM-10`: a team member's line, on the command line or over MCP, sends no
/// named task, assignment, or recovery call: each is refused locally,
/// with no frame on the wire. The person's line sends each of them, and a member's by role and
/// tier goes as ever.
#[tokio::test]
async fn a_members_line_never_sends_person_only_calls() {
    let key = cf_proto::RetryKey { incident: 7, version: 3 };
    let name = || "w1".to_owned();
    let new = |assignee: Option<&str>| BoardCall::TaskNew {
        title: "t".to_owned(),
        brief: "b".to_owned(),
        assignee: assignee.map(str::to_owned),
        tier: assignee.is_none().then_some(Tier::Light),
        role: None,
        needs: None,
        after: None,
        checks: None,
        specs: None,
        blind: false,
    };
    let assign = |member: Option<&str>| BoardCall::TaskAssign {
        task_id: "T-1".to_owned(),
        member: member.map(str::to_owned),
        role: None,
        tier: member.is_none().then_some(Tier::Light),
    };
    let persons = [
        new(Some("w1")),
        assign(Some("w1")),
        assign(None),
        BoardCall::TaskAssign { task_id: "T-1".into(), member: None, role: Some(MemberRole::Designer), tier: None },
        BoardCall::TaskAssign { task_id: "T-1".into(), member: None, role: Some(MemberRole::Video), tier: None },
        BoardCall::TaskAssign { task_id: "T-1".into(), member: None, role: None, tier: None },
        BoardCall::MemberRetry { name: name(), key },
        BoardCall::MemberVerifyAccess { name: name(), key },
        BoardCall::MemberRetrySchedule { name: name(), key, at_ms: Some(1) },
        BoardCall::MemberRetryCancel { name: name(), key },
        BoardCall::ProjectRetryQuota,
    ];
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let client = made_up_host(Does::Answers, tell).await.unwrap();
    let mut line = Line { member: Some("rg-pass".to_owned()), ..Line::new(client, None) };
    for bound in [None, Some(Rc::new(std::cell::Cell::new(Some(7))))] {
        line.bound = bound;
        for call in &persons {
            let kept = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(kept.kind, CallErrorKind::Local { code: catalog::CatalogError::BOARD_REFUSED }, "{call:?}");
            assert!(kept.message().starts_with("only the user ") && kept.message().ends_with("Nothing was sent."));
        }
    }
    line.bound = None;
    assert!(all(&mut heard).is_empty(), "no frame on the wire");
    within_typed(&line, new(None)).await.unwrap();
    assert_eq!(all(&mut heard).len(), 1, "by role and tier, a member's new task goes");
    // The person's own line sends each.
    line.member = None;
    for call in &persons {
        within_typed(&line, call.clone()).await.unwrap();
    }
    assert_eq!(all(&mut heard).len(), persons.len());
}

#[tokio::test]
async fn a_durable_call_closed_under_is_sent_once_more_as_it_was_on_a_new_connection_kept_after() {
    let (line, made, mut heard) = line_on(Does::Drops, Does::Answers).await;
    assert_eq!(within(&line, BoardCall::Inbox).await, Ok(BoardReply::Heard));
    assert_eq!(made.get(), 1);
    let asked = all(&mut heard);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(matches!(&asked[0], HostRequest::Board { call: BoardCall::Inbox, op_id: Some(_), .. }), "{asked:?}");
    // The very same request, its `op_id` with it.
    assert_eq!(asked[0], asked[1]);
    // A later call goes on the new connection, made no more.
    assert_eq!(within(&line, BoardCall::Show { tasks: None }).await, Ok(BoardReply::Heard));
    assert_eq!(made.get(), 1);
    assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. }]));
}

#[tokio::test]
async fn a_durable_call_closed_under_twice_is_not_sent_a_third_time() {
    let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
    let failed = within(&line, BoardCall::MemberTier { name: "w1".to_owned(), tier: Tier::Complex }).await;
    assert!(failed.unwrap_err().contains("host connection closed"));
    assert_eq!(made.get(), 1);
    let asked = all(&mut heard);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(matches!(&asked[0], HostRequest::Board { op_id: Some(_), .. }), "{asked:?}");
    assert_eq!(asked[0], asked[1]);
}

#[tokio::test]
async fn a_call_that_only_looks_closed_under_is_sent_once_more_with_no_op_id() {
    // A read keeps its usual retry behavior even if a different host answers.
    let (line, made, mut heard) = line_between((Does::Drops, "h1", "b1"), (Does::Answers, "h2", "b2")).await;
    assert_eq!(within(&line, BoardCall::Show { tasks: None }).await, Ok(BoardReply::Heard));
    assert_eq!(made.get(), 1);
    let asked = all(&mut heard);
    assert!(
        matches!(
            &asked[..],
            [
                HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. },
                HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. }
            ]
        ),
        "{asked:?}"
    );
    assert_eq!(asked[0], asked[1]);
    // Closed under twice: not asked a third time.
    let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
    assert!(within(&line, BoardCall::Show { tasks: None }).await.unwrap_err().contains("host connection closed"));
    assert_eq!(made.get(), 1);
    assert_eq!(all(&mut heard).len(), 2);
}

#[tokio::test]
async fn a_call_that_changes_the_board_with_no_op_id_or_is_refused_is_never_sent_again() {
    // Closed under a call that changes the board and keeps no receipt: not asked again.
    let (line, made, mut heard) = line_on(Does::Drops, Does::Answers).await;
    assert!(within(&line, BoardCall::MemberStop { name: "w1".into() })
        .await
        .unwrap_err()
        .contains("host connection closed"));
    assert_eq!(made.get(), 0);
    assert!(matches!(
        &all(&mut heard)[..],
        [HostRequest::Board { call: BoardCall::MemberStop { .. }, op_id: None, .. }]
    ));
    // A durable call the host refuses: its refusal, as it is.
    let (line, made, mut heard) = line_on(Does::Refuses, Does::Answers).await;
    assert_eq!(within(&line, BoardCall::Inbox).await, Err("not yours".to_owned()));
    assert_eq!(made.get(), 0);
    assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { op_id: Some(_), .. }]));
}

const TEAM_NEWS: &str = "The team changed since you last saw it:\n+ @w2: worker";
const IN_A_TURN: Moment = Moment { compacted: false, starts: false, ends: false };

/// `BCC-05`: a turn's hook asks for its team news with its session, prints it as its harness
/// reads it, and only then says it was handed on, by the revision it was given.
#[tokio::test]
async fn a_turns_hook_prints_its_team_news_and_then_says_it_was_handed_on() {
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let client = made_up_host(Does::News { news: TEAM_NEWS }, tell).await.unwrap();
    let line = Line {
        member: Some("rg-chief".to_owned()),
        project: Some("demo".to_owned()),
        session: Some("s-1".to_owned()),
        ..Line::new(client, None)
    };
    let event = br#"{"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"hi"}"#;
    let mut out = Vec::new();
    let answer = |news: &str| cf_harness::session_role::turn_answer(event, news);
    let handed =
        async { hand_on(&line, news_for(&line, IN_A_TURN).await.unwrap().unwrap(), IN_A_TURN, answer, &mut out).await };
    let handed = tokio::time::timeout(std::time::Duration::from_secs(5), handed);
    assert_eq!(handed.await.unwrap(), Some(()));
    assert_eq!(String::from_utf8(out).unwrap(), cf_harness::session_role::turn_answer(event, TEAM_NEWS).unwrap());
    let asked: Vec<(BoardCall, Option<String>)> = all(&mut heard)
        .into_iter()
        .map(|request| match request {
            HostRequest::Board { call, session, op_id: None, .. } => (call, session),
            other => panic!("{other:?}"),
        })
        .collect();
    let session = Some("s-1".to_owned());
    assert_eq!(
        asked,
        [
            (BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false }, session.clone()),
            (
                BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, starts: false, ends: false },
                session
            )
        ]
    );
    // What could not be printed, or not written out whole, is not said to have been handed on.
    struct Full;
    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let news = || News { text: TEAM_NEWS.to_owned(), revision: "r-1".to_owned() };
    assert!(hand_on(&line, news(), IN_A_TURN, answer, &mut Full).await.is_none());
    assert!(hand_on(&line, news(), Moment { starts: true, ..IN_A_TURN }, |_| None, &mut Vec::new()).await.is_none());
    assert!(all(&mut heard).is_empty());
}

/// `cf4 session-role --turn` given `event`: how it ended, and what it called of the host.
#[cfg(unix)]
fn turn_hook(does: Does, event: &str) -> ((u8, String, String), Vec<BoardCall>) {
    role_hook("--turn", does, event)
}

/// The same of `cf4 session-role` with any `switch`.
#[cfg(unix)]
fn role_hook(switch: &str, does: Does, event: &str) -> ((u8, String, String), Vec<BoardCall>) {
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(does, 1, tell);
    let ran = cf4_on(&host, Some("rg-chief"), &["session-role", switch], event);
    let calls = all(&mut heard)
        .into_iter()
        .map(|request| match request {
            HostRequest::Board { call, .. } => call,
            other => panic!("{other:?}"),
        })
        .collect();
    (ran, calls)
}

/// Grok Build runs the same after a tool call and as a turn ends: the host is told which, and the
/// agent that goes on at its end is told whose words these are. The host is not called at all as a
/// session ends, in the turn that went on with an answer, nor for a sub-agent.
#[cfg(unix)]
#[test]
fn session_role_turn_answers_grok_after_a_tool_call_and_once_as_its_turn_ends() {
    let grok = |event: &str, more: &str| {
        format!(r#"{{"hook_event_name":"{event}","sessionId":"s-1","session_id":"s-1"{more}}}"#)
    };
    let tool = grok("PostToolUse", r#","tool_name":"run_terminal_command""#);
    let stop = |reason: &str, active: bool| {
        grok("Stop", &format!(r#","reason":"{reason}","stopHookActive":{active},"stop_hook_active":{active}"#))
    };
    let news = Does::News { news: TEAM_NEWS };
    for (event, name, ends) in [(tool.clone(), "PostToolUse", false), (stop("end_turn", false), "Stop", true)] {
        let ((code, out, err), calls) = turn_hook(news, &event);
        assert_eq!((code, err.as_str()), (0, ""), "{event}");
        let said: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(said["hookSpecificOutput"]["hookEventName"], name);
        let text = said["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
        assert!(
            text.contains(TEAM_NEWS) && text.starts_with("<cf4-board>\nFrom the ConsensFlow board") == ends,
            "{text}"
        );
        let asked = BoardCall::TeamNews { told: None, compacted: false, starts: false, ends };
        let told = BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, starts: false, ends };
        assert_eq!(calls, [asked, told], "{event}");
    }
    let helper = |event: &str| event.replace('}', r#","subagentType":"explore","agent_type":"explore"}"#);
    for event in [
        stop("shutdown", false),
        stop("end_turn", true),
        grok("Stop", ""),
        helper(&stop("end_turn", false)),
        helper(&tool),
    ] {
        assert_eq!(turn_hook(news, &event), ((0, String::new(), String::new()), Vec::new()), "{event}");
    }
}

/// The `Stop` hook of Grok Build's task terminals, which is there for Grok to write the turn's last
/// answer down: the host hears of no session, which may be one left (`reason: shutdown`), and nothing
/// is printed for the agent to go on with. As a session starts, the same hook tells the host of it.
#[cfg(unix)]
#[test]
fn a_quiet_hook_does_nothing_as_a_turn_or_a_session_ends() {
    let grok = |event: &str, more: &str| {
        format!(r#"{{"hook_event_name":"{event}","sessionId":"s-1","session_id":"s-1"{more}}}"#)
    };
    let news = Does::News { news: TEAM_NEWS };
    let silent = || (0, String::new(), String::new());
    for more in [
        r#","reason":"end_turn","stopHookActive":false,"stop_hook_active":false"#,
        r#","reason":"shutdown","stopHookActive":false,"stop_hook_active":false"#,
        "",
    ] {
        assert_eq!(role_hook("--quiet", news, &grok("Stop", more)), (silent(), Vec::new()), "{more}");
    }
    let starts = grok("SessionStart", r#","source":"new""#);
    assert_eq!(role_hook("--quiet", news, &starts), (silent(), vec![BoardCall::Started]));
}

/// `BCC-05`, as each harness runs it: `cf4 session-role --turn` prints Claude Code's (and
/// Muse Code's, and Pi's door's) `UserPromptSubmit` answer, and agy's `PreInvocation` one for
/// the first model call of a turn; a later model call of an agy turn, a helper agent's event,
/// no news and no host each print nothing, the first two asking nothing at all. Never an
/// error, nothing on stderr.
#[cfg(unix)]
#[test]
fn session_role_turn_prints_each_harnesses_answer_and_nothing_where_there_is_none() {
    let news = Does::News { news: TEAM_NEWS };
    let asked_and_told = [
        BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
        BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, starts: false, ends: false },
    ];
    let claude = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"hi"}"#;
    let ((code, out, err), calls) = turn_hook(news, claude);
    assert_eq!((code, err.as_str()), (0, ""));
    let said: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(said["hookSpecificOutput"]["additionalContext"], TEAM_NEWS);
    assert_eq!(said["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    assert_eq!(calls, asked_and_told);
    let agy =
        |number: u32| format!(r#"{{"hookEventName":"PreInvocation","conversationId":"c-1","invocationNum":{number}}}"#);
    let ((code, out, err), calls) = turn_hook(news, &agy(0));
    assert_eq!((code, err.as_str()), (0, ""));
    let said: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(said, serde_json::json!({ "injectSteps": [{ "systemMessage": { "systemMessage": TEAM_NEWS } }] }));
    assert_eq!(calls, asked_and_told);
    // Asked nothing at all.
    let helper = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-2","agent_id":"a-1"}"#;
    for event in [agy(2).as_str(), helper] {
        assert_eq!(turn_hook(news, event), ((0, String::new(), String::new()), Vec::new()), "{event}");
    }
    // No news: asked, nothing printed, nothing said back.
    assert_eq!(
        turn_hook(Does::Answers, claude),
        (
            (0, String::new(), String::new()),
            vec![BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false }]
        )
    );
    // No host there: nothing, at once.
    let home = tempfile::tempdir().unwrap();
    let env = Env::from_pairs([
        ("CF4_SOCKET", home.path().join("none.sock").to_string_lossy().into_owned()),
        ("HOME", home.path().to_string_lossy().into_owned()),
        ("CF4_MEMBER", "rg-chief".to_owned()),
    ]);
    let args = ["session-role".to_owned(), "--turn".to_owned()];
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let started = std::time::Instant::now();
    assert_eq!(run(&args, &env, home.path(), &mut claude.as_bytes(), &mut out, &mut err), 0);
    assert!(out.is_empty() && err.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

/// What each `SessionStart` hook asks the host, and what it prints: one ask, whose answer it prints
/// whole and only then says was handed on. One that tells the role (Codex's, Muse Code's, Devin's)
/// asks as each session starts, and prints nothing where the host says the session lacks nothing; the
/// role kept on disk where no host answers, or where to read it if that is too long for a hook, which
/// it says to nobody. A quiet one (Claude Code's) asks only once compacted, its event naming a session
/// or not, and else tells the session alone. Neither asks anything for a helper agent's.
#[cfg(unix)]
#[test]
fn a_start_hook_prints_what_the_host_says_its_session_lacks_and_then_says_so() {
    const KEPT: &str = "The role kept on disk.";
    let folder = tempfile::tempdir().unwrap();
    let role = folder.path().join("role.md");
    std::fs::write(&role, KEPT).unwrap();
    let role_file = role.to_string_lossy().into_owned();
    let start =
        |source: &str| format!(r#"{{"hook_event_name":"SessionStart","source":"{source}","session_id":"s-1"}}"#);
    let ran = |does: Does, hook: &str, event: &str| {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(does, 1, tell);
        let (code, out, err) = cf4_on(&host, Some("rg-chief"), &["session-role", hook], event);
        let named = event.contains("session_id").then_some("s-1");
        assert_eq!((code, err.as_str()), (0, ""), "{event}");
        let calls: Vec<BoardCall> = all(&mut heard)
            .into_iter()
            .map(|request| match request {
                HostRequest::Board { call, session, op_id: None, .. } => {
                    assert_eq!(session.as_deref(), named);
                    call
                }
                other => panic!("{other:?}"),
            })
            .collect();
        (out, calls)
    };
    let added = |out: &str| {
        let said: serde_json::Value = serde_json::from_str(out).unwrap();
        assert_eq!(said["hookSpecificOutput"]["hookEventName"], "SessionStart");
        said["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_owned()
    };
    let asks = |compacted: bool, starts: bool| BoardCall::TeamNews { told: None, compacted, starts, ends: false };
    let handed_on =
        |starts: bool| BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, starts, ends: false };
    let host = Does::News { news: TEAM_NEWS };
    let helper = |event: &str| event.replace('}', r#","agent_id":"a-1"}"#);
    let unnamed = |event: &str| event.replace(r#","session_id":"s-1""#, "");
    let nothing = || (String::new(), Vec::new());

    for source in ["startup", "resume", "clear", "compact"] {
        let compacted = source == "compact";
        let (out, calls) = ran(host, &role_file, &start(source));
        assert_eq!(added(&out), TEAM_NEWS, "{source}");
        assert_eq!(calls, [asks(compacted, true), handed_on(true)], "{source}");
        // It holds all it is to hold: nothing printed, the kept file neither.
        let none = ran(Does::News { news: "" }, &role_file, &start(source));
        assert_eq!(none, (String::new(), vec![asks(compacted, true)]), "{source}");
        assert_eq!(ran(host, &role_file, &helper(&start(source))), nothing(), "{source}");

        let (out, calls) = ran(host, "--quiet", &start(source));
        if compacted {
            assert_eq!(added(&out), TEAM_NEWS);
            assert_eq!(calls, [asks(true, false), handed_on(false)]);
        } else {
            assert_eq!((out.as_str(), calls), ("", vec![BoardCall::Started]), "{source}");
        }
        assert_eq!(ran(host, "--quiet", &helper(&start(source))), nothing(), "{source}");
    }
    // An event that names no session: the board is told of a compaction all the same, and of no
    // session; and nothing at all of another start.
    let (out, calls) = ran(host, "--quiet", &unnamed(&start("compact")));
    assert_eq!((added(&out).as_str(), calls), (TEAM_NEWS, vec![asks(true, false), handed_on(false)]));
    assert_eq!(ran(host, "--quiet", &unnamed(&start("startup"))), nothing());
    // Devin and Grok Build give their models nothing this hook prints: the board is told, and nothing
    // is said to have been handed on, for the next turn to give.
    let devin = r#"{"hook_event_name":"PostCompaction","summary":"So far.","session_id":"s-1"}"#;
    let grok = r#"{"hookEventName":"post_compact","hook_event_name":"PostCompact","source":"auto","session_id":"s-1"}"#;
    for event in [devin.to_owned(), unnamed(devin), grok.to_owned()] {
        assert_eq!(ran(host, "--quiet", &event), (String::new(), vec![asks(true, false)]), "{event}");
    }

    // No host answers: the role as the launch wrote it, and nobody is told that it was given.
    for does in [Does::Refuses, Does::Drops] {
        let (out, calls) = ran(does, &role_file, &start("startup"));
        assert_eq!(added(&out), KEPT);
        assert!(calls.iter().all(|call| *call == asks(false, true)), "{calls:?}");
    }
    std::fs::write(&role, "x".repeat(cf_harness::session_role::ANSWER_MOST)).unwrap();
    let (out, _) = ran(Does::Refuses, &role_file, &start("startup"));
    let instead = cf_engine::text::role_brief_too_long_for_a_hook(cf_engine::text::Channel::Mcp);
    assert_eq!(added(&out), instead);
}

/// `m-8191`: `cf4 session-role --mid-turn` prints how many messages wait as its harness adds it
/// to the agent's context. Nothing where none do, for a turn's first model call (reports
/// Started) or a helper's step (asks nothing), and with a host that refuses, fails, is slow or is not
/// there: never an error, and nothing on stderr.
#[cfg(unix)]
#[test]
fn session_role_mid_turn_says_what_waits_and_is_silent_whatever_else_happens() {
    const TWO: &str =
        "2 new messages wait for you. End your turn at the next safe step, even in the middle of your work: the board then brings them to you, and you go on.";
    const SILENT: (u8, String, String) = (0, String::new(), String::new());
    let hook = ["session-role", "--mid-turn"];
    let ran = |does: Does, event: &str| {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(does, 1, tell);
        let ran = cf4_on(&host, Some("rg-w1"), &hook, event);
        (ran, all(&mut heard))
    };
    let after_a_call = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","tool_name":"Bash"}"#;
    let agy =
        |number: u32| format!(r#"{{"hookEventName":"PreInvocation","conversationId":"c-1","invocationNum":{number}}}"#);
    for event in [after_a_call, &agy(3)] {
        let ((code, out, err), asked) = ran(Does::Waits { count: 2 }, event);
        assert_eq!((code, err.as_str()), (0, ""), "{event}");
        assert_eq!(out, cf_harness::session_role::mid_turn_answer(event.as_bytes(), TWO).unwrap());
        assert!(out.contains(TWO), "{out}");
        // It tells no session: that is for the hooks of a turn's start.
        assert!(
            matches!(&asked[..], [HostRequest::Board { call: BoardCall::MidTurnCheck, session: None, .. }]),
            "{asked:?}"
        );
    }
    let helper = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","agent_id":"a-1"}"#;
    // A session that lost its role is told to read it first.
    let ((_, out, _), _) = ran(Does::LostItsRole, after_a_call);
    let read_first = cf_engine::text::read_role_brief_first(cf_engine::text::Channel::Mcp);
    let one = cf_harness::session_role::mid_turn_text(1).unwrap();
    let said = cf_harness::session_role::mid_turn_answer(after_a_call.as_bytes(), &format!("{read_first}\n\n{one}"));
    assert_eq!(Some(out), said);
    let ((code, out, err), asked) = ran(Does::Answers, &agy(0));
    assert_eq!((code, out, err), SILENT);
    assert!(matches!(&asked[..], [HostRequest::Board { call: BoardCall::Started, session: None, .. }]));
    let child = r#"{"hookEventName":"PreInvocation","conversationId":"child","rootConversationId":"root"}"#;
    for event in [child, helper, "", "not json"] {
        assert_eq!(ran(Does::Waits { count: 2 }, event), (SILENT, Vec::new()), "{event}");
    }
    for does in [
        Does::Waits { count: 0 },
        Does::Refuses,
        Does::Errs { code: "store-failed", message: "board store failed" },
        Does::Answers,
        Does::Pongs,
        Does::Drops,
    ] {
        assert_eq!(ran(does, after_a_call).0, SILENT);
    }
    let started = std::time::Instant::now();
    assert_eq!(ran(Does::Hangs, after_a_call).0, SILENT);
    assert!(started.elapsed() < HOOK_WITHIN * 2, "{:?}", started.elapsed());
    let home = tempfile::tempdir().unwrap();
    assert_eq!(cf4_with(&home.path().join("none.sock"), &[("CF4_MEMBER", "rg-w1")], &hook, after_a_call), SILENT);
    // A sub-agent known by its session alone.
    let named = [
        ("CF4_MEMBER", "rg-w1"),
        ("CF4_SESSION_FROM", "OWN"),
        ("CF4_ROOT_SESSION_FROM", "ROOT"),
        ("OWN", "s-2"),
        ("ROOT", "s-1"),
    ];
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(Does::Waits { count: 2 }, 1, tell);
    assert_eq!(cf4_with(&host.socket, &named, &hook, after_a_call), SILENT);
    assert!(all(&mut heard).is_empty());
}

/// `m-8191`: what the host says waits stands after a command's own words; beside JSON, on
/// stderr, so that stdout stays whole.
#[cfg(unix)]
#[test]
fn a_commands_reply_is_followed_by_what_the_host_says_waits() {
    const ONE: &str = "---\n1 new message waits for you. End your turn at the next safe step, even in the middle of your work: the board then brings it to you, and you go on.\n";
    let ran = |does: Does, args: &[&str]| {
        let (tell, _heard) = tokio::sync::mpsc::unbounded_channel();
        cf4_on(&socket_host_telling(does, 1, tell), Some("rg-w1"), args, "")
    };
    for args in [&["board"][..], &["--json", "board"]] {
        let (code, plain, err) = ran(Does::Answers, args);
        assert_eq!((code, err.as_str()), (0, ""), "{args:?}");
        let beside = if args.len() == 1 { (0, plain + ONE, String::new()) } else { (0, plain, ONE.to_owned()) };
        assert_eq!(ran(Does::Waits { count: 1 }, args), beside, "{args:?}");
    }
    // A failure stands on stderr, what waits after it: not after one that is JSON.
    let (code, out, err) = ran(Does::Waits { count: 1 }, &["browser", "inspect"]);
    assert!((code, out.as_str()) == (1, "") && err.ends_with(ONE) && err.len() > ONE.len(), "{err}");
    let (code, out, err) = ran(Does::Waits { count: 1 }, &["--json", "browser", "inspect"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(serde_json::from_str::<serde_json::Value>(&err).is_ok(), "{err}");
}

/// Devin runs the hook for its sub-agents' tool calls too: its wire log tells whose each is.
#[cfg(unix)]
#[test]
fn session_role_mid_turn_asks_nothing_for_a_step_devins_wire_log_does_not_call_the_members_own() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("devin-wire.jsonl");
    let ran = |event: &str| {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(Does::Waits { count: 1 }, 1, tell);
        let pairs = [("CF4_MEMBER", "rg-w1"), (cf_harness::devin::WIRE_LOG_IN_ENV, log.to_str().unwrap())];
        let (code, out, err) = cf4_with(&host.socket, &pairs, &["session-role", "--mid-turn"], event);
        assert_eq!((code, err.as_str()), (0, ""), "{event}");
        (out.contains("1 new message waits for you."), all(&mut heard).len())
    };
    let call = |id: &str| format!(r#"{{"hook_event_name":"PostToolUse","session_id":"s-1","tool_use_id":"{id}"}}"#);
    // No log there to tell by.
    assert_eq!(ran(&call("own")), (false, 0));
    std::fs::write(
        &log,
        concat!(
            r#"{"update":{"toolCallId":"own","_meta":{}}}"#,
            "\n",
            r#"{"update":{"toolCallId":"its","_meta":{"cognition.ai/subagent_context":{"parentAgentId":"a-1"}}}}"#,
            "\n",
        ),
    )
    .unwrap();
    assert_eq!(ran(&call("own")), (true, 1));
    for event in [&call("its"), &call("unsaid"), r#"{"hook_event_name":"PostToolUse","session_id":"s-1"}"#] {
        assert_eq!(ran(event), (false, 0), "{event}");
    }
}

/// A harness writes its hook the whole event: a hook that stopped reading it would break its pipe.
#[test]
fn a_hook_reads_an_event_past_what_it_takes_to_its_end_and_says_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let env = Env::from_pairs([("CF4_MEMBER", "rg-w1".to_owned()), ("HOME", dir.path().to_string_lossy().into())]);
    let output = "x".repeat(3 << 20);
    let event = format!(r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":"{output}"}}"#);
    for mode in ["--mid-turn", "--turn", "--guard", "--stop", "--stop-failure", "--status-line"] {
        let args = ["session-role", mode].map(str::to_owned);
        let (mut unread, mut out, mut err) = (event.as_bytes(), Vec::new(), Vec::new());
        assert_eq!(run(&args, &env, dir.path(), &mut unread, &mut out, &mut err), 0, "{mode}");
        assert_eq!((unread.len(), out.len(), err.len()), (0, 0, 0), "{mode}");
    }
}

#[test]
fn the_boards_json_leaves_out_briefs_and_results_and_still_reads_as_a_reply() {
    let task = TaskView {
        routed: None,
        id: "T-1".to_owned(),
        title: "Say hi".to_owned(),
        brief: "A LONG BRIEF".to_owned(),
        state: TaskState::Done,
        assignee: Some("w1".to_owned()),
        needs: None,
        continue_from: None,
        slot_wait: None,
        answer_queued: false,
        refusal: None,
        cancelled_needs: Vec::new(),
        owner: None,
        caller_owns: false,
        outcome: None,
        outcome_needs: Vec::new(),
        result: Some("A LONG RESULT".to_owned()),
        changed_at_ms: 0,
        checks: Vec::new(),
        blind: false,
    };
    let board = BoardReply::Board {
        board: BoardView {
            project: ProjectView {
                auto_quota_recovery: None,
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
                inbox_for_you: None,
                archived: false,
                closed: false,
                workspace: None,
                store_id: None,
                forked_from: None,
            },
            members: Vec::new(),
            tasks: vec![task.clone()],
            unread_for_you: 0,
            change: 0,
            pending_approvals: None,
            default_team_differing: Vec::new(),
            consensus: None,
            routines_attention: None,
        },
    };
    let json = json_of(&board);
    assert!(!json.contains("A LONG BRIEF") && !json.contains("A LONG RESULT"), "{json}");
    assert!(!json.contains("\"brief\"") && !json.contains("\"result\""), "{json}");
    let BoardReply::Board { board: read } = serde_json::from_str::<BoardReply>(&json).unwrap() else {
        panic!("{json}")
    };
    assert_eq!(read.tasks[0].title, "Say hi");
    assert_eq!((read.tasks[0].brief.as_str(), read.tasks[0].result.as_deref()), ("", None));

    // `task show` keeps both.
    let shown = json_of(&BoardReply::Task { task });
    assert!(shown.contains("A LONG BRIEF") && shown.contains("A LONG RESULT"), "{shown}");
}

/// What a host or a connection may carry that no failure may show.
const SECRETS: &[&str] = &["rg-SECRET", "/Users/someone", "s-SECRET", "board.db", "os error", "Pong"];
const SECRET: &str = "grant rg-SECRET of /Users/someone/.consensflow4/board.db, session s-SECRET";

fn assert_no_secret(said: &str) {
    for secret in SECRETS {
        assert!(!said.contains(secret), "{secret} shown: {said}");
    }
}

/// `BC-01`: the host's code reaches the caller of the line, typed. Only a genuine board
/// refusal keeps the board's words and gives its host code; a route, store or unknown code
/// is said in fixed words; an answer that is not the board's reply is a protocol failure,
/// not shown. None of them is sent again.
#[tokio::test]
async fn a_host_code_reaches_the_caller_typed_and_only_a_refusal_keeps_its_words() {
    let cases = [
        ("refused", "not yours", Some("refused"), "BOARD_REFUSED", Some("refused")),
        ("not-allowed", "only the person may ask it", Some("not-allowed"), "BOARD_REFUSED", Some("not-allowed")),
        ("grant-invalid", SECRET, Some("grant-invalid"), "GRANT_INVALID", None),
        ("scope-mismatch", SECRET, Some("scope-mismatch"), "SCOPE_MISMATCH", None),
        ("store-failed", SECRET, Some("store-failed"), "BOARD_FAILED", None),
        ("no-board", SECRET, Some("no-board"), "NO_BOARD", None),
        ("teapot", SECRET, None, "BOARD_FAILED", None),
        ("Refused", SECRET, None, "BOARD_FAILED", None),
    ];
    for (code, message, kept, served, host_code) in cases {
        let (line, made, mut heard) = line_on(Does::Errs { code, message }, Does::Answers).await;
        let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!(failed.kind, CallErrorKind::Host { code: kept }, "{code}");
        assert_eq!((failed.code(), failed.host_code()), (served, host_code), "{code}");
        if host_code.is_some() {
            assert_eq!(failed.message(), message);
        } else {
            assert_no_secret(failed.message());
            assert_no_secret(&format!("{failed:?}"));
        }
        assert_eq!((made.get(), all(&mut heard).len()), (0, 1), "{code}: not sent again");
    }
    let (line, made, _) = line_on(Does::Pongs, Does::Answers).await;
    let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
    assert_eq!((failed.kind, failed.code()), (CallErrorKind::Transport(TransportKind::Protocol), "HOST_PROTOCOL"));
    assert_no_secret(&format!("{failed:?}"));
    assert_eq!(made.get(), 0);
}

/// `BC-01`: a connection that fails is typed by what happened to it, said in `cf4`'s fixed
/// words, and never with the error's own text; the retry and the draft guard are as they were.
#[tokio::test]
async fn a_connection_that_fails_is_typed_and_said_in_fixed_words() {
    // Closed under twice: closed, said as asked once more.
    let (line, made, _) = line_on(Does::Drops, Does::Drops).await;
    let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
    assert_eq!((failed.kind, failed.code()), (CallErrorKind::Transport(TransportKind::Closed), "HOST_CLOSED"));
    assert!(failed.message().contains("asked once more"), "{failed}");
    assert_eq!(made.get(), 1);
    // Closed under, and not reached again: of the kind it was not reached with.
    let (tell, _heard) = tokio::sync::mpsc::unbounded_channel();
    let client = made_up_host(Does::Drops, tell).await.unwrap();
    let reconnect: Reconnect = Box::new(|| {
        Box::pin(async {
            let gone = cf_host::ClientError::Io(std::io::Error::other("/Users/someone/host.sock (os error 2)"));
            let (kind, what) = TransportKind::of(&gone);
            Err(CallError::transport(kind, what))
        })
    });
    let line = Line { member: Some("rg-SECRET".to_owned()), ..Line::new(client, Some(reconnect)) };
    let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
    assert_eq!(failed.kind, CallErrorKind::Transport(TransportKind::Unavailable));
    assert!(failed.message().contains("could not be reached again"), "{failed}");
    assert_no_secret(&format!("{failed:?}"));
    // The draft guard.
    let (mut line, _, _) = line_between((Does::Drops, "h1", "b1"), (Does::Answers, "h2", "b2")).await;
    line.member = None;
    let failed = within_typed(&line, approve(None)).await.unwrap_err();
    assert_eq!(failed.code(), "HOST_CLOSED");
    assert!(failed.message().contains("cf4 history --message m-7"), "{failed}");
    // Each failure of a connection, in fixed words.
    let json = serde_json::from_str::<serde_json::Value>("{\"rg-SECRET\": ").unwrap_err();
    for (e, kind) in [
        (cf_host::ClientError::Io(std::io::Error::other(SECRET)), TransportKind::Unavailable),
        (cf_host::ClientError::Json(json), TransportKind::Protocol),
        (cf_host::ClientError::Closed, TransportKind::Closed),
        (cf_host::ClientError::Timeout(std::time::Duration::from_secs(30)), TransportKind::Timeout),
        (cf_host::ClientError::Protocol(SECRET.to_owned()), TransportKind::Protocol),
    ] {
        let failed = CallError::no_answer(&e, "");
        assert_eq!(failed.kind, CallErrorKind::Transport(kind), "{e}");
        assert!(failed.message().starts_with("the host did not answer: "), "{failed}");
        assert_no_secret(&format!("{failed:?}"));
    }
}

/// `BC-01`: as `cf4 mcp` serves it, on one thread as `run` does: a made-up host's refusal
/// and failure reach the tool's error through the line with their codes.
#[test]
fn a_host_failure_reaches_mcp_typed_through_the_line() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let call =
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}});
    for (does, code, host_code, says) in [
        (Does::Refuses, "BOARD_REFUSED", Some("refused"), "[BOARD_REFUSED] not yours"),
        (
            Does::Errs { code: "store-failed", message: SECRET },
            "BOARD_FAILED",
            None,
            "[BOARD_FAILED] the board could not",
        ),
        (Does::Errs { code: "link-not-ready", message: SECRET }, "LINK_NOT_READY", None, "[LINK_NOT_READY] this board"),
        (Does::Pongs, "HOST_PROTOCOL", None, "[HOST_PROTOCOL] the host answered something other"),
    ] {
        let (line, _, _) = runtime.block_on(line_on(does, Does::Answers));
        let mut out = Vec::new();
        mcp::serve_typed(
            &mut format!("{call}\n").as_bytes(),
            &mut out,
            &mcp::Served::default(),
            &mut |request, session| {
                runtime
                    .block_on(line.call_from(request.call, session))
                    .map(|_| mcp::ToolOutput::default())
                    .map_err(|why| why.tool_error())
            },
        );
        let written = String::from_utf8(out).unwrap();
        assert_no_secret(&written);
        let answer: serde_json::Value = serde_json::from_str(written.trim()).unwrap();
        assert_eq!(answer["result"]["_meta"]["errorCode"], code, "{answer}");
        assert_eq!(answer["result"]["_meta"].get("hostCode").and_then(|c| c.as_str()), host_code, "{answer}");
        assert!(answer["result"]["content"][0]["text"].as_str().unwrap().starts_with(says), "{answer}");
    }
}

/// A made-up host on a socket of its own, in a folder of its own, that serves `connections`
/// connections, one after another, as `does` says.
#[cfg(unix)]
struct SocketHost {
    _folder: tempfile::TempDir,
    socket: PathBuf,
    serving: std::thread::JoinHandle<()>,
}

#[cfg(unix)]
fn socket_host(does: Does, connections: usize) -> SocketHost {
    socket_host_telling(does, connections, tokio::sync::mpsc::unbounded_channel().0)
}

/// As [`socket_host`], handing each board call it reads to `heard`.
#[cfg(unix)]
fn socket_host_telling(
    does: Does,
    connections: usize,
    heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
) -> SocketHost {
    use std::io::Write as _;
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("h.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let serving = std::thread::spawn(move || {
        for _ in 0..connections {
            let Ok((stream, _)) = listener.accept() else { return };
            let mut write = stream.try_clone().unwrap();
            for line in std::io::BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let Some(frame) = made_up_answer(&line, does, "h1", "b1", &heard) else {
                    break;
                };
                if write.write_all(frame.as_bytes()).is_err() {
                    break;
                }
            }
        }
    });
    SocketHost { _folder: folder, socket, serving }
}

/// `cf4 <args>` on `host`'s socket, as the person or, given a `member` pass, a team member:
/// its exit code, stdout and stderr.
#[cfg(unix)]
fn cf4_on(host: &SocketHost, member: Option<&str>, args: &[&str], stdin: &str) -> (u8, String, String) {
    let mut pairs = Vec::new();
    if let Some(member) = member {
        pairs.extend([("CF4_MEMBER", member), ("CF4_ROLE", "worker")]);
    }
    cf4_with(&host.socket, &pairs, args, stdin)
}

/// `cf4 <args>` with `socket` for its host and `pairs` in its environment: its exit code,
/// stdout and stderr.
fn cf4_with(socket: &Path, pairs: &[(&str, &str)], args: &[&str], stdin: &str) -> (u8, String, String) {
    let home = socket.parent().unwrap();
    let mut env =
        vec![("CF4_SOCKET", socket.to_string_lossy().into_owned()), ("HOME", home.to_string_lossy().into_owned())];
    env.extend(pairs.iter().map(|(name, value)| (*name, (*value).to_owned())));
    let env = Env::from_pairs(env);
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(&args, &env, home, &mut stdin.as_bytes(), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn member_help_uses_only_the_launch_role_even_if_it_is_not_known_yet() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("no-host");
    for args in [&[][..], &["help"], &["--help"], &["task", "new", "-h"]] {
        let (code, help, _) = cf4_with(&socket, &[], args, "");
        assert_eq!(code, 0);
        assert!(help.contains("cf4 task assign") && help.contains("--to <name>"));
        for role in cf_proto::MemberRole::ALL {
            let (code, help, err) = cf4_with(&socket, &[("CF4_MEMBER", "pass"), ("CF4_ROLE", role.word())], args, "");
            assert_eq!(code, 0, "{err}");
            assert!(help.contains("cf4 inbox"));
            assert_eq!(help.contains("cf4 task new"), role == cf_proto::MemberRole::Chief);
            assert_eq!(help.contains("cf4 task finish"), role.takes_tasks());
            for forbidden in
                ["cf4 task assign", "--to ", "cf4 task check", "cf4 team remove", "cf4 host stop", "--for "]
            {
                assert!(!help.contains(forbidden), "{role:?} {forbidden}");
            }
        }
        for vars in [&[("CF4_MEMBER", "pass")][..], &[("CF4_MEMBER", ""), ("CF4_ROLE", "unknown")]] {
            let (code, help, err) = cf4_with(&socket, vars, args, "");
            assert_eq!(code, 0, "{err}");
            assert!(help.starts_with("cf4 inbox") && !help.contains("task"), "{help}");
        }
    }
}

#[test]
fn only_owner_spec_usage_errors_offer_export() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("no-host");
    for args in [&["spec"][..], &["spec", "unknown"]] {
        for vars in [
            &[][..],
            &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "chief")],
            &[("CF4_MEMBER", "pass")],
            &[("CF4_MEMBER", "")],
        ] {
            let (code, out, err) = cf4_with(&socket, vars, args, "");
            assert_eq!(code, 2, "{err}");
            assert!(out.is_empty() && err.contains("status, accept, link"), "{err}");
            assert_eq!(err.contains("export"), vars.is_empty(), "{err}");
        }
    }
}

#[test]
fn member_owner_only_calls_are_refused_before_local_or_remote_connection() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("no-host");
    for vars in [
        &[("CF4_MEMBER", "pass")][..],
        &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "chief")],
        &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "counsel")],
        &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "worker")],
        &[("CF4_MEMBER", "pass"), ("CF4_MACHINE", "unconfigured")],
    ] {
        for args in [
            &["task", "assign", "T-1"][..],
            &["task", "assign", "T-1", "w1"],
            &["task", "assign", "T-1", "--tier", "light"],
            &["task", "assign", "T-1", "--role", "designer"],
            &["task", "assign", "T-1", "--role", "video"],
            &["task", "new", "Named", "--to", "w1"],
            &["--machine", "unconfigured", "task", "assign", "T-1"],
            &["models", "unknown", "--refresh"],
            &["harnesses"],
            &["spec", "export"],
            &["spec", "export", "--out", "dir"],
        ] {
            let (code, out, err) = cf4_with(&socket, vars, args, "");
            assert_eq!(code, 1, "{args:?} {err}");
            assert!(
                out.is_empty() && err.contains("only the user") && err.contains("Nothing was sent"),
                "{args:?} {err}"
            );
        }
    }
}
/// The two variables each harness names sessions in, as its launch tells `cf4` of them
/// (`CF4_SESSION_FROM`, then `CF4_ROOT_SESSION_FROM`). Muse Code's first is the terminal's own
/// in a sub-agent's shell too, and its second the sub-agent's.
const AGY: [&str; 2] = ["ANTIGRAVITY_CONVERSATION_ID", "ANTIGRAVITY_ROOT_CONVERSATION_ID"];
const CODEX: [&str; 2] = ["CODEX_THREAD_ID", "CODEX_SESSION_ID"];
const MUSE: [&str; 2] = ["MUSE_SESSION_ID", "MUSE_THREAD_ID"];

/// The shell of a command in a team member's terminal, its harness's two variables holding
/// `sessions`.
fn member_shell(named: [&'static str; 2], sessions: [&'static str; 2]) -> Vec<(&'static str, &'static str)> {
    vec![
        ("CF4_MEMBER", "rg-w1"),
        ("CF4_ROLE", "worker"),
        ("CF4_SESSION_FROM", named[0]),
        ("CF4_ROOT_SESSION_FROM", named[1]),
        (named[0], sessions[0]),
        (named[1], sessions[1]),
    ]
}

/// A sub-agent's `cf4` (`T-1102`): each board command and the board's MCP servers are refused
/// before any host is looked for (none is there), and a hook's `session-role` says nothing, not
/// even the role kept for a host that is gone.
#[test]
fn a_sub_agents_command_is_refused_before_the_host_is_reached() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("none.sock");
    let role = folder.path().join("role.md");
    std::fs::write(&role, "You are a worker.").unwrap();
    let refused = format!("cf4: [BOARD_REFUSED] {}\n", cf_harness::session_role::SUB_AGENT_REFUSED);
    for child in [
        member_shell(AGY, ["child", "root"]),
        member_shell(CODEX, ["child", "root"]),
        member_shell(MUSE, ["root", "child"]),
    ] {
        for args in [&["inbox"][..], &["task", "finish", "done"], &["board"], &["mcp"], &["mcp", "member"]] {
            assert_eq!(cf4_with(&socket, &child, args, ""), (1, String::new(), refused.clone()), "{args:?}");
        }
    }
    let child = member_shell(AGY, ["child", "root"]);
    let (code, out, err) = cf4_with(&socket, &child, &["--json", "inbox"], "");
    assert_eq!((code, out.as_str()), (1, ""));
    let said: serde_json::Value = serde_json::from_str(&err).unwrap();
    assert_eq!(said["error"]["code"], "BOARD_REFUSED");
    let start = r#"{"hook_event_name":"SessionStart"}"#;
    let role = role.to_string_lossy();
    for args in [&["session-role", &*role][..], &["session-role", "--quiet"], &["session-role", "--turn"]] {
        assert_eq!(cf4_with(&socket, &child, args, start), (0, String::new(), String::new()), "{args:?}");
    }
    // The guide and the version are no part of the board.
    assert_eq!(cf4_with(&socket, &child, &["help"], "").0, 0);
    // The team member itself, with the same host gone, is told of that.
    assert_eq!(cf4_with(&socket, &member_shell(AGY, ["root", "root"]), &["inbox"], "").0, 2);
}

/// The terminal's own agent goes through, its session with its call: where the two names are
/// the same, and where its harness names only one (an older one, without the other variable) or
/// an empty one. The person's command, with no pass, is no team member's.
#[cfg(unix)]
#[test]
fn the_terminals_own_agent_and_the_person_are_not_taken_for_a_sub_agent() {
    let without = |mut shell: Vec<(&'static str, &'static str)>, gone: &str| {
        shell.retain(|(name, _)| *name != gone);
        shell
    };
    for (shell, session) in [
        (member_shell(AGY, ["root", "root"]), "root"),
        (member_shell(CODEX, ["root", "root"]), "root"),
        (member_shell(MUSE, ["root", "root"]), "root"),
        (member_shell(AGY, ["root", " root "]), "root"),
        (member_shell(AGY, ["root", ""]), "root"),
        (without(member_shell(AGY, ["root", "root"]), AGY[1]), "root"),
        (without(member_shell(MUSE, ["root", "root"]), MUSE[1]), "root"),
        (without(member_shell(AGY, ["child", "root"]), "CF4_MEMBER"), "child"),
    ] {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(Does::Answers, 1, tell);
        let (code, _, err) = cf4_with(&host.socket, &shell, &["inbox"], "");
        assert_eq!((code, err.as_str()), (0, ""), "{shell:?}");
        match &all(&mut heard)[..] {
            [HostRequest::Board { call: BoardCall::Inbox, session: Some(told), .. }] => assert_eq!(told, session),
            other => panic!("{shell:?}: {other:?}"),
        }
    }
}

/// `cf4 session-role --guard`, as Claude Code and Muse Code run it before a call of one of
/// the board's tools: a deny for a sub-agent's, nothing for the terminal's own agent's and for
/// what cannot be read, never an error. No host is needed: none is there.
#[test]
fn the_guard_hook_denies_a_sub_agents_board_call_with_no_host() {
    let folder = tempfile::tempdir().unwrap();
    let none = folder.path().join("none.sock");
    let guard = |event: &str| {
        cf4_with(&none, &[("CF4_MEMBER", "rg-w1"), ("CF4_ROLE", "worker")], &["session-role", "--guard"], event)
    };
    for tool in ["mcp__cf-board__inbox_read", "mcp__cf_board__inbox_read", "mcp__cf-board__desktop"] {
        let parent = format!(r#"{{"hook_event_name":"PreToolUse","session_id":"s-1","tool_name":"{tool}"}}"#);
        assert_eq!(guard(&parent), (0, String::new(), String::new()), "{parent}");
        let child = parent.replace('}', r#","agent_id":"a-1"}"#);
        let (code, out, err) = guard(&child);
        assert_eq!((code, err.as_str()), (0, ""), "{child}");
        let said: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
    }
    for event in ["", "not json"] {
        assert_eq!(guard(event), (0, String::new(), String::new()), "{event:?}");
    }
}

/// A task notification can start a Claude turn with no UserPromptSubmit.
/// Desktop checks the turn before PostToolUse can report it.
#[cfg(unix)]
#[test]
fn the_guard_marks_only_the_roots_desktop_call_as_a_turn_before_dispatch() {
    const SILENT: (u8, String, String) = (0, String::new(), String::new());
    let shell = [("CF4_MEMBER", "rg-chief"), ("CF4_ROLE", "chief"), ("CF4_SESSION_FROM", "OWN"), ("OWN", "s-1")];
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(Does::Answers, 1, tell);
    let guard =
        |event: &serde_json::Value| cf4_with(&host.socket, &shell, &["session-role", "--guard"], &event.to_string());
    let desktop = serde_json::json!({
        "hook_event_name": "PreToolUse", "tool_name": "mcp__cf-board__desktop", "session_id": "s-1",
    });
    let mut child = desktop.clone();
    child["agent_id"] = "child".into();
    let (code, out, err) = guard(&child);
    assert_eq!((code, err.as_str()), (0, ""));
    let denied: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(denied["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(all(&mut heard).is_empty());
    for (field, value) in [
        ("tool_name", "mcp__cf-board__inbox_read"),
        ("tool_name", "mcp__cf-board__desktop_other"),
        ("hook_event_name", "PostToolUse"),
    ] {
        let mut other = desktop.clone();
        other[field] = value.into();
        assert_eq!(guard(&other), SILENT);
        assert!(all(&mut heard).is_empty());
    }

    let child_env = [shell.as_slice(), &[("CF4_ROOT_SESSION_FROM", "ROOT"), ("ROOT", "s-root")]].concat();
    assert_eq!(cf4_with(&host.socket, &child_env, &["session-role", "--guard"], &desktop.to_string()), SILENT);
    assert!(all(&mut heard).is_empty());
    assert_eq!(guard(&desktop), SILENT);
    assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::Started, session: None, .. }]));
    host.serving.join().unwrap();
}

/// `m-5570`: `cf4 session-role --permission-timeout` handles both main-session and
/// background-subagent (`agent_id`) Claude `PermissionRequest` tool prompts without asking
/// the host, immediately passes through for `AskUserQuestion`, `ExitPlanMode`, `EnterPlanMode`,
/// and non-`PermissionRequest` events (0ms wait), and returns a non-interrupting `deny` after
/// the configured timeout (`CF4_CLAUDE_PERMISSION_TIMEOUT_SECS`).
#[test]
fn the_permission_timeout_hook_denies_main_and_subagent_tools_and_skips_non_tool_prompts() {
    let folder = tempfile::tempdir().unwrap();
    let none = folder.path().join("none.sock");
    let run_hook = |timeout: &str, event: &str| {
        cf4_with(
            &none,
            &[
                ("CF4_MEMBER", "rg-r1"),
                ("CF4_ROLE", "reviewer"),
                (cf_harness::session_role::PERMISSION_TIMEOUT_ENV, timeout),
            ],
            &["session-role", "--permission-timeout"],
            event,
        )
    };

    // Non-tool prompts and invalid events must exit immediately (no sleep!) even under default 120s.
    let t0 = std::time::Instant::now();
    for skipped in [
        r#"{"hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion","session_id":"s-1"}"#,
        r#"{"hook_event_name":"PermissionRequest","tool_name":"ExitPlanMode","permission_mode":"plan"}"#,
        r#"{"hook_event_name":"PermissionRequest","tool_name":"EnterPlanMode"}"#,
        r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#,
        "not json",
        "",
    ] {
        assert_eq!(run_hook("120", skipped), (0, String::new(), String::new()), "{skipped}");
    }
    assert!(t0.elapsed() < std::time::Duration::from_secs(2), "skipped events must not sleep: {:?}", t0.elapsed());

    // Both main session and background subagent (with `agent_id`) receive a non-interrupting deny
    // after the configured 1s test timeout, with zero host connection required.
    for (label, event) in [
        (
            "main",
            r#"{"hook_event_name":"PermissionRequest","session_id":"s-1","permission_mode":"bypassPermissions","tool_name":"Bash","tool_input":{"command":"rm -rf ."}}"#,
        ),
        (
            "subagent",
            r#"{"hook_event_name":"PermissionRequest","session_id":"s-1","agent_id":"ab16ab572b37bcbfb","agent_type":"general-purpose","permission_mode":"bypassPermissions","tool_name":"Bash","tool_input":{"command":"rm -rf ."}}"#,
        ),
    ] {
        let start = std::time::Instant::now();
        let (code, out, err) = run_hook("1", event);
        let elapsed = start.elapsed();
        assert_eq!((code, err.as_str()), (0, ""), "{label}");
        assert!(elapsed >= std::time::Duration::from_millis(900), "{label} did not wait: {elapsed:?}");
        let said: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(said["hookSpecificOutput"]["hookEventName"], "PermissionRequest", "{label}");
        assert_eq!(said["hookSpecificOutput"]["decision"]["behavior"], "deny", "{label}");
        assert_eq!(said["hookSpecificOutput"]["decision"]["interrupt"], false, "{label}");
        assert!(
            said["hookSpecificOutput"]["decision"]["message"].as_str().unwrap().contains("timed out after 1s"),
            "{label}: {said}"
        );
    }
}

/// `ITR-04`: `cf4 session-role --stop`, as agy runs it as a turn ends: the turn goes on, once,
/// where the model service's 404 ended the terminal's own agent's. Errors, unreadable events
/// and fully idle turns never report an open prompt to the host.
#[cfg(unix)]
#[test]
fn the_stop_hook_has_agy_go_on_after_a_404_without_asking_the_host() {
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(Does::Answers, 1, tell);
    let stop = |event: &str| {
        // As agy runs its hooks: its conversation in the environment, and not the root's.
        let shell = [
            ("CF4_MEMBER", "rg-w1"),
            ("CF4_SESSION_FROM", "ANTIGRAVITY_CONVERSATION_ID"),
            ("CF4_ROOT_SESSION_FROM", "ANTIGRAVITY_ROOT_CONVERSATION_ID"),
            ("ANTIGRAVITY_CONVERSATION_ID", "c-1"),
        ];
        cf4_with(&host.socket, &shell, &["session-role", "--stop"], event)
    };
    let nothing = (0, String::new(), String::new());
    let ended = r#"{"hookEventName":"Stop","conversationId":"c-1","rootConversationId":"c-1","terminationReason":"ERROR","continuationActive":false,"fullyIdle":true,"error":"generating and executing: NOT_FOUND (code 404): Requested entity was not found."}"#;
    assert_eq!(stop(ended), (0, r#"{"decision":"continue"}"#.to_owned(), String::new()));
    for (was, is) in [
        (r#""continuationActive":false"#, r#""continuationActive":true"#),
        (r#""fullyIdle":true"#, r#""fullyIdle":false"#),
        (r#""conversationId":"c-1""#, r#""conversationId":"child""#),
        (r#""rootConversationId":"c-1","#, ""),
        ("ERROR", "USER_CANCELED"),
        ("NOT_FOUND (code 404)", "UNAUTHENTICATED (code 401)"),
        ("NOT_FOUND (code 404)", "RESOURCE_EXHAUSTED (code 429)"),
        ("NOT_FOUND (code 404)", "INTERNAL (code 500)"),
    ] {
        let event = ended.replacen(was, is, 1);
        assert_ne!(event, ended);
        assert_eq!(stop(&event), nothing, "{event}");
    }
    for event in ["", "not json", "{}"] {
        assert_eq!(stop(event), nothing, "{event:?}");
    }
    assert!(all(&mut heard).is_empty());
}

/// Claude Code 2.1.358 can keep reporting Working across both hooks. The worker's own
/// conversation arguments may leave the session entirely in its hands.
#[cfg(unix)]
#[test]
fn claude_worker_stop_and_prompt_submit_are_silent_and_sessionless() {
    const SILENT: (u8, String, String) = (0, String::new(), String::new());
    let shell = [("CF4_MEMBER", "rg-w1"), ("CF4_ROLE", "worker"), ("CF4_SESSION_FROM", "OWN"), ("OWN", "s-1")];
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(Does::Answers, 2, tell);
    let hook = |mode: &str, event: &serde_json::Value| {
        assert_eq!(cf4_with(&host.socket, &shell, &["session-role", mode], &event.to_string()), SILENT);
    };
    let stop = serde_json::json!({
        "hook_event_name": "Stop", "session_id": "s-1", "last_assistant_message": "private reply",
        "background_tasks": [{"id": "b-1", "type": "shell", "status": "running"}], "session_crons": [],
    });
    let submit = serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-1", "prompt": "go"});
    let mut done = stop.clone();
    done["background_tasks"][0]["status"] = "completed".into();
    hook("--stop", &done);
    for (mode, event) in [("--stop", &stop), ("--mid-turn", &submit)] {
        let mut child = event.clone();
        child["agent_id"] = "child".into();
        hook(mode, &child);
        assert!(all(&mut heard).is_empty());
    }

    hook("--stop", &stop);
    hook("--mid-turn", &submit);
    assert!(matches!(
        &all(&mut heard)[..],
        [
            HostRequest::Board { call: BoardCall::PromptOpen, session: None, .. },
            HostRequest::Board { call: BoardCall::Started, session: None, .. }
        ]
    ));
    host.serving.join().unwrap();
}

/// agy keeps reporting work after a root turn leaves a command running. Only then does the
/// hook tell the host the prompt is open, without naming or changing the session.
#[cfg(unix)]
#[test]
fn the_stop_hook_reports_only_an_open_root_prompt_and_is_always_silent_about_it() {
    const SILENT: (u8, String, String) = (0, String::new(), String::new());
    let hook = ["session-role", "--stop"];
    let shell = [("CF4_MEMBER", "rg-w1"), ("CF4_SESSION_FROM", "OWN"), ("OWN", "c-1")];
    let event = serde_json::json!({
        "hookEventName": "Stop", "conversationId": "c-1", "rootConversationId": "c-1",
        "fullyIdle": false, "terminationReason": "NO_TOOL_CALL",
    });
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let host = socket_host_telling(Does::Answers, 1, tell);
    for (field, value) in [
        ("fullyIdle", serde_json::json!(true)),
        ("terminationReason", serde_json::json!("ERROR")),
        ("terminationReason", serde_json::Value::Null),
        ("conversationId", serde_json::json!("child")),
    ] {
        let mut other = event.clone();
        other[field] = value;
        assert_eq!(cf4_with(&host.socket, &shell, &hook, &other.to_string()), SILENT);
        assert!(all(&mut heard).is_empty(), "{other}");
    }
    let ended = event.to_string();
    assert_eq!(cf4_with(&host.socket, &shell, &hook, &ended), SILENT);
    assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::PromptOpen, session: None, .. }]));
    host.serving.join().unwrap();

    // Older hosts can close the line or refuse the unknown call. The host may also be gone.
    for does in [Does::Drops, Does::Refuses] {
        let host = socket_host(does, 1);
        assert_eq!(cf4_with(&host.socket, &shell, &hook, &ended), SILENT);
    }
    let home = tempfile::tempdir().unwrap();
    assert_eq!(cf4_with(&home.path().join("none.sock"), &shell, &hook, &ended), SILENT);
}

/// `BC-01`: on the command line a call that fails keeps its exit code (1). The person reads
/// its words as ever; a team member reads its code before them; `--json` gives one object
/// with its code and, for a genuine refusal, the host's. A route, store or unknown failure
/// shows no grant, path or session, to anyone. `cf4 mcp` serves the same codes.
#[cfg(unix)]
#[test]
fn a_call_that_fails_on_the_command_line_keeps_its_exit_code_and_says_its_code() {
    let pass = Some("rg-SECRET-pass");
    let host = socket_host(Does::Refuses, 5);
    assert_eq!(cf4_on(&host, None, &["inbox"], ""), (1, String::new(), "cf4: not yours\n".to_owned()));
    assert_eq!(cf4_on(&host, pass, &["inbox"], ""), (1, String::new(), "cf4: [BOARD_REFUSED] not yours\n".to_owned()));
    for member in [None, pass] {
        let (code, out, err) = cf4_on(&host, member, &["--json", "inbox"], "");
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        let said: serde_json::Value = serde_json::from_str(&err).unwrap();
        assert_eq!(
            said,
            serde_json::json!({"error": {"code": "BOARD_REFUSED", "hostCode": "refused", "message": "not yours"}})
        );
    }
    let mcp_in = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}"#,
        "\n",
    );
    let (code, out, err) = cf4_on(&host, pass, &["mcp"], mcp_in);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let answer: serde_json::Value = serde_json::from_str(out.lines().nth(1).unwrap()).unwrap();
    assert_eq!(answer["result"]["_meta"], serde_json::json!({"errorCode": "BOARD_REFUSED", "hostCode": "refused"}));
    assert_eq!(answer["result"]["content"][0]["text"], "[BOARD_REFUSED] not yours");
    host.serving.join().unwrap();

    for (does, code) in [
        (Does::Errs { code: "store-failed", message: SECRET }, "BOARD_FAILED"),
        (Does::Errs { code: "grant-invalid", message: SECRET }, "GRANT_INVALID"),
        (Does::Errs { code: "x-secret", message: SECRET }, "BOARD_FAILED"),
        (Does::Pongs, "HOST_PROTOCOL"),
    ] {
        let host = socket_host(does, 4);
        let (exit, out, person) = cf4_on(&host, None, &["inbox"], "");
        assert_eq!((exit, out.as_str()), (1, ""), "{person}");
        assert!(person.starts_with("cf4: ") && !person.contains(&format!("[{code}]")), "{person}");
        let (exit, _, member) = cf4_on(&host, pass, &["inbox"], "");
        assert_eq!(exit, 1, "{member}");
        assert!(member.starts_with(&format!("cf4: [{code}] ")), "{member}");
        let (exit, _, json) = cf4_on(&host, pass, &["--json", "inbox"], "");
        assert_eq!(exit, 1, "{json}");
        let said: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(said["error"]["code"], code, "{said}");
        assert!(said["error"].get("hostCode").is_none(), "{said}");
        let (exit, mcp_out, mcp_err) = cf4_on(&host, pass, &["mcp"], mcp_in);
        assert_eq!((exit, mcp_err.as_str()), (0, ""));
        for said in [&person, &member, &json, &mcp_out] {
            assert_no_secret(said);
            assert!(!said.contains("x-secret"), "{said}");
        }
        host.serving.join().unwrap();
    }

    // Done: as before.
    let host = socket_host(Does::Answers, 1);
    let (exit, _, err) = cf4_on(&host, pass, &["inbox"], "");
    assert_eq!((exit, err.as_str()), (0, ""));
    host.serving.join().unwrap();
}

/// `BC-01` (m-2092): a durable call whose first try reached the host and whose reply was
/// lost is sent once more, as it was. When that try meets a route, store or other refusal of
/// the host's (not the board's own answer), its code stays, its words are of that try alone,
/// and the call's outcome is said to be not known, with the board to be looked at first: no
/// "nothing was done", no restart, no call again. Nothing more is sent. The board's genuine
/// refusal, of the call's `op_id`, is given as it is; a call that only looks says nothing of
/// a first try.
#[tokio::test]
async fn a_lost_reply_then_a_refused_try_says_the_calls_outcome_is_not_known() {
    let truthful = |failed: &CallError, unknown: bool| {
        let said = failed.tool_error().display_text();
        assert_no_secret(&said);
        assert_eq!(said.contains("Whether the call was done is not known"), unknown, "{said}");
        if unknown {
            assert!(said.contains("Look at the board before sending it again."), "{said}");
        }
        for wrong in ["Nothing was done", "started again", "restart", "call again", "calling again", "made again"] {
            assert!(!said.contains(wrong), "{said}");
        }
    };
    for (code, served) in [
        ("grant-invalid", "GRANT_INVALID"),
        ("link-not-ready", "LINK_NOT_READY"),
        ("pane-gone", "PANE_GONE"),
        ("no-board", "NO_BOARD"),
        ("store-failed", "BOARD_FAILED"),
        ("teapot", "BOARD_FAILED"),
    ] {
        let (line, made, mut heard) = line_on(Does::Drops, Does::Errs { code, message: SECRET }).await;
        let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!(failed.code(), served, "{code}");
        assert_eq!(failed.host_code(), None, "{code}");
        assert!(failed.message().contains("asked once more, on a new connection"), "{failed}");
        truthful(&failed, true);
        // Sent twice, as it was, its `op_id` with it; never a third time.
        let asked = all(&mut heard);
        assert_eq!((made.get(), asked.len()), (1, 2), "{code}: {asked:?}");
        assert!(matches!(&asked[0], HostRequest::Board { op_id: Some(_), .. }) && asked[0] == asked[1]);
        assert_eq!(within_typed(&line, BoardCall::Show { tasks: None }).await.map(|_| ()).unwrap_err().code(), served);
        assert_eq!(all(&mut heard).len(), 1, "a later call goes on the new connection, once");
    }
    // The board's genuine refusal of the call sent once more: as it is.
    let (line, _, mut heard) = line_on(Does::Drops, Does::Refuses).await;
    let refused = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
    assert_eq!((refused.message(), refused.host_code()), ("not yours", Some("refused")));
    assert_eq!(all(&mut heard).len(), 2);
    // A call that only looks: refused on the new connection, said of that try alone.
    let (line, _, mut heard) = line_on(Does::Drops, Does::Errs { code: "grant-invalid", message: SECRET }).await;
    let failed = within_typed(&line, BoardCall::Show { tasks: None }).await.unwrap_err();
    assert_eq!(failed.code(), "GRANT_INVALID");
    truthful(&failed, false);
    assert_eq!(all(&mut heard).len(), 2);

    // Not reached again, refused or failing at the new connection itself: nothing more is sent.
    for (again, served) in [
        (CallError::from_host("connection-replaced", SECRET.to_owned()), "CONNECTION_REPLACED"),
        (CallError::from_host("grant-invalid", SECRET.to_owned()), "GRANT_INVALID"),
        (CallError::transport(TransportKind::Unavailable, "the connection to the host failed"), "HOST_UNAVAILABLE"),
    ] {
        for (call, durable) in [(BoardCall::Inbox, true), (BoardCall::Show { tasks: None }, false)] {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let client = made_up_host(Does::Drops, tell).await.unwrap();
            let tried = Rc::new(std::cell::Cell::new(0));
            let counted = Rc::clone(&tried);
            let again = again.clone();
            let reconnect: Reconnect = Box::new(move || {
                counted.set(counted.get() + 1);
                let again = again.clone();
                Box::pin(async move { Err(again) })
            });
            let line = Line { member: Some("rg-SECRET".to_owned()), ..Line::new(client, Some(reconnect)) };
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!((failed.code(), failed.host_code()), (served, None), "{call:?}");
            truthful(&failed, durable);
            assert_eq!((tried.get(), all(&mut heard).len()), (1, 1), "{served} {call:?}: sent once only");
        }
    }
}

/// `BC-01` (m-2092): `cf4 messages --all --full` on a host whose page names an id cf4
/// cannot read back: refused with its code, naming nothing the host gave.
#[cfg(unix)]
#[test]
fn a_page_with_an_unreadable_id_is_refused_naming_nothing_the_host_gave() {
    let host = socket_host(Does::Pages { id: "rg-SECRET /Users/someone/board.db" }, 3);
    let full = ["messages", "--all", "--full"];
    let (exit, out, person) = cf4_on(&host, None, &full, "");
    assert_eq!(
        (exit, out.as_str(), person.as_str()),
        (1, "", "cf4: the host gave a message id cf4 cannot read back from; the log was not read whole\n")
    );
    let (exit, _, member) = cf4_on(&host, Some("rg-pass"), &full, "");
    assert_eq!(exit, 1);
    assert!(member.starts_with("cf4: [HOST_PROTOCOL] the host gave a message id"), "{member}");
    let (exit, _, json) = cf4_on(&host, None, &["--json", "messages", "--all", "--full"], "");
    assert_eq!(exit, 1);
    let said: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(said["error"]["code"], "HOST_PROTOCOL", "{said}");
    for said in [&person, &member, &json] {
        assert_no_secret(said);
    }
    host.serving.join().unwrap();
}

#[test]
fn project_add_matrix_routes_lookup_refusals_and_atomic_start_without_writes() {
    let project = |slug: &str| ProjectView {
        auto_quota_recovery: None,
        slug: slug.to_owned(),
        name: slug.to_owned(),
        dir: "/work/demo".to_owned(),
        description: None,
        paused: false,
        inbox_for_you: None,
        archived: false,
        closed: false,
        workspace: None,
        store_id: None,
        forked_from: None,
    };
    let req = || ProjectAddArgs {
        dir: "/work/demo".to_owned(),
        name: None,
        new_project: false,
        harness: None,
        model: None,
        effort: None,
        chief_name: None,
        rules: None,
        chief_args: Vec::new(),
    };

    // 1. Existing-folder lookup: read-only ProjectLookup, zero writes.
    let mut seen = Vec::new();
    let (call, reply) = run_project_add(req(), |call| {
        seen.push(call);
        Ok(BoardReply::Project { project: project("demo") })
    })
    .unwrap();
    assert_eq!(seen, [BoardCall::ProjectLookup { dir: "/work/demo".to_owned() }]);
    assert_eq!(call, BoardCall::ProjectLookup { dir: "/work/demo".to_owned() });
    assert!(matches!(reply, BoardReply::Project { .. }));

    // 2. Chief creation flags without --new on an existing folder: refused before any write.
    for bad in [
        ProjectAddArgs { harness: Some("pi".to_owned()), ..req() },
        ProjectAddArgs { model: Some("m".to_owned()), ..req() },
        ProjectAddArgs { effort: Some("low".to_owned()), ..req() },
        ProjectAddArgs { chief_name: Some("boss".to_owned()), ..req() },
        ProjectAddArgs { chief_args: vec!["--flag".to_owned()], ..req() },
        ProjectAddArgs { rules: Some("Marketing".to_owned()), ..req() },
    ] {
        let mut calls = Vec::new();
        let err = run_project_add(bad, |call| {
            calls.push(call);
            Ok(BoardReply::Project { project: project("demo") })
        })
        .unwrap_err();
        assert_eq!(calls, [BoardCall::ProjectLookup { dir: "/work/demo".to_owned() }]);
        assert_eq!(
            err.message(),
            "project already exists in /work/demo; pass --new to create another project here, or omit the Chief \
                 options and --rules to look it up"
        );
    }

    // 3. Ambiguous folder (>1 projects): lookup refusal passes straight through, zero writes.
    let mut calls = Vec::new();
    let err = run_project_add(ProjectAddArgs { harness: Some("pi".to_owned()), ..req() }, |call| {
        calls.push(call);
        Err(CallError::from_host(
            "refused",
            "multiple projects already share /work/demo: a, b — pass --new --harness <harness> to create another \
                 project here, or use --project <slug>"
                .to_owned(),
        ))
    })
    .unwrap_err();
    assert_eq!(calls.len(), 1);
    assert!(err.message().contains("multiple projects already share /work/demo: a, b"), "{err}");

    // 4. Empty folder without --harness: refused before any ProjectStart.
    let mut calls = Vec::new();
    let err = run_project_add(ProjectAddArgs { model: Some("m".to_owned()), ..req() }, |call| {
        calls.push(call);
        Err(CallError::from_host(
            "not-found",
            "no project is in /work/demo; a new project requires a Chief: pass --harness <harness>".to_owned(),
        ))
    })
    .unwrap_err();
    assert_eq!(calls.len(), 1);
    assert!(err.message().contains("a new project requires a Chief: pass --harness <harness>"), "{err}");

    // 5. Empty folder with --harness: Lookup -> not-found -> atomic ProjectStart with Chief.
    let mut calls = Vec::new();
    let (call, reply) = run_project_add(
        ProjectAddArgs {
            name: Some("App".to_owned()),
            harness: Some("codex".to_owned()),
            model: Some("gpt-6".to_owned()),
            effort: Some("high".to_owned()),
            chief_name: Some("boss".to_owned()),
            chief_args: vec!["--flag".to_owned()],
            ..req()
        },
        |call| {
            calls.push(call.clone());
            match call {
                BoardCall::ProjectLookup { .. } => Err(CallError::from_host("not-found", "none".to_owned())),
                BoardCall::ProjectStart { .. } => Ok(BoardReply::ProjectStarted {
                    project: project("app"),
                    chief_failed: Some("not installed".to_owned()),
                    not_started: Vec::new(),
                }),
                other => panic!("unexpected call: {other:?}"),
            }
        },
    )
    .unwrap();
    assert_eq!(calls.len(), 2);
    assert!(matches!(
        call,
        BoardCall::ProjectStart {
            ref sessions,
            ref dir,
            ref name,
            ref members,
            rules: None,
        } if sessions.is_empty() && dir == "/work/demo"
            && name.as_deref() == Some("App")
            && members.len() == 1
            && members[0].name == "boss"
            && members[0].role == MemberRole::Chief
            && members[0].harness == "codex"
            && members[0].model.as_deref() == Some("gpt-6")
            && members[0].effort.as_deref() == Some("high")
            && members[0].args == ["--flag"]
    ));
    assert!(matches!(reply, BoardReply::ProjectStarted { chief_failed: Some(_), .. }));

    // 6. --new skips lookup and sends ProjectStart directly (defaulting chief name to "chief").
    let mut calls = Vec::new();
    let (call, _) =
        run_project_add(ProjectAddArgs { new_project: true, harness: Some("pi".to_owned()), ..req() }, |call| {
            calls.push(call);
            Ok(BoardReply::ProjectStarted { project: project("demo-2"), chief_failed: None, not_started: Vec::new() })
        })
        .unwrap();
    assert_eq!(calls.len(), 1);
    assert!(matches!(call, BoardCall::ProjectStart { ref members, .. } if members[0].name == "chief"));

    // 7. --rules is found before anything is started: with a set there is not, nothing is.
    let marketing = cf_proto::GlobalRules { all: "Be warm.".to_owned(), ..Default::default() };
    let add = |rules: &str, calls: &mut Vec<BoardCall>| {
        let req = ProjectAddArgs {
            new_project: true,
            harness: Some("pi".to_owned()),
            rules: Some(rules.to_owned()),
            ..req()
        };
        run_project_add(req, |call| {
            calls.push(call.clone());
            Ok(match call {
                BoardCall::RuleSetsList => BoardReply::RuleSets {
                    sets: vec![cf_proto::RuleSetView {
                        id: "marketing".to_owned(),
                        name: "Marketing".to_owned(),
                        about: None,
                        built_in: true,
                        revision: None,
                        rules: marketing.clone(),
                    }],
                    block_max_bytes: 2_500,
                    built_in: None,
                },
                _ => BoardReply::ProjectStarted {
                    project: project("demo-2"),
                    chief_failed: None,
                    not_started: Vec::new(),
                },
            })
        })
    };
    let none = cf_proto::GlobalRules::default();
    for (named, given) in [("MARKETING", &marketing), ("marketing", &marketing), ("none", &none)] {
        let (call, _) = add(named, &mut Vec::new()).unwrap();
        assert!(matches!(&call, BoardCall::ProjectStart { rules: Some(rules), .. } if rules == given), "{call:?}");
    }
    let mut calls = Vec::new();
    let err = add("House", &mut calls).unwrap_err();
    assert_eq!(calls, [BoardCall::RuleSetsList]);
    assert_eq!(err.message(), "there is no rule set \"House\". There are: \"Marketing\"");
}

#[tokio::test]
async fn desktop_calls_carry_no_op_id_and_are_never_replayed_after_a_drop() {
    let desktop_calls =
        [BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps }, BoardCall::DesktopStatus, BoardCall::DesktopDone];
    // Sent with no `op_id`; `DesktopRun`/`DesktopDone` never replay on drop.
    let (line, _, mut heard) = line_on(Does::Answers, Does::Answers).await;
    for call in &desktop_calls {
        assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        let sent = all(&mut heard);
        let [HostRequest::Board { call: sent, op_id, .. }] = &sent[..] else { panic!("{sent:?}") };
        assert_eq!(sent, call);
        assert!(op_id.is_none(), "{call:?} must not carry op_id");
    }
    for call in [BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps }, BoardCall::DesktopDone] {
        let (line, _, mut heard) = line_on(Does::Drops, Does::Answers).await;
        assert!(within_typed(&line, call.clone()).await.is_err(), "{call:?} must not replay after drop");
        assert_eq!(all(&mut heard).len(), 1, "{call:?} must only be sent once");
    }
}

/// `T-1929` §3.4: a screenshot's reply is answered over MCP with its words, which say its
/// frame and never its bytes, and its PNG as an image beside them; a failed one, or any other
/// reply, with words alone.
#[test]
fn a_screenshot_reply_goes_to_mcp_as_words_and_an_image() {
    const DATA: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
    let call = BoardCall::DesktopRun { op: cf_proto::DesktopOp::Screenshot { window_handle: "win-1".into() } };
    let image = cf_proto::DesktopImage { mime_type: cf_proto::DesktopImageMime::ImagePng, data_base64: DATA.into() };
    let result = cf_proto::DesktopReply {
        ok: true,
        target_label: "Desktop · Studio".into(),
        disposition: cf_proto::DesktopActionDisposition::DeliveredVerified,
        apps: Vec::new(),
        windows: Vec::new(),
        root: None,
        matches: None,
        frame: Some(cf_proto::DesktopFrame { handle: "f-1".into(), width: 640, height: 480 }),
        image: Some(image.clone()),
        truncated: false,
        incomplete_reason: None,
        message: String::new(),
        error_code: None,
    };
    let role = cf_proto::MemberRole::Worker;
    let request = |call| catalog::ToolCall { call, spec_body: specs_cmd::SpecBodyMode::Compact };
    let screenshot = request(call);
    let output = tool_output(role, &screenshot, BoardReply::DesktopRun { result: result.clone() }, 0).unwrap();
    assert_eq!(output.image, Some(image));
    assert!(output.text.contains("Frame: f-1 (640x480, image/png attached)"), "{}", output.text);
    assert!(!output.text.contains(DATA), "{}", output.text);

    let failed = cf_proto::DesktopReply {
        ok: false,
        error_code: Some(cf_proto::DesktopErrorCode::Permission),
        disposition: cf_proto::DesktopActionDisposition::NotDelivered,
        ..result
    };
    let refused = tool_output(role, &screenshot, BoardReply::DesktopRun { result: failed }, 0).unwrap_err();
    assert_eq!(refused.code, catalog::CatalogError::BOARD_REFUSED);
    assert!(!refused.message.contains(DATA), "{}", refused.message);
    assert_eq!(tool_output(role, &request(BoardCall::Show { tasks: None }), BoardReply::Heard, 0).unwrap().image, None);
}

#[test]
fn desktop_cli_pre_routing_rejects_remote_flags_socket_override_and_missing_member_env() {
    let cwd = Path::new("/work/demo");
    let run = |argv: &[&str], vars: &[(&str, &str)]| -> (u8, String) {
        let args: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
        let env = Env::from_pairs(vars.iter().copied());
        let mut input = std::io::Cursor::new(Vec::<u8>::new());
        let mut out = Vec::<u8>::new();
        let mut err = Vec::<u8>::new();
        let code = run(&args, &env, cwd, &mut input, &mut out, &mut err);
        (code, String::from_utf8(err).unwrap())
    };
    for (argv, vars, expected) in [
        (
            &["--machine", "devbox", "desktop", "status"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
            "INVALID_ARGUMENT",
        ),
        (
            &["desktop", "status"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1"), ("CF4_MACHINE", "devbox")][..],
            "INVALID_ARGUMENT",
        ),
        (
            &["--socket", "/tmp/other.sock", "desktop", "status"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
            "INVALID_ARGUMENT",
        ),
        (&["desktop", "status"][..], &[("CF4_SOCKET", "/tmp/x.sock")][..], "MEMBER_CONTEXT_MISSING"),
        (&["desktop", "done"][..], &[("CF4_MEMBER", "g-1")][..], "MEMBER_CONTEXT_MISSING"),
        // The concise aliases are the same commands, refused the same way.
        (
            &["--machine", "devbox", "desktop", "inspect", "win-1"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
            "INVALID_ARGUMENT",
        ),
        (
            &["desktop", "invoke", "el-1"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1"), ("CF4_MACHINE", "devbox")][..],
            "INVALID_ARGUMENT",
        ),
        (
            &["--socket", "/tmp/other.sock", "desktop", "inspect", "win-1"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
            "INVALID_ARGUMENT",
        ),
        (&["desktop", "invoke", "el-1"][..], &[("CF4_SOCKET", "/tmp/x.sock")][..], "MEMBER_CONTEXT_MISSING"),
        // A screenshot's PNG is a desktop call like any other.
        (
            &["--machine", "devbox", "desktop", "screenshot", "win-1", "--png"][..],
            &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
            "INVALID_ARGUMENT",
        ),
        (&["desktop", "screenshot", "win-1", "--png"][..], &[("CF4_MEMBER", "g-1")][..], "MEMBER_CONTEXT_MISSING"),
    ] {
        let (code, stderr) = run(argv, vars);
        assert_eq!(code, 1, "{argv:?} {vars:?}: {stderr}");
        assert!(stderr.contains(expected), "{argv:?} {vars:?}: {stderr}");
    }
    // A screenshot with no output named is not understood, and nothing is sent.
    let (code, stderr) =
        run(&["desktop", "screenshot", "win-1"], &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--png") && stderr.contains("--json"), "{stderr}");
}
