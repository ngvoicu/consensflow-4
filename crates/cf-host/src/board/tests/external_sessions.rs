use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};

use cf_proto::board::MemberSpec;
use cf_proto::MemberSessionSpec;
use serde_json::json;

use super::super::external_sessions::{imported_record, record_since_import};
use super::threads::{frozen_of, thread_call};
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

pub(super) fn runtime(home: &Path) -> Arc<BoardRuntime> {
    runtime_with(home, cf_harness::all())
}

fn runtime_with(home: &Path, harnesses: Vec<Arc<dyn Harness>>) -> Arc<BoardRuntime> {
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
        harnesses,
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

pub(super) fn pi_record(home: &Path, cwd: &Path, id: &str) -> PathBuf {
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
        members: vec![spec("chief", MemberRole::Chief, "pi"), spec("helper", MemberRole::Worker, "pi")],
        sessions: vec![MemberSessionSpec { member: "chief".into(), session_id: id.into() }],
        rules: None,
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
    let grant = {
        let slots = rt.slots();
        let slot = &slots[&key];
        let live = slot.live.as_ref().unwrap_or_else(|| panic!("{harness} {:?}", slot.start_error));
        assert_eq!(live.took_up.as_ref().unwrap().name, id);
        assert!(!live.wants_role_boot() && !live.telling.role_boot_submitted(), "{harness}");
        // An imported conversation holds the role where the launch's own instructions reach it.
        let own = rt.harnesses[harness].as_ref();
        let carried = !own.tells_role_by_hook();
        let reached = carried && !own.keeps_first_role_when_taken_up();
        assert_eq!((live.carried.role.is_some(), live.acked.role.is_some()), (carried, reached), "{harness}");
        live.grant.clone()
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
    let refused = rt.handle(Some(&grant), Some(&project.slug), Some("different"), None, BoardCall::Inbox).unwrap_err();
    assert!(refused.to_string().contains("Stop @chief, then Start it"), "{harness}: {refused}");
    let reply = rt
        .handle(
            Some(&grant),
            Some(&project.slug),
            None,
            None,
            BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
        )
        .unwrap();
    assert!(matches!(reply,BoardReply::TeamNews{news:Some(ref text),..} if text.contains("@helper")));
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

/// agy's store under `home` with conversation [`ID`] of the folder `cwd`: its summaries, and where
/// its transcript goes.
fn agy_store(home: &Path, cwd: &Path) -> (rusqlite::Connection, PathBuf) {
    use rusqlite::Connection;
    let root = home.join(".gemini/antigravity-cli");
    fs::create_dir_all(root.join("conversations")).unwrap();
    let db = Connection::open(root.join("conversation_summaries.db")).unwrap();
    db.execute_batch("CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, workspace_uris TEXT,step_count INTEGER,parent_conversation_id TEXT,nesting_depth INTEGER)").unwrap();
    let uri = reqwest::Url::from_directory_path(cwd).unwrap();
    db.execute("INSERT INTO conversation_summaries VALUES(?1,?2,2,'',0)", [ID, &json!([uri.as_str()]).to_string()])
        .unwrap();
    let log = Connection::open(root.join(format!("conversations/{ID}.db"))).unwrap();
    log.execute_batch("CREATE TABLE trajectory_meta(cascade_id TEXT);CREATE TABLE steps(idx INTEGER PRIMARY KEY);INSERT INTO steps VALUES(2)").unwrap();
    log.execute("INSERT INTO trajectory_meta VALUES(?1)", [ID]).unwrap();
    (db, root.join(format!("brain/{ID}/.system_generated/logs/transcript_full.jsonl")))
}

/// `project`'s Chief, continuing session `id` of `harness` as the board keeps one.
fn continuing(rt: &Arc<BoardRuntime>, project: &cf_ledger::Project, harness: &str, id: &str) -> Member {
    let chief = member_on(rt, project, "chief", MemberRole::Chief, harness, None);
    let session = rt.probe_session(&project.dir, harness, &[], id).unwrap();
    let ledger = rt.board.ledger();
    ledger.external_session_set(chief.id, &session).unwrap();
    ledger.conversation_set(chief.id, None, harness, id, 10).unwrap();
    chief
}

/// What a start of `member` would take up now.
fn reopened(rt: &Arc<BoardRuntime>, project: &cf_ledger::Project, member: &Member) -> Result<String, String> {
    let check = rt.check_conversation_off_turn(PaneKey::own(member.id)).unwrap();
    let harness = rt.harnesses[member.harness.as_str()].as_ref();
    rt.conversation_to_take_up(project, member, None, Path::new(&project.dir), harness, &check)
        .map(|taken| taken.unwrap().name)
}

/// Makes `file` longer by more than the board ever reads of a record, as one line.
fn grow_past_the_cap(file: &Path) {
    use std::io::{Seek as _, SeekFrom};
    let mut file = fs::OpenOptions::new().write(true).open(file).unwrap();
    file.set_len(file.metadata().unwrap().len() + crate::said::COPY_MOST + 1024 * 1024).unwrap();
    file.seek(SeekFrom::End(0)).unwrap();
    writeln!(file).unwrap();
}

/// A session goes on past what the board reads of a record. It is started again all the same, and its
/// History is the last of what was said since the import.
#[tokio::test]
async fn a_log_grown_past_the_cap_is_started_again_and_its_history_read_from_the_import_on() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "long");
    let file = pi_record(&home, Path::new(&project.dir), "saved");
    let chief = continuing(&rt, &project, "pi", "saved");
    grow_past_the_cap(&file);
    append(
        &file,
        json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"after-import"}]}}),
    );

    assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok("saved"));
    let session = rt.board.ledger().external_session_get(chief.id).unwrap().unwrap();
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let since = || imported_record(&session, rt.harnesses["pi"].as_ref(), &folders.place(&home, None));
    let (text, cut) = since().unwrap();
    assert!(cut && text.len() as u64 == crate::said::COPY_MOST && text.contains("after-import"));
    let told = history(&rt, "long", "chief");
    assert!(told.contains("after-import") && !told.contains("private-before-import"), "{told}");

    // As long as it was, and another's from its first byte on.
    fs::OpenOptions::new().write(true).open(&file).unwrap().write_all(b"[").unwrap();
    assert!(since().is_err() && reopened(&rt, &project, &chief).is_err());
}

/// One that was past it already as it was brought in.
#[tokio::test]
async fn a_log_past_the_cap_is_imported_and_started_again() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "long");
    let file = pi_record(&home, Path::new(&project.dir), "saved");
    grow_past_the_cap(&file);
    let chief = continuing(&rt, &project, "pi", "saved");
    append(&file, json!({"type":"message","id":"b","parentId":"a"}));
    assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok("saved"));
}

/// agy's transcript is read a line at a time, and of those since the import only the last are kept.
#[tokio::test]
async fn an_agy_transcript_past_the_cap_is_started_again_and_its_last_lines_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "long");
    let (_db, transcript) = agy_store(&home, Path::new(&project.dir));
    // A few long lines: what is measured is their length.
    let step = |step: usize, said: &str| format!("{{\"step_index\":{step},\"content\":\"{said}\"}}\n");
    let long = "private".repeat(crate::said::COPY_MOST as usize / 7 / 4 + 1);
    write(&transcript, &(0..5).map(|n| step(n, &long)).collect::<String>());
    assert!(fs::metadata(&transcript).unwrap().len() > crate::said::COPY_MOST);
    let chief = continuing(&rt, &project, "agy", ID);
    let (first, last) = (step(5, "first since"), step(6, "last since"));
    fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap()
        .write_all((first.clone() + &last).as_bytes())
        .unwrap();

    assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok(ID));
    let session = rt.board.ledger().external_session_get(chief.id).unwrap().unwrap();
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let since =
        |most| record_since_import(&session, rt.harnesses["agy"].as_ref(), &folders.place(&home, None), most).unwrap();
    assert_eq!(since(crate::said::COPY_MOST), (first + &last, false));
    assert_eq!(since(last.len() as u64), (last, true));
}

fn compressed(text: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(text, ruzstd::encoding::CompressionLevel::Fastest)
}

/// What a Codex log holds of `text`, said by the person.
fn codex_said(text: &str) -> serde_json::Value {
    let content = json!([{"type":"input_text","text":text}]);
    json!({"type":"response_item","payload":{"type":"message","role":"user","content":content}})
}

/// A compressed log may be of several frames. All of them were there at the import, and none of them is
/// told as said since, once the plain log is back with all they hold.
#[tokio::test]
async fn a_codex_log_compressed_in_frames_keeps_each_of_them_private() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "frames");
    let plain = home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl"));
    let packed = plain.with_added_extension("zst");
    let meta = format!("{}\n", json!({"type":"session_meta","payload":{"id":ID,"cwd":project.dir}}));
    let before = format!("{}\n", codex_said("private-before-import"));
    let frames = [compressed(meta.as_bytes()), compressed(before.as_bytes())].concat();
    fs::create_dir_all(plain.parent().unwrap()).unwrap();
    // What follows the frames and is none of them is not passed over either.
    fs::write(&packed, [&*frames, b"no frame"].concat()).unwrap();
    assert!(rt.probe_session(&project.dir, "codex", &[], ID).is_err());
    fs::write(&packed, &frames).unwrap();
    let chief = continuing(&rt, &project, "codex", ID);
    assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok(ID));

    write(&plain, &format!("{meta}{before}"));
    fs::remove_file(&packed).unwrap();
    append(&plain, codex_said("after-import"));
    assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok(ID));
    let session = rt.board.ledger().external_session_get(chief.id).unwrap().unwrap();
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let since = imported_record(&session, rt.harnesses["codex"].as_ref(), &folders.place(&home, None));
    assert_eq!(since.unwrap(), (format!("{}\n", codex_said("after-import")), false));
    let told = history(&rt, "frames", "chief");
    assert!(told.contains("after-import") && !told.contains("private-before-import"), "{told}");
}

/// Codex compresses a log it has not used for a week, and puts the plain one back as it resumes it.
/// Imported either way, it is the same session either way later.
#[tokio::test]
async fn a_codex_log_is_the_same_one_compressed_and_put_back() {
    let compress = |plain: &Path| {
        fs::write(plain.with_added_extension("zst"), compressed(&fs::read(plain).unwrap())).unwrap();
    };
    for imported_compressed in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let home = cf_base::paths::canonical(tmp.path()).unwrap();
        let rt = runtime(&home);
        let project = project_of(&rt, &home, "week");
        let plain = home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl"));
        let packed = plain.with_added_extension("zst");
        let meta = json!({"type":"session_meta","payload":{"id":ID,"cwd":project.dir}});
        let log_of = |text: &str| format!("{meta}\n{}\n", codex_said(text));
        write(&plain, &log_of("private-before-import"));
        if imported_compressed {
            compress(&plain);
            fs::remove_file(&plain).unwrap();
        }
        let chief = continuing(&rt, &project, "codex", ID);
        let session = rt.board.ledger().external_session_get(chief.id).unwrap().unwrap();
        let at = if imported_compressed { &packed } else { &plain };
        assert_eq!(session.locator.as_deref().map(Path::new), Some(at.as_path()));
        let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
        let since = || imported_record(&session, rt.harnesses["codex"].as_ref(), &folders.place(&home, None));
        let taken_up = |said_since: &str| {
            assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok(ID));
            assert_eq!(since().unwrap(), (said_since.to_owned(), false));
        };
        taken_up("");

        // Resumed: the plain one is back, for a moment beside the other, and goes on.
        write(&plain, &log_of("private-before-import"));
        taken_up("");
        let _ = fs::remove_file(&packed);
        append(&plain, codex_said("after-import"));
        let after = format!("{}\n", codex_said("after-import"));
        taken_up(&after);
        // Left for a week.
        compress(&plain);
        fs::remove_file(&plain).unwrap();
        taken_up(&after);
        let told = history(&rt, "week", "chief");
        assert!(told.contains("after-import") && !told.contains("private-before-import"), "{told}");

        // Another log under that name is not taken for it.
        write(&plain, &log_of("another"));
        compress(&plain);
        fs::remove_file(&plain).unwrap();
        assert!(reopened(&rt, &project, &chief).is_err() && since().is_err());
    }
}

/// A log there in both its forms is imported where they hold the same, and is then the same session in
/// either. Where one holds more, that was said before the import too, and none of it may be told as said
/// since: the import is refused, whichever of them it is.
#[tokio::test]
async fn a_codex_log_there_in_both_forms_is_imported_only_where_they_hold_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "both");
    let plain = home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl"));
    let packed = plain.with_added_extension("zst");
    let short = format!("{}\n", json!({"type":"session_meta","payload":{"id":ID,"cwd":project.dir}}));
    let long = format!("{short}{}\n", codex_said("private-before-import"));
    let put = |in_plain: &str, in_packed: &str| {
        write(&plain, in_plain);
        fs::write(&packed, compressed(in_packed.as_bytes())).unwrap();
    };
    for (in_plain, in_packed) in [(&short, &long), (&long, &short)] {
        put(in_plain, in_packed);
        let refused = rt.probe_session(&project.dir, "codex", &[], ID).unwrap_err();
        assert!(refused.contains("record of this session differ"), "{refused}");
    }
    // One that cannot be read may hold anything.
    fs::write(&packed, b"no frame").unwrap();
    assert!(rt.probe_session(&project.dir, "codex", &[], ID).is_err());

    put(&long, &long);
    let chief = continuing(&rt, &project, "codex", ID);
    let session = rt.board.ledger().external_session_get(chief.id).unwrap().unwrap();
    assert_eq!(session.locator.as_deref(), cf_base::paths::canonical(&plain).unwrap().to_str());
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    for gone in [None, Some(&plain), Some(&packed)] {
        put(&long, &long);
        if let Some(gone) = gone {
            fs::remove_file(gone).unwrap();
        }
        assert_eq!(reopened(&rt, &project, &chief).as_deref(), Ok(ID), "{gone:?}");
        let since = imported_record(&session, rt.harnesses["codex"].as_ref(), &folders.place(&home, None));
        assert_eq!(since.unwrap(), (String::new(), false), "{gone:?}");
    }
}

#[tokio::test]
async fn agy_excludes_old_trajectories_and_accepts_appends_after_index_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let cwd = home.to_str().unwrap();
    let (db, transcript) = agy_store(&home, &home);
    let rt = runtime(&home);
    let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
    let launch = home.join("seat");
    let place = folders.place(&home, Some(&launch));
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

/// A `devin` that writes down what it was started with, and stays open.
#[cfg(unix)]
const DEVIN: &str = r#"printf '%s\n' "$@" > "$HOME/$CF4_ROLE.args"
printf 'ready' > "$HOME/$CF4_ROLE.ready"
read -r line"#;

/// Where the person's config cannot be carried, no hook tells the role: Devin's Chief and Counsel
/// start a conversation on the request to read it. A worker is told of its task instead, and
/// nobody is asked again in a conversation of their own.
#[cfg(unix)]
#[tokio::test]
async fn a_new_devin_chief_and_counsel_start_on_their_role_and_no_worker_or_resume_does() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    script(&home, "devin", DEVIN);
    write(&home.join(".config/devin/config.json"), "not json");
    let rt = runtime(&home);
    let mut start = project_start(&home, "unused");
    let BoardCall::ProjectStart { members, sessions, .. } = &mut start else { unreachable!() };
    sessions.clear();
    *members = [("chief", MemberRole::Chief), ("counsel1", MemberRole::Counsel), ("w1", MemberRole::Worker)]
        .map(|(name, role)| spec(name, role, "devin"))
        .to_vec();
    rt.handle(None, None, None, None, start).unwrap();
    let ledger = rt.board.ledger();
    let project = ledger.project(1).unwrap().unwrap();
    let person = |call| rt.handle(None, Some(&project.slug), None, None, call).unwrap();
    let started_with = async |role: &str| {
        let ready = home.join(format!("{role}.ready"));
        let until = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        fs::remove_file(ready).unwrap_or_else(|_| panic!("{role} did not start"));
        fs::read_to_string(home.join(format!("{role}.args"))).unwrap()
    };
    let boot = format!("--\n{}\n", text::role_boot(false));
    for role in ["chief", "counsel"] {
        assert!(started_with(role).await.ends_with(&boot), "{role}");
    }
    let worker = ledger.member_by_name(project.id, "w1").unwrap().unwrap();
    rt.start_pane(&worker, routed_task_on(&rt, &project, &worker));
    assert!(!started_with("worker").await.contains("inbox"));

    let chief = ledger.member_by_name(project.id, "chief").unwrap().unwrap();
    person(BoardCall::MemberStop { name: "chief".into() });
    ledger.conversation_set(chief.id, None, "devin", "quiet-heron", 1).unwrap();
    write(&home.join("launches/demo/chief.devin-conversation.json"), r#"{"session_id":"quiet-heron","steps":[]}"#);
    person(BoardCall::MemberStart { name: "chief".into() });
    let args = started_with("chief").await;
    assert!(args.contains("--resume\nquiet-heron\n") && !args.contains("inbox"), "{args}");
    let slots = rt.slots();
    let live = slots[&PaneKey::own(chief.id)].live.as_ref().unwrap();
    assert!(!live.wants_role_boot() && !live.telling.role_boot_submitted());
}

/// A session brought in from outside is not started where its agent would not know its role, its rules
/// and its team from the first turn, whoever speaks first: nothing is asked of it in their place. It
/// starts once what stood in the way is put right.
#[cfg(unix)]
#[tokio::test]
async fn an_import_the_launch_cannot_brief_is_refused_and_never_asked_to_read_its_role() {
    for (harness, settings, theirs, rules, why) in [
        ("devin", ".config/devin/config.json", "not json", 0, "Devin's config.json could not be copied"),
        ("devin", ".config/devin/config.json", r#"{"mcpServers":{"mine":{}}}"#, 0, "still holds MCP servers"),
        ("devin", ".config/devin/config.json", "{}", 2_500, "Shorten the rules"),
        ("muse", ".config/muse/settings.json", r#"{"managed_hooks_path":"/mine.json"}"#, 0, "managed_hooks_path"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = cf_base::paths::canonical(tmp.path()).unwrap();
        let id = if harness == "devin" { "quiet-heron" } else { ID };
        let header = json!({
            "payload_type":"runtime.session.metadata",
            "stream":{"id":ID,"kind":"session"},
            "payload":{"record":{"workspace_root":home}}
        });
        write(&home.join(format!(".local/share/muse/sessions/2026/01/02/{ID}/session.jsonl")), &header.to_string());
        let listed =
            r#"[ "$1" = list ] && { printf '[{"id":"quiet-heron","working_directory":"%s"}]\n' "$PWD"; exit 0; }"#;
        script(&home, harness, &format!("{listed}\n{DEVIN}"));
        write(&home.join(settings), theirs);
        let rt = runtime(&home);
        let mut start = project_start(&home, id);
        let BoardCall::ProjectStart { members, rules: set, .. } = &mut start else { unreachable!() };
        members[0].harness = harness.into();
        let rules_of = |len: usize| cf_proto::GlobalRules {
            all: "\"".repeat(len),
            roles: vec![cf_proto::RoleRules { role: MemberRole::Chief, text: "\"".repeat(len) }],
            consensus_coordinator: String::new(),
        };
        *set = Some(rules_of(rules));
        rt.handle(None, None, None, None, start).unwrap();

        let ledger = rt.board.ledger();
        let chief = ledger.member_by_name(1, "chief").unwrap().unwrap();
        let key = PaneKey::own(chief.id);
        {
            let slots = rt.slots();
            let error = slots[&key].start_error.as_deref().unwrap_or_default();
            assert!(
                slots[&key].live.is_none() && error.contains("Cannot resume imported session"),
                "{harness}: {error}"
            );
            assert!(error.contains(why) && !error.contains("terminal"), "{harness}: {error}");
            assert!(error.ends_with("hen Start @chief again."), "{harness}: {error}");
        }
        assert!(!home.join("chief.args").exists(), "{harness} was started");
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some((harness.into(), id.into())));

        write(&home.join(settings), "{}");
        let BoardReply::ThreadRules { settings: saved, .. } =
            rt.handle(None, Some("demo"), None, None, BoardCall::ThreadRulesGet).unwrap()
        else {
            panic!("expected ThreadRules");
        };
        let none = BoardCall::ThreadRulesSet {
            expected_revision: saved.revision,
            all: String::new(),
            roles: Vec::new(),
            consensus_coordinator: String::new(),
        };
        rt.handle(None, Some("demo"), None, None, none).unwrap();
        rt.handle(None, Some("demo"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        {
            let slots = rt.slots();
            let live = slots[&key].live.as_ref().unwrap_or_else(|| panic!("{harness}: {:?}", slots[&key].start_error));
            assert_eq!(live.took_up.as_ref().unwrap().name, id);
            assert!(!live.wants_role_boot() && !live.telling.role_boot_submitted(), "{harness}");
        }
        let ready = home.join("chief.ready");
        let until = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let args = fs::read_to_string(home.join("chief.args")).unwrap();
        assert!(args.contains(id) && !args.contains(text::role_boot(false)) && !args.contains(text::role_boot(true)));
        rt.handle(None, Some("demo"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
    }
}

/// Codex where all there is of it is a batch file no native program is known for, as on Windows.
#[cfg(unix)]
struct CodexByBatchFile;

#[cfg(unix)]
impl Harness for CodexByBatchFile {
    fn id(&self) -> &'static str {
        cf_harness::Codex.id()
    }
    fn meta(&self) -> HarnessMeta {
        cf_harness::Codex.meta()
    }
    fn flags(&self) -> &'static [Flag] {
        cf_harness::Codex.flags()
    }
    fn resolve_executable(&self, found: PathBuf) -> Result<PathBuf, String> {
        Ok(found.with_extension("cmd"))
    }
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        cf_harness::Codex.launch(member)
    }
    fn launch_warning(&self, member: &MemberLaunch<'_>) -> Option<String> {
        cf_harness::Codex.launch_warning(member)
    }
}

/// A batch file can be given neither the role nor the hooks: an imported session is refused there.
#[cfg(unix)]
#[tokio::test]
async fn an_import_codex_would_take_up_through_a_batch_file_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let header = json!({"type":"session_meta","payload":{"id":ID,"cwd":home}});
    write(
        &home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl")),
        &header.to_string(),
    );
    for program in ["codex", "codex.cmd"] {
        script(&home, program, DEVIN);
    }
    let rt = runtime_with(&home, vec![Arc::new(CodexByBatchFile), Arc::new(cf_harness::Pi)]);
    let mut start = project_start(&home, ID);
    let BoardCall::ProjectStart { members, .. } = &mut start else { unreachable!() };
    members[0].harness = "codex".into();
    rt.handle(None, None, None, None, start).unwrap();

    let ledger = rt.board.ledger();
    let chief = ledger.member_by_name(1, "chief").unwrap().unwrap();
    {
        let slots = rt.slots();
        let slot = &slots[&PaneKey::own(chief.id)];
        assert!(slot.live.is_none());
        assert_eq!(
            slot.start_error.as_deref(),
            Some(
                "Cannot resume imported session: Codex cannot give @chief its role, rules and team from the first \
                 turn. Codex starts here through a batch file, which cannot be given them. Install Codex so that \
                 codex.exe is found first, then Start @chief again."
            )
        );
    }
    assert!(!home.join("chief.args").exists(), "it was started");
    assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("codex".into(), ID.into())));
}

/// Codex may take one form of a log away after its folder was listed: what was listed and is gone is
/// passed over, and the other form is found in its place.
#[cfg(unix)]
#[tokio::test]
async fn a_codex_log_gone_since_its_folder_was_listed_is_passed_over() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let at = |day: &str| home.join(format!(".codex/sessions/2026/01/{day}/rollout-2026-01-{day}T00-00-00-{ID}.jsonl"));
    let plain = at("02");
    write(&plain, &json!({"type":"session_meta","payload":{"id":ID,"cwd":home}}).to_string());
    let probe = || rt.probe_session(home.to_str().unwrap(), "codex", &[], ID).map(|found| found.locator.unwrap());
    // A link to nothing is listed as they were, and is as absent to whoever looks at it.
    for gone in [plain.with_added_extension("zst"), at("03"), at("01").with_added_extension("zst")] {
        fs::create_dir_all(gone.parent().unwrap()).unwrap();
        symlink(home.join("nothing"), &gone).unwrap();
        assert_eq!(probe().as_deref(), Ok(plain.to_str().unwrap()), "{gone:?}");
    }
    fs::remove_file(&plain).unwrap();
    assert!(probe().unwrap_err().contains("session not found"));
}

/// `/clear` and `/new` leave the session the seat continues: its agent is told what brings it back,
/// and that does.
#[cfg(unix)]
#[tokio::test]
async fn a_seat_cleared_in_its_terminal_is_told_to_stop_and_start_and_is_then_back_on_its_session() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let header = json!({"type":"session_meta","payload":{"id":ID,"cwd":home}});
    write(
        &home.join(format!(".codex/sessions/2026/01/02/rollout-2026-01-02T00-00-00-{ID}.jsonl")),
        &header.to_string(),
    );
    script(&home, "codex", "read -r line");
    let rt = runtime(&home);
    let mut start = project_start(&home, ID);
    let BoardCall::ProjectStart { members, .. } = &mut start else { unreachable!() };
    members[0].harness = "codex".into();
    rt.handle(None, None, None, None, start).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let seat = || {
        let slots = rt.slots();
        let live = slots[&PaneKey::own(chief.id)].live.as_ref().unwrap();
        (live.grant.clone(), live.took_up.as_ref().unwrap().name.clone())
    };
    let call = |grant: &str, session: &str| {
        let news = BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false };
        rt.handle(Some(grant), Some("demo"), Some(session), None, news)
    };
    let (first, _) = seat();
    call(&first, ID).unwrap();
    let refused = call(&first, "019bca11-1234-7abc-8000-00000000c1ea").unwrap_err().to_string();
    for said in ["/clear and /new", "Tell the user", "Stop @chief, then Start it"] {
        assert!(refused.contains(said), "{refused}");
    }

    rt.handle(None, Some("demo"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
    rt.handle(None, Some("demo"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
    let (second, name) = seat();
    assert!(second != first && name == ID);
    call(&second, ID).unwrap();
    rt.handle(None, Some("demo"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
}

/// Devin's Chief runs on a copy of the person's config that only its owner may read, there while
/// its terminal is: its hook tells the role, so nothing is typed or asked for it. What the hook
/// calls the session is not taken for a switch from the one Devin's export names.
#[cfg(unix)]
#[tokio::test]
async fn a_devin_chief_runs_on_a_private_copy_of_the_config_deleted_with_its_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    script(&home, "devin", DEVIN);
    let (theirs, copy) = (home.join(".config/devin/config.json"), home.join("launches/demo/chief/devin-config.json"));
    write(&theirs, r#"{"api_key": "sk-secret"}"#);
    // Left by a host that was killed: gone as this one starts, and no other file with it.
    let left = home.join("launches/demo/w9/devin-config.json");
    let role = home.join("launches/demo/w9/role.md");
    write(&left, "{}");
    write(&role, "You are a worker.");
    let rt = runtime(&home);
    assert!(!left.exists() && role.exists());

    let mut start = project_start(&home, "unused");
    let BoardCall::ProjectStart { members, sessions, .. } = &mut start else { unreachable!() };
    sessions.clear();
    members[0].harness = "devin".into();
    rt.handle(None, None, None, None, start).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let grant = {
        let slots = rt.slots();
        let live = slots[&key].live.as_ref().unwrap();
        assert_eq!(live.acked, AckedRevisions::default(), "its hook has not run yet");
        assert!(!live.wants_role_boot() && !live.telling.role_boot_submitted());
        assert!(live.named_by_its_record.is_some());
        live.grant.clone()
    };
    assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
    let copied: serde_json::Value = serde_json::from_str(&fs::read_to_string(&copy).unwrap()).unwrap();
    assert_eq!(copied["api_key"], "sk-secret");
    assert!(copied["hooks"]["SessionStart"].is_array() && copied["hooks"]["UserPromptSubmit"].is_array());
    assert_eq!(fs::read_to_string(&theirs).unwrap(), r#"{"api_key": "sk-secret"}"#);

    let selection = || rt.slots()[&key].live.as_ref().unwrap().telling.selection();
    let before = selection();
    for hooked in ["a-hooks-name", "another"] {
        rt.handle(
            Some(&grant),
            Some("demo"),
            Some(hooked),
            None,
            BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
        )
        .unwrap();
        assert_eq!(selection(), before);
    }
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap(), None);

    rt.handle(None, Some("demo"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
    assert!(!copy.exists() && theirs.exists());
}

/// The copy at `path`, as a launch of Devin holds it.
#[cfg(unix)]
fn settings_copy(path: &Path) -> crate::launch_files::SettingsCopy {
    let files = [cf_harness::LaunchFile { path: path.to_owned(), contents: String::new() }];
    crate::launch_files::SettingsCopy::among(&files, &cf_harness::Devin, path.parent().unwrap()).unwrap()
}

/// A `devin` that saves its config once more as it ends, told to or by itself.
#[cfg(unix)]
const DEVIN_SAVING: &str = r#"save() {
  printf 'saved' > "$HOME/launches/demo/chief/devin-config.json"
  printf 'x' >> "$HOME/saves"
  exit 0
}
trap save TERM
printf 'ready' > "$HOME/chief.ready"
while [ ! -e "$HOME/end" ]; do /bin/sleep 0.02; done
save"#;

/// The copy goes once nothing of its terminal runs, however that ended: Devin may save it again
/// until then. Each start writes one of its own in the same place, which no earlier terminal's end
/// takes away.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_config_devin_saves_as_it_ends_is_deleted_all_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    script(&home, "devin", DEVIN_SAVING);
    let copy = home.join("launches/demo/chief/devin-config.json");
    write(&home.join(".config/devin/config.json"), r#"{"api_key": "sk-secret"}"#);
    let rt = runtime(&home);
    let mut start = project_start(&home, "unused");
    let BoardCall::ProjectStart { members, sessions, .. } = &mut start else { unreachable!() };
    sessions.clear();
    members[0].harness = "devin".into();
    rt.handle(None, None, None, None, start).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let person = |call| rt.handle(None, Some("demo"), None, None, call).unwrap();
    let stop = || person(BoardCall::MemberStop { name: "chief".into() });
    let within = async |what: &str, holds: &dyn Fn() -> bool| {
        let until = Instant::now() + Duration::from_secs(10);
        while !holds() {
            assert!(Instant::now() < until, "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ready = home.join("chief.ready");
    let running = async || {
        within("the chief did not start", &|| ready.exists()).await;
        fs::remove_file(&ready).unwrap();
        assert!(fs::read_to_string(&copy).unwrap().contains("sk-secret"));
    };
    let saves = || fs::read_to_string(home.join("saves")).map_or(0, |saves| saves.len());

    running().await;
    stop();
    assert!(saves() == 1 && !copy.exists(), "stopped by the person");

    person(BoardCall::MemberStart { name: "chief".into() });
    running().await;
    let live = rt.slots().get_mut(&key).unwrap().live.take();
    let detached = rt.detach_pane(key, live).unwrap();
    assert!(rt.end_detached_run(key, &detached));
    assert!(saves() == 2 && !copy.exists(), "detached first, ended after");

    // An earlier terminal, seen to be gone only once the next launch runs in its folder.
    rt.programs().settings_copies.insert("earlier".into(), settings_copy(&copy));
    person(BoardCall::MemberStart { name: "chief".into() });
    running().await;
    rt.forget_program("earlier");
    assert!(copy.exists(), "the next launch's own");
    write(&home.join("end"), "");
    within("not deleted once it ended by itself", &|| saves() == 3 && !copy.exists()).await;
}

/// Where a terminal's end is not confirmed, its copy is deleted at each look at it, and for the last
/// time once it is seen to be gone, whichever of the person's calls looks.
#[cfg(unix)]
#[tokio::test]
async fn a_config_saved_after_an_end_not_confirmed_is_deleted_as_it_is_looked_at_again() {
    let switch = || BoardCall::MemberSwitch {
        name: "seat".into(),
        harness: "stand".into(),
        model: Some("m-next".into()),
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    };
    let look = |via| match via {
        "start" => BoardCall::MemberStart { name: "seat".into() },
        "stop" => BoardCall::MemberStop { name: "seat".into() },
        _ => BoardCall::ProjectClose,
    };
    for via in ["start", "stop", "close"] {
        let tmp = tempfile::tempdir().unwrap();
        let copy = tmp.path().join("devin-config.json");
        let e = teardown::Ends::new(MemberRole::Counsel);
        let (pane, _) = e.tree(e.key).await;
        e.rt.programs().settings_copies.insert(pane.id.clone(), settings_copy(&copy));
        let held = || e.rt.programs().settings_copies.contains_key(&pane.id);
        let unconfirmed = |call| {
            write(&copy, "saved");
            teardown::inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            let _ = e.call(call);
            assert!(e.rt.unconfirmed_ends.lock().unwrap().is_empty(), "{via}: no end was reported unconfirmed");
            assert!(!copy.exists() && held(), "{via}");
        };
        unconfirmed(switch());
        unconfirmed(look(via));
        write(&copy, "saved");
        e.call(look(via)).unwrap();
        assert!(!copy.exists() && !held(), "{via}: seen to be gone");
    }
}

/// A `/new` in Devin's Chief: its hooks name the new session before its first turn, Devin's export
/// only after. The new session is told the whole team with that turn, and nothing again once the
/// export names it, however the hooks call it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_session_begun_anew_in_devin_is_told_the_team_with_its_first_turn_and_once() {
    new_sessions_in_devin(false).await;
}

/// The same where the export of the session left is only read once the new one began.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_late_export_of_the_session_left_does_not_have_the_new_one_told_twice() {
    new_sessions_in_devin(true).await;
}

#[cfg(unix)]
async fn new_sessions_in_devin(late: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    script(&home, "devin", DEVIN);
    let rt = runtime(&home);
    let mut start = project_start(&home, "unused");
    let BoardCall::ProjectStart { members, sessions, .. } = &mut start else { unreachable!() };
    sessions.clear();
    members[0].harness = "devin".into();
    rt.handle(None, None, None, None, start).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let grant = rt.slots()[&key].live.as_ref().unwrap().grant.clone();
    let hook = |session: &str, call| rt.handle(Some(&grant), Some("demo"), Some(session), None, call).unwrap();
    let asked = |session: &str, starts| {
        let BoardReply::TeamNews { news, revision } =
            hook(session, BoardCall::TeamNews { told: None, compacted: false, starts, ends: false })
        else {
            panic!("no team news");
        };
        (news, revision)
    };
    let turn = |session: &str| asked(session, false);
    let handed_on = |session: &str, revision| {
        drop(hook(session, BoardCall::TeamNews { told: revision, compacted: false, starts: false, ends: false }))
    };
    let begins = |session: &str| {
        let (brief, revision) = asked(session, true);
        assert!(brief.is_some_and(|brief| brief.starts_with("You are **@chief**")), "{session}");
        handed_on(session, revision);
    };
    let export = home.join("launches/demo/chief.devin-conversation.json");
    let recorded = async |name: &str| {
        write(&export, &json!({"session_id": name, "steps": []}).to_string());
        rt.name_from_its_record_soon(key, None, "devin".into(), (None, None), NamedIn::Record);
        let written = || rt.board.ledger().conversation_of(chief.id, None).unwrap().map(|(_, name)| name);
        let until = Instant::now() + Duration::from_secs(10);
        while written().as_deref() != Some(name) {
            assert!(Instant::now() < until, "{name} was not named");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Its pane is told under the board's turn, after the name is written.
        drop(rt.turn.lock().unwrap());
    };
    let told = |name: &str| Some((name.to_owned(), rt.roster_of(1, &chief)));
    let whole = |news: &Option<String>| news.as_ref().is_some_and(|news| news.starts_with("Your team as it stands:\n"));

    begins("hook-1");
    let (news, revision) = turn("hook-1");
    assert!(whole(&news), "{news:?}");
    handed_on("hook-1", revision);
    if !late {
        recorded("one").await;
        assert_eq!(rt.slots()[&key].last_team_told, told("one"));
    }

    // The team changed since the launch, and so did the brief a launch would give.
    let hired = BoardCall::MemberAdd {
        session_id: None,
        name: "counsel1".into(),
        role: MemberRole::Counsel,
        tier: None,
        harness: "pi".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        is_consensus_coordinator: false,
        in_consensus: false,
    };
    rt.handle(None, Some("demo"), None, None, hired).unwrap();
    let (news, revision) = turn("hook-1");
    assert!(news.is_some_and(|news| news.contains("+ @counsel1")));
    handed_on("hook-1", revision);

    if late {
        begins("hook-2");
        recorded("one").await;
    }
    // Named by the export before what its first turn was given is said to be handed on, or after.
    for (session, name, named_first) in [("hook-2", "two", false), ("hook-3", "three", true)] {
        begins(session);
        let (news, revision) = turn(session);
        assert!(whole(&news), "{session}: {news:?}");
        if named_first {
            recorded(name).await;
        }
        handed_on(session, revision);
        if !named_first {
            // Not the team the session left was told, whose name is still the one written down.
            assert_eq!(rt.slots()[&key].last_team_told, None);
            recorded(name).await;
        }
        assert_eq!(turn(session), (None, None), "{session}");
        let slots = rt.slots();
        assert!(slots[&key].live.as_ref().unwrap().acked.role.is_some(), "{session}");
        assert_eq!(
            slots[&key].last_team_told,
            Some((name.to_owned(), slots[&key].live.as_ref().unwrap().team_told.clone().unwrap()))
        );
    }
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

/// The Chief, twelve Counsels and the Coordinator may each continue a session; a fifteenth is refused
/// with nothing made.
#[tokio::test]
async fn every_standing_member_may_continue_a_session_and_no_fifteenth() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let names = ["chief", "lead", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"];
    let mut call = project_start(&home, "unused");
    let BoardCall::ProjectStart { members, sessions, .. } = &mut call else { unreachable!() };
    members.extend(
        names[1..].iter().map(|&name| MemberSpec {
            is_consensus_coordinator: name == "lead",
            ..spec(name, MemberRole::Counsel, "pi")
        }),
    );
    *sessions = names
        .iter()
        .map(|name| {
            pi_record(&home, &home, &format!("saved-{name}"));
            MemberSessionSpec { member: (*name).into(), session_id: format!("saved-{name}") }
        })
        .collect();
    let mut fifteen = call.clone();
    let BoardCall::ProjectStart { sessions, .. } = &mut fifteen else { unreachable!() };
    sessions.push(MemberSessionSpec { member: "helper".into(), session_id: "saved-helper".into() });
    let refused = rt.handle(None, None, None, None, fifteen).unwrap_err().to_string();
    assert!(refused.contains("up to twelve Counsels"), "{refused}");
    assert!(rt.board.ledger().projects().unwrap().is_empty());

    rt.handle(None, None, None, None, call).unwrap();
    let ledger = rt.board.ledger();
    for name in names {
        let member = ledger.member_by_name(1, name).unwrap().unwrap();
        let claimed = ledger.external_session_find_claim("pi", &format!("saved-{name}")).unwrap();
        assert_eq!(claimed, Some(member.id), "{name}");
    }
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
    let mut start = project_start(&home, "saved");
    let BoardCall::ProjectStart { rules, .. } = &mut start else { unreachable!() };
    *rules = Some(cf_proto::GlobalRules {
        all: "Global marker".into(),
        roles: vec![cf_proto::RoleRules { role: MemberRole::Chief, text: "Role marker".into() }],
        consensus_coordinator: String::new(),
    });
    rt.handle(None, None, None, None, start).unwrap();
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

/// A fork of a thread whose Chief continues an outside session keeps what was said since the import, and nothing
/// from before it: not in its history, and not in a hand-over.
#[tokio::test]
async fn a_fork_keeps_nothing_from_before_its_sources_import() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let project = project_of(&rt, &home, "site");
    let file = pi_record(&home, Path::new(&project.dir), "saved");
    continuing(&rt, &project, "pi", "saved");
    append(
        &file,
        json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"after-import"}]}}),
    );
    append(&file, json!({"type":"compaction","id":"c","parentId":"b","summary":"private-before-import in summary"}));

    let reply = rt.handle(None, Some("site"), None, None, thread_call("Billing", true)).unwrap();
    let BoardReply::ProjectStarted { project: fork, .. } = reply else { panic!("{reply:?}") };
    let ledger = rt.board.ledger();
    let fork = ledger.project_by_slug(&fork.slug).unwrap().unwrap();
    let chief = ledger.member_by_name(fork.id, "chief").unwrap().unwrap();
    let kept = frozen_of(&rt, &chief);
    let lines: Vec<&str> = kept.iter().flat_map(|copy| &copy.lines).map(|line| line.text.as_str()).collect();
    assert_eq!(lines, ["after-import"]);
    let told = history(&rt, &fork.slug, "chief");
    assert!(told.contains("after-import") && !told.contains("private-before-import"), "{told}");
    assert!(ledger.external_session_get(chief.id).unwrap().is_none(), "the session stays the source's");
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
                is_consensus_coordinator: false,
                in_consensus: false,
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

/// One whose harness reported no status, ended to be started again: on the session it was
/// imported on, or on none where its record is another's by then.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_import_that_reported_no_status_is_started_again_on_its_own_session_or_not_at_all() {
    for changed in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let home = cf_base::paths::canonical(tmp.path()).unwrap();
        let file = pi_record(&home, &home, "saved");
        script(&home, "pi", "printf '%s\\n' \"$@\" >> \"$HOME/argv\"\nprintf '\\033]7501;?\\007'\nread -r line");
        let rt = runtime(&home);
        rt.handle(None, None, None, None, project_start(&home, "saved")).unwrap();
        let ledger = rt.board.ledger();
        let project = ledger.project(1).unwrap().unwrap();
        let chief = ledger.member_by_name(1, "chief").unwrap().unwrap();
        let key = PaneKey::own(chief.id);
        rt.board.say(&Caller::Person, &project, "chief", "Please continue.").unwrap();
        let running = || rt.slots()[&key].live.as_ref().map(|live| live.pane_id.clone());
        let start_error = || rt.slots()[&key].start_error.clone();
        let until = async |what: &str, holds: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while !holds() {
                assert!(Instant::now() < until, "{what}: {:?}", start_error());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };

        let first = rt.panes.get(&running().unwrap()).unwrap();
        until("it asked", &|| first.snapshot().status_asked_at.is_some()).await;
        if changed {
            write(&file, "replacement");
        }
        let due = rt.uptime_at(first.snapshot().status_asked_at.unwrap()).saturating_add_ms(60_000);
        until("what came of it", &|| {
            rt.deliver_at(due);
            start_error().is_some() || running().is_some_and(|id| id != first.pane_id())
        })
        .await;

        assert!(!first.snapshot().alive);
        assert_eq!((running().is_none(), start_error().is_some()), (changed, changed), "{:?}", start_error());
        assert_eq!(ledger.conversation_of(chief.id, None).unwrap(), Some(("pi".into(), "saved".into())));
        assert_eq!(rt.board.waiting_for(chief.id, None).unwrap(), 1);
        let starts = if changed { 1 } else { 2 };
        let argv = || fs::read_to_string(home.join("argv")).unwrap_or_default();
        until("each start's arguments", &|| argv().matches("--session\n").count() >= starts).await;
        assert_eq!(argv().matches(&format!("--session\n{}\n", file.display())).count(), starts);
        assert!(!argv().contains("--session-id"));
    }
}

/// An imported session that was used in its terminal was taken up there, whatever its harness
/// reported: the end of that terminal is no failure to take it up.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_import_used_before_any_report_is_not_said_to_have_failed_as_it_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    pi_record(&home, &home, "saved");
    script(&home, "pi", "read -r line");
    let rt = runtime(&home);
    rt.handle(None, None, None, None, project_start(&home, "saved")).unwrap();
    let chief = rt.board.ledger().member_by_name(1, "chief").unwrap().unwrap();
    let key = PaneKey::own(chief.id);
    let taken_up = || {
        let slots = rt.slots();
        let live = slots[&key].live.as_ref()?;
        Some((live.pane_id.clone(), live.took_up.as_ref().map(|taken| taken.name.clone())))
    };
    let (first, name) = taken_up().unwrap();
    assert_eq!(name.as_deref(), Some("saved"));
    rt.write_person_input(&first, b"/exit\r").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while taken_up().is_some() {
        assert!(Instant::now() < until, "it did not end");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    {
        let slots = rt.slots();
        assert_eq!((slots[&key].start_error.as_deref(), slots[&key].failed_starts), (None, 1));
    }
    rt.handle(None, Some("demo"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
    let (second, name) = taken_up().unwrap();
    assert!(second != first && name.as_deref() == Some("saved"));
}
