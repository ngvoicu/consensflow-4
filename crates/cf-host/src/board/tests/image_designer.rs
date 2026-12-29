//! An Image Designer runs only on a harness that generates images itself. It is given a model and
//! an effort as any other member is.

use cf_proto::board::MemberSpec;
use cf_proto::TeamSlot;

use super::designers::{
    change, check_switch_refused, every_harness, hire, in_role, on, refused, save, save_as_before, start, team,
    with_model,
};
use super::*;

const DESIGNERS: TeamSlot = TeamSlot { role: MemberRole::Designer, tier: Tier::Standard };
const DRAW: [&str; 4] = ["agy", "codex", "grok", "muse"];
const DRAW_NOT: [(&str, &str); 3] = [("claude", "Claude Code"), ("devin", "Devin"), ("pi", "Pi")];

fn designer(name: &str, harness: &str) -> MemberSpec {
    in_role(name, MemberRole::Designer, harness)
}

fn designer_with_model(rt: &BoardRuntime, name: &str, harness: &str) -> MemberSpec {
    with_model(rt, designer(name, harness))
}

fn why_not(display_name: &str) -> String {
    format!(
        "an image designer runs only on a harness that generates images itself, and {display_name} does not: \
         choose Antigravity, Codex, Grok Build or Muse Code"
    )
}

#[tokio::test]
async fn image_designer_refusals_list_only_the_image_harnesses_on_this_host() {
    for (known, choices) in [
        (&["pi"][..], "no harness on this host generates images"),
        (&["pi", "muse"], "choose Muse Code"),
        (&["pi", "muse", "agy"], "choose Antigravity or Muse Code"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let harnesses = cf_harness::all().into_iter().filter(|one| known.contains(&one.id())).collect();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
        let Err(BoardError::Refused(why)) = rt.harness_fits_role("pi", MemberRole::Designer) else {
            panic!("expected a refusal for Pi");
        };
        assert!(why.ends_with(choices), "{why}");
    }
}

#[tokio::test]
async fn an_image_designer_is_refused_on_a_harness_that_generates_no_images() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "d1", MemberRole::Designer, "codex", None);
    let worker = |harness: &str| in_role("", MemberRole::Worker, harness);
    rt.handle(None, None, None, None, save(&rt, vec![worker("claude")])).unwrap();
    let saved = rt.board.ledger().default_team().unwrap();

    for (harness, display_name) in DRAW_NOT {
        let why = why_not(display_name);
        assert_eq!(refused(&rt, start(&tmp.path().join("q"), "q", designer("d9", harness))), format!("d9: {why}"));
        assert_eq!(refused(&rt, hire(designer("d9", harness))), format!("d9: {why}"));
        let several = BoardCall::MembersAdd { members: vec![worker(harness), designer("d9", harness)] };
        assert_eq!(refused(&rt, several), format!("d9: {why}"));
        assert_eq!(refused(&rt, change(designer("d1", harness))), why);
        // Beside a worker saved on the same harness, model and effort, whose check is not made again.
        let team_of = vec![worker("claude"), designer("", harness)];
        assert_eq!(refused(&rt, save(&rt, team_of)), format!("standard image designer: {why}"));
    }

    assert!(rt.board.ledger().project_by_slug("q").unwrap().is_none());
    assert_eq!(team(&rt, p.id), [on("d1", "codex", None)]);
    assert_eq!(rt.board.ledger().default_team().unwrap(), saved);
}

#[tokio::test]
async fn an_image_designer_is_not_switched_to_any_harness() {
    check_switch_refused("d1", MemberRole::Designer, "codex");
}

#[tokio::test]
async fn an_image_designer_runs_on_each_image_harness_with_a_model_and_an_effort() {
    for (harness, other) in [("codex", "agy"), ("agy", "muse"), ("muse", "grok"), ("grok", "codex")] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = every_harness(tmp.path());
        let runs = Some(("m-1", "high"));
        let given = |name: &str| designer_with_model(&rt, name, harness);
        let done = |call| rt.handle(None, Some("p"), None, None, call).unwrap();

        done(start(&tmp.path().join("p"), "p", given("d1")));
        done(hire(given("d2")));
        done(BoardCall::MembersAdd { members: vec![given("d3"), designer("d4", harness)] });
        done(change(designer_with_model(&rt, "d4", other)));
        let p = rt.board.ledger().project_by_slug("p").unwrap().unwrap();
        let hired = [on("d1", harness, runs), on("d2", harness, runs), on("d3", harness, runs), on("d4", other, runs)];
        assert_eq!(team(&rt, p.id), hired);

        done(save(&rt, vec![given("")]));
        let saved = rt.board.ledger().default_team().unwrap().unwrap();
        let [one] = saved.members() else { panic!("{saved:?}") };
        assert_eq!((one.harness.as_str(), one.model.as_deref().zip(one.effort.as_deref())), (harness, runs));
        // Applied, a model is looked for in a list read anew, which no program is here to give.
        done(save(&rt, vec![designer("", harness)]));
        done(BoardCall::TeamApplyDefault { slots: Some(vec![DESIGNERS]) });
        assert_eq!(team(&rt, p.id), [on("d1", harness, None)]);

        // Its model and effort are checked as any other member's are.
        let unlisted = MemberSpec { model: Some("m-2".into()), ..given("d5") };
        assert_eq!(
            refused(&rt, hire(unlisted)),
            format!("d5: {harness} lists no model m-2; pick one it lists (cf4 models {harness})")
        );
        let no_effort = MemberSpec { effort: Some("low".into()), ..given("d5") };
        assert!(refused(&rt, hire(no_effort)).starts_with("d5: "));
    }
}

/// One hired on another harness by an earlier version is still changed there, and leaves it only for
/// a harness that generates images.
#[tokio::test]
async fn an_image_designer_already_on_another_harness_is_changed_there() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "d1", MemberRole::Designer, "claude", Some("old"));
    let done = |call| rt.handle(None, Some("p"), None, None, call).unwrap();

    done(BoardCall::MemberTier { name: "d1".into(), tier: Tier::Light });
    done(change(MemberSpec { model: Some("old".into()), args: vec!["--verbose".into()], ..designer("d1", "claude") }));
    done(change(designer_with_model(&rt, "d1", "claude")));
    assert_eq!(team(&rt, p.id), [on("d1", "claude", Some(("m-1", "high")))]);

    assert_eq!(refused(&rt, change(designer("d1", "pi"))), why_not("Pi"));
    done(change(designer("d1", "agy")));
    assert_eq!(refused(&rt, change(designer("d1", "claude"))), why_not("Claude Code"));
    assert_eq!(team(&rt, p.id), [on("d1", "agy", None)]);
}

/// A Default Team saved by an earlier version with an Image Designer on another harness is not applied
/// with it, nor saved again with it; its other slots are applied.
#[tokio::test]
async fn a_default_team_with_an_image_designer_on_another_harness_is_not_applied_or_saved_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let workers = TeamSlot { role: MemberRole::Worker, tier: Tier::Standard };
    save_as_before(&rt, &[(workers, "claude"), (DESIGNERS, "claude")]);
    let why = format!("standard image designer: {}", why_not("Claude Code"));

    let apply = |slots| BoardCall::TeamApplyDefault { slots };
    assert_eq!(refused(&rt, apply(None)), why);
    assert_eq!(refused(&rt, apply(Some(vec![DESIGNERS]))), why);
    assert_eq!(team(&rt, p.id), []);
    rt.handle(None, Some("p"), None, None, apply(Some(vec![workers]))).unwrap();
    assert_eq!(team(&rt, p.id), [on("w1", "claude", None)]);

    let worker = in_role("", MemberRole::Worker, "claude");
    assert_eq!(refused(&rt, save(&rt, vec![worker.clone(), designer("", "claude")])), why);
    rt.handle(None, None, None, None, save(&rt, vec![worker, designer("", "codex")])).unwrap();
}

#[tokio::test]
async fn a_host_says_which_of_its_harnesses_generate_images() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let BoardReply::Harnesses { harnesses } = rt.handle(None, None, None, None, BoardCall::Harnesses).unwrap() else {
        panic!("expected Harnesses");
    };
    let draw: Vec<_> = harnesses.iter().filter(|one| one.can_generate_images).map(|one| one.id.as_str()).collect();
    assert_eq!(draw, DRAW);
}
