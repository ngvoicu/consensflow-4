//! Fast unit tests for `BoardRuntime` using in-memory `Ledger`, mock `Harness`, and `ManualClock`
//! (`ARCH-23`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::ManualClock;
use cf_engine::{Step, Telling, Way};
use cf_harness::{
    DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch, Named,
    StatusSource,
};
use cf_ledger::Ledger;
use cf_proto::{BoardCall, BoardReply, MemberRole, ProgramState, Tier};

use super::*;

mod architect_advisor;
mod attention;
mod auto_answer;
#[cfg(unix)]
mod bcc;
#[cfg(unix)]
mod begun_tasks;
mod blocks;
mod brief_delivery;
mod consensus;
mod counsel;
mod default_team;
mod delivery;
#[cfg(unix)]
mod denied_prompts;
mod designers;
mod diagnostics_scoping;
mod error_streaks;
mod external_sessions;
#[cfg(unix)]
mod first_report;
mod global_rules;
#[cfg(unix)]
mod grok_terminal;
mod grouped_notes;
mod held_assignment;
mod history;
mod image_designer;
mod inspection;
#[cfg(unix)]
mod kept_models;
mod member_retries;
mod memory_checks_blind;
mod mid_turn;
mod move_receipts;
mod own_args;
#[cfg(unix)]
mod passive_block;
mod projects;
#[cfg(unix)]
mod prompt_open;
#[cfg(unix)]
mod quota_records;
mod recovery;
#[cfg(unix)]
mod routines;
mod rule_sets;
mod sessions;
mod specs_folder;
#[cfg(unix)]
mod start_hold;
mod team_news;
#[cfg(unix)]
mod teardown;
mod terminals;
mod threads;
mod video_designer;

fn noop_program() -> String {
    if cfg!(windows) {
        Env::from_process().text("COMSPEC").unwrap_or(r"C:\Windows\System32\cmd.exe").to_owned()
    } else {
        "/usr/bin/true".to_owned()
    }
}

fn noop_args() -> Vec<String> {
    if cfg!(windows) {
        vec!["/C".to_owned(), "exit".to_owned(), "0".to_owned()]
    } else {
        Vec::new()
    }
}

pub(super) struct MockHarness(pub(super) &'static str);

impl Harness for MockHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    /// A member in any role may run on it, including both designers.
    fn meta(&self) -> HarnessMeta {
        HarnessMeta {
            id: self.0,
            display_name: self.0,
            program: self.0,
            capabilities: HarnessCapabilities {
                can_generate_images: true,
                can_generate_videos: true,
                ..Default::default()
            },
            install: InstallPaths::default(),
            asks_folder_trust: false,
            login_args: &[],
        }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec {
            program: noop_program(),
            args: noop_args(),
            env: Vec::new(),
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
            status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: Named::NotKept,
        }
    }
}

fn make_runtime(tmp: &Path, clock: Arc<ManualClock>) -> Arc<BoardRuntime> {
    // Claude Code's own adapter too, for what it says of itself (it asks about folder trust).
    make_runtime_with(tmp, clock, vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude)])
}

pub(super) fn make_runtime_with(
    tmp: &Path,
    clock: Arc<impl cf_base::time::Clock + 'static>,
    harnesses: Vec<Arc<dyn Harness>>,
) -> Arc<BoardRuntime> {
    make_runtime_in(tmp, clock, harnesses, Env::from_pairs([("HOME", tmp.as_os_str().to_os_string())]))
}

pub(super) fn make_runtime_in(
    tmp: &Path,
    clock: Arc<impl cf_base::time::Clock + 'static>,
    harnesses: Vec<Arc<dyn Harness>>,
    env: Env,
) -> Arc<BoardRuntime> {
    let cfg = BoardConfig {
        ledger_path: tmp.join("unused.sqlite3"),
        launches_root: tmp.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env,
        harnesses,
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    BoardRuntime::open_with(
        Ledger::in_memory().unwrap(),
        clock,
        cfg,
        &tmp.join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap()
}

/// Makes `pass` again, as the board does, for as long as another thread had the board's turn.
#[cfg(unix)]
fn with_the_turn(rt: &BoardRuntime, pass: impl Fn()) {
    let contended = &rt.turn_contended;
    loop {
        contended.store(false, std::sync::atomic::Ordering::Release);
        pass();
        if !contended.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A runtime whose board store is a file, for a second connection to it to make a write fail.
fn file_runtime(tmp: &Path) -> (Arc<BoardRuntime>, PathBuf) {
    file_runtime_at(tmp, Arc::new(ManualClock::at(10_000)))
}

/// As [`file_runtime`], on the board's clock `clock`.
pub(super) fn file_runtime_at(tmp: &Path, clock: Arc<ManualClock>) -> (Arc<BoardRuntime>, PathBuf) {
    file_runtime_with(tmp, clock, vec![Arc::new(MockHarness("mock"))])
}

/// A host on the board store of `tmp`, made where there is none yet.
pub(super) fn file_runtime_with(
    tmp: &Path,
    clock: Arc<ManualClock>,
    harnesses: Vec<Arc<dyn Harness>>,
) -> (Arc<BoardRuntime>, PathBuf) {
    let db = tmp.join("board.sqlite3");
    let cfg = BoardConfig {
        ledger_path: db.clone(),
        launches_root: tmp.join("launches"),
        cf4: PathBuf::from("/usr/bin/true"),
        env: Env::from_pairs([("HOME", tmp.as_os_str().to_os_string())]),
        harnesses,
        leftovers: Leftovers::End,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    };
    let rt = BoardRuntime::open_with(
        Ledger::open(&db).unwrap(),
        clock,
        cfg,
        &tmp.join("host.sock"),
        Arc::new(PaneRegistry::new()),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    (rt, db)
}

/// `live` as launched with `member`'s brief as it is now, in its harness's own instructions.
pub(super) fn launched_with_its_brief(rt: &BoardRuntime, member: &cf_ledger::Member, live: &mut LivePane) {
    let opts = brief::BriefOptions {
        role: member.role,
        channel: channel_of(live.supports_mcp),
        browser_enabled: false,
        computer_enabled: false,
        blind_task: false,
    };
    live.carried = rt.brief(member, opts).revisions();
    live.acked = live.carried;
}

pub(super) fn dummy_live_pane(pane_id: &str, grant: &str, telling: Telling) -> LivePane {
    LivePane {
        pane_id: pane_id.to_owned(),
        grant: grant.to_owned(),
        door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
        telling,
        dispatch: None,
        proof_conn: None,
        refusal_check: false,
        refusal_seq: 0,
        error_check: false,
        error_seq: 0,
        acked: AckedRevisions::default(),
        carried: AckedRevisions::default(),
        rules_of_its_task: None,
        launch_warning: None,
        team_told: None,
        offered: None,
        mid_turn_hook_seen: false,
        announced: None,
        has_read: false,
        healthy_turns: 0,
        had_person_input: false,
        called_board: false,
        started_on: ("mock".to_owned(), RunsOn { model: None, model_name: None, effort: None, args: Vec::new() }),
        seat: MemberRole::Worker.into(),
        supports_mcp: false,
        said_with_its_report: false,
        last_seen_reply: None,
        read_this_turn: None,
        read_before_prompt: None,
        early_read: None,
        submitted_after: None,
        took_up: None,
        to_keep: None,
        overdue_kept: false,
        expected_resume_id: None,
        named_by_the_agent: None,
        session_slot: None,
        session_used: false,
        named_by_its_record: None,
        hook_session: HookSession::default(),
        launched_at_ms: EpochMs::from_raw(0),
        launch_dir: PathBuf::new(),
        turn_began_ms: None,
        left: None,
        ended_at_start: Vec::new(),
        cut_turn_at_start: None,
        others_at_start: Vec::new(),
        left_alone_newly: Vec::new(),
        told_trust: false,
        blocked_seq: 0,
        blocked_state: None,
        child_turn_active: false,
        child_blocked_seq: 0,
        child_blocked: std::collections::BTreeMap::new(),
        passive_permission_block: None,
        passive_taken: None,
        auto_answer_log: None,
        auto_answer_suppress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        quota_recover_now: false,
        quota_recover_on_unread: false,
        link: None,
        first: FirstAttempt::Unused,
    }
}

/// A harness under its own name, launching as [`MockHarness`] does. No member shares a hold
/// with another through it: each member's own attempt decides (`QM-11`).
struct NamedHarness(&'static str);

impl Harness for NamedHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness(self.0).launch(member)
    }
}

const NOW: u64 = 1_000_000;
/// [`NOW`] as a time of day of the board's.
const NOW_EPOCH: EpochMs = EpochMs::from_raw(NOW);
/// An hour of the board's clock.
const HOUR_MS: u64 = 60 * 60 * 1000;

fn named_runtime(tmp: &Path) -> Arc<BoardRuntime> {
    make_runtime_with(
        tmp,
        Arc::new(ManualClock::at(NOW)),
        vec![
            Arc::new(NamedHarness("shared")),
            Arc::new(NamedHarness("other")),
            Arc::new(NamedHarness("byok")),
            Arc::new(cf_harness::Agy),
        ],
    )
}

pub(super) fn project_of(rt: &BoardRuntime, tmp: &Path, slug: &str) -> cf_ledger::Project {
    let dir = tmp.join(slug);
    std::fs::create_dir_all(&dir).unwrap();
    rt.board.ledger().project_add(slug, slug, &dir.to_string_lossy(), 1).unwrap()
}

/// As [`project_of`], with the Chief every project has, `chief`, on the mock harness. No
/// terminal of its runs.
pub(super) fn project_with_chief(rt: &BoardRuntime, tmp: &Path, slug: &str) -> cf_ledger::Project {
    let project = project_of(rt, tmp, slug);
    member_on(rt, &project, "chief", MemberRole::Chief, "mock", None);
    project
}

/// Keep the Chief running so notices do not trigger extra launches in stop and recovery tests.
#[cfg(unix)]
fn running_chief(rt: &BoardRuntime, project: &cf_ledger::Project) -> i64 {
    let chief = member_on(rt, project, "chief", MemberRole::Chief, "stand", None);
    let live = dummy_live_pane("chief", "chief", Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    rt.slots().entry(PaneKey::own(chief.id)).or_default().live = Some(live);
    chief.id
}

/// A member of a new project's team, on `harness`.
fn spec(name: &str, role: MemberRole, harness: &str) -> cf_proto::board::MemberSpec {
    cf_proto::board::MemberSpec {
        name: name.to_owned(),
        role,
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        tier: None,
        is_consensus_coordinator: false,
        in_consensus: false,
    }
}

pub(super) fn member_on(
    rt: &BoardRuntime,
    project: &cf_ledger::Project,
    name: &str,
    role: MemberRole,
    harness: &str,
    model: Option<&str>,
) -> cf_ledger::Member {
    let pass = format!("p-{}-{name}", project.slug);
    rt.board
        .ledger()
        .member_add(
            &cf_ledger::NewMember {
                project_id: project.id,
                name,
                role,
                roles: &[],
                tier: role.takes_tasks().then_some(Tier::Standard),
                harness,
                model,
                model_name: None,
                effort: None,
                args: &[],
                pass: &pass,
            },
            1,
        )
        .unwrap()
}

fn refusal(refused: cf_harness::record::Refused) -> cf_harness::record::Refusal {
    cf_harness::record::Refusal {
        refused,
        said: "limit".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: Some(NOW + 3_600_000),
    }
}

/// A routed task under way on `member`, as the board gives one.
pub(super) fn routed_task_on(rt: &BoardRuntime, p: &cf_ledger::Project, member: &cf_ledger::Member) -> PaneKey {
    let ledger = rt.board.ledger();
    let task = ledger.task_add(p.id, "Build", "Build it.", 2).unwrap();
    ledger
        .task_set_route(task.id, Some(cf_ledger::Route { role: member.role, tier: member.tier.unwrap(), asked: None }))
        .unwrap();
    ledger.task_set_assignee(task.id, Some(member.id), 3).unwrap();
    ledger.task_set_state(task.id, cf_proto::TaskState::Working, 3).unwrap();
    PaneKey { member: member.id, task: Some(task.id) }
}

fn assign_worker(task_id: impl Into<String>) -> BoardCall {
    BoardCall::TaskAssign {
        task_id: task_id.into(),
        member: None,
        role: Some(MemberRole::Worker),
        tier: Some(Tier::Standard),
    }
}

fn assign_to(task_id: impl Into<String>, member: &str) -> BoardCall {
    BoardCall::TaskAssign { task_id: task_id.into(), member: Some(member.into()), role: None, tier: None }
}

pub(super) fn block_on(ledger: &Ledger, key: PaneKey) -> cf_ledger::MemberBlock {
    ledger
        .member_block_record(
            key.member,
            key.task,
            &cf_ledger::BlockEvidence {
                kind: cf_ledger::RefusalKind::Credit,
                heading: "account out of credit",
                at_ms: NOW,
                provider_reset_ms: None,
            },
        )
        .unwrap()
        .0
}

fn retry_key(block: &cf_ledger::MemberBlock) -> cf_proto::RetryKey {
    cf_proto::RetryKey { incident: block.incident.try_into().unwrap(), version: block.version.try_into().unwrap() }
}

fn retry_call(ledger: &Ledger, member: i64) -> BoardCall {
    let block = ledger.member_block(member).unwrap().expect("blocked member");
    let name = ledger.member(member).unwrap().unwrap().name;
    BoardCall::MemberRetry { name, key: retry_key(&block) }
}

fn stage_handoff(ledger: &Ledger, task_id: i64, from_member: i64, to_member: i64) {
    ledger
        .pending_handoff_stage(
            cf_ledger::HandoffRequest {
                task_id,
                from_member,
                to_member,
                why: "explicit reassignment",
                asked_by: cf_ledger::Party::Person,
                run: cf_ledger::HandoffRun::AfterTurn,
                reservation: None,
            },
            None,
            None,
            NOW,
        )
        .unwrap();
}

#[cfg(unix)]
fn discard_handoff(ledger: &Ledger, task_id: i64) {
    let stage = ledger.pending_handoff_get(task_id).unwrap().unwrap().stage_id;
    ledger.pending_handoff_discard(task_id, stage).unwrap();
}

pub(super) fn proven_stop(ledger: &Ledger, key: PaneKey) -> cf_ledger::StopRun {
    let run = cf_ledger::StopRun {
        member_id: key.member,
        task_id: key.task,
        pane_id: format!("stopped-{}-{:?}", key.member, key.task),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    ledger.protect_stop(&run).unwrap();
    assert!(ledger.record_stop_proof(&run, NOW).unwrap());
    run
}

fn attach_live_grant(rt: &BoardRuntime, member: &cf_ledger::Member, task_id: Option<i64>, grant: &str, tag: &str) {
    let key = PaneKey { member: member.id, task: task_id };
    let live = dummy_live_pane(&format!("pane-{tag}"), grant, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    rt.slots().entry(key).or_default().live = Some(live);
}

fn issue_grant(rt: &BoardRuntime, member: &cf_ledger::Member, task_id: Option<i64>, tag: &str) -> String {
    let grant = format!("{GRANT_PREFIX}{tag}-{}", Uuid::new_v4());
    rt.board.ledger().run_grant_issue(&grant, member.id, task_id, 1, NOW).unwrap();
    attach_live_grant(rt, member, task_id, &grant, tag);
    grant
}
