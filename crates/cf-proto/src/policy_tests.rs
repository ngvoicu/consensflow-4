use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{from_value, json, to_value, Value};

use super::*;
use crate::board::tests::{one_call_of_each_kind, wire_tag};
use crate::RoutineSchedule;

/// Each kind of call `is` holds of, by its tag, and the cases it holds of only then as `tag.case`.
fn where_it_is(is: impl Fn(&BoardCallPolicy) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    for call in one_call_of_each_kind() {
        let (tag, CallRules { always, when }) = (wire_tag(&call), rules_of(&call));
        if is(&always) {
            found.push(tag);
            continue;
        }
        let cases = when.iter().filter(|(_, change)| is(&always.with(*change)));
        found.extend(cases.map(|(case, _)| format!("{tag}.{}", case.on_the_wire().0)));
    }
    found.sort();
    found
}

/// Only live terminal, browser and desktop actions change state without a board receipt.
#[test]
fn a_call_only_looks_or_changes_the_board_never_both() {
    let calls = one_call_of_each_kind();
    for call in &calls {
        assert!(!(call.is_read_only() && call.is_durable_mutation()), "{call:?} is both");
    }
    let neither: Vec<String> =
        calls.iter().filter(|call| !call.is_read_only() && !call.is_durable_mutation()).map(wire_tag).collect();
    assert_eq!(
        neither,
        ["memberSwitchNow", "memberStop", "memberStart", "browserRun", "browserDiagnose", "desktopRun", "desktopDone",]
    );
    assert_eq!(calls.iter().filter(|call| call.is_read_only()).count(), 31);
}

/// Every other change to the board saves its receipt in the transaction that makes it.
#[test]
fn few_changes_start_or_end_terminals_as_they_are_carried_out() {
    assert_eq!(
        where_it_is(|policy| policy.effect == BoardCallEffect::PaneIo),
        [
            "memberRemove",
            "memberSwitch",
            "projectClose",
            "projectRemove",
            "projectResume",
            "projectStart",
            "taskAccept",
            "taskCancel",
        ]
    );
}

/// A look keeps no receipt, a change to the board always does, and what the window never replays is
/// what acts at once and keeps none.
#[test]
fn a_change_to_the_board_keeps_a_receipt_and_a_look_keeps_none() {
    let durable = |effect| matches!(effect, BoardCallEffect::PureLedger | BoardCallEffect::PaneIo);
    assert_eq!(where_it_is(|policy| durable(policy.effect) && policy.receipt_scope == ReceiptScope::None), [""; 0]);
    assert_eq!(
        where_it_is(|policy| {
            policy.effect == BoardCallEffect::ReadOnly && policy.receipt_scope != ReceiptScope::None
        }),
        [""; 0]
    );
    assert_eq!(
        where_it_is(|policy| !policy.replayable()),
        ["browserDiagnose", "browserRun", "desktopDone", "desktopRun"]
    );
}

/// These are refused before the session a call names is looked at, and any other call of a narrower
/// audience only once a `--blind` task's call was refused as one.
#[test]
fn few_calls_are_refused_before_their_session_is_looked_at() {
    let only = |policy: &BoardCallPolicy| match policy.audience {
        CallAudience::Only { callers, checked, .. } => Some((callers, checked)),
        CallAudience::BoardDecides => None,
    };
    assert_eq!(
        where_it_is(|policy| only(policy).is_some_and(|(_, checked)| checked == AudienceCheck::BeforeSession)),
        ["harnesses", "models", "nativeSpecExport", "routineDraft", "routineList", "routinePreview", "routineRuns",]
    );
    let of = |who| where_it_is(move |policy| only(policy).is_some_and(|(callers, _)| callers == who));
    assert_eq!(of(Callers::Counsel), ["messageRevise", "routineDraft"]);
    assert_eq!(of(Callers::PersonAndCounsel), ["routineList"]);
}

/// An empty list of specs links none: such a task is as one that names no list.
#[test]
fn a_task_that_links_no_spec_is_as_any_other() {
    let plain = one_call_of_each_kind().into_iter().find(|call| wire_tag(call) == "taskNew").unwrap();
    let with = |specs: Value| {
        let mut wire = to_value(&plain).unwrap();
        wire["specs"] = specs;
        from_value::<BoardCall>(wire).unwrap().policy()
    };
    assert_eq!(plain.policy().receipt_scope, ReceiptScope::Global);
    assert_eq!(with(json!([])), plain.policy());
    assert_eq!(with(json!(["x"])).receipt_scope, ReceiptScope::ProjectIncarnation);
}

#[test]
fn only_the_list_of_routines_needs_another_capability_from_a_member() {
    assert_eq!(where_it_is(|policy| policy.capabilities.of(true) != policy.capabilities.of(false)), ["routineList"]);
    let needs = BoardCall::RoutineList.policy().capabilities;
    assert_eq!(needs.of(false), [BoardCapability::Routines]);
    assert_eq!(needs.of(true), [BoardCapability::RoutineDraft]);
}

/// What the window's table says of one kind of call.
struct WindowRow {
    tag: String,
    durable: bool,
    replayable: bool,
    same_host: SameHost,
    needs: Vec<WindowNeed>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum SameHost {
    Always(&'static str),
    In(Vec<&'static str>),
}

#[derive(Serialize)]
struct WindowNeed {
    capability: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'static str>,
}

/// The window's table, from the rules [`BoardCall::policy`] goes by.
fn window_table() -> Vec<WindowRow> {
    let row = |call: BoardCall| {
        let (tag, CallRules { always, when }) = (wire_tag(&call), rules_of(&call));
        let same_host = if always.host_id_retry.same_host_from_window() {
            SameHost::Always("always")
        } else {
            let strict = when.iter().filter(|(_, change)| always.with(*change).host_id_retry.same_host_from_window());
            SameHost::In(strict.map(|(case, _)| case.on_the_wire().0).collect())
        };
        let need = |when| move |capability: &BoardCapability| WindowNeed { capability: capability.word(), when };
        let at_first = always.capabilities.of(false);
        let mut needs: Vec<WindowNeed> = at_first.iter().map(need(None)).collect();
        for (case, change) in when {
            let more = always.with(*change).capabilities.of(false).strip_prefix(at_first);
            let more = more.unwrap_or_else(|| panic!("{tag}: a case only adds to what a call needs"));
            needs.extend(more.iter().map(need(Some(case.on_the_wire().0))));
        }
        WindowRow { durable: call.is_durable_mutation(), replayable: always.replayable(), tag, same_host, needs }
    };
    one_call_of_each_kind().into_iter().map(row).collect()
}

/// Whether the case is one of `wire`, a call as the window holds it: as `isCase` in
/// `apps/ui/src/host/link.ts` reads it.
fn is_case(wire: &Value, case: PayloadCase) -> bool {
    let (field, reading) = case.on_the_wire();
    let given = wire.get(field).unwrap_or(&Value::Null);
    match reading {
        CaseReading::IsTrue => *given == json!(true),
        CaseReading::IsGiven => !given.is_null(),
        CaseReading::HasItems => given.as_array().is_some_and(|items| !items.is_empty()),
        CaseReading::IsOnDemand => {
            from_value::<RoutineSchedule>(wire["routine"]["schedule"].clone()).is_ok_and(|s| s.is_on_demand())
        }
    }
}

/// Values to give the fields of a call: each field takes those that fit it.
fn values() -> Vec<Value> {
    let words = "light heavy worker counsel success partial blocked active paused high low core tdd finding decision \
                 gap risk reported observed unknown sample tried failed pass fail first followup verify isolated \
                 authenticated lighthouse_performance_seo";
    let routine = |days: Value, times: Value, timezone: &str| {
        let schedule = json!({"days": days, "times": times, "timezone": timezone});
        json!({"name": "x", "prompt": "x", "members": ["c1"], "coordinated": false, "schedule": schedule,
               "timeoutMinutes": 45, "enabled": false})
    };
    let mut values = vec![
        json!(null),
        json!(true),
        json!(false),
        json!(1),
        json!(2),
        json!(""),
        json!("x"),
        json!([]),
        json!([1]),
        json!(["x"]),
        json!({"on": true, "folder": null, "variant": null}),
        json!({"kind": "finding", "topic": "gap"}),
        json!({"incident": 2, "version": 2}),
        json!([{"member": "chief", "sessionId": "x"}]),
        json!([{"role": "worker", "text": "x"}]),
        json!([{"role": "worker", "tier": "light"}]),
        json!([{"id": "x", "title": "x"}]),
        json!([{"text": "x"}]),
        json!([{"name": "x", "role": "worker", "tier": "light", "harness": "x", "model": null, "effort": null,
                "read": null, "args": []}]),
        json!({"days": [], "times": [], "timezone": ""}),
        json!({"days": ["monday"], "times": ["09:00"], "timezone": "UTC"}),
        routine(json!([]), json!([]), " "),
        routine(json!([]), json!([]), "UTC"),
        routine(json!(["monday"]), json!(["09:00"]), "UTC"),
    ];
    values.extend(words.split_whitespace().map(Value::from));
    values
}

/// The fields of each kind of call, by its tag: read from the type's own TypeScript.
fn fields_by_tag() -> BTreeMap<String, Vec<String>> {
    let said = BoardCall::inline(&ts_rs::Config::new());
    let bare: String = said.split("/**").map(|part| part.split_once("*/").map_or(part, |(_doc, rest)| rest)).collect();
    let of_a_call = |call: &str| {
        let (tag, fields) = call.split_once('"').unwrap();
        let name = |field: &str| Some(field.split_once(": ")?.0.trim().trim_end_matches('?').to_owned());
        (tag.to_owned(), fields.split(", ").filter_map(name).collect())
    };
    bare.split("\"call\": \"").skip(1).map(of_a_call).collect()
}

/// Calls of this one's kind, as the window may hold them: with each value that fits given to each
/// field, and to each two fields.
fn payloads_of(call: &BoardCall, fields: &[String]) -> Vec<(Value, BoardCall)> {
    let base = to_value(call).unwrap();
    let with = |given: &[&(String, Value)]| {
        let mut wire = base.clone();
        for (field, value) in given {
            wire[field] = value.clone();
        }
        from_value::<BoardCall>(wire.clone()).ok().map(|call| (wire, call))
    };
    let mut each: Vec<(String, Value)> = Vec::new();
    for field in fields {
        let takes = |value: &Value| with(&[&(field.clone(), value.clone())]).is_some();
        // Text is text: two of it stand for all, where the field takes any.
        let any_text = takes(&json!("x"));
        let fits = |value: &Value| takes(value) && !(any_text && value.as_str().is_some_and(|text| text.len() > 1));
        each.extend(values().into_iter().filter(fits).map(|value| (field.clone(), value)));
    }
    let pairs = each.iter().enumerate().flat_map(|(at, one)| each[at..].iter().map(move |other| [one, other]));
    pairs.filter_map(|pair| with(&pair)).chain([(base.clone(), call.clone())]).collect()
}

/// The policy of a call is what the rules of its kind say, its cases read as the window reads them,
/// and so is what the window's table says of it: over every kind, and every value and two of its
/// fields. A condition [`BoardCall::policy`] has and the rules do not is found here.
#[test]
fn the_windows_table_says_what_the_policy_does() {
    let (fields, table) = (fields_by_tag(), window_table());
    let mut cases_met = Vec::new();
    let mut looked_at = 0;
    for (call, row) in one_call_of_each_kind().iter().zip(&table) {
        let CallRules { always, when } = rules_of(call);
        for (wire, given) in payloads_of(call, &fields[&row.tag]) {
            let met = when.iter().filter(|(case, _)| is_case(&wire, *case));
            let declared = met.clone().fold(always, |policy, (_, change)| policy.with(*change));
            let policy = given.policy();
            assert_eq!(policy, declared, "{wire}");
            cases_met.extend(met.map(|(case, _)| (row.tag.clone(), *case)));

            let is = |name: &str| when.iter().any(|(case, _)| case.on_the_wire().0 == name && is_case(&wire, *case));
            let same_host = match &row.same_host {
                SameHost::Always(_) => true,
                SameHost::In(cases) => cases.iter().any(|case| is(case)),
            };
            let needs: Vec<&str> =
                row.needs.iter().filter(|need| need.when.is_none_or(is)).map(|need| need.capability).collect();
            let policy_needs: Vec<&str> = policy.capabilities.of(false).iter().map(|need| need.word()).collect();
            assert_eq!(same_host, policy.host_id_retry.same_host_from_window(), "{wire}");
            assert_eq!(needs, policy_needs, "{wire}");
            assert_eq!((row.durable, row.replayable), (given.is_durable_mutation(), policy.replayable()), "{wire}");
            looked_at += 1;
        }
        for (case, _) in when {
            assert!(cases_met.contains(&(row.tag.clone(), *case)), "no payload here of {} is {case:?}", row.tag);
        }
    }
    println!("{looked_at} payloads of {} kinds", table.len());
}

/// Writes the window's table beside the types ts-rs writes, for `apps/ui/src/host/link.ts`:
/// `scripts/check-bindings.sh` fails when the one in the repository is not the one written now.
#[test]
fn export_bindings_board_call_policy() {
    let table = window_table();
    let tags = |of: fn(&&WindowRow) -> bool| -> String {
        table.iter().filter(of).map(|row| format!("  \"{}\",\n", row.tag)).collect()
    };
    let line = |tag: &str, value: Value| format!("  {tag}: {value},\n");
    let same_host = table.iter().filter(|row| !matches!(&row.same_host, SameHost::In(cases) if cases.is_empty()));
    let needs = table.iter().filter(|row| !row.needs.is_empty());
    // Those of the cases the window reads, as it reads them.
    let named = |name: &str| {
        table.iter().any(|row| {
            matches!(&row.same_host, SameHost::In(cases) if cases.contains(&name))
                || row.needs.iter().any(|need| need.when == Some(name))
        })
    };
    let mut cases: Vec<_> = one_call_of_each_kind()
        .iter()
        .flat_map(|call| rules_of(call).when)
        .map(|(case, _)| case.on_the_wire())
        .collect();
    cases.sort_by_key(|(name, _)| *name);
    cases.dedup();
    let cases = cases.into_iter().filter(|(name, _)| named(name));
    let written = format!(
        r#"// This file was generated from `BoardCall::policy` (crates/cf-proto/src/policy.rs). Do not edit this file manually.
import type {{ BoardCall }} from "./BoardCall";
import type {{ BoardCapability }} from "./BoardCapability";

type Call = BoardCall["call"];

/**
 * What in a call's payload its policy can turn on, by the field it is read of, and how it is read:
 * `IsGiven` holds of an empty list, and `HasItems` does not.
 */
export const PAYLOAD_CASES = {{
{cases}}} as const;
export type PayloadCase = keyof typeof PAYLOAD_CASES;

/** The calls that change the board: each is sent with an `op_id`. */
export const DURABLE_BOARD_MUTATIONS: ReadonlySet<Call> = new Set<Call>([
{durable}]);

/** Live browser and desktop actions: never sent again, whatever `op_id` their caller gives them. */
export const NON_REPLAYABLE_BOARD_CALLS: ReadonlySet<Call> = new Set<Call>([
{never_again}]);

/** The calls sent again only to the very host they were first sent to: always, or in any of these cases. */
export const SAME_HOST_BOARD_CALLS: {{ readonly [C in Call]?: "always" | readonly PayloadCase[] }} = {{
{same_host}}};

/** What the person's call needs its host to advertise, in this order: always, or in this case. */
export const BOARD_CALL_NEEDS: {{
  readonly [C in Call]?: readonly {{ capability: BoardCapability; when?: PayloadCase }}[];
}} = {{
{needs}}};
"#,
        cases = cases.map(|(name, reading)| line(name, json!(format!("{reading:?}")))).collect::<String>(),
        durable = tags(|row| row.durable),
        never_again = tags(|row| !row.replayable),
        same_host = same_host.map(|row| line(&row.tag, json!(row.same_host))).collect::<String>(),
        needs = needs.map(|row| line(&row.tag, json!(row.needs))).collect::<String>(),
    );
    let dir = ts_rs::Config::from_env().out_dir().to_owned();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("BoardCallPolicy.ts"), written).unwrap();
}
