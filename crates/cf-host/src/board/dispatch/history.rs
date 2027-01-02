//! What a member said and did, read back: its history, one message of it, its terminal's screen and
//! its role brief.

use super::*;
use crate::history::{Current, ParticipantFilter};

/// Resolves and authorizes `BoardCall::History`'s optional `participant` filter BEFORE reading,
/// filtering, searching, or paginating history (`ITCS-02`, `T-1380`).
///
/// - Normalizes whitespace (empty/whitespace-only or lone `"@"` becomes `None`).
/// - When prefixed explicitly with `@` (e.g. `"@user"`), checks `all_members` (including former
///   members) for a real team member handle FIRST before falling back to `"user"` / `"board"`
///   aliases. Unprefixed `"user" | "you" | "person" | "the user"` and `"board" | "the board"`
///   map directly to `User` / `Board`.
/// - Strict Counsel isolation: if `caller` is a Counsel and any matching member row (active or
///   former) is a sibling Counsel, returns `Refused("Counsel does not read another Counsel")`
///   immediately before any history data is read or searched.
fn resolve_participant(
    caller: &Caller,
    all_members: &[Member],
    inspected: &Member,
    raw: Option<&str>,
) -> Result<Option<ParticipantFilter>, BoardError> {
    let Some(raw_trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let explicit_handle = raw_trimmed.starts_with('@');
    let trimmed = raw_trimmed.trim_start_matches('@').trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let find_member = || -> Result<Option<ParticipantFilter>, BoardError> {
        let matching: Vec<&Member> = all_members.iter().filter(|m| m.name.eq_ignore_ascii_case(trimmed)).collect();
        if let Caller::Member(c) = caller {
            if c.role.is_counsel() && matching.iter().any(|m| m.role.is_counsel() && m.id != c.id) {
                return Err(refused("Counsel does not read another Counsel"));
            }
        }
        let found = matching.iter().copied().find(|m| !m.left).or_else(|| matching.first().copied());
        Ok(found.map(|m| ParticipantFilter::Member {
            handle: format!("@{}", m.name),
            is_inspected_seat: inspected.name.eq_ignore_ascii_case(&m.name),
            is_chief: m.role == MemberRole::Chief,
        }))
    };
    if explicit_handle {
        if let Some(member_filter) = find_member()? {
            return Ok(Some(member_filter));
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "user" | "you" | "person" | "the user" => return Ok(Some(ParticipantFilter::User)),
        "board" | "the board" => return Ok(Some(ParticipantFilter::Board)),
        _ => {}
    }
    if !explicit_handle {
        if let Some(member_filter) = find_member()? {
            return Ok(Some(member_filter));
        }
    }
    Err(BoardError::NotFound(format!("no team member is named {trimmed}")))
}

fn format_history_filter_summary(
    participant: Option<&ParticipantFilter>,
    dialogue: bool,
    find: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(p) = participant {
        parts.push(format!("participant={}", p.label()));
    }
    if dialogue {
        parts.push("dialogue".to_owned());
    }
    if let Some(words) = find {
        parts.push(format!("find=\"{words}\""));
    }
    parts.join(", ")
}

/// The one message a read of the history names.
fn one_message(
    caller: &Caller,
    member: Option<&Member>,
    message: &cf_ledger::Message,
    name_of: &dyn Fn(Party) -> String,
) -> BoardReply {
    let mut entry = crate::history::assemble_board_message(member.map(|m| m.id), message, name_of, true);
    // The person reads a draft that waits for approval whole: with the revision of
    // the very text read, from the same snapshot, and how that one is approved (`T-606`).
    // Not where the body is withheld (read as the recipient's history).
    let body_shown = member.is_none_or(|m| message.to != Party::Member(m.id));
    if matches!(caller, Caller::Person) && message.withheld == Some(cf_proto::Withheld::Pending) && body_shown {
        use std::fmt::Write as _;
        let (label, revision) = (cf_proto::board::message_label(message.id), message.revision);
        let _ = write!(
            entry.plain,
            "\n\nThis is revision {revision} of {label}. To send exactly this text: cf4 message \
             approve {label} --reviewed {revision}; with your edit: cf4 message approve {label} \
             --reviewed {revision} \"<edited text>\"; or decline it: cf4 message decline {label}. \
             If its Counsel revises it before, nothing is sent: read it again."
        );
    }
    BoardReply::History { text: entry.plain, page: 1, pages: 1, items: vec![entry.view], earlier: None }
}

impl BoardRuntime {
    /// `History`, `Screen`, `RoleBrief` and the session and prompt notifications.
    pub(super) fn history_call(
        &self,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let caller = on.caller;
        match call {
            BoardCall::History { .. } => self.history(on, call),
            BoardCall::Screen { member, task_id } => self.screen(on, &member, task_id.as_deref()),
            BoardCall::RoleBrief => match caller {
                Caller::Member(member) => {
                    let key = self.key_of_caller(member);
                    let brief = self.brief_of(member, key);
                    changes.acked = Some(brief.revisions());
                    let given = self
                        .slots()
                        .get(&key)
                        .and_then(|slot| slot.live.as_ref())
                        .map_or_else(|| brief.whole(), |live| brief.given_to(live));
                    Ok(BoardReply::RoleBrief { brief: given, revision: fnv1a_64(brief.whole().as_bytes()) })
                }
                Caller::Person => Err(refused("role brief is for a team member")),
            },
            // Dispatch already heard the session or prompt (`hear_session`, `note_turn_by_hook`).
            BoardCall::Started => Ok(BoardReply::Heard),
            BoardCall::PromptOpen => match caller {
                Caller::Member(_) => Ok(BoardReply::Heard),
                Caller::Person => Err(BoardError::NotAllowed(
                    "only a team member's own terminal can report an open prompt".to_owned(),
                )),
            },
            _ => Err(misrouted("history")),
        }
    }

    /// A member's history: a page of it, or the one message of the project that is named.
    fn history(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let BoardCall::History { of, page, find, tools, before, limit, message_id, participant, dialogue } = call
        else {
            return Err(misrouted("history"));
        };
        let &OnProject { caller, pass, project, .. } = on;
        let board = &self.board;
        if message_id.is_some()
            && (find.is_some()
                || page.is_some()
                || tools
                || before.is_some()
                || limit.is_some()
                || participant.is_some()
                || dialogue)
        {
            return Err(refused(
                "message_id cannot be combined with find, page, tools, before, limit, participant or dialogue",
            ));
        }
        if dialogue && tools {
            return Err(refused("dialogue cannot be combined with tools"));
        }
        let find_words = find.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let ledger = board.ledger();
        // Recheck the grant and the original caller, even on a read-only call.
        // IDs and project slugs can be reused during off-turn file I/O.
        let changed = || refused("the team changed while reading history");
        let target = || -> Result<Option<Member>, BoardError> {
            match (caller, board.caller(pass)?) {
                (Caller::Person, Caller::Person) => {}
                (Caller::Member(was), Caller::Member(now))
                    if !now.left
                        && was.id == now.id
                        && was.scope == now.scope
                        && was.role == now.role
                        && now.project_id == project.id
                        && said::Owner::of(was) == said::Owner::of(&now) => {}
                _ => return Err(changed()),
            }
            if ledger.project(project.id)?.is_none_or(|p| p.slug != project.slug || p.dir != project.dir) {
                return Err(changed());
            }
            Ok(match (caller, of.as_deref()) {
                (caller, None) if message_id.is_some() && Board::can_read_project_log(caller, project) => None,
                (Caller::Member(member), None) => Some(member.clone()),
                (Caller::Member(m), Some(_)) if !m.role.is_counsel() => {
                    return Err(refused("a team member reads only its own history"));
                }
                (_, Some(name)) => {
                    let target = board
                        .ledger()
                        .member_by_name(project.id, name)?
                        .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
                    board.can_inspect_member_history(caller, project, &target)?;
                    Some(target)
                }
                (Caller::Person, None) => None,
            })
        };
        let (member, copies) = ledger.atomic(|| -> Result<_, BoardError> {
            let member = target()?;
            if message_id.is_none() {
                let Some(inspected) = &member else {
                    return Err(refused("say whose history: cf4 history --of <name>"));
                };
                // Authorize and validate `participant` BEFORE copying records,
                // filtering, searching, or paginating (`ITCS-02`).
                if participant.is_some() {
                    let all_members = ledger.all_members_in_project(project.id)?;
                    let _ = resolve_participant(caller, &all_members, inspected, participant.as_deref())?;
                }
            }
            let copies = match (&member, &message_id) {
                (Some(m), None) => self.said_conversations(m.id),
                _ => Vec::new(),
            };
            Ok((member, copies))
        })?;
        let who = match &member {
            Some(m) if m.role == MemberRole::Chief => "the Chief",
            Some(m) => &m.name,
            None => "the project",
        };
        self.copy_said(&copies);
        // Everything used to render the reply, including names of former members,
        // comes from one authorized snapshot. No ledger reads during rendering.
        let (names, mut messages, participant_filter, history) = ledger.atomic(|| -> Result<_, BoardError> {
            let current = target()?;
            if current.as_ref().map(said::Owner::of) != member.as_ref().map(said::Owner::of)
                || current.as_ref().map(|m| (m.id, m.role)) != member.as_ref().map(|m| (m.id, m.role))
            {
                return Err(changed());
            }
            let all_members = ledger.all_members_in_project(project.id)?;
            let names: HashMap<_, _> = all_members.iter().map(|m| (m.id, m.name.clone())).collect();
            if let Some(raw) = &message_id {
                let message = self.history_message(caller, project, member.as_ref(), who, raw)?;
                return Ok((names, vec![message], None, None));
            }
            let member = current.ok_or_else(|| refused("say whose history: cf4 history --of <name>"))?;
            let participant_filter = resolve_participant(caller, &all_members, &member, participant.as_deref())?;
            let messages = board.visible_history_messages(caller, project, &member, ledger.history_of(project.id)?)?;
            let rows = (
                ledger.conversations_of_member(member.id)?,
                ledger.history_earlier_conversations(member.id)?,
                ledger.said_of(member.id)?,
                member,
            );
            Ok((names, messages, participant_filter, Some(rows)))
        })?;
        if matches!(caller, Caller::Member(_)) {
            for msg in &mut messages {
                if msg.from == Party::Board && msg.kind == cf_proto::MessageKind::Note && msg.task_id.is_some() {
                    views::scope_held_note(&mut msg.body);
                }
            }
        }
        let name_of = |party: Party| match party {
            Party::Person => "the user".to_owned(),
            Party::Board => "the board".to_owned(),
            Party::Member(id) => names.get(&id).map_or_else(|| format!("@member-{id}"), |name| format!("@{name}")),
        };
        let Some((active_convs, earlier, said, member)) = history else {
            return Ok(one_message(caller, member.as_ref(), &messages[0], &name_of));
        };
        let member = &member;
        let runs = self.runs_on(member);
        let model = runs.model_name.as_deref().or(runs.model.as_deref());
        let effort = runs.effort.as_deref();
        // A task's is shown on what it goes on on, not on what its member was changed to.
        let active_runs: Vec<RunsOn> = active_convs
            .iter()
            .map(|active| PaneKey { member: member.id, task: active.task_id })
            .map(|key| self.runs_on(&self.member_at(member, key)))
            .collect();
        let currents: Vec<Current<'_>> = if active_convs.is_empty() {
            if member.standing() {
                vec![Current {
                    harness: member.harness.as_str(),
                    name: None,
                    model,
                    effort,
                    began_at_ms: None,
                    task_id: None,
                }]
            } else {
                Vec::new()
            }
        } else {
            active_convs
                .iter()
                .zip(&active_runs)
                .map(|(active, runs)| Current {
                    harness: active.harness.as_str(),
                    name: Some(active.name.as_str()),
                    model: runs.model_name.as_deref().or(runs.model.as_deref()),
                    effort: runs.effort.as_deref(),
                    began_at_ms: active.began_at_ms,
                    task_id: active.task_id,
                })
                .collect()
        };
        let sections = crate::history::assemble(who, member.id, &earlier, &currents, &said, &messages, &name_of, tools);
        let filters_active = participant_filter.is_some() || dialogue;
        let sections =
            crate::history::filter_sections(sections, who, participant_filter.as_ref(), dialogue, find_words);
        if (filters_active || find_words.is_some()) && sections.is_empty() {
            let text = if filters_active {
                let summary = format_history_filter_summary(participant_filter.as_ref(), dialogue, find_words);
                format!("No history entries matched your filters for {who} ({summary}).\n")
            } else {
                let words = find_words.unwrap_or_default();
                format!("Nothing in {who}'s history says \"{words}\".\n")
            };
            return Ok(BoardReply::History { text, page: 1, pages: 1, items: Vec::new(), earlier: None });
        }
        // `sections` is already filtered by `participant`, `dialogue`, and `find_words` in one
        // unified pass against full unclipped entries (with bounded excerpts for clipped hits).
        let (items, earlier_cursor) = crate::history::slice_items(
            &sections,
            None,
            before.as_deref(),
            limit,
            crate::history::MAX_HISTORY_FRAME_BYTES,
        );
        let (text, page_num, total_pages) = if before.is_some() {
            (String::new(), 1, 1)
        } else {
            let told = crate::history::sections_to_told(&sections, find_words.is_some());
            let pages = cf_engine::history::pages(who, &told);
            let at = usize::try_from(page.unwrap_or(1)).unwrap_or(usize::MAX);
            let text = pages.get(at.saturating_sub(1)).cloned().ok_or_else(|| {
                refused(format!("{who}'s history has {} page{}", pages.len(), if pages.len() == 1 { "" } else { "s" }))
            })?;
            (text, u32::try_from(at).unwrap_or(1), u32::try_from(pages.len()).unwrap_or(1))
        };
        Ok(BoardReply::History { text, page: page_num, pages: total_pages, items, earlier: earlier_cursor })
    }

    /// One board message, without opening a harness record or acknowledging the inbox.
    /// The person and Counsel may look across the project without naming a member.
    fn history_message(
        &self,
        caller: &Caller,
        project: &Project,
        member: Option<&Member>,
        who: &str,
        raw: &str,
    ) -> Result<cf_ledger::Message, BoardError> {
        let id = Self::message_id(raw)?;
        self.board.authorize_message_by_id(caller, project, member, id, who)
    }

    /// The text on the screen of a team member's terminal, for the person alone.
    fn screen(&self, on: &OnProject<'_>, target_name: &str, task_id: Option<&str>) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        if caller != &Caller::Person {
            return Err(BoardError::NotAllowed(
                "only the user may inspect a team member's terminal screen (not allowed from inside a team member's terminal)".to_owned(),
            ));
        }
        let target = board
            .ledger()
            .member_by_name(project.id, target_name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {target_name}")))?;
        let tid = task_id.map(Self::task_id).transpose()?;
        let key = match tid {
            Some(id) if !target.standing() => PaneKey { member: target.id, task: Some(id) },
            _ => PaneKey::own(target.id),
        };
        let pane_id_of = |slot: &TerminalSlot| {
            slot.live.as_ref().map(|live| live.pane_id.clone()).or_else(|| slot.ended_pane.clone())
        };
        let any_task = tid.is_none() && target.role.takes_tasks();
        let task_keys = if any_task { self.keys_of(&target) } else { Vec::new() };
        // PaneKill can leave an ID behind. Try the member's own or exact key first,
        // then open tasks in order. Drop the slot lock before each registry lookup.
        let mut keys = std::iter::once(&key).chain(&task_keys);
        let mut preferred = std::iter::from_fn(|| {
            let slots = self.slots();
            keys.find_map(|k| slots.get(k).and_then(pane_id_of))
        });
        let mut had_id = false;
        let mut registered = |id: String| {
            had_id = true;
            self.panes.get(&id)
        };
        let pane = preferred
            .find_map(&mut registered)
            .or_else(|| {
                if !any_task {
                    return None;
                }
                // Remaining slots of this member, live before ended and oldest first within each.
                let mut rest: Vec<_> = self
                    .slots()
                    .iter()
                    .filter(|(k, _)| k.member == target.id && **k != key && !task_keys.contains(k))
                    .filter_map(|(k, slot)| Some((slot.live.is_none(), k.task, pane_id_of(slot)?)))
                    .collect();
                rest.sort_unstable_by_key(|(ended, task, _)| (*ended, *task));
                rest.into_iter().find_map(|(_, _, id)| registered(id))
            })
            .ok_or_else(|| {
                refused(match tid {
                    _ if had_id => format!("{}'s terminal is no longer running", target.name),
                    Some(id) => format!("{} has no terminal running for T-{id}", target.name),
                    None => format!("{} has no terminal running", target.name),
                })
            })?;
        let snap = pane.snapshot();
        let replay = pane.replay_since(None);
        let mut parser = vt100::Parser::new(snap.rows.max(1), snap.cols.max(1), 0);
        parser.process(&replay.bytes);
        let mut text = parser.screen().contents();
        while text.ends_with('\n') {
            text.pop();
        }
        text.push('\n');
        Ok(BoardReply::Screen { member: target.name, task: tid.map(cf_proto::board::task_label), text })
    }
}
