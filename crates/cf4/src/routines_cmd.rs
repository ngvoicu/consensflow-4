//! Project Routines for a Counsel (`cf4 routine`): the tools' schemas, what each takes, and how the
//! routines are said. A Counsel lists them and drafts one; the person turns it on in the app.

use cf_engine::text::{routine_members, routine_times};
use cf_proto::{
    BoardCall, RoutineSchedule, RoutineSpec, RoutineView, RoutineWeekday, ROUTINE_TIMEOUT_DEFAULT_MINUTES,
    ROUTINE_TIMEOUT_MAX_MINUTES, ROUTINE_TIMEOUT_MIN_MINUTES,
};
use serde_json::{json, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{no_more, Line, Shape};
use crate::tool_args::ToolArgs;

/// The schema of the `routine_*` tool `name`. It takes no field but those it lists
/// (`additionalProperties: false`). `Null` for any other name.
pub(crate) fn tool_schema(name: &str) -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let list = |items: Value, description: &str| json!({ "type": "array", "items": items, "description": description });
    let (description, properties, required) = match name {
        "routine_list" => (
            "List the project's routines: whether each is on, off or on demand, when it runs and whom it asks.",
            json!({}),
            &[][..],
        ),
        "routine_draft" => (
            "Draft a routine: a prompt that one to twelve Counsels are sent on chosen weekdays at fixed times. It is \
             always saved off and comes to the user's Inbox: only the user turns it on. Leave out days, times and \
             timezone, all three, for one on demand: it runs only when the user presses Run now.",
            json!({
                "name": text("A short name, in one line"),
                "prompt": text("What the Counsels are asked each time, complete in itself"),
                "members": list(json!({ "type": "string" }), "Names of the one to twelve Counsels it asks, never the Consensus Coordinator"),
                "days": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string", "enum": RoutineWeekday::ALL.map(|day| day.short().to_lowercase()) },
                    "description": "The weekdays it runs on"
                },
                "times": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" },
                    "description": "The times it runs at on each of them: HH:MM, from 00:00 to 23:59"
                },
                "timezone": text("The IANA time zone of its times, as Europe/Bucharest"),
                "coordinated": {
                    "type": "boolean",
                    "description": "Whether the Consensus Coordinator brings the reports together (default false). Takes at least two Counsels"
                },
                "timeout_minutes": {
                    "type": "integer",
                    "minimum": ROUTINE_TIMEOUT_MIN_MINUTES,
                    "maximum": ROUTINE_TIMEOUT_MAX_MINUTES,
                    "description": format!("How long replies are waited for (default {ROUTINE_TIMEOUT_DEFAULT_MINUTES})")
                }
            }),
            &["name", "prompt", "members"][..],
        ),
        _ => return Value::Null,
    };
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": properties,
            "required": required
        }
    })
}

/// The board call of the `routine_*` tool `tool`, its arguments read strictly. The caller has already
/// checked that the tool is offered to the member.
pub(crate) fn call_for(tool: &str, given: &Value) -> Result<BoardCall, CatalogError> {
    let schema = tool_schema(tool);
    let Some(takes) = schema["inputSchema"]["properties"].as_object() else {
        return Err(CatalogError::unknown_tool(tool));
    };
    let args = ToolArgs::of(tool, takes, given)?;
    if tool == "routine_list" {
        return Ok(BoardCall::RoutineList);
    }
    let needed = |key: &str| args.need(key, |text| Ok(text.to_owned()));
    let word = |item: &Value| item.as_str().map(str::to_owned).ok_or_else(|| "each item must be a string".to_owned());
    let in_range = |minutes| timeout_of(Some(minutes)).map_err(|why| args.invalid("timeout_minutes", &why));
    let schedule =
        schedule_of(args.list("days", |item| day_of(&word(item)?))?, args.list("times", word)?, args.text("timezone")?)
            .map_err(|err| match err {
                ScheduleError::Missing(why) => {
                    CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{tool}: {why}. Nothing was done."))
                }
                ScheduleError::Invalid(field, why) => args.invalid(field, &why),
            })?;
    Ok(draft(
        needed("name")?,
        needed("prompt")?,
        args.need_list("members", word)?,
        args.flag("coordinated")?.unwrap_or(false),
        schedule,
        args.seq("timeout_minutes")?.map(in_range).transpose()?,
    ))
}

pub(crate) enum ScheduleError {
    Missing(String),
    Invalid(&'static str, String),
}

impl ScheduleError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Missing(why) | Self::Invalid(_, why) => why,
        }
    }
}

/// When a drafted routine runs: on demand where it says nothing of it. A part of a schedule, or
/// explicitly empty schedule values, are refused.
pub(crate) fn schedule_of(
    days: Option<Vec<RoutineWeekday>>,
    times: Option<Vec<String>>,
    timezone: Option<String>,
) -> Result<RoutineSchedule, ScheduleError> {
    match (days, times, timezone) {
        (None, None, None) => Ok(RoutineSchedule::on_demand()),
        (Some(days), Some(times), Some(timezone)) => {
            if days.is_empty() {
                return Err(ScheduleError::Invalid("days", "pick at least one day of the week".to_owned()));
            }
            if times.is_empty() {
                return Err(ScheduleError::Invalid("times", "add at least one time".to_owned()));
            }
            if timezone.trim().is_empty() {
                return Err(ScheduleError::Invalid("timezone", "name a time zone".to_owned()));
            }
            Ok(RoutineSchedule { days, times, timezone })
        }
        _ => Err(ScheduleError::Missing(
            "give days, times and timezone, all three, or leave all three out for a routine on demand".to_owned(),
        )),
    }
}

/// The call that drafts a routine. It is off, as the host keeps any draft.
pub(crate) fn draft(
    name: String,
    prompt: String,
    members: Vec<String>,
    coordinated: bool,
    schedule: RoutineSchedule,
    timeout_minutes: Option<u32>,
) -> BoardCall {
    let timeout_minutes = timeout_minutes.unwrap_or(ROUTINE_TIMEOUT_DEFAULT_MINUTES);
    let routine = RoutineSpec { name, prompt, members, coordinated, schedule, timeout_minutes, enabled: false };
    BoardCall::RoutineDraft { routine }
}

/// The items of a list as the command line takes it: `c1, c2`.
pub(crate) fn listed(raw: &str) -> Vec<String> {
    raw.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_owned).collect()
}

pub(crate) fn days_of(raw: &str) -> Result<Vec<RoutineWeekday>, String> {
    listed(raw).iter().map(|day| day_of(day)).collect()
}

fn day_of(word: &str) -> Result<RoutineWeekday, String> {
    RoutineWeekday::from_short(word).ok_or_else(|| "a day is one of mon, tue, wed, thu, fri, sat, sun".to_owned())
}

/// How long a routine waits: `minutes`, where they were a number and are in its range.
pub(crate) fn timeout_of(minutes: Option<u32>) -> Result<u32, String> {
    let range = ROUTINE_TIMEOUT_MIN_MINUTES..=ROUTINE_TIMEOUT_MAX_MINUTES;
    minutes
        .filter(|minutes| range.contains(minutes))
        .ok_or_else(|| format!("a routine waits {} to {} minutes for its replies", range.start(), range.end()))
}

/// What `cf4 routine <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["routine", "draft"] => Shape {
            values: &["--name", "--prompt", "--file", "--members", "--days", "--times", "--timezone", "--timeout"],
            switches: &["--coordinated"],
            ..Shape::default()
        },
        _ => Shape::default(),
    }
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["routine", "list"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::RoutineList)
        }
        ["routine", "draft"] => {
            no_more(&line.all, 2, &line.written)?;
            let prompt = line.text_option("--prompt")?;
            if prompt.is_none() && line.text_source.is_none() {
                return Err(
                    "say what the routine asks: --prompt \"<text>\" (or --prompt - or --file <path>)".to_owned()
                );
            }
            let mut need = |option: &str| {
                let given = line.option(option);
                given.ok_or_else(|| format!("cf4 {} needs {option} (see cf4 --help)", line.written))
            };
            let (name, members) = (need("--name")?, listed(&need("--members")?));
            let schedule = schedule_of(
                line.option_as("--days", days_of)?,
                line.option("--times").map(|raw| listed(&raw)),
                line.option("--timezone"),
            )
            .map_err(ScheduleError::into_message)?;
            let timeout = line.option_as("--timeout", |raw| timeout_of(raw.trim().parse().ok()))?;
            let prompt = prompt.unwrap_or_default();
            Command::Call(draft(name, prompt, members, line.switch("--coordinated"), schedule, timeout))
        }
        _ => return Err("cf4 routine takes one of: list, draft".to_owned()),
    })
}

/// One line for each routine.
pub(crate) fn render_routines(routines: &[RoutineView]) -> String {
    if routines.is_empty() {
        return "No routines yet.\n".to_owned();
    }
    let line = |RoutineView { id, routine, .. }: &RoutineView| {
        let (state, times) = if routine.schedule.is_on_demand() {
            ("on-demand", String::new())
        } else {
            (if routine.enabled { "on" } else { "off" }, format!(" · {}", routine_times(&routine.schedule)))
        };
        let coordinated = if routine.coordinated { " · coordinated" } else { "" };
        format!("#{id} [{state}] {}{times} · {}{coordinated}\n", routine.name, routine_members(&routine.members))
    };
    routines.iter().map(line).collect()
}

/// A routine as it was drafted.
pub(crate) fn render_draft(RoutineView { id, routine, .. }: &RoutineView) -> String {
    let (stands, runs) = if routine.schedule.is_on_demand() {
        ("on demand", "runs only when the user presses Run now")
    } else {
        ("and off", "runs only once the user turns it on")
    };
    format!("Routine #{id} is drafted, {stands}: {}. It is in the user's Inbox, and {runs}.\n", routine.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_draft() -> Value {
        json!({
            "name": "Morning", "prompt": "What changed?", "members": ["c1", "c2"], "days": ["mon", "thu"],
            "times": ["09:00", "17:30"], "timezone": "Europe/Bucharest"
        })
    }

    fn drafted(args: &Value) -> RoutineSpec {
        match call_for("routine_draft", args) {
            Ok(BoardCall::RoutineDraft { routine }) => routine,
            other => panic!("expected a draft, got {other:?}"),
        }
    }

    #[test]
    fn a_draft_is_off_and_waits_45_minutes_where_it_does_not_say() {
        let mut args = a_draft();
        let routine = drafted(&args);
        assert_eq!((routine.enabled, routine.coordinated, routine.timeout_minutes), (false, false, 45));
        assert_eq!(routine.schedule.days, [RoutineWeekday::Monday, RoutineWeekday::Thursday]);
        args["coordinated"] = json!(true);
        for minutes in [5, 240] {
            args["timeout_minutes"] = json!(minutes);
            let routine = drafted(&args);
            assert_eq!((routine.coordinated, routine.timeout_minutes), (true, minutes));
        }
    }

    /// Without a schedule it is on demand; a part of one is refused, and says what to do.
    #[test]
    fn a_draft_takes_a_whole_schedule_or_none() {
        const SCHEDULE: [&str; 3] = ["days", "times", "timezone"];
        let without = |left_out: &[&str]| {
            let mut args = a_draft();
            args.as_object_mut().unwrap().retain(|key, _| !left_out.contains(&key.as_str()));
            args
        };
        let on_demand = drafted(&without(&SCHEDULE));
        assert!(on_demand.schedule == RoutineSchedule::on_demand() && !on_demand.enabled, "{on_demand:?}");
        for given in SCHEDULE {
            let others: Vec<&str> = SCHEDULE.into_iter().filter(|key| *key != given).collect();
            for args in [without(&[given]), without(&others)] {
                let refused = call_for("routine_draft", &args).unwrap_err();
                assert_eq!(refused.code, CatalogError::MISSING_ARGUMENT, "{args}");
                assert!(refused.message.contains("days, times and timezone, all three"), "{}", refused.message);
            }
        }
        // Explicitly empty schedule values are refused, never silently turned into on-demand.
        let mut all_empty = a_draft();
        all_empty["days"] = json!([]);
        all_empty["times"] = json!([]);
        all_empty["timezone"] = json!(" ");
        assert_eq!(call_for("routine_draft", &all_empty).unwrap_err().code, CatalogError::INVALID_ARGUMENT);
        for (field, empty) in [("days", json!([])), ("times", json!([])), ("timezone", json!("  "))] {
            let mut one_empty = a_draft();
            one_empty[field] = empty;
            assert_eq!(
                call_for("routine_draft", &one_empty).unwrap_err().code,
                CatalogError::INVALID_ARGUMENT,
                "{field}"
            );
        }
    }

    #[test]
    fn a_tools_fields_are_read_strictly() {
        let refused = |tool: &str, args: &Value| call_for(tool, args).unwrap_err().code;
        for needed in ["name", "prompt", "members"] {
            let mut args = a_draft();
            args.as_object_mut().unwrap().remove(needed);
            assert_eq!(refused("routine_draft", &args), CatalogError::MISSING_ARGUMENT, "{needed}");
        }
        for (key, value) in [
            ("enabled", json!(true)),
            ("id", json!(4)),
            ("name", json!(null)),
            ("members", json!("c1")),
            ("members", json!([1])),
            ("days", json!(["monday"])),
            ("days", json!([1])),
            ("times", json!("09:00")),
            ("coordinated", json!("true")),
            ("timeout_minutes", json!(4)),
            ("timeout_minutes", json!(241)),
            ("timeout_minutes", json!("45")),
            ("timeout_minutes", json!(45.5)),
        ] {
            let mut args = a_draft();
            args[key] = value;
            assert_eq!(refused("routine_draft", &args), CatalogError::INVALID_ARGUMENT, "{args}");
        }
        assert_eq!(call_for("routine_list", &Value::Null), Ok(BoardCall::RoutineList));
        assert_eq!(refused("routine_list", &json!({ "all": true })), CatalogError::INVALID_ARGUMENT);
        assert_eq!(refused("routine_save", &a_draft()), CatalogError::UNKNOWN_TOOL);
        for tool in ["routine_list", "routine_draft"] {
            assert_eq!(tool_schema(tool)["inputSchema"]["additionalProperties"], false, "{tool}");
        }
    }

    #[test]
    fn routines_are_a_line_each_and_a_draft_says_when_it_runs() {
        let view = |id, enabled, coordinated| {
            let routine = RoutineSpec { enabled, coordinated, ..drafted(&a_draft()) };
            RoutineView {
                id,
                routine,
                problem: None,
                auto_paused: false,
                next_run_at_ms: None,
                running: false,
                last_run: None,
            }
        };
        assert_eq!(render_routines(&[]), "No routines yet.\n");
        assert_eq!(
            render_routines(&[view(1, true, true), view(4, false, false)]),
            "#1 [on] Morning · Mon, Thu 09:00, 17:30 (Europe/Bucharest) · @c1, @c2 · coordinated\n\
             #4 [off] Morning · Mon, Thu 09:00, 17:30 (Europe/Bucharest) · @c1, @c2\n"
        );
        assert_eq!(
            render_draft(&view(4, false, false)),
            "Routine #4 is drafted, and off: Morning. It is in the user's Inbox, and runs only once the user turns it \
             on.\n"
        );

        let on_demand = |id, coordinated| {
            let mut view = view(id, false, coordinated);
            view.routine.schedule = RoutineSchedule::on_demand();
            view
        };
        assert_eq!(
            render_routines(&[on_demand(3, true), on_demand(5, false)]),
            "#3 [on-demand] Morning · @c1, @c2 · coordinated\n#5 [on-demand] Morning · @c1, @c2\n"
        );
        assert_eq!(
            render_draft(&on_demand(3, true)),
            "Routine #3 is drafted, on demand: Morning. It is in the user's Inbox, and runs only when the user \
             presses Run now.\n"
        );
    }
}
