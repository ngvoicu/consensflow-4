//! Video Designers require native video generation, independently of image generation.

use cf_proto::board::MemberSpec;
use cf_proto::TeamSlot;

use super::default_team::differing;
use super::designers::{
    change, check_switch_refused, every_harness, hire, in_role, on, refused, save, save_as_before, start, team,
    with_model,
};
use super::*;

const VIDEO: TeamSlot = TeamSlot { role: MemberRole::Video, tier: Tier::Standard };
const NO_VIDEO: [(&str, &str); 5] =
    [("agy", "Antigravity"), ("claude", "Claude Code"), ("codex", "Codex"), ("devin", "Devin"), ("pi", "Pi")];

fn video(name: &str, harness: &str) -> MemberSpec {
    in_role(name, MemberRole::Video, harness)
}

fn why_not(display_name: &str) -> String {
    format!(
        "a video designer runs only on a harness that generates videos itself, and {display_name} does not: choose Grok Build or Muse Code"
    )
}

#[tokio::test]
async fn refusals_list_the_video_harnesses_on_this_host() {
    for (known, choices) in [
        (&[][..], "no harness on this host generates videos"),
        (&["B"], "choose B"),
        (&["B", "A"], "choose A or B"),
        (&["C", "A", "B"], "choose A, B or C"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(cf_harness::Codex)];
        for &name in known {
            harnesses.push(Arc::new(MockHarness(name)));
        }
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
        let Err(BoardError::Refused(why)) = rt.harness_fits_role("codex", MemberRole::Video) else {
            panic!("expected a refusal for Codex");
        };
        assert!(why.ends_with(choices), "{why}");
    }
}

#[tokio::test]
async fn grok_and_muse_alone_advertise_video_generation() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let BoardReply::Harnesses { harnesses } = rt.handle(None, None, None, None, BoardCall::Harnesses).unwrap() else {
        panic!("expected Harnesses");
    };
    let mut capable: Vec<_> =
        harnesses.iter().filter(|one| one.can_generate_videos).map(|one| one.id.as_str()).collect();
    capable.sort_unstable();
    assert_eq!(capable, ["grok", "muse"]);
}

#[tokio::test]
async fn non_video_harnesses_are_refused_at_start_hire_batch_hire_change_and_default_team_save() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "v1", MemberRole::Video, "muse", None);
    let worker = in_role("", MemberRole::Worker, "codex");
    rt.handle(None, None, None, None, save(&rt, vec![worker.clone()])).unwrap();
    let saved = rt.board.ledger().default_team().unwrap();

    for (harness, display_name) in NO_VIDEO {
        let why = why_not(display_name);
        let candidate = video("v2", harness);
        assert_eq!(refused(&rt, start(&tmp.path().join("q"), "q", candidate.clone())), format!("v2: {why}"));
        assert_eq!(refused(&rt, hire(candidate.clone())), format!("v2: {why}"));
        let batch = BoardCall::MembersAdd { members: vec![worker.clone(), candidate] };
        assert_eq!(refused(&rt, batch), format!("v2: {why}"));
        assert_eq!(refused(&rt, change(video("v1", harness))), why);
        let proposed = save(&rt, vec![worker.clone(), video("", harness)]);
        assert_eq!(refused(&rt, proposed), format!("standard video designer: {why}"));
    }

    assert!(rt.board.ledger().project_by_slug("q").unwrap().is_none());
    assert_eq!(team(&rt, p.id), [on("v1", "muse", None)]);
    assert_eq!(rt.board.ledger().default_team().unwrap(), saved);
}

#[tokio::test]
async fn a_saved_default_team_cannot_apply_or_keep_an_unsupported_video_slot() {
    let workers = TeamSlot { role: MemberRole::Worker, tier: Tier::Standard };
    for (harness, display_name) in NO_VIDEO {
        let tmp = tempfile::tempdir().unwrap();
        let rt = every_harness(tmp.path());
        let p = project_with_chief(&rt, tmp.path(), "p");
        save_as_before(&rt, &[(workers, "claude"), (VIDEO, harness)]);
        let why = format!("standard video designer: {}", why_not(display_name));
        let apply = |slots| BoardCall::TeamApplyDefault { slots };
        assert_eq!(refused(&rt, apply(None)), why);
        assert_eq!(refused(&rt, apply(Some(vec![VIDEO]))), why);
        assert_eq!(team(&rt, p.id), []);
        rt.handle(None, Some("p"), None, None, apply(Some(vec![workers]))).unwrap();
        assert_eq!(team(&rt, p.id), [on("w1", "claude", None)]);
        assert_eq!(differing(&rt, None, "p"), [VIDEO]);
        let worker = in_role("", MemberRole::Worker, "claude");
        assert_eq!(refused(&rt, save(&rt, vec![worker, video("", harness)])), why);
    }
}

#[tokio::test]
async fn muse_accepts_video_hires_with_model_and_effort_and_applies_the_default_team() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let given = |name: &str| with_model(&rt, video(name, "muse"));
    let done = |call| rt.handle(None, Some("p"), None, None, call).unwrap();
    done(start(&tmp.path().join("p"), "p", given("v1")));
    done(hire(given("v2")));
    done(BoardCall::MembersAdd { members: vec![given(""), video("", "muse")] });
    done(change(given("v4")));
    let p = rt.board.ledger().project_by_slug("p").unwrap().unwrap();
    let hired = ["v1", "v2", "v3", "v4"].map(|name| on(name, "muse", Some(("m-1", "high"))));
    assert_eq!(team(&rt, p.id), hired);

    let unlisted = MemberSpec { model: Some("m-2".into()), ..given("v5") };
    assert_eq!(refused(&rt, hire(unlisted)), "v5: muse lists no model m-2; pick one it lists (cf4 models muse)");
    let no_effort = MemberSpec { effort: Some("low".into()), ..given("v5") };
    assert!(refused(&rt, hire(no_effort)).starts_with("v5: "));

    done(save(&rt, vec![given("")]));
    let saved = rt.board.ledger().default_team().unwrap().unwrap();
    let [one] = saved.members() else { panic!("{saved:?}") };
    assert_eq!(one.role, MemberRole::Video);
    assert_eq!(
        (one.harness.as_str(), one.model.as_deref(), one.effort.as_deref()),
        ("muse", Some("m-1"), Some("high"))
    );
    // Applying a listed model would require a fresh read from the real Muse program.
    done(save(&rt, vec![video("", "muse")]));
    assert_eq!(differing(&rt, None, "p"), [VIDEO]);
    done(BoardCall::TeamApplyDefault { slots: Some(vec![VIDEO]) });
    assert_eq!(team(&rt, p.id), [on("v1", "muse", None)]);
    assert_eq!(differing(&rt, None, "p"), []);
}

#[tokio::test]
async fn an_existing_video_designer_can_be_edited_in_place_or_moved_to_muse() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "v1", MemberRole::Video, "codex", Some("old"));
    let done = |call| rt.handle(None, Some("p"), None, None, call).unwrap();
    done(BoardCall::MemberTier { name: "v1".into(), tier: Tier::Light });
    done(change(with_model(&rt, video("v1", "codex"))));
    assert_eq!(team(&rt, p.id), [on("v1", "codex", Some(("m-1", "high")))]);
    assert_eq!(refused(&rt, change(video("v1", "agy"))), why_not("Antigravity"));
    done(change(video("v1", "muse")));
    assert_eq!(refused(&rt, change(video("v1", "codex"))), why_not("Codex"));
    assert_eq!(team(&rt, p.id), [on("v1", "muse", None)]);
}

#[tokio::test]
async fn a_video_designer_is_not_switched_to_any_harness() {
    check_switch_refused("v1", MemberRole::Video, "muse");
}
