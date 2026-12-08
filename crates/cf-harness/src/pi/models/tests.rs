//! Pi's read, ported from ConsensFlow 3's tests: the parser on its recorded answers, the read's
//! command, and the wait for the list to stand still, driven as the host drives it, on a clock
//! of its own.

use std::path::Path;

use serde_json::{json, Value};

use super::*;

/// When a test's list is read.
const AT: i64 = 1_793_000_000_000;

/// What Pi 1.4.0 answered `get_available_models` with on 2026-10-28, offline, a few rows of each
/// provider kept, and with no login (ConsensFlow 3's recordings).
const RECORDED: &str = include_str!("../../../tests/fixtures/models/pi-get-available-models.json");
const SIGNED_OUT: &str = include_str!("../../../tests/fixtures/models/pi-get-available-models-signed-out.json");

fn recorded() -> ModelListing {
    parse(&serde_json::from_str(RECORDED).unwrap(), AT).unwrap()
}

fn efforts_of(models: &ModelListing, model: &str) -> Vec<String> {
    models.model(model).expect(model).efforts.clone()
}

#[test]
fn each_model_keeps_its_provider_apart_and_launches_as_both_joined() {
    let models = recorded();
    let fable = models.model("openrouter/anthropic/claude-fable-5").unwrap();
    assert_eq!(fable.provider.as_deref(), Some("openrouter"));
    assert_eq!(fable.id, "anthropic/claude-fable-5");
    assert_eq!(fable.launch_model(Some("high")), "openrouter/anthropic/claude-fable-5");
    assert_eq!(models.models.len(), 20);
    assert!(!models.is_stale());
    assert_eq!(models.how, HOW);
}

#[test]
fn the_levels_are_pis_own_rule_of_reasoning_and_the_thinking_map() {
    let models = recorded();
    assert_eq!(efforts_of(&models, "openai/gpt-4"), ["off"], "no reasoning");
    assert_eq!(
        efforts_of(&models, "anthropic/claude-haiku-4-5"),
        ["off", "minimal", "low", "medium", "high"],
        "reasoning and no map: no xhigh or max unless named"
    );
    assert_eq!(efforts_of(&models, "kimi-coding/k3"), ["low", "high", "max"], "a level mapped to null is not taken");
    assert_eq!(
        efforts_of(&models, "anthropic/claude-fable-5"),
        ["minimal", "low", "medium", "high", "xhigh", "max"],
        "off is mapped to null; xhigh and max are named"
    );
    assert_eq!(efforts_of(&models, "meta/muse-spark-1.2"), ["minimal", "low", "medium", "high", "xhigh"]);
}

#[test]
fn a_contributor_model_pi_lists_is_marked_and_never_the_default() {
    let models = recorded();
    let contributor = models.model("meta/muse-spark-1.2-contributor").unwrap();
    assert!(contributor.contributor);
    let default = models.default_model().unwrap();
    assert!(!default.contributor);
}

#[test]
fn pi_with_no_login_lists_no_model_and_says_why() {
    let signed_out = parse(&serde_json::from_str(SIGNED_OUT).unwrap(), AT);
    assert_eq!(signed_out, Err(Unlisted::NoModel));
    assert!(UNLISTED.starts_with("Pi lists no model. Log in inside Pi with /login"));
    // What Pi gives as its reason is Pi's words, after the mark, whole.
    let refused = parse(&json!({ "success": false, "error": "bad" }), AT);
    assert_eq!(refused, Err(Unlisted::Said("pi refused get_available_models; it said:\nbad".to_owned())));
    let multiline = parse(&json!({ "success": false, "error": "line one\nline two\n" }), AT);
    assert_eq!(
        multiline,
        Err(Unlisted::Said("pi refused get_available_models; it said:\nline one\nline two".to_owned())),
        "not cut to a line"
    );
    for none in [json!({ "success": false }), json!({ "success": false, "error": "  " })] {
        assert_eq!(
            parse(&none, AT),
            Err(Unlisted::Said("pi refused get_available_models: no reason given".to_owned())),
            "no words of Pi's, no mark"
        );
    }
    assert_eq!(parse(&json!({ "success": true }), AT), Err(Unlisted::Said("Pi's answer has no models".to_owned())));
}

fn place(refresh: bool) -> ReadPlace<'static> {
    ReadPlace { home: Path::new("/cf"), env: None, refresh }
}

#[test]
fn the_list_is_read_offline_with_the_packages_and_extensions_a_window_starts_with() {
    let read = read(&place(false));
    assert_eq!(read.program, "pi");
    assert_eq!(read.args, ["--mode", "rpc", "--no-session", "--no-mcp", "--offline"]);
    assert!(
        !read.args.iter().any(|arg| arg == "--no-extensions" || arg == "-ne"),
        "Pi's --no-extensions leaves out settings.json's packages: a provider from one lists nothing"
    );
    // Offline once, by its flag: no `PI_OFFLINE`, which would reach a Refresh's update too.
    assert!(read.env.is_empty(), "{:?}", read.env);
    assert!(super::read(&place(true)).env.is_empty());
    assert!(read.cwd.is_none() && read.pre_dirs.is_empty() && read.post_read_files.is_empty());
    assert_eq!(read.bound_ms, LISTING_TIMEOUT_MS);
    assert_eq!(read.how, HOW);
}

#[test]
fn only_the_persons_refresh_runs_pis_catalog_update_first() {
    assert!(read(&place(false)).pre_steps.is_empty(), "nothing fetched");
    assert_eq!(
        read(&place(true)).pre_steps,
        vec![(vec!["update".to_owned(), "--models".to_owned()], PI_UPDATE_TIMEOUT_MS)],
        "the catalogs fetched first, with their own bound"
    );
    // The read itself is the one any read is.
    let mut refresh = read(&place(true));
    assert_eq!(refresh.exchange.start(), [json!({ "id": "models", "type": "get_available_models" }).to_string()]);
}

/// The line Pi answers `get_available_models` with, of `ids` (`provider/id`), to the request
/// whose id is `request`.
fn answer(request: &str, ids: &[&str]) -> String {
    let models: Vec<Value> = ids
        .iter()
        .map(|id| {
            let (provider, id) = id.split_once('/').unwrap();
            json!({ "provider": provider, "id": id, "name": id })
        })
        .collect();
    json!({ "type": "response", "id": request, "success": true, "data": { "models": models } }).to_string()
}

/// Pi's refusal of the request `id`.
fn refusal(id: &str) -> String {
    json!({ "type": "response", "id": id, "success": false, "error": "no" }).to_string()
}

/// The id of the `n`th request.
fn id_of(n: usize) -> String {
    if n == 1 {
        "models".to_owned()
    } else {
        format!("models-{n}")
    }
}

/// What the stand-in Pi lists at each ask: the answer to the `n`th request is `lists[n - 1]`, the
/// last of them for every ask after, `asks` answers in all.
fn lines(lists: &[&[&str]], asks: usize) -> Vec<String> {
    (1..=asks).map(|n| answer(&id_of(n), lists[(n - 1).min(lists.len() - 1)])).collect()
}

/// How the stand-in Pi ends once it has given every answer it has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ends {
    /// It stays, saying nothing, until the read is done or given up on.
    Asked,
    /// It ends by itself.
    Itself,
}

/// What a read of the stand-in Pi came to, as the host would run it.
struct Ran {
    listed: Result<ModelListing, String>,
    /// When it ended, in milliseconds since Pi started.
    ms: u64,
    /// How many asks were written.
    asks: usize,
}

/// The read, run as the host runs it: Pi answers each ask at once with the next of `answers`
/// while it has them, then ends as `ends` says, with `stderr` and `code`; the host ticks every
/// `tick_ms` while no line comes, and gives up at the bound.
fn run_with(answers: &[String], ends: Ends, tick_ms: u64, stderr: &str, code: Option<i32>) -> Ran {
    run_cut(answers, ends, tick_ms, stderr, false, code)
}

/// As [`run_with`], with whether the host let the front of Pi's error stream go.
fn run_cut(answers: &[String], ends: Ends, tick_ms: u64, stderr: &str, cut: bool, code: Option<i32>) -> Ran {
    let mut exchange = read(&place(false)).exchange;
    let mut asks = exchange.start().len();
    let (mut now, mut answered) = (0, 0);
    let ended = |by_itself: bool| Ended {
        at: AT,
        code: if by_itself { code } else { None },
        stderr: stderr.to_owned(),
        stderr_cut: cut,
        by_itself,
        post_read: Vec::new(),
    };
    let finished = loop {
        let step = if answered < asks.min(answers.len()) {
            answered += 1;
            exchange.line(&answers[answered - 1], now)
        } else if ends == Ends::Itself && answered == answers.len() {
            break ended(true);
        } else if now >= LISTING_TIMEOUT_MS {
            break ended(false);
        } else {
            now = (now / tick_ms + 1) * tick_ms;
            exchange.tick(now)
        };
        match step {
            Ok(Step::Write(lines)) => asks += lines.len(),
            Ok(Step::Read) => {}
            Ok(Step::Done) => break ended(false),
            Err(why) => return Ran { listed: Err(why), ms: now, asks },
        }
    };
    Ran { listed: exchange.listing(&finished), ms: now, asks }
}

fn run(answers: &[String], ends: Ends) -> Ran {
    run_with(answers, ends, POLL_MS, "", None)
}

/// The ids a read lists, and why it is stale where it is.
fn ids_and_why(ran: &Ran) -> (Vec<String>, Option<String>) {
    let listing = ran.listed.as_ref().unwrap();
    let why = match &listing.freshness {
        cf_proto::models::Freshness::Stale { why } => Some(why.clone()),
        cf_proto::models::Freshness::Fresh => None,
    };
    (listing.models.iter().map(ModelChoice::model).collect(), why)
}

const CACHE: &[&str] = &["p/a", "p/b"];
const LIVE: &[&str] = &["p/a", "p/b", "p/new"];

#[test]
fn the_read_lists_what_a_package_adds_after_pi_starts() {
    let ran = run(&lines(&[CACHE, CACHE, LIVE], 60), Ends::Asked);
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids, ["p/a", "p/b", "p/new"], "the list Pi shows once its providers loaded");
    assert_eq!(why, None, "a list that stood still is confirmed");
}

#[test]
fn a_list_that_stands_still_ends_the_wait_and_one_that_changes_starts_it_again() {
    let still = run(&lines(&[CACHE], 60), Ends::Asked);
    assert_eq!(still.ms, 2_500, "a list that never changes is the list after 2.5 s");
    assert_eq!(still.asks, 11, "asked every quarter second");
    assert_eq!(ids_and_why(&still).1, None);
    // It changes at the third ask, 500 ms in; 2.5 s of quiet follow.
    let changed = run(&lines(&[CACHE, CACHE, LIVE], 60), Ends::Asked);
    assert_eq!(changed.ms, 500 + 2_500);
}

#[test]
fn a_list_that_never_stops_changing_is_stale_for_it_at_the_cap() {
    let ids: Vec<String> = (0..80).map(|n| format!("p/m{n}")).collect();
    let lists: Vec<[&str; 1]> = ids.iter().map(|id| [id.as_str()]).collect();
    let lists: Vec<&[&str]> = lists.iter().map(|list| &list[..]).collect();
    let ran = run(&lines(&lists, 80), Ends::Asked);
    assert_eq!(ran.ms, 12_000, "the wait has a cap");
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids.len(), 1, "the last list Pi gave");
    assert_eq!(why.as_deref(), Some(CHANGING));
    assert!(CHANGING.contains("still loading its models") && CHANGING.contains("still changing"));
}

#[test]
fn a_pi_that_ends_after_its_first_answer_leaves_its_list_stale() {
    let ran = run(&lines(&[CACHE], 1), Ends::Itself);
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids, ["p/a", "p/b"], "the list Pi gave is kept");
    assert_eq!(why.as_deref(), Some(ENDED));
}

#[test]
fn an_ask_that_goes_unanswered_leaves_the_list_stale() {
    // Pi answers once and then says nothing, and stays: the second ask is given 5 s.
    let ran = run(&lines(&[CACHE], 1), Ends::Asked);
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids, ["p/a", "p/b"]);
    assert_eq!(ran.ms, 250 + 5_000, "one poll, then the ask's own bound");
    assert_eq!(why.as_deref(), Some(NO_ANSWER));
}

#[test]
fn a_second_ask_that_pi_refuses_leaves_the_list_stale() {
    let mut script = lines(&[CACHE], 1);
    script.push(refusal("models-2"));
    let ran = run(&script, Ends::Asked);
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids, ["p/a", "p/b"], "the list Pi gave is kept");
    assert_eq!(ran.ms, 250, "it ends at the refusal");
    assert_eq!(why.as_deref(), Some(REFUSED));
}

#[test]
fn the_last_ask_of_a_wait_is_given_no_more_than_what_the_wait_has_left() {
    // Every list differs, so the wait runs to its cap; then Pi stops answering. The ask that
    // began 250 ms before the cap is given what is left (250 ms at the least), not 5 s.
    let ids: Vec<String> = (0..47).map(|n| format!("p/m{n}")).collect();
    let lists: Vec<[&str; 1]> = ids.iter().map(|id| [id.as_str()]).collect();
    let lists: Vec<&[&str]> = lists.iter().map(|list| &list[..]).collect();
    let ran = run(&lines(&lists, 47), Ends::Asked);
    assert_eq!(ids_and_why(&ran).0, ["p/m46"], "the last list Pi gave");
    assert!(ran.ms <= 12_000 + 250, "the wait ended at its cap, plus the last ask's quarter second: {} ms", ran.ms);
}

#[test]
fn a_first_answer_with_no_model_is_waited_on_like_any_other() {
    // A provider that registers a second after Pi starts: the first answer lists nothing.
    let ran = run(&lines(&[&[], &[], &[], &[], CACHE], 60), Ends::Asked);
    let (ids, why) = ids_and_why(&ran);
    assert_eq!(ids, ["p/a", "p/b"], "what the provider added");
    assert_eq!(why, None);
    assert_eq!(ran.ms, 1_000 + 2_500, "four polls to the list, then 2.5 s standing still");
}

#[test]
fn a_first_answer_with_no_model_that_stays_so_is_no_list_after_the_same_wait() {
    let ran = run(&lines(&[&[]], 60), Ends::Asked);
    assert_eq!(ran.listed.unwrap_err(), UNLISTED);
    assert!(ran.ms >= 2_500, "it waited as any read waits: {} ms", ran.ms);
    // One it could not confirm says why too.
    let ran = run(&lines(&[&[]], 1), Ends::Itself);
    assert_eq!(ran.listed.unwrap_err(), format!("{ENDED}; {UNLISTED}"));
}

#[test]
fn a_first_refusal_is_the_reads_failure_and_waits_for_nothing() {
    let ran = run(&[refusal("models")], Ends::Asked);
    assert_eq!(ran.listed.unwrap_err(), "pi refused get_available_models; it said:\nno");
    assert_eq!((ran.ms, ran.asks), (0, 1));
}

#[test]
fn the_wait_leaves_a_read_what_it_needs_of_its_bound() {
    assert_eq!(wait_allowed(0), 12_000, "a quick start waits the whole cap");
    assert_eq!(wait_allowed(20_000), 7_000, "a slow one waits for what the bound leaves, less 3 s");
    assert_eq!(wait_allowed(LISTING_TIMEOUT_MS - 3_000), 0);
    assert_eq!(wait_allowed(LISTING_TIMEOUT_MS * 2), 0, "a read past its bound waits for nothing");
}

#[test]
fn a_first_answer_that_comes_too_late_to_look_again_is_stale() {
    let mut exchange = read(&place(false)).exchange;
    exchange.start();
    assert_eq!(exchange.line(&answer("models", CACHE), 27_000).unwrap(), Step::Done);
    let listing = exchange.listing(&Ended { at: AT, ..Ended::default() }).unwrap();
    assert_eq!(listing.freshness, cf_proto::models::Freshness::Stale { why: LATE.to_owned() });
}

/// The wait is measured by the clock the host hands it, not by the asks counted: a host that
/// ticks once a second asks less often, and the list still stands still for 2.5 s of its clock.
#[test]
fn a_host_that_ticks_seldom_asks_less_often_and_waits_as_long() {
    let ran = run_with(&lines(&[CACHE], 60), Ends::Asked, 1_000, "", None);
    assert_eq!(ids_and_why(&ran).1, None);
    assert_eq!(ran.ms, 3_000, "the first tick 2.5 s or more after the first answer");
    assert_eq!(ran.asks, 4, "the first ask, then one a tick");
}

/// A Pi that writes other lines (its events) moves the wait on as ticks do: the time each line
/// comes at is the time.
#[test]
fn the_lines_of_a_chatty_pi_move_the_wait_on_with_no_tick() {
    let mut exchange = read(&place(false)).exchange;
    exchange.start();
    let event = json!({ "type": "extension_ui_request" }).to_string();
    assert_eq!(exchange.line(&answer("models", CACHE), 0).unwrap(), Step::Read);
    assert_eq!(exchange.line(&event, 100).unwrap(), Step::Read, "not yet time to ask");
    let Step::Write(asked) = exchange.line(&event, 300).unwrap() else {
        panic!("the second ask is due");
    };
    assert_eq!(asked, [json!({ "id": "models-2", "type": "get_available_models" }).to_string()]);
    // An answer to an earlier ask, or to another id, is no answer to this one.
    assert_eq!(exchange.line(&answer("models", LIVE), 400).unwrap(), Step::Read);
    assert_eq!(exchange.line(&event, 5_300).unwrap(), Step::Done, "the ask's 5 s are up");
    let listing = exchange.listing(&Ended { at: AT, ..Ended::default() }).unwrap();
    assert_eq!(listing.freshness, cf_proto::models::Freshness::Stale { why: NO_ANSWER.to_owned() });
    assert_eq!(listing.models.len(), 2, "the list Pi gave, not the stray one");
}

#[test]
fn a_timeout_says_a_package_or_extension_may_be_stuck_without_login_advice() {
    let ran = run(&[], Ends::Asked);
    assert_eq!(ran.ms, LISTING_TIMEOUT_MS);
    let why = ran.listed.unwrap_err();
    assert_eq!(why, "pi --mode rpc did not answer within 30 s. A package or extension of Pi's may be stuck");
    assert!(!why.contains("/login") && !why.to_lowercase().contains("log in"), "{why}");
}

#[test]
fn a_read_that_ended_before_it_answered_says_what_pi_said_and_its_code() {
    let said = "Error: Failed to load extension \"/p/e.ts\": boom\nHint: Start without extensions using \"pi -ne\".\n";
    let why = run_with(&[], Ends::Itself, POLL_MS, said, Some(1)).listed.unwrap_err();
    assert!(
        why.starts_with("pi --mode rpc ended before it answered (exit 1); it said:\nError: Failed to load extension"),
        "{why}"
    );
    assert!(why.contains("boom") && why.contains("pi -ne"), "{why}");
    // Ended with nothing said: the code alone.
    let why = run_with(&[], Ends::Itself, POLL_MS, " \n", Some(2)).listed.unwrap_err();
    assert_eq!(why, "pi --mode rpc ended before it answered (exit 2)");
}

#[test]
fn a_read_given_up_on_says_what_pi_had_said_so_far() {
    // ConsensFlow's own words come first; Pi's come last, after the mark, so that they can be
    // screened whole.
    let why = run_with(&[], Ends::Asked, POLL_MS, "warming the provider's cache\n", None).listed.unwrap_err();
    assert_eq!(
        why,
        "pi --mode rpc did not answer within 30 s. A package or extension of Pi's may be stuck; it \
         said:\nwarming the provider's cache"
    );
}

/// Pi's error stream is kept to its last 4 KiB, and where its front was let go the label of a
/// value may be in the part that was, and the value in the part that is kept. None of what Pi
/// said is told, for a read that ended or one given up on; the description and the code stay.
/// The host says whether it let any go; a stream that long and whole is quoted as any other.
#[test]
fn a_read_whose_error_stream_lost_its_front_tells_none_of_pis_words() {
    let line = "the provider is warming its cache\n";
    let kept = line.repeat(4096 / line.len() + 1)[..4096].to_owned();
    let why = run_cut(&[], Ends::Itself, POLL_MS, &kept, true, Some(1)).listed.unwrap_err();
    assert_eq!(why, format!("pi --mode rpc ended before it answered (exit 1){IT_SAID}{WORDS_WITHHELD}"));
    let why = run_cut(&[], Ends::Asked, POLL_MS, &kept, true, None).listed.unwrap_err();
    assert_eq!(
        why,
        format!("pi --mode rpc did not answer within 30 s. A package or extension of Pi's may be stuck{IT_SAID}{WORDS_WITHHELD}")
    );
    // A short one let go at its front too.
    let why = run_cut(&[], Ends::Itself, POLL_MS, line, true, Some(1)).listed.unwrap_err();
    assert!(why.ends_with(WORDS_WITHHELD), "{why}");
    // As long, and whole: quoted.
    let why = run_cut(&[], Ends::Itself, POLL_MS, &kept, false, Some(1)).listed.unwrap_err();
    assert!(!why.contains(WORDS_WITHHELD), "{why}");
}

#[test]
fn pis_words_that_may_hold_a_credential_are_withheld_whole() {
    let refused =
        json!({ "type": "response", "id": "models", "success": false, "error": "provider failed\ntoken: abc" });
    let why = run(&[refused.to_string()], Ends::Asked).listed.unwrap_err();
    assert_eq!(why, format!("pi refused get_available_models{IT_SAID}{WORDS_WITHHELD}"));
    let said = "Error: extension failed\nAPI_KEY: sk-abcd\nefghijkl\nmnopqrst\n";
    let why = run_with(&[], Ends::Itself, POLL_MS, said, Some(1)).listed.unwrap_err();
    assert_eq!(why, format!("pi --mode rpc ended before it answered (exit 1){IT_SAID}{WORDS_WITHHELD}"));
    for piece in ["sk-abcd", "efghijkl", "API_KEY", "extension failed"] {
        assert!(!why.contains(piece), "{piece} in {why}");
    }
    // Words that hold none are cut to their last lines, as a picker shows them.
    let said: String = (1..=9).map(|n| format!("line {n}\n")).collect();
    let why = run_with(&[], Ends::Itself, POLL_MS, &said, Some(1)).listed.unwrap_err();
    assert_eq!(why, format!("pi --mode rpc ended before it answered (exit 1){IT_SAID}line 6\nline 7\nline 8\nline 9"));
}

/// Each kind of setup Pi can run in, as the installed Pi 1.5.0 listed it when it was read the
/// way a window starts (ConsensFlow 3's recordings, `tests/fixtures/pi-homes`).
mod homes {
    use super::*;

    const SCENARIOS: &str = include_str!("../../../tests/fixtures/pi-homes/scenarios.json");
    const ANSWERS: &str = include_str!("../../../tests/fixtures/pi-homes/answers-mac.json");

    /// What the read made of the setup `name`, as the recorded Pi answered with its extensions:
    /// the same list at every ask, or its failure to start.
    fn listing_of(name: &str) -> Result<Vec<String>, String> {
        let all: Value = serde_json::from_str(ANSWERS).unwrap();
        let answer = &all["scenarios"][name]["with"];
        assert!(!answer.is_null(), "{name} is recorded");
        let ran = if answer["exit"].is_null() {
            let answers: Vec<String> = (1..=60)
                .map(|n| {
                    json!({ "type": "response", "id": id_of(n), "success": true,
                        "data": { "models": answer["models"] } })
                    .to_string()
                })
                .collect();
            run(&answers, Ends::Asked)
        } else {
            let code = answer["exit"].as_i64().and_then(|code| i32::try_from(code).ok());
            run_with(&[], Ends::Itself, POLL_MS, answer["stderr"].as_str().unwrap_or_default(), code)
        };
        ran.listed.map(|listing| {
            assert!(!listing.is_stale(), "{name}: a list that stood still");
            listing.models.iter().map(ModelChoice::model).collect()
        })
    }

    fn providers(models: &[String]) -> Vec<String> {
        let mut providers: Vec<String> =
            models.iter().map(|model| model.split('/').next().unwrap().to_owned()).collect();
        providers.sort();
        providers.dedup();
        providers
    }

    #[test]
    fn every_setup_pi_can_run_in_lists_its_models() {
        let setups: Value = serde_json::from_str(SCENARIOS).unwrap();
        assert_eq!(setups["scenarios"].as_array().unwrap().len(), 10, "the ten recorded setups");
        let expected: [(&str, &[&str]); 7] = [
            ("oauth-login", &["openai-codex"]),
            ("api-key-login", &["openrouter"]),
            ("env-key", &["openrouter"]),
            ("custom-provider", &["mylocal"]),
            ("package-provider", &["pkgprov"]),
            ("extension-provider", &["extprov"]),
            ("several", &["extprov", "mylocal", "openai-codex", "pkgprov"]),
        ];
        for (name, wanted) in expected {
            let listed = listing_of(name).unwrap_or_else(|why| panic!("{name}: {why}"));
            assert_eq!(providers(&listed), wanted, "{name}");
        }
    }

    #[test]
    fn a_pi_with_no_models_says_how_to_recover_without_guessing() {
        // ConsensFlow 3 named the packages of a setup whose provider listed nothing; this read
        // looks at no file of Pi's, and calls it no provider in neither case.
        for name in ["nothing", "package-without-models"] {
            let why = listing_of(name).unwrap_err();
            assert_eq!(why, UNLISTED, "{name}");
            assert!(why.contains("/login") && why.contains("settings") && !why.contains("no provider"));
        }
    }

    #[test]
    fn an_extension_pi_cannot_load_is_pis_own_error() {
        // Pi's own words hold no credential: screened, they are told as Pi said them.
        let why = listing_of("extension-fails").unwrap_err();
        assert_eq!(
            why,
            "pi --mode rpc ended before it answered (exit 1); it said:\nError: Failed to load extension \
             \"<agent>/extensions/broken.ts\": Failed to load extension: this extension fails to load\nHint: \
             Start without extensions using \"pi -ne\"."
        );
        assert!(!why.contains("no provider"), "{why}");
    }
}
