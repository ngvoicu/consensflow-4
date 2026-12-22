use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};

use cf_proto::MemberSessionSpec;
use serde_json::json;

use super::super::external_sessions::imported_record;
use super::*;

const ID: &str = "019bca11-1234-7abc-8000-0123456789ab";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[cfg(unix)]
fn script(home: &Path, program: &str, body: &str) {
    let path = home.join("bin").join(program);
    write(&path, &format!("#!/bin/sh\n{body}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn runtime(home: &Path) -> Arc<BoardRuntime> {
    let bin = home.join("bin");
    let cfg = BoardConfig {
        ledger_path: home.join("ledger.sqlite3"),
        launches_root: home.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([
            ("HOME", home.as_os_str()),
            ("USERPROFILE", home.as_os_str()),
            ("PATH", bin.as_os_str()),
            ("PI_CODING_AGENT_DIR", home.join(".pi/agent").as_os_str()),
        ]),
        harnesses: cf_harness::all(),
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    BoardRuntime::open_with(
        Ledger::open(&cfg.ledger_path).unwrap(),
        Arc::new(ManualClock::at(10_000)),
        cfg,
        &home.join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap()
}

fn pi_record(home: &Path, cwd: &Path, id: &str) -> PathBuf {
    let encoded = cwd.to_str().unwrap().trim_start_matches('/').replace(['/', '\\', ':'], "-");
    let file = home.join(format!(".pi/agent/sessions/--{encoded}--/2026-01-02T03-04-05-000Z_{id}.jsonl"));
    let header = json!({"type":"session","id":id,"cwd":cwd});
    let prior = json!({"type":"message","id":"a","message":{"role":"user","content":[{"type":"text","text":"private-before-import"}]}});
    write(&file, &format!("{header}\n{prior}\n"));
    file
}
fn project_start(dir: &Path, id: &str) -> BoardCall {
    BoardCall::ProjectStart {
        dir: dir.to_string_lossy().into_owned(),
        name: Some("demo".into()),
        specs: None,
        members: vec![spec("chief", MemberRole::Chief, "pi"), spec("helper", MemberRole::Worker, "pi")],
        sessions: vec![MemberSessionSpec { member: "chief".into(), session_id: id.into() }],
    }
}

/// Exercise the production adapter and process launcher with only a local script on PATH.
#[cfg(unix)]
async fn check_launch(rt: &Arc<BoardRuntime>, home: &Path, harness: &str, id: &str, flag: &str) {
    script(
        home,
        harness,
        r#"
if [ "$*" = "list --process-model in-process --format json" ]; then
    printf '[{"id":"quiet-heron","working_directory":"%s"}]\n' "$PWD"
    exit 0
fi
[ -n "$CF4_MEMBER" ] && [ -n "$CF4_SOCKET" ] || exit 2
printf '%s\n' "$@" > "$HOME/$CF4_ROLE.args"
printf 'ready' > "$HOME/$CF4_ROLE.ready"
read -r line
printf '%s' "$line" > "$HOME/$CF4_ROLE.boot"
read -r line
"#,
    );
    let mut start = project_start(home, id);
    let BoardCall::ProjectStart { members, name, .. } = &mut start else { unreachable!() };
    members[0].harness = harness.into();
    *name = Some(harness.into());
    let ready = home.join("chief.ready");
    rt.handle(None, None, None, None, start).unwrap();
    let ledger = rt.board.ledger();
    let project = ledger.projects().unwrap().into_iter().find(|p| p.name == harness).unwrap();
    let chief = ledger.member_by_name(project.id, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let (grant, briefed) = {
        let slots = rt.slots();
        let slot = &slots[&key];
        let live = slot.live.as_ref().unwrap_or_else(|| panic!("{harness} {:?}", slot.start_error));
        assert_eq!(live.took_up.as_ref().unwrap().name, id);
        assert_eq!(live.needs_role_boot, !live.role_in_harness, "{harness}");
        (live.grant.clone(), live.role_in_harness)
    };
    let until = Instant::now() + Duration::from_secs(5);
    while !ready.exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ready.exists(), "{harness}");
    fs::remove_file(ready).unwrap();
    let args = fs::read_to_string(home.join("chief.args")).unwrap();
    assert!(args.contains(&format!("{flag}\n{id}\n")), "{harness}");
    if harness == "codex" {
        assert!(args.contains("trusted_hash") && args.contains("@helper"));
    }
    assert!(rt.handle(Some(&grant), Some(&project.slug), Some("different"), None, BoardCall::Inbox).is_err());
    if harness == "devin" {
        rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().telling.status(0, Some(ProgramState::Idle));
        rt.step_at(key, || UptimeMs(500));
        rt.step_at(key, || UptimeMs(800));
        let boot = home.join("chief.boot");
        let until = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(&boot).unwrap_or_default().is_empty() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read_to_string(boot).unwrap(), text::role_boot(false));
        assert!(!rt.slots()[&key].live.as_ref().unwrap().needs_role_boot);
        let reply = rt.handle(Some(&grant), Some(&project.slug), None, None, BoardCall::Inbox).unwrap();
        assert!(
            matches!(reply,BoardReply::Inbox{brief:Some(ref text),standing:Some(ref team),..} if text.contains("Chief") && team.contains("@helper"))
        );
    } else {
        assert!(briefed, "{harness}");
        let reply =
            rt.handle(Some(&grant), Some(&project.slug), None, None, BoardCall::TeamNews { told: None }).unwrap();
        assert!(matches!(reply,BoardReply::TeamNews{news:Some(ref text),..} if text.contains("@helper")));
    }
    rt.handle(None, Some(&project.slug), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
}

#[tokio::test]
async fn import_probes_verify_root_identity_and_filter_appends_for_each_log_format() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let cwd = home.to_str().unwrap();
    let encoded = cwd.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let claude = home.join(format!(".claude/projects/{encoded}/{ID}.jsonl"));
    let codex = home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl"));
    let muse = home.join(format!(".local/share/muse/sessions/2026/01/02/{ID}/session.jsonl"));
    write(&claude, &json!({"type":"user","sessionId":ID,"cwd":cwd,"isSidechain":false}).to_string());
    write(&codex, &json!({"type":"session_meta","payload":{"id":ID,"cwd":cwd}}).to_string());
    let metadata = |id: &str| {
        json!({
            "payload_type":"runtime.session.metadata",
            "stream":{"id":id,"kind":"session"},
            "payload":{"record":{"workspace_root":cwd}}
        })
        .to_string()
    };
    write(&muse, &metadata(ID));
    let pi = pi_record(&home, &home, ID);
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let place = folders.place(&home, None);
    for (name, file) in [("pi", &pi), ("claude", &claude), ("codex", &codex), ("muse", &muse)] {
        let harness = rt.harnesses[name].as_ref();
        let import = rt.probe_session(cwd, name, &[], ID).unwrap();
        assert_eq!(import.locator.as_deref().map(Path::new), Some(file.as_path()));
        assert!(!import.history_boundary.as_ref().unwrap().contains("private"));
        assert!(imported_record(&import, harness, &place).unwrap().0.is_empty());
        fs::OpenOptions::new().append(true).open(file).unwrap().write_all(b"\nnew-turn\n").unwrap();
        let text = imported_record(&import, harness, &place).unwrap().0;
        assert_eq!(text.trim(), "new-turn");
        #[cfg(unix)]
        if name != "pi" {
            check_launch(&rt, &home, name, ID, if name == "claude" { "--resume" } else { "resume" }).await;
        }
        write(file, "replacement");
        assert!(imported_record(&import, harness, &place).is_err());
    }
    write(&codex, &json!({"type":"session_meta","payload":{"id":ID,"cwd":cwd,"source":{"subagent":{}}}}).to_string());
    assert!(rt.probe_session(cwd, "codex", &[], ID).is_err());
    write(&claude, &json!({"type":"user","sessionId":ID,"cwd":cwd,"isSidechain":true}).to_string());
    assert!(rt.probe_session(cwd, "claude", &[], ID).is_err());
    write(&muse, &metadata("another"));
    assert!(rt.probe_session(cwd, "muse", &[], ID).is_err());
}

#[tokio::test]
async fn agy_excludes_old_trajectories_and_accepts_appends_after_index_reset() {
    use rusqlite::Connection;
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let cwd = home.to_str().unwrap();
    let root = home.join(".gemini/antigravity-cli");
    fs::create_dir_all(root.join("conversations")).unwrap();
    let db = Connection::open(root.join("conversation_summaries.db")).unwrap();
    db.execute_batch("CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, workspace_uris TEXT,step_count INTEGER,parent_conversation_id TEXT,nesting_depth INTEGER)").unwrap();
    let uri = reqwest::Url::from_directory_path(&home).unwrap();
    db.execute("INSERT INTO conversation_summaries VALUES(?1,?2,2,'',0)", [ID, &json!([uri.as_str()]).to_string()])
        .unwrap();
    let log = Connection::open(root.join(format!("conversations/{ID}.db"))).unwrap();
    log.execute_batch("CREATE TABLE trajectory_meta(cascade_id TEXT);CREATE TABLE steps(idx INTEGER PRIMARY KEY);INSERT INTO steps VALUES(2)").unwrap();
    log.execute("INSERT INTO trajectory_meta VALUES(?1)", [ID]).unwrap();
    let rt = runtime(&home);
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let launch = home.join("seat");
    let place = folders.place(&home, Some(&launch));
    let transcript = root.join(format!("brain/{ID}/.system_generated/logs/transcript_full.jsonl"));
    write(&transcript, r#"{"step_index":7,"content":"old"}"#);
    let agy = rt.probe_session(cwd, "agy", &[], ID).unwrap();
    write(
        &transcript,
        "{\"step_index\":2,\"content\":\"old\"}\n{\"step_index\":7,\"content\":\"old\"}\n{\"step_index\":8,\"content\":\"new\"}\n",
    );
    let agy_text = imported_record(&agy, rt.harnesses["agy"].as_ref(), &place).unwrap().0;
    assert!(agy_text.contains("new") && !agy_text.contains("old"));
    write(&transcript, "{\"step_index\":0}\n{\"step_index\":7}\n{\"step_index\":0}\n");
    let reset = rt.probe_session(cwd, "agy", &[], ID).unwrap();
    let append = json!({"step_index":1,"content":"after reset"});
    writeln!(fs::OpenOptions::new().append(true).open(&transcript).unwrap(), "{append}").unwrap();
    assert_eq!(imported_record(&reset, rt.harnesses["agy"].as_ref(), &place).unwrap().0.trim(), append.to_string());
    #[cfg(unix)]
    check_launch(&rt, &home, "agy", ID, "--conversation").await;
    db.execute("UPDATE conversation_summaries SET parent_conversation_id='child'", []).unwrap();
    assert!(rt.probe_session(cwd, "agy", &[], ID).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn devin_excludes_old_steps_even_when_a_full_export_is_rewritten() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let cwd = home.to_str().unwrap();
    let rt = runtime(&home);
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let launch = home.join("seat");
    let place = folders.place(&home, Some(&launch));
    check_launch(&rt, &home, "devin", "quiet-heron", "--resume").await;
    assert!(rt.probe_session(cwd, "devin", &[], "quiet").is_err());
    let devin = rt.probe_session(cwd, "devin", &[], "quiet-heron").unwrap();
    let export = home.join("seat.devin-conversation.json");
    let steps = json!([
        {"message":"old","timestamp":"1970-01-01T00:00:00Z"},
        {"message":"undated"},
        {"message":"new","timestamp":"2099-01-01T00:00:00Z"}
    ]);
    write(&export, &json!({"session_id":"quiet-heron","steps":steps}).to_string());
    let text = imported_record(&devin, rt.harnesses["devin"].as_ref(), &place).unwrap().0;
    assert!(text.contains("new") && !text.contains("old") && !text.contains("undated"));
    write(&export, r#"{"session_id":"other","steps":[]}"#);
    assert!(imported_record(&devin, rt.harnesses["devin"].as_ref(), &place).is_err());
}

#[tokio::test]
async fn invalid_or_conflicting_imports_never_create_a_partial_team() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let submit = |call| rt.handle(None, None, None, None, call);
    for id in ["../bad", "-id", "absent"] {
        assert!(submit(project_start(&home, id)).is_err());
    }
    let file = pi_record(&home, &home, "saved");
    let other = home.join("other");
    fs::create_dir(&other).unwrap();
    assert!(submit(project_start(&other, "saved")).is_err());
    for name in ["helper", "unknown", "chief"] {
        let mut call = project_start(&home, "saved");
        let BoardCall::ProjectStart { sessions, .. } = &mut call else { unreachable!() };
        if name != "chief" {
            sessions.clear();
        }
        sessions.push(MemberSessionSpec { member: name.into(), session_id: "saved".into() });
        assert!(submit(call).is_err());
    }
    for option in ["--resume", "--fork", "--settings=x", "--hooks", "--config", "--session-id", "--extension"] {
        let mut call = project_start(&home, "saved");
        let BoardCall::ProjectStart { members, .. } = &mut call else { unreachable!() };
        members[0].args.push(option.into());
        assert!(submit(call).is_err(), "{option}");
    }
    let custom = other.join("2026-01-02T03-04-05-000Z_saved.jsonl");
    fs::rename(&file, &custom).unwrap();
    #[cfg(unix)]
    symlink(&custom, &file).unwrap();
    assert!(submit(project_start(&home, "saved")).is_err());
    write(&home.join(".pi/agent/settings.json"), &json!({"sessionDir":other}).to_string());
    assert_eq!(
        rt.probe_session(home.to_str().unwrap(), "pi", &[], "saved").unwrap().locator.as_deref(),
        custom.to_str()
    );
    write(&home.join(".pi/agent/settings.json"), &json!({"sessionDir":"missing"}).to_string());
    let args = vec!["--session-dir".to_owned(), other.to_string_lossy().into_owned()];
    assert_eq!(
        rt.probe_session(home.to_str().unwrap(), "pi", &args, "saved").unwrap().locator.as_deref(),
        custom.to_str()
    );
    assert!(rt.board.ledger().projects().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn imported_pi_launch_is_exact_and_never_retires_on_failure_or_force_new() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let file = pi_record(&home, &home, "saved");
    script(
        &home,
        "pi",
        r#"printf '%s\n' "$@" > "$HOME/argv"
exit 2"#,
    );
    let rt = runtime(&home);
    rt.board
        .ledger()
        .global_rules_patch(
            Some("Global marker"),
            &[cf_proto::RoleRules { role: MemberRole::Chief, text: "Role marker".into() }],
        )
        .unwrap();
    rt.handle(None, None, None, None, project_start(&home, "saved")).unwrap();
    let ledger = rt.board.ledger();
    let member = ledger.member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(member.id);
    let project = ledger.project(1).unwrap().unwrap();
    let role = fs::read_to_string(home.join("launches/demo/chief/role.md")).unwrap();
    assert!(role.contains("Global marker") && role.contains("Role marker"));
    assert!(role.contains("@helper") && role.contains("@chief"));
    let pane = rt.slots()[&key].live.as_ref().unwrap().pane_id.clone();
    let until = Instant::now() + Duration::from_secs(5);
    while !home.join("argv").is_file() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    rt.pane_ended(key, &pane);
    let args = fs::read_to_string(home.join("argv")).unwrap();
    assert!(args.contains(&format!("--session\n{}\n", file.display())) && !args.contains("--session-id"));
    assert!(rt.slots()[&key].start_error.as_deref().unwrap().contains("imported session"));
    let resume = || {
        rt.conversation_to_take_up(
            &project,
            &member,
            None,
            &home,
            rt.harnesses["pi"].as_ref(),
            &rt.check_conversation_off_turn(key).unwrap(),
        )
    };
    assert!(rt
        .conversation_to_take_up(
            &project,
            &member,
            None,
            &home,
            rt.harnesses["pi"].as_ref(),
            &lifecycle::ConvCheck::ForceNew
        )
        .is_err());
    assert_eq!(resume().unwrap().unwrap().name, "saved");
    let copy = rt.active_copy(key).unwrap();
    let next = json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"after-import"}]}});
    writeln!(fs::OpenOptions::new().append(true).open(&file).unwrap(), "{next}").unwrap();
    rt.copy_said(std::slice::from_ref(&copy));
    let saved = ledger.said_of(member.id).unwrap();
    assert_eq!(saved[0].lines.len(), 1);
    assert_eq!(saved[0].lines[0].text, "after-import");
    fs::remove_file(&file).unwrap();
    assert!(resume().is_err());
    assert_eq!(ledger.conversation_of(member.id, None).unwrap(), Some(("pi".into(), "saved".into())));
    assert!(ledger.external_session_get(member.id).unwrap().is_some());
    ledger.project_set_archived(1, Some(12_000)).unwrap();
    assert!(rt
        .handle(None, None, None, None, project_start(&home, "saved"))
        .unwrap_err()
        .to_string()
        .contains("claimed"));
    ledger.conversations_forget_for_member(member.id).unwrap();
    assert!(ledger.external_session_get(member.id).unwrap().is_none());
    assert_eq!(ledger.external_session_find_claim("pi", "saved").unwrap(), Some(member.id));
    pi_record(&home, &home, "saved");
    let late = json!({"type":"message","id":"c","parentId":"b","message":{"role":"user","content":[{"type":"text","text":"late-turn"}]}});
    writeln!(fs::OpenOptions::new().append(true).open(&file).unwrap(), "{next}\n{late}").unwrap();
    rt.copy_said(&[copy]);
    let saved = ledger.said_of(member.id).unwrap();
    assert_eq!(saved[0].lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["after-import", "late-turn"]);
    assert!(rt.said_conversations(member.id).is_empty());
}

fn history(rt: &Arc<BoardRuntime>, project: &str, member: &str) -> String {
    let reply = rt
        .handle(
            None,
            Some(project),
            None,
            None,
            BoardCall::History {
                message_id: None,
                of: Some(member.into()),
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: Some(50),
                participant: None,
                dialogue: false,
            },
        )
        .unwrap();
    assert!(matches!(reply, BoardReply::History { .. }));
    serde_json::to_string(&reply).unwrap()
}

fn append(file: &Path, row: serde_json::Value) {
    writeln!(fs::OpenOptions::new().append(true).open(file).unwrap(), "{row}").unwrap();
}

#[tokio::test]
async fn completed_worker_session_stays_on_its_board_before_and_after_continuation() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let p = project_with_chief(&rt, &home, "first");
    let dir = Path::new(&p.dir);
    let file = pi_record(&home, dir, "work");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "pi", None);
    let ledger = rt.board.ledger();
    let t1 = ledger.task_add(p.id, "one", "first", 100).unwrap();
    ledger.task_set_assignee(t1.id, Some(worker.id), 101).unwrap();
    ledger.task_set_state(t1.id, cf_proto::TaskState::Working, 102).unwrap();
    ledger.conversation_set(worker.id, Some(t1.id), "pi", "work", 103).unwrap();
    rt.board.task_finish(&Caller::Member(worker.clone()), Some(t1.id), "done").unwrap();
    rt.board.accepted(t1.id).unwrap();
    let refuse = || {
        let error = rt.handle(None, None, None, None, project_start(dir, "work")).unwrap_err();
        assert!(error.to_string().contains("claimed"), "{error}");
        assert_eq!(ledger.projects().unwrap().len(), 1);
    };
    refuse();
    assert!(history(&rt, "first", "w1").contains("private-before-import"));
    let t2 = ledger.task_add(p.id, "two", "next", 11000).unwrap();
    ledger.task_set_assignee(t2.id, Some(worker.id), 11001).unwrap();
    ledger.task_set_state(t2.id, cf_proto::TaskState::Working, 11002).unwrap();
    ledger.task_set_continue_from(t2.id, Some(t1.id)).unwrap();
    let key = PaneKey { member: worker.id, task: Some(t2.id) };
    let check = rt.check_conversation_off_turn(key).unwrap();
    let taken = rt
        .conversation_to_take_up(&p, &worker, Some(t2.id), dir, rt.harnesses["pi"].as_ref(), &check)
        .unwrap()
        .unwrap();
    assert_eq!(taken.name, "work");
    append(
        &file,
        json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"continued work"}]}}),
    );
    refuse();
    let text = history(&rt, "first", "w1");
    assert!(text.contains("continued work") && text.contains("private-before-import"), "{text}");
}

#[tokio::test]
async fn compaction_cannot_publish_earlier_context_even_on_a_late_switch_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "compact");
    let cwd = Path::new(&project.dir);
    let file = pi_record(&home, cwd, "saved");
    let session = rt.probe_session(&project.dir, "pi", &[], "saved").unwrap();
    let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "pi", None);
    let ledger = rt.board.ledger();
    ledger.external_session_set(chief.id, &session).unwrap();
    ledger.conversation_set(chief.id, None, "pi", "saved", 10).unwrap();
    let copy = rt.active_copy(PaneKey::own(chief.id)).unwrap();
    append(
        &file,
        json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"public turn"}]}}),
    );
    append(&file, json!({"type":"compaction","id":"c","parentId":"b","summary":"private-before-import in summary"}));
    let before = history(&rt, "compact", "chief");
    assert!(before.contains("public turn") && !before.contains("private-before-import"), "{before}");
    rt.board
        .member_switch(
            chief.id,
            &cf_engine::Switching {
                to: cf_engine::Runs { harness: "pi", model: None, model_name: None, effort: None, args: &[] },
                from_words: "pi",
                to_words: "pi",
                from_model: None,
                from_effort: None,
                cut: false,
                cut_began_ms: None,
                cut_by: text::CutBy::Switch,
                read_in_cut_turn: None,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: true,
            },
        )
        .unwrap();
    assert!(ledger.external_session_get(chief.id).unwrap().is_none());
    append(&file, json!({"type":"compaction","id":"d","parentId":"c","summary":"private-before-import again"}));
    rt.copy_said(&[copy]);
    assert!(ledger
        .said_of(chief.id)
        .unwrap()
        .iter()
        .flat_map(|copy| &copy.lines)
        .all(|line| line.who != cf_ledger::Sayer::Summary));
    let after = history(&rt, "compact", "chief");
    assert!(after.contains("public turn") && !after.contains("private-before-import"), "{after}");
    assert!(ledger
        .messages_of(project.id)
        .unwrap()
        .iter()
        .all(|message| !message.body.contains("private-before-import")));
    assert!(rt
        .handle(None, None, None, None, project_start(cwd, "saved"))
        .unwrap_err()
        .to_string()
        .contains("claimed"));
}

#[tokio::test]
async fn hire_and_concurrent_retry_wait_for_the_same_spawn_error() {
    use std::sync::{mpsc, Mutex};

    struct MissingPi {
        launching: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Harness for MissingPi {
        fn id(&self) -> &'static str {
            "pi"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, m: &MemberLaunch<'_>) -> LaunchSpec {
            self.launching.send(()).unwrap();
            self.release.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
            let mut spec = MockHarness("pi").launch(m);
            spec.program = "cf4-test-missing-pi".into();
            spec.conversation = Named::AsAsked;
            spec
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let (launching, launched) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let pi = MissingPi { launching, release: Mutex::new(wait) };
    let rt =
        make_runtime_with(&home, Arc::new(ManualClock::at(1000)), vec![Arc::new(pi), Arc::new(MockHarness("mock"))]);
    let project = project_with_chief(&rt, &home, "hire");
    pi_record(&home, Path::new(&project.dir), "saved");
    let hire = || {
        rt.handle(
            None,
            Some("hire"),
            None,
            Some("hire-1"),
            BoardCall::MemberAdd {
                session_id: Some("saved".into()),
                name: "guide".into(),
                role: MemberRole::Counsel,
                tier: None,
                harness: "pi".into(),
                model: None,
                effort: None,
                read: None,
                args: vec![],
            },
        )
        .unwrap()
    };
    let reply = std::thread::scope(|scope| {
        let first = scope.spawn(hire);
        // The member and receipt have committed, but the launch has no result yet.
        launched.recv_timeout(Duration::from_secs(10)).unwrap();
        let (ready, retrying) = mpsc::sync_channel(0);
        let (send, received) = mpsc::channel();
        scope.spawn(move || {
            ready.send(()).unwrap();
            send.send(hire()).unwrap();
        });
        retrying.recv().unwrap();
        let early = received.recv_timeout(Duration::from_millis(250));
        release.send(()).unwrap();
        let reply = first.join().unwrap();
        assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), reply);
        reply
    });
    assert_eq!(reply, hire());
    assert_eq!(rt.board.ledger().members(project.id).unwrap().len(), 2);
    let BoardReply::Member { member } = reply else { panic!() };
    assert!(
        !member.running && member.held.as_deref().is_some_and(|s| s.contains("not installed")),
        "{:?}",
        member.held
    );
}

#[cfg(unix)]
#[tokio::test]
async fn lost_link_restarts_an_import_with_unread_work_and_rejects_stale_probes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let p = project_of(&rt, &home, "link");
    let member = member_on(&rt, &p, "chief", MemberRole::Chief, "codex", None);
    let file = home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl"));
    write(&file, &json!({"type":"session_meta","payload":{"id":ID,"cwd":p.dir}}).to_string());
    script(&home, "codex", "read -r line");
    let ledger = rt.board.ledger();
    let session = rt.probe_session(&p.dir, "codex", &[], ID).unwrap();
    ledger.external_session_set(member.id, &session).unwrap();
    ledger.conversation_set(member.id, None, "codex", ID, 10).unwrap();
    rt.board.say(&Caller::Person, &p, "chief", "Please continue.").unwrap();
    let key = PaneKey::own(member.id);
    let prior = rt.previous_conversation(key);
    let stale = rt.check_conversation_off_turn(key).unwrap();
    ledger.run_grant_issue("rg-old", member.id, None, 100, 10).unwrap();
    ledger.run_grant_revoke_token("rg-old", 11).unwrap();
    assert!(rt
        .conversation_to_take_up(&p, &member, None, Path::new(&p.dir), rt.harnesses["codex"].as_ref(), &stale)
        .is_err());
    let incident = LinkIncident { relaunched: true, ..LinkIncident::new(text::BoardLinkNotice::Lost, rt.wall_now()) };
    rt.slots().insert(
        key,
        TerminalSlot {
            link_incident: Some(incident),
            link_start_owed: true,
            link_restart: Some(lifecycle::LinkRestart::Taken { run_gen: 100, prior }),
            ..Default::default()
        },
    );
    rt.start_for(key);
    {
        let slots = rt.slots();
        let slot = &slots[&key];
        assert_eq!(
            slot.live.as_ref().and_then(|l| l.took_up.as_ref()).map(|r| r.name.as_str()),
            Some(ID),
            "{:?}",
            slot.start_error
        );
    }
    assert!(rt.next_unread(key).is_some());
    rt.handle(None, Some("link"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn slow_devin_revalidation_does_not_hold_the_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let p = project_of(&rt, &home, "slow");
    project_with_chief(&rt, &home, "other");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "devin", None);
    script(
        &home,
        "devin",
        r#"if [ "$1" = list ]; then
    if [ -f "$HOME/pause" ]; then
        : > "$HOME/probing"
        while [ ! -f "$HOME/release" ]; do /bin/sleep 0.02; done
    fi
    printf '[{"id":"quiet-heron","working_directory":"%s"}]\n' "$PWD"
else
    read -r line
fi"#,
    );
    let ledger = rt.board.ledger();
    let session = rt.probe_session(&p.dir, "devin", &[], "quiet-heron").unwrap();
    ledger.external_session_set(chief.id, &session).unwrap();
    ledger.conversation_set(chief.id, None, "devin", "quiet-heron", 10).unwrap();
    write(&home.join("pause"), "");
    let start = std::thread::spawn({
        let rt = Arc::clone(&rt);
        move || rt.handle(None, Some("slow"), None, None, BoardCall::MemberStart { name: "chief".into() })
    });
    let until = Instant::now() + Duration::from_secs(3);
    while !home.join("probing").exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(home.join("probing").exists());
    let (tx, rx) = std::sync::mpsc::channel();
    let other = std::thread::spawn({
        let rt = Arc::clone(&rt);
        move || {
            tx.send(rt.handle(
                None,
                Some("other"),
                None,
                None,
                BoardCall::ProjectDescribe { description: "changed".into() },
            ))
            .unwrap()
        }
    });
    let result = rx.recv_timeout(Duration::from_secs(2));
    write(&home.join("release"), "");
    other.join().unwrap();
    let started = start.join().unwrap().unwrap();
    result.unwrap().unwrap();
    assert!(matches!(started, BoardReply::MemberStarted { failed: None, .. }), "{started:?}");
    rt.handle(None, Some("slow"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
}
