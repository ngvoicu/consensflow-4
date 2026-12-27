//! The team on the command line (`cf4 team`), and how a member's role and tier are written.

use cf_proto::{BoardCall, MemberRole, RetryKey, Tier};

use crate::args::Command;
use crate::command_line::{no_more, one, unknown_command, Line, Shape};

/// The role `word` names, as every input of `cf4` and its MCP server takes it: a retired word
/// (`advisor`) is refused with the board's own words on where its work went (`architect`, the
/// Architect / Advisor), and a word naming no role with what `unknown` says.
pub(crate) fn selectable_role(word: &str, unknown: impl FnOnce() -> String) -> Result<MemberRole, String> {
    let role = MemberRole::from_stored_word(word).ok_or_else(unknown)?;
    cf_engine::require_selectable_role(role).map_err(|why| why.to_string())?;
    Ok(role)
}

/// A role as it is written.
pub(crate) fn role_of(word: &str) -> Result<MemberRole, String> {
    selectable_role(word, || {
        format!("a team member's role is chief, counsel, {}, not {word}", MemberRole::taking_words())
    })
}

/// A work tier as it is written.
pub(crate) fn tier_of(word: &str) -> Result<Tier, String> {
    Tier::from_word(word).ok_or_else(|| format!("a work tier is critical, complex, standard or light, not {word}"))
}

/// The key of a block's retry opportunity, as `cf4 board` shows it to the person and the retry
/// commands take it (`--incident <n> --version <n>`): whole, or the command is not run. It is
/// copied as it is; whether it is still the current one is the host's to say.
fn retry_key_of(line: &mut Line) -> Result<RetryKey, String> {
    let mut number = |flag: &str| {
        let value = line.option(flag).ok_or_else(|| {
            format!("say the block's retry key as cf4 board shows it: --incident <n> --version <n> ({flag} is missing)")
        })?;
        value
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{flag} takes a whole number, as cf4 board shows it, not {value:?}"))
    };
    let incident = number("--incident")?;
    let version = number("--version")?;
    Ok(RetryKey { incident, version })
}

/// A UTC time as `--at` takes it, `2026-12-20T09:00Z` (seconds optional), in milliseconds since
/// the epoch. Only a time written in UTC is taken: the command line has no zone of its reader's to
/// go by, and the board says its times in UTC.
pub(crate) fn utc_ms_of(text: &str) -> Result<u64, String> {
    let refused = || format!("--at takes a UTC time like 2026-12-20T09:00Z, not {text:?}");
    let digits = |part: &str, len: usize| {
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<i64>().ok()).flatten()
    };
    let rest = text.strip_suffix('Z').ok_or_else(refused)?;
    let (date, time) = rest.split_once('T').ok_or_else(refused)?;
    let date: Vec<&str> = date.split('-').collect();
    let time: Vec<&str> = time.split(':').collect();
    let (year, month, day) = match date.as_slice() {
        [y, m, d] => (digits(y, 4), digits(m, 2), digits(d, 2)),
        _ => return Err(refused()),
    };
    let (hour, minute, second) = match time.as_slice() {
        [h, m] => (digits(h, 2), digits(m, 2), Some(0)),
        [h, m, s] => (digits(h, 2), digits(m, 2), digits(s, 2)),
        _ => return Err(refused()),
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (year, month, day, hour, minute, second)
    else {
        return Err(refused());
    };
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59
    {
        return Err(refused());
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil), the inverse of `utc_ymd`.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    let ms = u64::try_from(seconds).map_err(|_| refused())? * 1000;
    // A day its month does not have (2026-02-30) is not moved on to the next month's.
    if cf_engine::history::utc_ymd(ms) != (year, month, day) {
        return Err(refused());
    }
    Ok(ms)
}

/// What `cf4 team <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["team", "add"] => Shape {
            values: &["--role", "--tier", "--harness", "--model", "--effort"],
            switches: &["--coordinator", "--in-consensus"],
            ..Shape::default()
        },
        ["team", "change"] => Shape { values: &["--harness", "--model", "--effort", "--name"], ..Shape::default() },
        ["team", "retry" | "retry-cancel" | "verify-access"] => {
            Shape { values: &["--incident", "--version"], ..Shape::default() }
        }
        ["team", "retry-schedule"] => Shape { values: &["--incident", "--version", "--at"], ..Shape::default() },
        ["team", "switch"] => {
            Shape { values: &["--harness", "--model", "--effort"], switches: &["--now", "--fresh"], ..Shape::default() }
        }
        _ => Shape::default(),
    }
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["team", "add"] => {
            let is_consensus_coordinator = line.switch("--coordinator");
            let in_consensus = line.switch("--in-consensus");
            let role = match line.option_as("--role", role_of)? {
                Some(role) => role,
                // Only a Counsel has a place in the Consensus Group.
                None if is_consensus_coordinator || in_consensus => MemberRole::Counsel,
                None => MemberRole::Worker,
            };
            let tier = line.option_as("--tier", tier_of)?;
            let harness =
                line.option("--harness").ok_or("say which harness the team member runs: --harness <harness>")?;
            let model = line.option("--model");
            let effort = line.option("--effort");
            // What comes after `--` is the harness's own arguments for this member.
            no_more(&line.words, 3, &line.written)?;
            Command::Call(BoardCall::MemberAdd {
                session_id: None,
                name: one(&line.words, 2, "the team member's name")?.to_owned(),
                role,
                tier,
                harness,
                model,
                effort,
                // Checked against a read of the harness's models the host makes for it.
                read: None,
                args: line.after.clone(),
                is_consensus_coordinator,
                in_consensus,
            })
        }
        ["team", "consensus"] => {
            no_more(&line.all, 4, &line.written)?;
            let name = one(&line.all, 2, "the Counsel's name")?.to_owned();
            let in_consensus = match one(&line.all, 3, "on or off")? {
                "on" => true,
                "off" => false,
                other => return Err(format!("a Counsel's part in the Consensus Group is on or off, not {other}")),
            };
            Command::Call(BoardCall::MemberConsensusSet { name, in_consensus })
        }
        ["team", "change"] => {
            let harness =
                line.option("--harness").ok_or("say which harness the team member runs: --harness <harness>")?;
            let model = line.option("--model");
            let effort = line.option("--effort");
            let new_name = line.option("--name");
            no_more(&line.words, 3, &line.written)?;
            Command::Call(BoardCall::MemberChange {
                name: one(&line.words, 2, "the team member's name")?.to_owned(),
                new_name,
                harness,
                model,
                effort,
                read: None,
                args: line.after.clone(),
            })
        }
        ["team", "switch"] => {
            let harness = line.option("--harness");
            let model = line.option("--model");
            let effort = line.option("--effort");
            let now = line.switch("--now");
            let skip_history = line.switch("--fresh");
            no_more(&line.all, 3, &line.written)?;
            let name = one(&line.all, 2, "the Chief's or Counsel's name")?.to_owned();
            match harness {
                Some(harness) => Command::Call(BoardCall::MemberSwitch {
                    name,
                    harness,
                    model,
                    effort,
                    read: None,
                    now,
                    skip_history,
                }),
                None if now && model.is_none() && effort.is_none() && !skip_history => {
                    Command::Call(BoardCall::MemberSwitchNow { name })
                }
                None if now => {
                    return Err("cf4 team switch <name> --now executes a pending switch and cannot be combined with \
                         --model, --effort, or --fresh without --harness <harness>"
                        .to_owned());
                }
                None => {
                    return Err("say which harness it is switched to: --harness <harness> (or pass --now alone to \
                         execute a pending switch)"
                        .to_owned());
                }
            }
        }
        ["team", "retry"] => {
            no_more(&line.all, 3, &line.written)?;
            let name = one(&line.all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberRetry { name, key: retry_key_of(line)? })
        }
        ["team", "verify-access"] => {
            no_more(&line.all, 3, &line.written)?;
            let name = one(&line.all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberVerifyAccess { name, key: retry_key_of(line)? })
        }
        ["team", "retry-schedule"] => {
            no_more(&line.all, 3, &line.written)?;
            let name = one(&line.all, 2, "the team member's name")?.to_owned();
            let key = retry_key_of(line)?;
            let at_ms = line.option_as("--at", utc_ms_of)?;
            Command::Call(BoardCall::MemberRetrySchedule { name, key, at_ms })
        }
        ["team", "retry-cancel"] => {
            no_more(&line.all, 3, &line.written)?;
            let name = one(&line.all, 2, "the team member's name")?.to_owned();
            Command::Call(BoardCall::MemberRetryCancel { name, key: retry_key_of(line)? })
        }
        ["team", "stop"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::Call(BoardCall::MemberStop { name: one(&line.all, 2, "the team member's name")?.to_owned() })
        }
        ["team", "start"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::Call(BoardCall::MemberStart { name: one(&line.all, 2, "the team member's name")?.to_owned() })
        }
        ["team", "tier"] => {
            no_more(&line.all, 4, &line.written)?;
            let tier = tier_of(one(&line.all, 3, "the tier: critical, complex, standard or light")?)?;
            Command::Call(BoardCall::MemberTier { name: one(&line.all, 2, "the team member's name")?.to_owned(), tier })
        }
        ["team", "remove"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::Call(BoardCall::MemberRemove { name: one(&line.all, 2, "the team member's name")?.to_owned() })
        }
        _ => return Err(unknown_command(verb)),
    })
}
