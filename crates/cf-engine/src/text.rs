//! The words the board itself writes to an agent. One place, so the command line and the
//! MCP server say the same thing.

use cf_proto::{MemberRole, MessageKind};

/// The one short line that tells a CLI-only pane it has something to read.
pub const POINTER: &str = "Read your board inbox with cf4 inbox.";

/// The one short line that tells an MCP-enabled pane it has something to read (`ARCH-19`).
pub const POINTER_MCP: &str = "Read your board inbox with inbox_read.";

/// Returns the appropriate inbox pointer line for a harness based on whether it receives
/// the `cf-board` MCP server at launch (`ARCH-19`).
pub fn pointer(supports_mcp: bool) -> &'static str {
    if supports_mcp {
        POINTER_MCP
    } else {
        POINTER
    }
}

/// Whether `line` (already trimmed) is one of the board's inbox pointer lines.
pub fn is_pointer(line: &str) -> bool {
    line == POINTER || line == POINTER_MCP
}

/// The delivery channel through which an agent called the board (`ARCH-18`), so tool guidance
/// recommends MCP tool names for MCP calls and `cf4` commands for CLI calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Cli,
    Mcp,
}

/// What a team member's agent is told about its place on the board, once, when it is
/// started: one file for each role in `roles/`, named with the member's handle (`@{name}`),
/// deduplicated via `shared-taking.md` for all taking roles, and `one-folder.md` after it
/// (`ARCH-20`, `A2-05`, `A2-06`).
pub fn role_brief(name: &str, role: MemberRole, own_hands: bool, held: &[MemberRole]) -> String {
    let (text, folder) = (
        match role {
            MemberRole::Chief => include_str!("../roles/chief.md"),
            MemberRole::Lead => include_str!("../roles/lead.md"),
            MemberRole::Counsel => include_str!("../roles/counsel.md"),
            MemberRole::Worker => include_str!("../roles/worker.md"),
            MemberRole::Frontend => include_str!("../roles/frontend.md"),
            MemberRole::Architect => include_str!("../roles/architect.md"),
            MemberRole::Researcher => include_str!("../roles/researcher.md"),
            MemberRole::Advisor => include_str!("../roles/advisor.md"),
            MemberRole::Reviewer => include_str!("../roles/reviewer.md"),
            MemberRole::Tester => include_str!("../roles/tester.md"),
            MemberRole::Integrator => include_str!("../roles/integrator.md"),
            MemberRole::Designer => include_str!("../roles/designer.md"),
        },
        include_str!("../roles/one-folder.md"),
    );
    if role.coordinates() {
        let has_leads = held.contains(&MemberRole::Lead);
        let has_chief = held.contains(&MemberRole::Chief);
        let delegation = coordinator_delegation(role, own_hands, held, has_leads);
        let lead_check = if role == MemberRole::Chief && has_leads { LEAD_CHECK } else { "" };
        let chief_or_person = if has_chief { "the Chief" } else { "the person" };
        let own_hands_rule = own_hands_brief(role, role.has_own_hands() && own_hands);
        let text = text
            .replace("{name}", name)
            .replace("{own_hands_rule}", &own_hands_rule)
            .replace("{rework_fix}", "Delegate the defect fix to a team member on this board")
            .replace("{delegation}", &delegation)
            .replace("{lead_check}", lead_check)
            .replace("{chief_or_person}", chief_or_person)
            .replace("{notes}", NOTES_GO);
        format!("{text}{folder}")
    } else if role.is_counsel() {
        text.replace("{name}", name)
    } else {
        let text = text.replace("{name}", name);
        let shared = include_str!("../roles/shared-taking.md").replace("{notes}", NOTES_GO);
        format!("{text}{shared}{folder}")
    }
}

/// Appends the `## This project's specs` rule section to a coordinator's role brief when Specmint
/// is enabled for the project (Chief and all Leads).
pub fn with_project_specs(mut brief: String, variant: cf_proto::SpecVariant, folder: &str, skill_path: &str) -> String {
    if !brief.ends_with('\n') {
        brief.push('\n');
    }
    brief.push_str(&format!(
        "\n## This project's specs\n\n\
         Specs are on in this project. Plan big work as specs with the Specmint skill `{}` ({}): \
         its SKILL.md is at {skill_path}, and the files it names are beside it; read it before you plan. \
         Your specs and their registry are in `{folder}`: use this copy of the skill and no other; \
         its paths name it. Check existing specs before creating a new one, and avoid editing the \
         same spec file simultaneously with another coordinator.\n",
        variant.skill_name(),
        variant.about(),
    ));
    brief
}

/// Whether `role` receives the project's Specmint skill and `## This project's specs` section.
/// Given to every coordinator (Chief and Leads), whether or not a Chief is also staffed.
pub fn receives_project_specs(role: MemberRole) -> bool {
    role.coordinates()
}

/// Where a note of a member that takes tasks goes, as the board sends it
/// ([`crate::Board::say`]): in its brief, and in its `say` tool.
pub const NOTES_GO: &str = "Your notes go to whoever gave you your task (the Chief, a lead or the person), whatever \
                            name you write; to the Chief when you hold none.";

/// How a Chief whose team has leads gives one a feature.
const LEADS: &str = "\n- Your team has leads. A feature, a part of the project a lead can own from its brief \
                     to its finish, goes to a lead by name: cf4 task new \"<the feature>\" --brief \"<what is \
                     asked, complete enough to be done alone>\" --to <the lead's name>. The lead gives its \
                     tasks out to the team itself, and its one result comes to you when it finishes.";

/// Shown to a Chief only when the project has at least one Lead (`ARCH-20`).
const LEAD_CHECK: &str = "\n- When a lead finishes a feature, its one result is brought to you, and the lead has gone \
                          on to its next. What you check of it, and when, is yours to decide: read the actual files, \
                          and run what shows it works. When you have verified it yourself, record what you verified: \
                          cf4 task check <T-n> \"<what you verified, and how>\". The board shows it checked and tells \
                          the person; a lead's feature is checked, not accepted. If you find a defect, now or later, \
                          send it to the lead: cf4 task rework <T-n> \"<the defect, and how to see it>\". The lead \
                          fixes it beside whatever it is doing now, and its new finish brings you one new result.";

/// Coordinator delegation bullet: full routing & role-uses catalog when `own_hands` is off,
/// or trimmed concise form when `own_hands` is on at launch (`ARCH-20`).
fn coordinator_delegation(role: MemberRole, own_hands: bool, held: &[MemberRole], has_leads: bool) -> String {
    let roles = roles_asked(held);
    let leads = if role == MemberRole::Chief && has_leads { LEADS } else { "" };
    if own_hands {
        return format!(
            "- If the person asks you to delegate work, use: cf4 task new \"<title>\" --brief \"<what to do>\" \
             --tier <critical|complex|standard|light> --role <{roles}> (or --to <name> [--role <role>], and \
             --needs <T-1,T-2> for prerequisite tasks).{leads}\n"
        );
    }
    let shared_note = if role == MemberRole::Lead {
        "Team members are shared with the other leads; each (role, tier) slot can hold up to 5 parallel instances (each running one active task at a time), routed tasks fan out across all free instances automatically, and any freed instance takes the next queued task in FIFO order when you accept or cancel the one it holds."
    } else {
        "Each (role, tier) slot can hold up to 5 parallel instances (each running one active task at a time), routed tasks fan out across all free instances automatically, and any freed instance takes the next queued task in FIFO order when you accept or cancel the one it holds."
    };
    let uses = role_uses(held);
    format!(
        "- To have work done, name the role and the tier it needs: cf4 task new \"<title>\" --brief \"<what to do, \
         complete enough to be done alone>\" --tier <critical|complex|standard|light> --role <{roles}>. With no \
         --role it is a worker's. A task goes to the nearest held tier below critical first, falling back to \
         critical only when no lower tier holds that role (ask for critical directly for critical review, \
         architecture, a hard problem, or an important question). cf4 board shows each member's role and tier. To \
         give a task to one member by name instead: --to <name> [--role <role>]. To wait on prerequisite tasks \
         before starting: --needs <T-1,T-2>. To continue a tightly related follow-up in the same worker's \
         archived session: --after <T-n> (start fresh after ~3 rounds or when switching areas). Write each brief for a member with no memory of this conversation: give context, constraints, allowed files, and what to return; for facts it will act on (versions, commits, state), note what you read or ran — if unchecked, ask it to verify first. (In a shell, pass `-` with a quoted heredoc or `--file <path>` when text holds backticks or `$`.) {shared_note} To assign a backlog or waiting task manually: cf4 task \
         assign <T-n> <name>{uses}{leads}\n"
    )
}

/// The tiered roles a coordinator's team holds, in the team's order, as `--tier ... --role` takes them.
/// Excludes `designer` because an image designer has no tier and uses its own tier-less command (`ARCH-20`).
fn roles_asked(held: &[MemberRole]) -> String {
    let words: Vec<&str> = MemberRole::TAKING
        .iter()
        .filter(|role| **role != MemberRole::Designer && held.contains(role))
        .map(|role| role.word())
        .collect();
    if words.is_empty() {
        "worker".to_owned()
    } else {
        words.join("|")
    }
}

/// When to ask for each role the team holds (ConsensFlow 3's `chief.md` `work` lines, in
/// ConsensFlow 4's words), a line each under the coordinator's line on giving work out.
fn role_uses(held: &[MemberRole]) -> String {
    let uses: Vec<String> = MemberRole::TAKING
        .iter()
        .filter(|role| held.contains(role))
        .map(|role| format!("\n  - {}: {}", role.word(), role_use(*role)))
        .collect();
    if uses.is_empty() {
        return "\n  - Your team has no member that takes tasks yet: the person adds them in Project settings."
            .to_owned();
    }
    format!("\n  The roles your team holds, and when to ask for each:{}", uses.concat())
}

fn role_use(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Worker => "work that can be done on its own (a fix, a feature, a document, a script), and whatever changes or runs the project that no other role here takes; it comes back with its evidence.",
        MemberRole::Frontend => "how a screen looks, feels and moves is the frontend designer's call. Its brief gives the purpose (who uses the screen, what they must be able to do, what exists already), never the look. Never give it and another member the same files at once. It can also go over a screen another member built.",
        MemberRole::Architect => "work big enough to need a design first (a new module, a new API, a change of structure) goes to the architect: design documents, contracts and the code's frame, which stay, and the builders' briefs point to them. Not every task needs one. It also reviews a change against its design.",
        MemberRole::Researcher => "a question of fact you need answered before you plan or decide (how the code does something today, what a library or another product does, every place something is used), when it takes more than a few lookups. Its findings come back with where each was found.",
        MemberRole::Advisor => "a decision with more than one defensible answer that costs much if it is wrong (a choice between approaches, a plan before its tasks go out, a fault two tries have not fixed): it sets out the options, what each costs and buys, and the one it recommends; you decide.",
        MemberRole::Reviewer => "finished work your own check cannot cover, reviewed by a member that did not write it, before you accept it: say where the work is. Nothing is reviewed unless you ask. A second review checks the fixes: give it the earlier findings by number. Reopen for blockers only (wrong result, lost data, break in normal use); accept minor nits or gather them into one later task. If two reviews of the same work both find blockers, stop sending it back as-is: simplify, split, start fresh with a checked handoff, or ask the person.",
        MemberRole::Tester => "a change that can be run, where the evidence of the member who did it does not decide it (a change a person sees or uses, a platform it was not run on, a fault nobody has reproduced): each check comes back with its command and what it printed.",
        MemberRole::Integrator => "accepted work brought together in the project's folder and the project's checks run, changing no behaviour; a choice about what the product does comes back to you as a question with both sides. It publishes or deploys only where its brief says so.",
        MemberRole::Designer => "an image, drawn by Codex's image tool to a precise drawing order: the subject and composition, the style, the exact colours and size, transparency where needed, each reference file by its path and what it is for, and the path to save it to. It draws exactly that, and neither researches nor chooses. Its task has no tier: cf4 task new \"<title>\" --brief \"<the drawing order>\" --role designer. A member that needs images asks you with a drawing order for each.",
        MemberRole::Chief | MemberRole::Lead | MemberRole::Counsel => "",
    }
}

/// What the Chief is told of "do with your own hands" at the very top of its brief (`A2-06`).
fn own_hands_brief(role: MemberRole, on: bool) -> String {
    if !role.has_own_hands() {
        return "OPERATING RULE — Leads plan and delegate: you MUST NOT edit project files, write \
            code, commit, push, release, or deploy directly, and MUST NOT delegate project work to \
            your harness's own sub-agents. Delegate every project change as a task on this \
            ConsensFlow board (cf4 task new / task_new). Reading files and running verification \
            checks remains your duty."
            .to_owned();
    }
    let live_override = " This setting can be toggled live during the session: a later board \
        notice announcing that the person turned \"do with your own hands\" on or off immediately \
        supersedes this initial rule.";
    if on {
        format!(
            "OPERATING RULE — Do with your own hands is on: do the work yourself in this project \
             folder. Give a task to a team member on this board only when the person asks you \
             to.{live_override}"
        )
    } else {
        format!(
            "OPERATING RULE — Do with your own hands is off: you MUST NOT edit project files, write \
             code, commit, push, release, or deploy directly, and MUST NOT delegate project work to \
             your harness's own sub-agents unless the person explicitly asks you to. Every change to \
             the project MUST be delegated as a task on this ConsensFlow board (cf4 task new / \
             task_new). Reading files and running tests or checks to verify a team member's result \
             remains your duty.{live_override}"
        )
    }
}

/// Written to the Chief when the person turns "do with your own hands" on or off (`ARCH-20`, `A2-06`).
pub fn own_hands_note(_role: MemberRole, on: bool) -> String {
    if on {
        "The person turned \"do with your own hands\" on: from now on, do the work yourself \
         in this project folder. Give a task to a team member on this board only when the \
         person asks you to."
            .to_owned()
    } else {
        "The person turned \"do with your own hands\" off: from now on, you MUST NOT edit project \
         files directly or delegate project work to your harness's own sub-agents unless the \
         person explicitly asks you to. Delegate every project change as a task on this \
         ConsensFlow board (cf4 task new / task_new); reading files and running verification \
         checks remains your duty."
            .to_owned()
    }
}

pub fn task_body(task: &str, title: &str, brief: &str) -> String {
    if brief.trim().is_empty() {
        format!("{task}: {title}")
    } else {
        format!("{task}: {title}\n\n{brief}")
    }
}

pub fn result_body(task: &str, result: &str) -> String {
    format!("{task} is done: {result}")
}

/// A lead's feature, finished by its lead: its one result, for the Chief (or, with no Chief,
/// the person: `for_person`) to check as it sees fit. The lead has gone on to its next.
pub fn feature_result_body(task: &str, lead: &str, result: &str, for_person: bool) -> String {
    if for_person {
        return format!(
            "{task} is finished by its lead, {lead}: {result}\n\nThis is the feature's one result; \
             {lead} is free for its next feature. What you check of it is yours to decide. To record \
             what you verified, run: cf4 task check {task} \"<what you verified>\". To send a defect \
             back, run: cf4 task rework {task} \"<the defect>\". It goes to {lead}, beside whatever \
             it is doing now."
        );
    }
    format!(
        "{task} is finished by its lead, {lead}: {result}\n\nThis is the feature's one result; \
         {lead} is free for its next feature. What you check of it, and when, is yours to decide. \
         When you have verified it yourself, record what you verified: cf4 task check {task} \
         \"<what you verified yourself, and how>\". The board shows it checked, and tells the \
         person. If you find a defect, send it back: cf4 task rework {task} \"<the defect, and how \
         to see it>\". It goes to {lead}, beside whatever it is doing now."
    )
}

/// A lead's feature checked by the Chief: what it verified, in its own words, for the person.
pub fn checked_body(task: &str, lead: &str, what: &str) -> String {
    format!("{task}, finished by {lead}, is checked. What I verified myself: {what}")
}

/// A lead's finished feature, sent back with a defect. Whatever feature it holds now stays
/// in its hand (`in_hand`). Respects `own_hands` so `own_hands == false` never contradicts the
/// delegation rule (`A2-06`).
pub fn feature_rework_body(task: &str, by: &str, defect: &str, in_hand: Option<&str>) -> String {
    let mut text = format!(
        "{task}, which you finished, was sent back by {by}: {defect}\n\nDelegate the defect fix to a team member on this board, check it \
         yourself, and finish it again: cf4 task finish {task} \"<what changed, and what you checked>\". \
         To ask about it: cf4 ask {task} \"<your question>\"."
    );
    if let Some(in_hand) = in_hand {
        text.push_str(&format!(
            " {in_hand} stays in your hand as it is: go on with it as well, and finish it as its \
             own, naming it."
        ));
    }
    text
}

/// A lead whose turn ended with features open (`features`) and nothing under them, asked once
/// whether they are finished. `to`: who the result goes to.
pub fn finished_yet_body(features: &[String], to: &str) -> String {
    let (named, them, finish) = match features {
        [one] => (
            one.clone(),
            "it",
            format!(
                "cf4 task finish {one} \"<what was asked, what changed, what you checked and how, and any known gap>\""
            ),
        ),
        _ => (
            and_list(features),
            "each",
            "cf4 task finish <T-n> \"<what was asked, what changed, what you checked and how, and any known gap>\""
                .to_owned(),
        ),
    };
    format!(
        "Your turn ended with {named} open, and no task you gave is out. Is {them} finished? If so, \
         finish {them}: {finish}. Only that brings the result to {to}. If there is more to do, go on \
         with it."
    )
}

/// Sent once to the Chief (or person when there is no Chief) when a Lead stays silent after
/// its `finished_yet_body` nudge (`ARCH-21`).
pub fn lead_silent_escalation_body(lead: &str, features: &[String], for_person: bool) -> String {
    let named = and_list(features);
    let follow = if for_person {
        format!("Write to it with: cf4 say {lead} \"<what to do>\", or inspect its terminal with: cf4 screen {lead}.")
    } else {
        format!("Write to it with: cf4 say {lead} \"<what to do>\".")
    };
    format!(
        "Lead {lead} ended its turn again with {named} open and no delegated tasks running, after one reminder \
         to finish. {follow}"
    )
}

/// Durable attention alert sent to the person when a coordinator (Chief or Lead) hits a
/// standing harness error or quota/credit refusal (`ARCH-21`).
pub fn coordinator_attention_body(role: MemberRole, name: &str, why: &str, said: Option<&str>) -> String {
    let who = role_subject(role, name);
    let head = format!("Coordinator needs attention: {who} cannot continue ({why}).");
    let tail = format!(
        "Look at its terminal with: cf4 screen {name}, or switch its model/harness with: cf4 team switch {name} \
         --harness <harness> --model <model>."
    );
    match said.map(str::trim).filter(|s| !s.is_empty()) {
        Some(said) => format!("{head}\nWhat its harness said:\n{}\n{tail}", quoted(said)),
        None => format!("{head} {tail}"),
    }
}

/// One-time notice sent to the person when Claude Code reports via OSC 7501 that it is blocked
/// waiting for folder trust in the project directory (`TEAM-35`). ConsensFlow never scrapes
/// terminal screens or writes into `~/.claude`.
pub fn folder_trust_body(role: MemberRole, name: &str, dir: &str, task: Option<&str>) -> String {
    let who = role_subject(role, name);
    let screen = match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 screen {name} {task}"),
        _ => format!("cf4 screen {name}"),
    };
    format!(
        "{who} (Claude Code) is waiting for one-time folder trust for {dir}. Open its terminal \
         ({screen}) and trust this folder once so it can continue (ConsensFlow does not write to \
         ~/.claude or scrape terminal screens)."
    )
}

/// `a`, `a and b`, `a, b and c`.
pub fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The answer to a question a member asked of a task that was then moved to its backup, as the
/// backup reads it.
pub fn moved_question_answer(question: &str, asker: &str, task: &str, asked: &str, answer: &str) -> String {
    format!(
        "The answer to {question}, which @{asker} asked of {task} before it was moved to you (\"{asked}\"): {answer}"
    )
}

pub fn rework_body(task: &str, note: &str) -> String {
    format!("{task} needs more work: {note}")
}

/// What a worker is told of the task it holds when its harness was started again in the
/// middle of it: the task as it was given, what it was told to change since (`sent_back`),
/// and, when it has reported the work, what it reported.
pub fn standing_task(task: &str, title: &str, brief: &str, sent_back: &[&str], reported: Option<&str>) -> String {
    let mut text = format!(
        "You hold {task}: {title}. Your harness was started again, so this is the task as it \
         stands."
    );
    if !brief.trim().is_empty() {
        text.push_str("\n\n");
        text.push_str(brief);
    }
    if !sent_back.is_empty() {
        text.push_str("\n\nSince it was given to you, you were told:");
        for note in sent_back {
            text.push_str("\n- ");
            text.push_str(note);
        }
    }
    match reported {
        Some(result) => text.push_str(&format!(
            "\n\nYou reported it done: {result}\nIt has not been accepted yet. What you did is \
             in this folder. Do the work again only if a message here asks for it."
        )),
        None => text.push_str(
            "\n\nGo on with it in this folder; what you had done is still here. When the work \
             is done, run: cf4 task finish \"<result>\". If you are blocked, \
             run: cf4 ask \"<your question>\".",
        ),
    }
    text
}

/// What a worker that was not reached has not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// Its task, given to it and never read.
    Given,
    /// Its task, reported done and sent back with what to change.
    SentBack,
    /// Something written to it while it was in the middle of its task.
    Later,
}

/// Whose trouble a notice is about, and who reads it.
pub struct TroubleWith<'a> {
    pub task: &'a str,
    pub worker: &'a str,
    /// Actual role of the member (`ARCH-20`), so leads/reviewers/designers are never mislabelled "Worker".
    pub role: MemberRole,
    /// What of the task its worker has not read.
    pub unread: Unread,
    /// The person reads this; else the Chief does.
    pub for_the_person: bool,
    /// The task was reported done before, in an earlier round, and sent back: what is said
    /// of its reports is said of the round under way.
    pub reported_before: bool,
}

/// Capitalized subject phrase for a member in board notices (`ARCH-20`):
/// e.g. `"The Chief (chief)"`, `"Lead lead1"`, `"Worker w1"`, `"Reviewer r1"`, `"Frontend designer fe1"`.
fn role_subject(role: MemberRole, name: &str) -> String {
    match role {
        MemberRole::Chief => format!("The Chief ({name})"),
        other => format!("{} {name}", capitalised(other.name())),
    }
}

/// Lowercase role phrase for mid-sentence references: `"the Chief (chief)"`, `"lead lead1"`, `"worker w1"`.
fn role_object(role: MemberRole, name: &str) -> String {
    match role {
        MemberRole::Chief => format!("the Chief ({name})"),
        other => format!("{} {name}", other.name()),
    }
}

/// How to address a member with `cf4 say`: includes `--task <T-n>` for taking members (`ARCH-19`).
fn say_to_cmd(member: &str, role: MemberRole, task: Option<&str>) -> String {
    match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 say {member} --task {task} \"<what to do>\""),
        _ => format!("cf4 say {member} \"<what to do>\""),
    }
}

/// What the reader of a note of a member's harness may do about it: the person looks at its
/// terminal; the Chief cannot, and asks the person, or writes to the member once it is over.
fn look_at(worker: &str, role: MemberRole, task: &str, with: &TroubleWith<'_>) -> String {
    if with.for_the_person {
        if role.takes_tasks() {
            format!("Look at its terminal: cf4 screen {worker} {task}.")
        } else {
            format!("Look at its terminal: cf4 screen {worker}.")
        }
    } else {
        "What its terminal shows is the person's to look at: cf4 say person \"<what you want of them>\".".to_owned()
    }
}

/// What is missing of a task that is still open: a task that was reported and sent back has
/// a result already, and what is missing is one since.
fn reported(with: &TroubleWith<'_>) -> &'static str {
    if with.reported_before {
        "no new result has been reported since it was sent back"
    } else {
        "nothing was reported for it"
    }
}

/// What whoever decides on a task is told when its holder is not getting on. Each command
/// named is one the reader may run: the Chief cannot look at a terminal or start a member.
/// What is offered is what would help: a line to a member whose terminal is stuck is not
/// told to it, and is not offered.
pub fn trouble_body(with: &TroubleWith<'_>, trouble: &crate::board::Trouble<'_>) -> String {
    use crate::board::Trouble;
    let TroubleWith { task, worker, role, .. } = *with;
    let subj = role_subject(role, worker);
    let obj = role_object(role, worker);
    let say_cmd = say_to_cmd(worker, role, Some(task));
    match trouble {
        Trouble::Silent { said_then, said_after, first_line } => {
            let head = format!(
                "{subj} ended its turn on {task} without reporting a result or \
                 asking a question, after one reminder."
            );
            let tail = format!(
                "{task} is still open: only its assignee's own report marks it done. \
                 Write to it with: {say_cmd}."
            );
            // The same words twice are said once.
            let said_after = said_after.filter(|after| Some(*after) != *said_then);
            let not_ours = "(not a report, and not the board's words)";
            // The whole of what it said, or its first line where that is as much as its
            // harness hands over: said as it is, and a line is not passed off as the whole.
            let (then_is, after_alone_is, after_is) = if *first_line {
                (
                    format!(
                        "The first line of what it said as its turn ended, which is as much \
                         as its harness hands over {not_ours}:"
                    ),
                    format!(
                        "The first line of what it said after its reminder, which is as \
                         much as its harness hands over {not_ours}:"
                    ),
                    "After its reminder, the first line:".to_owned(),
                )
            } else {
                (
                    format!(
                        "What it said as its turn ended, in its own words as its harness \
                         gave them {not_ours}:"
                    ),
                    format!(
                        "What it said after its reminder, in its own words as its harness \
                         gave them {not_ours}:"
                    ),
                    "After its reminder it said:".to_owned(),
                )
            };
            match (said_then, said_after) {
                (None, None) => format!("{head} {tail}"),
                (Some(then), None) => format!("{head}\n{then_is}\n{}\n{tail}", quoted(then)),
                (None, Some(after)) => {
                    format!("{head}\n{after_alone_is}\n{}\n{tail}", quoted(after))
                }
                (Some(then), Some(after)) => {
                    format!("{head}\n{then_is}\n{}\n{after_is}\n{}\n{tail}", quoted(then), quoted(after))
                }
            }
        }
        Trouble::NotReached { why, gave_up } => {
            // Of a member the person stopped, what the board saw is that: said of the person
            // to the Chief, and to the person as their own doing.
            let stopped = *gave_up == crate::delivery::GaveUp::Stopped;
            let why = match (stopped, with.for_the_person) {
                (true, true) => "you stopped it",
                (true, false) => "the person stopped it",
                (false, _) => why,
            };
            let what = match with.unread {
                Unread::Given => format!("{task} has not reached {obj}: {why}."),
                Unread::SentBack => format!("{task}, sent back to {obj}, has not reached it: {why}."),
                Unread::Later => format!(
                    "{subj}, in the middle of {task}, has not read what was last \
                     written to it: {why}."
                ),
            };
            let gave_up_how = if stopped {
                "The board starts no team member that was stopped."
            } else {
                "The board has stopped trying by itself."
            };
            // Its task's own terminal: a taking member has one for each task it holds.
            let terminal = if role.takes_tasks() { format!("{worker} {task}") } else { worker.to_owned() };
            let next = what_would_help(worker, role, Some(task), &terminal, *gave_up, with.for_the_person);
            format!("{what} {gave_up_how} {next}")
        }
        Trouble::HarnessError { said } => {
            let head = format!(
                "{subj}'s harness reported an error while it held {task}. This is \
                 the harness's own error, not a question that waits for an answer."
            );
            let (look, reported) = (look_at(worker, role, task, with), reported(with));
            let tail = format!(
                "{task} is still open: {reported}. {look} Once the error is over, a \
                 line to it starts a turn: {say_cmd}."
            );
            match said {
                Some(said) if !said.trim().is_empty() => format!(
                    "{head}\nWhat the harness said with it (not a report, and not the \
                     board's words):\n{}\n{tail}",
                    quoted(said)
                ),
                _ => format!("{head} {tail}"),
            }
        }
        Trouble::Refused { why, said } => {
            let (look, reported) = (look_at(worker, role, task, with), reported(with));
            format!(
                "{subj}'s provider refused its turn while it held {task}: {why}.\nWhat \
                 its harness said (not a report, and not the board's words):\n{}\n{task} is still \
                 open: {reported}. {look} Once the limit resets or credit is added, a line to it \
                 starts a turn: {say_cmd}.",
                quoted(said)
            )
        }
        Trouble::TerminalEnded => {
            // A line to it gives it something to read, and a member with something to read
            // is started: the Chief's own line does it, and so does the person's.
            let line = format!("A line to it starts it again: {say_cmd}");
            let next = if with.for_the_person {
                format!("{line}; or start it with: cf4 team start {worker}.")
            } else {
                format!("{line}.")
            };
            format!(
                "{subj}'s terminal ended while {task} was under way, and nothing \
                 waits that would start it. {next}"
            )
        }
    }
}

/// What would get a member going that the board has stopped trying to reach, as its reader
/// may do it: a new line is told to a member that was told and did not read; when no turn
/// began, or its harness did not take the message, nothing more is told until the person
/// has had a hand in its terminal; one that could not be started, the person starts.
/// `terminal`: how `cf4 screen` names its terminal (`w1 T-7` for a task's).
fn what_would_help(
    member: &str,
    role: MemberRole,
    task: Option<&str>,
    terminal: &str,
    gave_up: crate::delivery::GaveUp,
    for_the_person: bool,
) -> String {
    use crate::delivery::GaveUp;
    let ask_the_person = "cf4 say person \"<what you want of them>\"";
    let say_cmd = match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 say {member} --task {task} \"<text>\""),
        _ => format!("cf4 say {member} \"<text>\""),
    };
    match (gave_up, for_the_person) {
        (GaveUp::NotRead, true) => format!(
            "A new line to it is told to it once more: {say_cmd}. Its \
             terminal: cf4 screen {terminal}."
        ),
        (GaveUp::NotRead, false) => format!(
            "A new line to it is told to it once more: {say_cmd}. Only the \
             person can look at its terminal: {ask_the_person}."
        ),
        (GaveUp::Stuck, true) => format!(
            "Nothing more is told to it until you have had a hand in its terminal: in the \
             window, type there or press Enter. What it shows: cf4 screen {terminal}."
        ),
        (GaveUp::Stuck, false) => format!(
            "Nothing more is told to it until the person has had a hand in its terminal: \
             {ask_the_person}."
        ),
        (GaveUp::NotStarted | GaveUp::Stopped, true) => {
            format!("Start it with: cf4 team start {member}.")
        }
        (GaveUp::NotStarted | GaveUp::Stopped, false) => {
            format!("Only the person can start it: {ask_the_person}.")
        }
    }
}

/// What whoever was told a member was not reached is told when it reads after all: what was
/// said before is over, and nobody need look into it.
pub fn read_after_all_body(member: &str, role: MemberRole, task: Option<&str>) -> String {
    let who = role_subject(role, member);
    match task {
        Some(task) => format!(
            "{who} has now read what had not got to it: {task} is with it. What was said of \
             it before is over."
        ),
        None => format!("{who} has now read what had not got to it. What was said of it before is over."),
    }
}

/// What is said of a member that holds no work under way and has not read what was written
/// to it: of the Chief to the person, since whatever its workers report waits there; of a
/// lead or worker to whoever leads it.
pub fn unread_body(
    member: &str,
    role: MemberRole,
    why: &str,
    gave_up: crate::delivery::GaveUp,
    for_the_person: bool,
) -> String {
    let who = role_subject(role, member);
    let waits = if role == MemberRole::Chief { " What its workers report waits there until it reads." } else { "" };
    let stopped = gave_up == crate::delivery::GaveUp::Stopped;
    let why = match (stopped, for_the_person) {
        (true, true) => "you stopped it",
        (true, false) => "the person stopped it",
        (false, _) => why,
    };
    let gave_up_how = if stopped {
        "The board starts no team member that was stopped."
    } else {
        "The board has stopped trying by itself."
    };
    format!(
        "{who} has not read what was last written to it: {why}.{waits} {gave_up_how} {}",
        what_would_help(member, role, None, member, gave_up, for_the_person)
    )
}

/// The most characters of what a worker said that are kept and passed on.
pub const SAID_MOST: usize = 1000;

/// What an agent said, as its harness handed it over, made fit to keep and to pass on in a
/// note: with nothing in it that a terminal would act on (colours, titles, any control
/// character but a new line), not longer than [`SAID_MOST`] characters and said to be cut
/// when it was, and `None` when nothing is left.
pub fn said_clean(text: &str) -> Option<String> {
    let mut plain = String::with_capacity(text.len().min(4 * SAID_MOST));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // An escape sequence goes whole: what follows the escape is part of it.
            '\u{1b}' => match chars.next() {
                // A control sequence: up to its final character.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                // A string for the terminal (a title, a link): up to its end.
                Some(']' | 'P' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            // Every character that ends a line ends it here, and is marked as the worker's
            // with the rest: one that was kept as it is would begin a line of the note's
            // own for a reader that breaks lines there.
            '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => plain.push('\n'),
            '\t' => plain.push(' '),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    let plain = plain.trim();
    if plain.is_empty() {
        return None;
    }
    let all = plain.chars().count();
    if all <= SAID_MOST {
        return Some(plain.to_owned());
    }
    let kept: String = plain.chars().take(SAID_MOST).collect();
    let kept = kept.trim_end();
    // A text that came in already cut ends in "…" (a harness's report keeps so much of
    // its line and no more): how long it was is not known, and no number is made up.
    if plain.ends_with('…') {
        return Some(format!("{}\n… (cut)", kept.trim_end_matches('…').trim_end()));
    }
    Some(format!("{kept}\n… (cut: {all} characters in all)"))
}

/// Words that are somebody's, set apart from the note they are in: each line marked, so
/// that none of them stands as a line of the note's own.
fn quoted(said: &str) -> String {
    said.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

pub fn nudge_body(task: &str) -> String {
    format!(
        "Your turn ended and {task} is not finished. Reading it was not the work: do it now, in \
         this folder. When the work is done, run: cf4 task finish \"<result>\". \
         If you are blocked, run: cf4 ask \"<your question>\"."
    )
}

/// Written to a worker whose terminal is started again in the middle of its task with
/// nothing to read: a new terminal that is told nothing would sit there. The task as it
/// stands is told with the first read (`standing_task`).
pub fn started_again_body(task: &str) -> String {
    format!(
        "Your terminal was started again while {task} was under way. Go on with it now. When \
         the work is done, run: cf4 task finish \"<result>\". If you are \
         blocked, run: cf4 ask \"<your question>\"."
    )
}

/// Told to an agent with its first read in a terminal that was started while commands its
/// earlier terminal had left were still running, and were asked to end and are gone (`ended`
/// names each by its program's name and number). As in ConsensFlow 3, where a terminal is
/// closed with what it started: the work goes on in the conversation, and a command is run
/// again. Whether a command finished its work before it went is not known here, so the agent
/// is asked to look.
pub fn ended_at_start_body(ended: &str) -> String {
    format!(
        "Your earlier terminal was gone while commands it had started were still running. \
         They were asked to end before this terminal started, and are gone: {ended}. Look at what \
         they had finished, and run again what you still need."
    )
}

/// Said to an agent under a note the person wrote to it (CLI default).
pub const FROM_THE_PERSON: &str = "The person you work for wrote this to you. Do what it asks \
of you now. To tell the person something, run: cf4 say person \"<text>\".";

/// Channel-aware footer under a note the person wrote (`ARCH-18`).
pub fn from_the_person(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => FROM_THE_PERSON,
        Channel::Mcp => {
            "The person you work for wrote this to you. Do what it asks of you now. To tell the \
             person something, call `say` with `to: \"person\"`."
        }
    }
}

/// What an agent can do about a message it has just read, when there is something to do (CLI default).
pub fn guidance(kind: MessageKind, task: Option<&str>, message: &str, from_lead: bool) -> Option<String> {
    guidance_for(Channel::Cli, kind, task, message, from_lead)
}

/// Channel-aware action guidance (`ARCH-18`): recommends MCP tool calls on `Channel::Mcp`
/// and `cf4` commands on `Channel::Cli`.
pub fn guidance_for(
    channel: Channel,
    kind: MessageKind,
    task: Option<&str>,
    message: &str,
    from_lead: bool,
) -> Option<String> {
    match (channel, kind, task) {
        (Channel::Cli, MessageKind::Task, Some(task)) => Some(format!(
            "This is yours to do now: reading it is not the work. Work in this folder, the \
             project's own. When the work is done, run: cf4 task finish {task} \"<result>\". \
             If you are blocked, run: cf4 ask \"<your question>\"."
        )),
        (Channel::Mcp, MessageKind::Task, Some(task)) => Some(format!(
            "This is yours to do now: reading it is not the work. Work in this folder, the \
             project's own. When the work is done, call `task_finish` (for {task}). \
             If you are blocked, call `ask`."
        )),
        (Channel::Cli, MessageKind::Result, Some(task)) if from_lead => Some(format!(
            "When you have verified it yourself, record what you verified with: cf4 task check \
             {task} \"<what you verified, and how>\". To send a defect back: cf4 task rework {task} \
             \"<the defect, and how to see it>\"."
        )),
        (Channel::Mcp, MessageKind::Result, Some(task)) if from_lead => Some(format!(
            "When you have verified it yourself, record what you verified by calling `task_check` \
             with `task_id: \"{task}\"`. To send a defect back, call `task_rework` with `task_id: \"{task}\"`."
        )),
        (Channel::Cli, MessageKind::Result, Some(task)) => Some(format!(
            "Accept it with: cf4 task accept {task}, or send it back with: cf4 task rework \
             {task} \"<what to change>\"."
        )),
        (Channel::Mcp, MessageKind::Result, Some(task)) => Some(format!(
            "Accept it by calling `task_accept` with `task_id: \"{task}\"`, or send it back with `task_rework`."
        )),
        (Channel::Cli, MessageKind::Question, _) => {
            Some(format!("Answer with: cf4 answer {message} \"<your answer>\"."))
        }
        (Channel::Mcp, MessageKind::Question, _) => {
            Some(format!("Answer by calling `answer` with `message_id: \"{message}\"`."))
        }
        _ => None,
    }
}

/// What ended a terminal in the middle of its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutBy {
    /// ConsensFlow's host ended (stopped, or killed).
    Host,
    /// The Switch itself, done now.
    Switch,
    /// The person: Stop, or Close of the project.
    Person,
}

impl CutBy {
    /// As the store keeps it.
    pub fn code(self) -> i64 {
        match self {
            Self::Host => 0,
            Self::Switch => 1,
            Self::Person => 2,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Switch,
            2 => Self::Person,
            _ => Self::Host,
        }
    }
}

/// A turn that was under way when the conversation was ended.
pub struct CutTurn<'a> {
    /// When it began ("2026-12-02 11:15 UTC"), where that is known.
    pub began: Option<&'a str>,
    /// What ended its terminal in the middle of it.
    pub by: CutBy,
    /// The brief it was working on, read in that turn: its label, whose it is, its first line.
    /// It is brought again after the hand-over.
    pub brief: Option<(&'a str, &'a str, &'a str)>,
}

/// What the board hands a Chief, lead, or Counsel after a Switch or backup failover.
pub struct Handover<'a> {
    pub role: MemberRole,
    pub name: &'a str,
    /// What it ran on, and what it runs on now: "Pi · openai/gpt-5.6-luna · low".
    pub from: &'a str,
    pub to: &'a str,
    /// Short clause describing a backup switch or failover; `None` for a plain Switch by the person.
    pub cause: Option<&'a str>,
    /// A turn of the earlier conversation was under way when it was ended.
    pub cut: Option<CutTurn<'a>>,
    /// The person's last message to it on the board, its first line, and whether it wrote
    /// back to the person after it.
    pub last_words: Option<(&'a str, bool)>,
    /// What is open on the board for it, a line each.
    pub open: &'a [String],
}

/// The hand-over: the first message of a Chief's or a lead's new conversation after a Switch,
/// written from the board alone (ConsensFlow 3's, `handoff.rs`), so that it is written even
/// when the earlier harness cannot be read.
pub fn handover_body(h: &Handover<'_>) -> String {
    let (who, whose, earlier) = match h.role {
        MemberRole::Chief => ("the Chief".to_owned(), "this project's Chief".to_owned(), "the earlier Chief"),
        MemberRole::Counsel => (format!("Counsel @{}", h.name), format!("Counsel @{}", h.name), "the earlier Counsel"),
        _ => (format!("lead @{}", h.name), format!("lead @{}", h.name), "the earlier lead"),
    };
    let action = match h.cause {
        Some(why) => format!("{} was {why}, moving from {} to {}.", capitalised(&whose), h.from, h.to),
        None => format!("The person switched {whose} from {} to you, {}.", h.from, h.to),
    };
    let mut out = format!(
        "You are {who} now. {action} You take over the same board, team, and work; your role instructions are loaded as usual.\n\n\
         Before you act, check earlier history with cf4 history (newest first; cf4 history --page 2 for older; cf4 history --find \"words\" to search). It is a record, not new requests: do not redo completed work.\n"
    );
    if let Some(cut) = &h.cut {
        let which = cut.began.map(|began| format!(" (the turn that began {began})")).unwrap_or_default();
        match cut.by {
            CutBy::Host => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when ConsensFlow's host ended, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Person => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when the person stopped or closed it, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Switch => out.push_str(&format!(
                "\n{} was cut off in the middle of a turn{which}: check what it left half done.",
                capitalised(earlier)
            )),
        }
        match cut.brief {
            Some((label, from, first)) => out.push_str(&format!(
                " The brief it was working on still needs your attention: {label} from {from}, \"{first}\". You are brought it again after this."
            )),
            None => out.push_str(" What it was working on is not on the board: read the end of its conversation with cf4 history."),
        }
        out.push('\n');
    }
    if let Some((said, answered)) = h.last_words {
        let not_yet = if answered { "" } else { ", not answered on the board" };
        let principal = if h.role == MemberRole::Lead { "The Chief's" } else { "The person's" };
        out.push_str(&format!("\n{principal} last message to {earlier} on the board{not_yet}: \"{said}\"\n"));
    }
    if h.open.is_empty() {
        out.push_str("\nNothing on the board waits on you.\n");
    } else {
        out.push_str("\nWhat is open on the board now:\n");
        for line in h.open {
            out.push_str(&format!("- {line}\n"));
        }
    }
    let report_to = if h.role == MemberRole::Lead { "the Chief" } else { "the person" };
    out.push_str(&format!("\nThen tell {report_to} that you have taken over and what you see as next."));
    out
}

/// Hand-over message delivered to the inheriting coordinator when the person removes another
/// coordinator (`Chief` or `Lead`) with open work or pending messages (`LEAD-15`).
pub fn coordinator_removal_handover(
    removed_role: MemberRole,
    removed_name: &str,
    features: &[String],
    delegated: &[String],
    messages: &[String],
) -> String {
    let who = role_object(removed_role, removed_name);
    let mut out = format!(
        "The person removed {who} from the team and handed its open work over to you. You now own \
         what is listed below and receive all results, questions and follow-ups for it.\n"
    );
    if !features.is_empty() {
        out.push_str("\nFeatures now assigned to you:\n");
        for line in features {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !delegated.is_empty() {
        out.push_str("\nDelegated tasks now owned by you:\n");
        for line in delegated {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !messages.is_empty() {
        out.push_str("\nPending messages and unanswered questions moved to your inbox:\n");
        for line in messages {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str("\nInspect the board (`cf4 board`) and continue or answer each item in order.");
    out
}

fn capitalised(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::GaveUp;
    use crate::Trouble;

    /// Rendered-prompt matrix verifying every role × (`own_hands`, `has_chief`, `has_leads`,
    /// `has_designer`) has zero unfilled placeholders, zero false concurrency claims, zero
    /// `"in one line"` constraints, and exact role/team accuracy (`ARCH-20`, `ARCH-22`).
    #[test]
    fn prompt_matrix_renders_cleanly_for_every_role_and_configuration() {
        let team_shapes: &[(&str, &[MemberRole])] = &[
            ("empty", &[]),
            ("chief_only", &[MemberRole::Chief]),
            ("lead_only", &[MemberRole::Lead]),
            ("chief_and_lead", &[MemberRole::Chief, MemberRole::Lead]),
            (
                "full_team_with_designer",
                &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Reviewer, MemberRole::Designer],
            ),
        ];
        let all_roles = std::iter::once(MemberRole::Chief)
            .chain(std::iter::once(MemberRole::Lead))
            .chain(std::iter::once(MemberRole::Counsel))
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            for own_hands in [false, true] {
                for &(shape, held) in team_shapes {
                    let handle = match role {
                        MemberRole::Chief => "chief",
                        MemberRole::Lead => "lead1",
                        other => other.word(),
                    };
                    let rendered = role_brief(handle, role, own_hands, held);
                    assert!(!rendered.is_empty(), "{role:?} / {own_hands} / {shape}");
                    assert!(rendered.contains(&format!("@{handle}")), "{role:?} missing handle @{handle}:\n{rendered}");
                    for bad in ["{", "}", "in one line", "one task at a time", "cf4 say you", "cf4 role brief"] {
                        assert!(
                            !rendered.contains(bad),
                            "{role:?} (own_hands={own_hands}, {shape}) contained forbidden {bad:?}:\n{rendered}"
                        );
                    }
                    if role.coordinates() && !own_hands {
                        assert!(
                            !rendered.contains("yourself or with"),
                            "{role:?} (own_hands=false) must never say 'yourself or with':\n{rendered}"
                        );
                        let rule_pos = rendered.find("OPERATING RULE").expect("missing top OPERATING RULE");
                        let bullet_pos = rendered.find("\n- When you are told").expect("missing first bullet");
                        assert!(rule_pos < bullet_pos, "OPERATING RULE must appear above bullets:\n{rendered}");
                        assert!(rendered.contains("No worktrees, branches, or merges"), "{rendered}");
                    }
                    // Designer must NEVER appear inside `--tier ... --role <...>`!
                    if let Some(after) = rendered.split("--role <").nth(1) {
                        if let Some(inside) = after.split('>').next() {
                            assert!(
                                !inside.contains("designer"),
                                "designer leaked into --tier --role list for {role:?} ({shape}): {inside}"
                            );
                        }
                    }
                    // Reviewers must have numbered-findings instruction.
                    if role == MemberRole::Reviewer {
                        assert!(rendered.contains("numbered"), "reviewer missing numbered findings: {rendered}");
                    }
                    // Coordinators always have history, task show, task cancel, and role commands.
                    if role.coordinates() {
                        for cmd in ["cf4 history", "cf4 task show", "cf4 task cancel", "cf4 role"] {
                            assert!(rendered.contains(cmd), "{role:?} missing {cmd}:\n{rendered}");
                        }
                        let has_leads = held.contains(&MemberRole::Lead);
                        if role == MemberRole::Chief {
                            assert_eq!(rendered.contains("cf4 task check"), has_leads, "chief lead_check ({shape})");
                        }
                        if role == MemberRole::Lead {
                            let has_chief = held.contains(&MemberRole::Chief);
                            if has_chief {
                                assert!(rendered.contains("goes to the Chief"), "lead with chief ({shape})");
                            } else {
                                assert!(rendered.contains("goes to the person"), "lead without chief ({shape})");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn channel_aware_guidance_and_pointers_match_cli_vs_mcp() {
        assert_eq!(pointer(false), POINTER);
        assert_eq!(pointer(true), POINTER_MCP);
        assert!(is_pointer(POINTER) && is_pointer(POINTER_MCP) && !is_pointer("hello"));

        let cli_task = guidance_for(Channel::Cli, MessageKind::Task, Some("T-1"), "m-1", false).unwrap();
        assert!(cli_task.contains("cf4 task finish") && cli_task.contains("cf4 ask"), "{cli_task}");
        let mcp_task = guidance_for(Channel::Mcp, MessageKind::Task, Some("T-1"), "m-1", false).unwrap();
        assert!(
            mcp_task.contains("`task_finish`") && mcp_task.contains("`ask`") && !mcp_task.contains("cf4 "),
            "{mcp_task}"
        );

        let mcp_result = guidance_for(Channel::Mcp, MessageKind::Result, Some("T-2"), "m-2", false).unwrap();
        assert!(mcp_result.contains("`task_accept`") && mcp_result.contains("`task_rework`"), "{mcp_result}");
        let mcp_lead_result = guidance_for(Channel::Mcp, MessageKind::Result, Some("T-2"), "m-2", true).unwrap();
        assert!(
            mcp_lead_result.contains("`task_check`") && mcp_lead_result.contains("`task_rework`"),
            "{mcp_lead_result}"
        );

        assert!(from_the_person(Channel::Cli).contains("cf4 say person"));
        assert!(from_the_person(Channel::Mcp).contains("`say`") && !from_the_person(Channel::Mcp).contains("cf4 "));
    }

    #[test]
    fn role_labels_and_own_hands_note_are_accurate() {
        let chief_note = own_hands_note(MemberRole::Chief, true);
        assert!(!chief_note.contains("feature open"), "{chief_note}");

        let rework = feature_rework_body("T-1", "chief", "bug", None);
        assert!(!rework.contains("yourself or with") && rework.contains("Delegate"), "{rework}");
        let rework_beside = feature_rework_body("T-1", "chief", "bug", Some("T-2"));
        assert!(rework_beside.contains("Delegate") && rework_beside.contains("T-2"), "{rework_beside}");

        let unread = unread_body("lead1", MemberRole::Lead, "stopped", GaveUp::Stopped, true);
        assert!(unread.starts_with("Lead lead1 has not read") && !unread.contains("Worker lead1"), "{unread}");

        let read_back = read_after_all_body("r1", MemberRole::Reviewer, Some("T-4"));
        assert!(read_back.starts_with("Reviewer r1 has now read"), "{read_back}");

        let trouble = trouble_body(
            &TroubleWith {
                task: "T-3",
                worker: "r1",
                role: MemberRole::Reviewer,
                unread: Unread::Given,
                for_the_person: false,
                reported_before: false,
            },
            &Trouble::HarnessError { said: Some("boom") },
        );
        assert!(trouble.starts_with("Reviewer r1's harness reported"), "{trouble}");
        assert!(trouble.contains("cf4 say r1 --task T-3"), "{trouble}");
        assert!(trouble.contains("cf4 say person"), "{trouble}");
    }

    #[test]
    fn specs_are_given_to_chief_and_leads_only() {
        assert!(receives_project_specs(MemberRole::Chief));
        assert!(receives_project_specs(MemberRole::Lead));
        assert!(!receives_project_specs(MemberRole::Counsel));
        for role in MemberRole::TAKING {
            assert!(!receives_project_specs(role), "{role:?} should not receive project specs");
        }
        let brief = with_project_specs("Role.".to_owned(), cf_proto::SpecVariant::Core, ".specs", "/s/SKILL.md");
        assert!(brief.contains("specmint-core") && brief.contains("/s/SKILL.md") && brief.contains("`.specs`"));
        assert!(brief.contains("Check existing specs before creating a new one"));
    }
}
