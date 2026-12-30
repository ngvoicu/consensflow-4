#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A round of the Counsel Consensus Group through `cf4`: the person sets the group up, its
//! Coordinator asks on the command line, one Counsel replies with the board's tools and one with
//! commands, a host restart between them loses and repeats nothing, and a Counsel beside the group is
//! offered none of it and told none of it. And a routine that a Counsel drafts either way.

use cf_host::HostClient;
use cf_proto::MemberRole;
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{start_project, MiniHost};

/// A host with one project: its Chief, the Coordinator `lead`, `c1` and `c2` in the group (`c1` on a
/// harness with the board's tools) and `c3` beside it.
struct Group {
    host: MiniHost,
    slug: String,
}

/// A team member's terminal: its grant and its place in the group.
struct Seat {
    grant: String,
    place: Option<&'static str>,
}

impl Group {
    async fn new() -> Self {
        let host = MiniHost::start().await;
        let (client, _) = HostClient::connect(&host.socket, "consensus").await.unwrap();
        let chief = [("chief", MemberRole::Chief, None, "cli-idle")];
        let slug = start_project(&client, &host.project_dir, "consensus", &chief).await;
        let group = Self { host, slug };
        for (name, harness, place) in [
            ("lead", "cli-idle", "--coordinator"),
            ("c1", "mcp-idle", "--in-consensus"),
            ("c2", "cli-idle", "--in-consensus"),
            ("c3", "mcp-idle", "--role=counsel"),
        ] {
            group.ok(None, &["team", "add", name, "--harness", harness, place], "").await;
        }
        group
    }

    /// `name`'s terminal, once it runs under another grant than `before`.
    async fn seat(&self, name: &str, before: Option<&Seat>) -> Seat {
        let place = match name {
            "lead" => Some("coordinator"),
            "c1" | "c2" => Some("participant"),
            _ => None,
        };
        loop {
            let grant = self.host.live_grant(&self.slug, name, None).await;
            if before.is_none_or(|before| before.grant != grant) {
                return Seat { grant, place };
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    }

    /// `cf4 <args>` as `seat` runs it, or the person; its exit code, stdout and stderr.
    async fn cf4(&self, seat: Option<&Seat>, args: &[&str], stdin: &str) -> (u8, String, String) {
        let mut env = Vec::new();
        if let Some(seat) = seat {
            env.extend([("CF4_MEMBER", seat.grant.as_str()), ("CF4_ROLE", "counsel")]);
            env.extend(seat.place.map(|place| ("CF4_CONSENSUS", place)));
        }
        let line: Vec<&str> = ["--project", &self.slug].into_iter().chain(args.iter().copied()).collect();
        self.host.run_cf4(&line, &env, stdin).await
    }

    /// As [`Self::cf4`], which must succeed: its stdout.
    async fn ok(&self, seat: Option<&Seat>, args: &[&str], stdin: &str) -> String {
        let (code, out, err) = self.cf4(seat, args, stdin).await;
        assert_eq!(code, 0, "cf4 {args:?} failed: {err}");
        out
    }

    /// The board's tools as `seat`'s agent has them: the names of the group's, and what each of
    /// `calls` came to.
    async fn tools(&self, seat: &Seat, calls: &[(&str, Value)]) -> (Vec<String>, Vec<Value>) {
        let mut lines = vec![json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" }).to_string()];
        for (name, arguments) in calls {
            let params = json!({ "name": name, "arguments": arguments });
            lines.push(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params }).to_string());
        }
        let out = self.ok(Some(seat), &["mcp"], &(lines.join("\n") + "\n")).await;
        let mut answers: Vec<Value> =
            out.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()["result"].clone()).collect();
        let listed = answers.remove(0);
        let names = listed["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str());
        (names.filter(|name| name.starts_with("consensus_")).map(str::to_owned).collect(), answers)
    }
}

fn text_of(answer: &Value) -> &str {
    answer["content"][0]["text"].as_str().unwrap()
}

#[tokio::test]
async fn coordinator_memory_is_project_only_and_pauses_for_every_counsel_during_a_round() {
    let g = Group::new().await;
    let lead = g.seat("lead", None).await;
    let save = ["memory", "save", "--kind", "finding", "--topic", "risk", "--summary", "Needs review"];
    let saved = g.ok(Some(&lead), &save, "").await;
    assert!(saved.contains("M-1"), "{saved}");
    for args in [
        &["memory", "save", "--kind", "finding", "--topic", "risk", "--task", "T-1"][..],
        &["memory", "save", "--kind", "verification", "--topic", "test", "--verdict", "pass"],
    ] {
        let (code, _, err) = g.cf4(Some(&lead), args, "").await;
        assert!(code == 1 && err.contains("Counsel"), "{args:?} {err}");
    }

    g.ok(Some(&lead), &["consensus", "ask", "Private question?"], "").await;
    let writes =
        [("memory_save", json!({"kind":"decision", "topic":"choice"})), ("memory_withdraw", json!({"handle":"M-1"}))];
    for seat in [&lead, &g.seat("c1", None).await, &g.seat("c3", None).await] {
        let (_, answers) = g.tools(seat, &writes).await;
        for answer in answers {
            assert_eq!(answer["isError"], true, "{answer}");
            let reason = text_of(&answer);
            assert!(reason.contains("memory writes are paused") && !reason.contains("Private question"), "{reason}");
        }
    }
    g.ok(None, &["consensus", "summarize-now"], "").await;
    g.ok(Some(&lead), &["consensus", "close", "Closed."], "").await;
    let (_, answers) = g.tools(&lead, &writes).await;
    assert!(text_of(&answers[0]).contains("Saved M-2"), "{answers:?}");
    assert!(text_of(&answers[1]).contains("Withdrew M-1"), "{answers:?}");
    g.host.stop().await;
}

#[tokio::test]
async fn a_round_runs_over_cf4_and_a_host_restart() {
    let mut g = Group::new().await;
    let (lead, c1, c2) = (g.seat("lead", None).await, g.seat("c1", None).await, g.seat("c2", None).await);

    let asked = g.ok(Some(&lead), &["consensus", "ask", "Which store?", "--title", "Store"], "").await;
    assert!(asked.starts_with("Round 1 is asked of @c1, @c2. End your turn"), "{asked}");
    let noted = g.ok(Some(&lead), &["consensus", "note", "Backups", "--question", "How often?"], "").await;
    assert_eq!(noted, "Noted as round 2: Backups. Nothing was started.\n");

    // One replies with its tools, which the question in its inbox names.
    let reply = json!({ "body": "POSITION-OF-c1", "round": 1 });
    let (tools, answers) = g.tools(&c1, &[("inbox_read", json!({})), ("consensus_reply", reply)]).await;
    assert_eq!(tools, ["consensus_show", "consensus_reply", "consensus_clarify"]);
    let read = text_of(&answers[0]);
    assert!(read.contains("Which store?") && read.contains("`consensus_reply`"), "{read}");
    assert!(text_of(&answers[1]).contains("is recorded. It stays sealed"), "{answers:?}");

    // The Counsel beside the group is offered what a routine's round takes, and is told nothing of
    // this one. One that claims a place has none.
    let mut c3 = g.seat("c3", None).await;
    let show = [("consensus_show", json!({ "round": 1 }))];
    let (tools, answers) = g.tools(&c3, &show).await;
    assert_eq!(tools, ["consensus_show", "consensus_reply"]);
    assert!(answers[0]["isError"] == true && !text_of(&answers[0]).contains("store"), "{answers:?}");
    c3.place = Some("participant");
    let (_, answers) = g.tools(&c3, &show).await;
    assert_eq!(answers[0]["isError"], true, "{answers:?}");
    for args in [&["consensus", "show", "1"][..], &["consensus", "reply", "Mine."], &["consensus", "list"]] {
        let (code, out, err) = g.cf4(Some(&c3), args, "").await;
        assert!(code == 1 && out.is_empty() && !err.contains("store"), "{args:?}: {out} {err}");
    }
    let sealed = g.ok(Some(&lead), &["consensus", "show"], "").await;
    assert!(sealed.contains("@c1: replied\n@c2: awaited") && !sealed.contains("POSITION"), "{sealed}");

    g.host.restart().await;
    g.ok(None, &["project", "resume"], "").await;
    let listed = g.ok(None, &["consensus", "list"], "").await;
    assert_eq!(listed, "#1 [active] Store · 1 of 2 replied\n#2 [noted] Backups\n");
    let found = g.ok(None, &["consensus", "list", "--find", "position-of-C1"], "").await;
    assert_eq!(found, "#1 [active] Store · 1 of 2 replied\n1 of 1 that match.\n");
    let last = g.ok(None, &["consensus", "list", "--limit", "1"], "").await;
    assert_eq!(last, "#2 [noted] Backups\n1 of 2 that match. More available before #2.\n");

    // The other replies as the question in its inbox tells a terminal without the tools to.
    let (lead, c2) = (g.seat("lead", Some(&lead)).await, g.seat("c2", Some(&c2)).await);
    let sealed = g.ok(Some(&lead), &["consensus", "list", "--find", "POSITION"], "").await;
    assert_eq!(sealed, "No Consensus round matches.\n");
    let read = g.ok(Some(&c2), &["inbox"], "").await;
    assert!(read.contains("Which store?") && read.contains("cf4 consensus reply --round 1"), "{read}");
    let reply = ["consensus", "reply", "--round", "1", "-"];
    g.ok(Some(&c2), &reply, "POSITION-OF-c2\nIn two lines.\n").await;
    let bundle = g.ok(Some(&lead), &["inbox"], "").await;
    assert!(bundle.contains("POSITION-OF-c1") && bundle.contains("POSITION-OF-c2\nIn two lines."), "{bundle}");

    let closed = g.ok(Some(&lead), &["consensus", "close", "SQLite, both agree."], "").await;
    assert_eq!(closed, "Round 1 is closed, with its synthesis.\n");
    let late = g.ok(Some(&c2), &["consensus", "reply", "--round", "1", "One thing more."], "").await;
    assert!(
        late.contains("kept with round 1, which is closed now") && late.contains("goes to no other round"),
        "{late}"
    );
    let whole = g.ok(None, &["consensus", "show", "1"], "").await;
    for words in ["POSITION-OF-c1", "POSITION-OF-c2", "One thing more.", "Synthesis:\nSQLite, both agree."] {
        assert!(whole.contains(words), "{words}: {whole}");
    }
    let listed = g.ok(None, &["consensus", "list"], "").await;
    assert!(listed.ends_with("#2 [noted] Backups\n"), "{listed}");
    let started = g.ok(Some(&lead), &["consensus", "ask", "--round", "2"], "").await;
    assert!(started.starts_with("Round 2 is asked of @c1, @c2."), "{started}");
    let now = g.ok(None, &["consensus", "summarize-now"], "").await;
    assert_eq!(now, "The Consensus Coordinator has what came in for round 2.\n");
    g.host.stop().await;
}

#[tokio::test]
async fn a_counsel_drafts_a_routine_over_cf4_and_the_person_finds_it_off() {
    let g = Group::new().await;
    let (lead, c3) = (g.seat("lead", None).await, g.seat("c3", None).await);
    let draft = "routine draft --name Morning --members c1,c2 --days mon,thu --times 09:00,17:30 --timezone \
                 Europe/Bucharest --coordinated --prompt -";
    let draft: Vec<&str> = draft.split_whitespace().collect();
    let drafted = g.ok(Some(&lead), &draft, "What changed?\nName the files.\n").await;
    assert!(drafted.starts_with("Routine #1 is drafted, and off: Morning."), "{drafted}");

    let evening = json!({
        "name": "Evening", "prompt": "Which tests fail?", "members": ["c3"], "days": ["sat"], "times": ["18:00"],
        "timezone": "UTC", "timeout_minutes": 90
    });
    let mut on = evening.clone();
    on["enabled"] = json!(true);
    let (_, answers) =
        g.tools(&c3, &[("routine_draft", evening), ("routine_draft", on), ("routine_list", json!({}))]).await;
    assert!(text_of(&answers[0]).starts_with("Routine #2 is drafted, and off: Evening."), "{answers:?}");
    assert_eq!(answers[1]["isError"], true, "no tool turns one on: {answers:?}");
    let lines = "#1 [off] Morning · Mon, Thu 09:00, 17:30 (Europe/Bucharest) · @c1, @c2 · coordinated\n\
                 #2 [off] Evening · Sat 18:00 (UTC) · @c3\n";
    assert_eq!(text_of(&answers[2]).trim_end(), lines.trim_end());

    // With no schedule it is on demand, over the command line and over a tool; a part of one is refused.
    let audit = ["routine", "draft", "--name", "Audit", "--members", "c1,c2", "--coordinated", "--prompt", "Safe?"];
    let said = g.ok(Some(&lead), &audit, "").await;
    assert_eq!(
        said,
        "Routine #3 is drafted, on demand: Audit. It is in the user's Inbox, and runs only when the user presses Run \
         now.\n"
    );
    let probe = json!({ "name": "Probe", "prompt": "Up?", "members": ["c3"] });
    let mut part = probe.clone();
    part["days"] = json!(["mon"]);
    let (_, answers) = g.tools(&c3, &[("routine_draft", probe), ("routine_draft", part)]).await;
    assert!(text_of(&answers[0]).starts_with("Routine #4 is drafted, on demand: Probe."), "{answers:?}");
    assert_eq!(answers[1]["isError"], true, "{answers:?}");
    let lines = format!("{lines}#3 [on-demand] Audit · @c1, @c2 · coordinated\n#4 [on-demand] Probe · @c3\n");
    for seat in [None, Some(&lead)] {
        assert_eq!(g.ok(seat, &["routine", "list"], "").await, lines);
    }

    let (code, _, err) = g.cf4(None, &draft, "Mine.\n").await;
    assert!(code == 1 && err.contains("only a Counsel may draft a routine"), "{err}");
    let inbox = g.ok(None, &["inbox"], "").await;
    for words in [
        "Routine draft \"Morning\" (#1) from @lead: off until you turn it on.",
        "What changed?\nName the files.",
        "Routine draft \"Evening\" (#2) from @c3: off until you turn it on.",
        "up to 90 minutes",
        "Routine draft \"Audit\" (#3) from @lead: on demand, runs only when you press Run now.",
        "- Runs: On demand (runs only when you press Run now)",
    ] {
        assert!(inbox.contains(words), "{words}: {inbox}");
    }
    g.host.stop().await;
}
