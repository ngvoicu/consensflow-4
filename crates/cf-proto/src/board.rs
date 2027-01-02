//! The board on the wire: projects, members, tasks, messages, and the calls made on them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::capabilities::{
    BrowserAction, BrowserActionResult, BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserTarget,
};
use crate::consensus::{ConsensusCallKind, ConsensusRoundSummary, ConsensusRoundView, ConsensusView};
use crate::default_counsel::DefaultCounsel;
use crate::desktop::{DesktopOp, DesktopReply};
use crate::lease::DesktopLeaseSnapshot;
pub use crate::memory::{
    memory_label, parse_memory_label, MemoryAttempt, MemoryBasis, MemoryContribution, MemoryKind, MemoryLimitation,
    MemoryOrigin, MemoryRecordView, MemorySavedAck, MemoryScope, MemorySearchHit, MemoryTopic, MemoryVerdict,
    MemoryWithdrawnAck,
};
use crate::osc7501::Osc7501Record;
use crate::policy::BoardCallEffect;
use crate::routines::{RoutineRunView, RoutineSchedule, RoutineSpec, RoutineView};
use crate::rules::{GlobalRules, GlobalRulesView, RoleRules, RuleSetView};
use crate::specs::{
    NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, NativeSpecView, SpecCriterionInput, SpecExportBundle,
    SpecMilestoneView, SpecsFileView, SpecsTreeView,
};

/// The name a message carries when it comes from, or goes to, the person.
pub const PERSON: &str = "you";
/// The name a message carries when the board itself wrote it.
pub const BOARD: &str = "board";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum MemberRole {
    Chief,
    /// The person's private advisor (`@counsel`) can read project files, board history and screens,
    /// publish and maintain its own project memory, and send approval-gated `say` messages to the
    /// Chief. Project files stay read-only. Counsel neither takes nor coordinates tasks.
    Counsel,
    /// Takes tasks and does them in the project's folder.
    #[default]
    Worker,
    /// A frontend designer: decides and builds how the product's screens look, feel and move.
    Frontend,
    /// Architect / Advisor: researches the request, compares options, and recommends a design with
    /// supporting evidence; keeps research, analysis, and advice read-only by default, may write
    /// design documents, schemas, contracts, and module skeletons when assigned architectural or
    /// system design work (explicit task restrictions always win; Worker or Frontend handle
    /// implementation).
    Architect,
    /// Legacy stored role word retained for read-compatibility with pre-merge SQLite rows,
    /// historical receipts, raw global rules, and authenticated launch contexts. Not selectable
    /// for new assignments; projected onto [`MemberRole::Architect`] at runtime.
    Advisor,
    /// Takes tasks to review work: reads it, tries it, and reports what it found, with the
    /// evidence. Changes nothing in the project's folder.
    Reviewer,
    /// Takes tasks to test: runs the work and reports what passed and what failed. Changes
    /// nothing in the project's folder but the tests it is asked to write.
    Tester,
    /// The image designer uses native image generation to draw the requested image.
    Designer,
    /// The video designer uses native video generation to create the requested video.
    Video,
}

impl MemberRole {
    /// The currently selectable member roles, in canonical display order (`Advisor` is
    /// retired as a selectable input and projected onto `Architect`).
    pub const ALL: [MemberRole; 9] = [
        Self::Chief,
        Self::Counsel,
        Self::Worker,
        Self::Frontend,
        Self::Architect,
        Self::Reviewer,
        Self::Tester,
        Self::Designer,
        Self::Video,
    ];

    /// All known stored role words (including legacy [`MemberRole::Advisor`]) for ledger
    /// decoding, historical receipts, raw global rules, and authenticated launch contexts.
    pub const STORED_ALL: [MemberRole; 10] = [
        Self::Chief,
        Self::Counsel,
        Self::Worker,
        Self::Frontend,
        Self::Architect,
        Self::Advisor,
        Self::Reviewer,
        Self::Tester,
        Self::Designer,
        Self::Video,
    ];

    /// The selectable roles that take tasks from the Chief, in the team's order.
    pub const TAKING: [MemberRole; 7] =
        [Self::Worker, Self::Frontend, Self::Architect, Self::Reviewer, Self::Tester, Self::Designer, Self::Video];

    /// Only the Chief coordinates tasks.
    pub const fn coordinates(self) -> bool {
        matches!(self, Self::Chief)
    }

    /// Only the Chief may use native question tools. Withhold them from task takers and all
    /// Counsels, including the Consensus Coordinator, to keep unattended terminals and rounds moving.
    pub const fn asks_on_board_only(self) -> bool {
        !matches!(self, Self::Chief)
    }

    /// Whether this member is the person's read-only advisor (`@counsel`).
    pub const fn is_counsel(self) -> bool {
        matches!(self, Self::Counsel)
    }

    /// Chief and Counsel have persistent terminals.
    pub const fn outlives_tasks(self) -> bool {
        matches!(self, Self::Chief | Self::Counsel)
    }

    /// Every member that takes tasks has a work tier.
    pub const fn takes_tasks(self) -> bool {
        !self.outlives_tasks()
    }

    /// The role as it is written: `chief`, `counsel`, `worker`, `frontend`, `architect`,
    /// `advisor`, `reviewer`, `tester`, `designer`, `video`.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Chief => "chief",
            Self::Counsel => "counsel",
            Self::Worker => "worker",
            Self::Frontend => "frontend",
            Self::Architect => "architect",
            Self::Advisor => "advisor",
            Self::Reviewer => "reviewer",
            Self::Tester => "tester",
            Self::Designer => "designer",
            Self::Video => "video",
        }
    }

    /// Maximum members per role and tier, or per project for Chief and Counsel.
    pub const fn slot_cap(self) -> usize {
        match self {
            Self::Chief => 1,
            Self::Counsel => 12,
            Self::Worker
            | Self::Frontend
            | Self::Architect
            | Self::Advisor
            | Self::Reviewer
            | Self::Tester
            | Self::Designer
            | Self::Video => 5,
        }
    }

    /// Whether this role may be selected for new team members, task routes, or edits of the person's rules.
    pub const fn is_selectable(self) -> bool {
        !matches!(self, Self::Advisor)
    }

    /// The runtime role projected for pooling, routing, views, and briefs: maps legacy
    /// [`MemberRole::Advisor`] onto [`MemberRole::Architect`], and leaves every other role as-is.
    pub const fn effective(self) -> Self {
        match self {
            Self::Advisor => Self::Architect,
            other => other,
        }
    }

    /// The name used when speaking about the role.
    pub fn name(self) -> &'static str {
        match self {
            Self::Frontend => "frontend designer",
            Self::Designer => "image designer",
            Self::Video => "video designer",
            other => other.word(),
        }
    }

    /// The words of the roles that take tasks, as a list a refusal says: "worker, frontend,
    /// …, designer or video".
    pub fn taking_words() -> String {
        let words: Vec<&str> = Self::TAKING.iter().map(|role| role.word()).collect();
        match words.split_last() {
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        }
    }

    /// The selectable role a word names (the roles in [`MemberRole::ALL`]; excludes legacy
    /// `advisor`).
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.word() == word)
    }

    /// Any known stored role word (all roles in [`MemberRole::STORED_ALL`], including legacy
    /// `advisor`) for ledger decoding, historical receipts, raw global rules, and authenticated
    /// launch contexts.
    pub fn from_stored_word(word: &str) -> Option<Self> {
        Self::STORED_ALL.into_iter().find(|role| role.word() == word)
    }
}

/// A work tier: which members of a role a task is for, the most critical first. The person
/// gives each member that takes tasks its tier; a role and tier holds up to
/// [`MemberRole::slot_cap`] independent members. The Chief names the role and tier of a task,
/// and the board gives it to the first eligible member there, in a stable order, or it waits for
/// one. An allocation, not a rank of models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Tier {
    Critical,
    Complex,
    #[default]
    Standard,
    Light,
}

impl Tier {
    /// The four, the most critical first.
    pub const ALL: [Tier; 4] = [Self::Critical, Self::Complex, Self::Standard, Self::Light];

    pub fn word(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Complex => "complex",
            Self::Standard => "standard",
            Self::Light => "light",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tier| tier.word() == word)
    }

    /// The tiers to try for a task asked for this one, nearest first: itself, then one up (more
    /// critical) before one down, then two up before two down among non-Critical tiers, falling
    /// back to `Critical` only as a last resort when no non-Critical tier holds the role (`A2-02`).
    pub fn nearest_first(self) -> Vec<Tier> {
        let at = self as i32;
        let mut order = vec![self];
        for step in 1..4 {
            for there in [at - step, at + step] {
                if let Some(tier) = usize::try_from(there).ok().and_then(|i| Self::ALL.get(i)) {
                    if *tier != Self::Critical {
                        order.push(*tier);
                    }
                }
            }
        }
        if self != Self::Critical {
            order.push(Self::Critical);
        }
        order
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum TaskState {
    /// Written down, given to nobody.
    Backlog,
    /// Given to a member, which has not read it yet.
    Queued,
    /// Read by its member.
    Working,
    /// Its member asked a question and waits for the answer.
    Waiting,
    /// Given to a worker that holds another task: it waits in line, and goes to the worker,
    /// in the order given, when the one it holds is accepted.
    Lined,
    /// Its member reported the result; not accepted yet.
    Done,
    /// Its result was accepted.
    Finished,
    /// Cancelled before completion by its owner, Chief, or the person (`ARCH-21`).
    Cancelled,
}

/// Filter restricting which tasks [`BoardCall::Show`] returns (`ITCS-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum BoardTaskFilter {
    /// All unfinished tasks (`Backlog | Lined | Queued | Working | Waiting | Done`).
    Active,
    /// Open tasks currently waiting on dispatch, read, answer, or acceptance
    /// (`Backlog | Lined | Queued | Waiting | Done`).
    Waiting,
}

impl BoardTaskFilter {
    pub const ALL: [BoardTaskFilter; 2] = [Self::Active, Self::Waiting];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Waiting => "waiting",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|filter| filter.word() == word)
    }
}

/// How a task's work came out, as whoever finished or decided on it said (`TO-01`): apart from
/// its [`TaskState`], which says where it stands. Never read out of the result's words. A
/// finished task of which nobody said is a success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TaskOutcome {
    /// All that was asked is done.
    #[default]
    Success,
    /// Part of it is done, and the result says what is not.
    Partial,
    /// Something kept it from being done.
    Blocked,
}

impl TaskOutcome {
    pub const ALL: [TaskOutcome; 3] = [Self::Success, Self::Partial, Self::Blocked];

    pub fn word(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Blocked => "blocked",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|outcome| outcome.word() == word)
    }
}

/// A finished prerequisite that did not come out a success, and how it did (`TO-01`): what needs
/// it does not start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OutcomeNeed {
    /// `T-<n>`.
    pub id: String,
    pub outcome: TaskOutcome,
}

/// Why a message on the board was kept and never brought to its member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Withheld {
    /// A Switch's hand-over replaced before it was read, or an exhausted unread dispatch retired on reassignment.
    Replaced,
    /// Declined by the person (either legacy approval gate or a declined Counsel draft).
    Declined,
    /// Draft message from Counsel to the Chief awaiting the person's approval.
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum MessageKind {
    Task,
    Result,
    Question,
    Answer,
    Note,
    Nudge,
    /// The handover that starts a new conversation after a Switch for the Chief or Counsel.
    Handover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HistoryItemKind {
    Prompt,
    Text,
    Thinking,
    Tool,
    Compaction,
    Notice,
}

/// Typed structured metadata for a history item (call-only tool blocks: never outputs/diffs, `#11`, `#37`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryItemMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runs_on: Option<String>,
    /// On the heading of a conversation a fork keeps: the thread it was held in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin_thread: Option<String>,
}

/// One structured item in a member's continuous history stream (`A2-16`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryItemView {
    /// Durable identifier used for cursor pagination (`before`/`earlier`) and stable UI keys.
    pub id: String,
    pub kind: HistoryItemKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub meta: Option<HistoryItemMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectView {
    /// Owner only. One automatic attempt at the next confirmed provider reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_quota_recovery: Option<bool>,
    /// The short name it was added under, by which `cf4 --project` knows it. It stays when
    /// the project is renamed.
    pub slug: String,
    /// The name it is shown by.
    pub name: String,
    pub dir: String,
    /// What the person wrote of it, for themselves. Given to the person only: no member is
    /// told it.
    #[serde(default)]
    pub description: Option<String>,
    /// Its members are not started by the board: the host was started since the project was
    /// last at work, or the person closed it. One Resume brings them back.
    #[serde(default)]
    pub paused: bool,
    /// Count of unread messages for the user plus pending Counsel draft approvals in this
    /// project. Populated for the person only, and omitted when zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub inbox_for_you: Option<u32>,
    /// The person archived it: it is kept whole and closed, and none of its terminals is started
    /// until the person restores it (to closed). Left out of the wire when it is not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub archived: bool,
    /// The person closed it: its routines wait as well, until the person resumes it. One that is
    /// only `paused`, as after a restart of the host, still runs them. Left out of the wire when it
    /// is not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub closed: bool,
    /// The project this is one thread of: every thread of it is a project here, in one folder. Given
    /// to the person only: a member learns no more of another thread than its name, on what came from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace: Option<WorkspaceRef>,
    /// The short name of the thread this one was forked from. Given to the person only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub forked_from: Option<String>,
    /// Threads with the same one share their memory and specs. Given to the person only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub store_id: Option<i64>,
}

/// What the threads of one project are shown under. Which of them share their memory and specs,
/// [`ProjectView::store_id`] says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkspaceRef {
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
}

/// An existing conversation to continue in place for one standing member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct MemberSessionSpec {
    pub member: String,
    pub session_id: String,
}

/// A member to be added: who it is and what it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemberSpec {
    pub name: String,
    pub role: MemberRole,
    pub harness: String,
    pub model: Option<String>,
    /// The effort it runs at, one its model lists; the harness's own when none is named.
    #[serde(default)]
    pub effort: Option<String>,
    /// The read of the harness's models the model was picked from (`BoardReply::Models`): the
    /// pick is checked against it, or against a new read, and refused when neither lists it.
    #[serde(default)]
    pub read: Option<String>,
    /// The person's own arguments for the harness, each as one argument.
    pub args: Vec<String>,
    /// Work tier for a member that takes tasks. Defaults to Standard. Chief and Counsel have none.
    #[serde(default)]
    pub tier: Option<Tier>,
    /// The project's Consensus Coordinator, a Counsel ([`MemberView::is_consensus_coordinator`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub is_consensus_coordinator: bool,
    /// A Counsel that takes part in the Consensus Group ([`MemberView::in_consensus`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub in_consensus: bool,
}

/// One place in a team, by what fills it: the unit a project's team is compared with the person's
/// Default Team by, and changed to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TeamSlot {
    pub role: MemberRole,
    pub tier: Tier,
}

/// Auth/login readiness of a harness on this host, probed without reading credentials (`RM-08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum HarnessReadiness {
    Ready,
    NeedsLogin,
    NeedsLoggedInUser,
    #[default]
    Unknown,
}

/// A harness this host can run a member on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HarnessView {
    /// The short name a member names it by.
    pub id: String,
    /// The human-facing display name (e.g. "Claude Code", "Muse Code", "agy").
    #[serde(default)]
    pub display_name: String,
    /// Whether its program is found where the host looks for programs.
    pub installed: bool,
    /// Whether this harness receives the `cf-board` MCP server at launch.
    #[serde(default)]
    pub supports_mcp: bool,
    /// Whether it draws with an image generation of its own: an Image Designer runs on no other.
    #[serde(default)]
    pub can_generate_images: bool,
    /// Whether this harness supports native video generation for the Video Designer.
    #[serde(default)]
    pub can_generate_videos: bool,
    /// Detected harness CLI version string, when quickly available (`RM-08`).
    #[serde(default)]
    #[ts(optional)]
    pub version: Option<String>,
    /// Content-free login/session readiness (`RM-08`).
    #[serde(default)]
    #[ts(optional)]
    pub readiness: Option<HarnessReadiness>,
    /// Short human-readable readiness detail (never secrets or token values, `RM-08`).
    #[serde(default)]
    #[ts(optional)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemberView {
    pub name: String,
    pub role: MemberRole,
    /// Read-only provenance when the stored role in the ledger differs from the effective projected
    /// `role` (e.g. legacy `advisor` projected onto `architect`). Omitted when equal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stored_role: Option<MemberRole>,
    /// Work tier for a member that takes tasks. Chief and Counsel have none.
    pub tier: Option<Tier>,
    /// The project's Consensus Coordinator: a Counsel that asks the group, compares what came back
    /// and has no vote. At most one in a project, beside its Counsels and not one of them.
    /// Visible to the person and, on the board alone, the Chief. Only the person sees who takes part.
    #[serde(default)]
    pub is_consensus_coordinator: bool,
    /// A Counsel the Coordinator's questions go to. Never the Coordinator itself.
    #[serde(default)]
    pub in_consensus: bool,
    pub harness: String,
    pub model: Option<String>,
    /// The effort it runs at; the harness's own when none.
    #[serde(default)]
    pub effort: Option<String>,
    /// Its model as its harness's list names it, where it was picked from one: what a picker
    /// shows chosen (`model` is what the launch passes: Devin's holds the effort).
    #[serde(default)]
    pub model_name: Option<String>,
    /// The person's own launch arguments for this member, passed to the harness as they are.
    pub args: Vec<String>,
    pub pane_id: Option<String>,
    /// Whether the member's terminal is running now.
    pub running: bool,
    /// What the harness reports. A running terminal that has reported nothing shows a screen
    /// the harness says nothing about, such as a trust question at startup.
    pub status: Option<Osc7501Record>,
    /// Messages this member has not read.
    pub unread: u32,
    /// Why this member is not getting on, when it is not: a message for it that is held
    /// back, a terminal that could not be started, or a terminal that is gone in the middle
    /// of its task with nothing waiting that would start one.
    pub held: Option<String>,
    /// The person stopped it: its terminal is not started until they start it again.
    pub stopped: bool,
    /// What the terminal that runs now was started on (its harness, and its model when it
    /// had one), when the member was changed since: `harness` and `model` are then what its
    /// next terminal is started on, and `status` is this one's.
    #[serde(default)]
    pub started_on: Option<String>,
    /// A Chief or Counsel changed within its harness while its terminal runs: that terminal is
    /// started again on its own conversation, on what the member runs on now, as soon as it
    /// is between turns with nothing being told to it and the person away from it. False
    /// where it goes on as it was started until it is stopped (its conversation is not kept,
    /// or another harness: Switch).
    #[serde(default)]
    pub restarts_at_rest: bool,
    /// A Switch asked for after its turn and not yet done: what it is to run on then
    /// ("pi (openai/gpt-5.6-luna · low)").
    #[serde(default)]
    pub switching_to: Option<String>,
    /// Whether this member's terminal is currently at rest (between turns, settled, no command or
    /// early read in flight, no unsent input or recent typing, and no stop guard blocking it).
    #[serde(default)]
    pub at_rest: bool,
    /// A Switch asked for after the member's turn and not yet executed, with its mode and what it
    /// is waiting on (`SW-02`). Left off the wire when none is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pending_switch: Option<PendingSwitchView>,
    /// Something its reader should know of the terminal that runs now, and that holds
    /// nothing back: its conversation could not be taken up, and it was started on a new
    /// one.
    #[serde(default)]
    pub note: Option<String>,
    /// That its own terminal was launched without what its harness needs to be told its role, its
    /// rules and what changes as it runs, and what the person can do about it. For a member that
    /// takes tasks, each terminal's ([`TerminalView::launch_warning`]). Left off the wire where the
    /// launch lacked nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub launch_warning: Option<String>,
    /// A standing member's own terminal or one per open task, oldest first. Includes running
    /// panes and panes with a retained last screen. The first terminal supplies the member's
    /// `pane_id`, `running`, `status` and `held` fields.
    #[serde(default)]
    pub terminals: Vec<TerminalView>,
    /// Why a member currently has no running terminal; `None` while one runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub off: Option<Off>,
    /// Whether it can be given work now: the host's one decision, which its scheduler routes by
    /// and every view shows (`QM-15`). The same for every reader but its `actions`, and never the
    /// provider's words. A compact view shows it in place of `off` whenever it is not
    /// [`Availability::Available`]; `held` never says it again.
    pub availability: Availability,
    /// Its terminals' board links that have something to say, one entry for each (`BC-12`): a
    /// task's whether or not it has unread messages, a pane now, or is the oldest. `None`, and
    /// left off the wire, when none has; an older host never sends it. For clients that do not
    /// read this, that terminal's `held` leads with the same reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board_links: Option<Vec<BoardLinkView>>,
    /// The technical details of its own limit, for the drawer (`QM-07`): the person's alone, never
    /// an agent's. `None`, and left off the wire, when it has none or the reader is not the
    /// person. A compact view reads `availability` and never needs this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<LimitView>,
}

/// One terminal's board link, as the Board shows it (`BC-12`): what the board knows of that
/// terminal's own connection to the board, and who can do what about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BoardLinkView {
    /// The task whose terminal it is (`T-<n>`); none for a standing member's own.
    pub task: Option<String>,
    pub state: BoardLinkState,
    /// Milliseconds since epoch when it came to this state.
    #[ts(type = "number")]
    pub since_ms: u64,
    /// What is to be done about it, and by whom.
    pub action: BoardLinkAction,
}

/// Where a terminal's board link stands (`BC-12`). `Connecting` and `AwaitingReceipt` hold
/// nobody's attention; the others do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BoardLinkState {
    /// Its board tools have not connected yet, and the time allowed them since its first
    /// message is not over.
    Connecting,
    /// Its board tools are connected, and its first message is not read yet.
    AwaitingReceipt,
    /// The board typed its first message and did not enter it: other input reached that
    /// prompt first. The line may or may not still be there.
    PromptHeld,
    /// Its board tools have not connected in the time allowed since its first message. Not
    /// proof that they failed.
    Unverified,
    /// Its board connection is lost. Its terminal may still run.
    Lost,
    /// The board is starting its terminal again on the same task.
    Restarting,
    /// Its terminal was to be started again, and its end could not be confirmed.
    EndUnconfirmed,
    /// Starting its terminal again failed.
    RestartFailed,
}

/// What is to be done about a terminal's board link, and by whom (`BC-12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BoardLinkAction {
    /// Nothing yet.
    None,
    /// The board starts its terminal again on the same task, once, when nothing is in flight.
    BoardRestartsWhenSafe,
    /// Only the person can help: stop the member, then start it.
    PersonStopThenStart,
    /// Only the person can help: look at its terminal.
    PersonInspect,
}

/// A Switch saved for after the member's turn, with why it is waiting (`SW-02`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PendingSwitchView {
    /// What the member is to run on once the Switch executes ("pi (openai/gpt-5.6-luna · low)").
    pub to: String,
    /// The same, each on its own: the harness, the model as the harness's list names it, and the
    /// effort. An older host leaves them out; no model or effort is the harness's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effort: Option<String>,
    /// Whether the Switch skips writing a hand-over (`Start fresh`).
    pub skip_history: bool,
    /// Why the terminal is not yet at rest, when it is waiting on something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_on: Option<String>,
}

/// What became of starting the member's new terminal after a Switch (`SW-04`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum SwitchStart {
    /// Saved for after the current turn; the Switch has not executed yet.
    Deferred,
    /// Switch committed and wrote a hand-over; the delivery loop will start the new terminal.
    HandoverQueued,
    /// Switch committed and immediately spawned a new terminal pane.
    Spawned,
    /// Switch committed without starting a terminal, for example when the project is paused.
    NotStarted { why: String },
    /// Switch committed and attempted to start a terminal immediately, which failed.
    StartFailed { why: String },
}

/// Why a team member has no running terminal: `None` while one runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Off {
    /// Stopped manually by the person.
    Stopped,
    /// Project is paused; starts on Resume.
    Paused,
    /// Queued/waiting for its first start (not yet spawned/ready).
    Starting,
    /// A member that takes tasks is waiting for work.
    Ready,
    /// Terminal ended or failed to start; `held` explains why.
    Ended,
}

/// A standing member's own terminal or a task's terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TerminalView {
    /// The task it was started for (`T-<n>`); none for a standing member's own.
    pub task: Option<String>,
    pub pane_id: String,
    /// Whether it is running now.
    pub running: bool,
    /// What the harness in it reports.
    pub status: Option<Osc7501Record>,
    /// Why it is not getting on, when it is not: as `MemberView::held` says it of a member.
    pub held: Option<String>,
    /// As [`MemberView::launch_warning`], of this terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub launch_warning: Option<String>,
    /// The harness that runs in it, which its member's change to another leaves as it is until it is
    /// started again: what its keys are for. As [`MemberView::harness`], only the person is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harness: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TaskView {
    /// `T-<n>`.
    pub id: String,
    pub title: String,
    // Left out of `cf4 --json board` (read it with `task show`), and so read as empty when absent.
    #[serde(default)]
    pub brief: String,
    pub state: TaskState,
    pub assignee: Option<String>,
    pub result: Option<String>,
    /// When its state, its worker or its result last changed: for a finished task, when it
    /// was accepted.
    #[ts(type = "number")]
    pub changed_at_ms: u64,
    /// The role and tier it was given by, when the board picked its member: with no member
    /// yet, it waits in that tier's line for the first of them to be free.
    pub routed: Option<RouteView>,
    /// Prerequisite tasks (`T-<n>`) that must finish before this task runs (`ARCH-21`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub needs: Option<Vec<String>>,
    /// Earlier task (`T-<n>`) whose archived worker conversation this task continues (`A2-04`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub continue_from: Option<String>,
    /// Why a `Lined` task has not started yet (busy, stopped, resting or blocked holders, or an
    /// empty slot), so standalone `task_show` / `task_new` match `board_show` accurately without
    /// the full team list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub slot_wait: Option<SlotWait>,
    /// True while the task is `Waiting` and an unread, non-withheld answer about it is already
    /// queued for its assignee: read-only, the task turns `Working` once that answer is read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub answer_queued: bool,
    /// The refused attempt this task carries (`QM-07`): its current assignee's own, held with
    /// it, or else the one it was reassigned away from onto that assignee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refusal: Option<TaskRefusalView>,
    /// Of an unfinished task's `needs`, those cancelled (`T-<n>`): it cannot start while it
    /// needs them, until its needs are edited or it is cancelled (`BCC-04`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub cancelled_needs: Vec<String>,
    /// Who decides on the task (its owner: the Chief's name, or the person's), for `task
    /// show` alone, so its reader is told the next step it may take (`BCC-04`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<String>,
    /// Whether whoever asked for it with `task show` owns it (`BCC-04`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub caller_owns: bool,
    /// How its work came out, once whoever finished or decided on it said (`TO-01`). Absent of a
    /// finished task: a success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outcome: Option<TaskOutcome>,
    /// Of an unfinished task's `needs`, those finished that did not come out a success: it cannot
    /// start while it needs them, until its needs are edited or it is cancelled (`TO-01`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<OutcomeNeed>>", optional)]
    pub outcome_needs: Vec<OutcomeNeed>,
    /// Non-blocking task references (`T-<n>`) this task checks (metadata only; never gates dispatch).
    /// Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub checks: Vec<String>,
    /// Whether this task runs under persisted blind-review isolation (`tasks.blind = 1`).
    /// Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub blind: bool,
}

/// What a member's limit is (`QM-07`): `usage` and `credit` from an attempt of its own that its
/// provider refused, confirmed exhausted; `rate` from its task terminal's live rate-limit error;
/// `model`, `errors` and `legacy` (a hold the board does not recognise) from a board pause after
/// an error that is not a usage or credit exhaustion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum LimitKind {
    Usage,
    Credit,
    Rate,
    Model,
    Errors,
    Legacy,
}

/// Whether a member can be given work now (`QM-15`): the host's one decision, which its scheduler
/// routes by (new work goes only to an `available` member) and every client shows as it is. Where
/// several apply, it is the first of `stopped`, `paused`, `blocked`, `stopping`, `resting`; it is
/// `available` only when none does. The same for every reader but a block's `actions`; it carries
/// no provider text. A live rate limit or an ordinary harness error is its terminal's, not this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Availability {
    /// It may be given new work.
    Available,
    /// The person stopped it: nothing starts it until the person does.
    Stopped,
    /// Its project is closed or archived: nothing of it starts until the project is resumed.
    Paused,
    /// A confirmed usage or credit exhaustion of its own (`kind`) blocks it until an attempt the
    /// person authorized succeeds (`QM-02`, `QM-13`): new work, messages and time never clear it.
    /// The work its refused attempt was on stays with it, held, until it is reassigned.
    Blocked {
        /// [`LimitKind::Usage`] or [`LimitKind::Credit`].
        kind: LimitKind,
        /// Its current incident and retry opportunity, which the person's retry calls name.
        key: RetryKey,
        /// The task its refused attempt was on (`T-<n>`), held with it. None for a standing
        /// seat's own terminal, and once that task was reassigned away: the block stays.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task: Option<String>,
        /// Milliseconds since epoch when the exhaustion was confirmed.
        #[ts(type = "number")]
        since_ms: u64,
        /// Milliseconds since epoch when its one scheduled retry is due: a reliable provider
        /// reset or a time the person chose. None while no retry is scheduled; never made up.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        retry_at_ms: Option<u64>,
        /// An authorized attempt on this incident is under way. Not a recovery: the block stays
        /// until that attempt succeeds.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        retrying: bool,
        /// What this reader may do about it now, as the host allows it. Left out when nothing.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<BlockAction>>", optional)]
        actions: Vec<BlockAction>,
    },
    /// A protected stop, or a transfer of its work, is not settled (`QM-11`, `QM-14`, `TEAM-7`):
    /// nothing starts on it until the old run's end is proven and the transfer is made or given
    /// up. An end that cannot be confirmed waits for the person.
    Stopping {
        /// The task whose run's end it waits for (`T-<n>`); none for a standing seat's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task: Option<String>,
        /// The member that task is being reassigned to, while that transfer waits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        to: Option<String>,
    },
    /// A board pause after an error that is not a usage or credit exhaustion (`kind`: a model
    /// unavailable, repeated harness errors, or a hold the board does not recognise). It ends by
    /// itself at `until_ms`.
    Resting {
        /// [`LimitKind::Model`], [`LimitKind::Errors`] or [`LimitKind::Legacy`].
        kind: LimitKind,
        #[ts(type = "number")]
        until_ms: u64,
    },
}

/// The key of a blocked member's current retry opportunity (`QM-06`, `QM-07`, `QM-11`): its
/// incident, and the version the ledger keeps for that opportunity, which changes whenever it does
/// (an attempt claimed or ended, a schedule set, replaced or cancelled). The person's
/// [`BoardCall::MemberRetry`], [`BoardCall::MemberVerifyAccess`], [`BoardCall::MemberRetrySchedule`] and
/// [`BoardCall::MemberRetryCancel`] carry the key their view showed, and one that is not the
/// current key is refused with nothing done: a stale window cannot cancel or overwrite a newer
/// schedule, nor start another attempt after one failed. A call sent again with its `op_id` is
/// answered by its receipt, never checked anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RetryKey {
    #[ts(type = "number")]
    pub incident: u64,
    #[ts(type = "number")]
    pub version: u64,
}

/// What a reader may do about a member's block (`QM-05`, `QM-06`, `QM-09`, `QM-14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BlockAction {
    /// The person's [`BoardCall::MemberRetry`]: one protected attempt now.
    TryAgain,
    /// The person's [`BoardCall::MemberVerifyAccess`] when there is no task to retry.
    VerifyAccess,
    /// The person's [`BoardCall::MemberRetrySchedule`]: set, or replace, its one scheduled retry.
    ScheduleRetry,
    /// The person's [`BoardCall::MemberRetryCancel`]: its scheduled retry is dropped.
    CancelRetry,
    /// The person's change of what it runs on: [`BoardCall::MemberSwitch`] for a standing seat,
    /// [`BoardCall::MemberChange`] for a member that takes tasks.
    Switch,
    /// Only the person can reassign held work with [`BoardCall::TaskAssign`].
    Reassign,
}

/// The technical details of a member's own limit, for the drawer (`QM-07`): the person's alone,
/// never an agent's. Only on the member whose own attempt was refused, whose task terminal is rate
/// limited now, or that holds a model, repeated-errors or unrecognised pause; never on a sibling.
/// A window words it, and works nothing out from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct LimitView {
    pub kind: LimitKind,
    /// The host's fixed words ("Fable limit reached", "Out of credit"), never the provider's text.
    pub heading: String,
    /// Milliseconds since epoch when this member's own attempt was refused: `usage` and `credit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub at_ms: Option<u64>,
    /// The task whose attempt was refused, or whose terminal is rate limited (`T-<n>`). None for a
    /// standing seat's own terminal, and for a pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<String>,
    /// Milliseconds since epoch when the provider said it resets: only where its record, status
    /// line or usage command stated it reliably. No time is made up for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub provider_reset_ms: Option<u64>,
    /// Milliseconds since epoch when a model, repeated-errors or unrecognised pause ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pause_until_ms: Option<u64>,
}

/// Where a task whose attempt was refused stands (`QM-03`, `QM-14`), as the host recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Coverage {
    /// The task stays with the refused member, not running, until it recovers or the task is
    /// reassigned.
    Held {
        /// A reassignment to this member whose stop was confirmed and that a pause, a Stop or the
        /// host closing kept from being made: nothing moved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        not_moved_to: Option<String>,
    },
    /// Its reassignment to `to` waits for the outgoing terminal's confirmed stop.
    Moving { to: String },
    /// The outgoing terminal did not confirm its stop: nothing moved to `to`.
    Blocked { to: String },
    /// Reassigned to `to`. `by` names who asked for it (`you` for the person); none in a record
    /// from before alpha.39, where the board moved it.
    Moved {
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        by: Option<String>,
    },
}

/// The refused attempt a task carries (`QM-07`): on a held task, its blocked member's; on a
/// reassigned one, where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TaskRefusalView {
    /// The member whose attempt was refused.
    pub member: String,
    /// The host's fixed words, as in [`LimitView::heading`], to the person; "On hold" to every
    /// other reader.
    pub heading: String,
    /// Milliseconds since epoch when that attempt was refused.
    #[ts(type = "number")]
    pub at_ms: u64,
    pub coverage: Coverage,
}

/// Why a `Lined` task waiting on a role/tier slot (or its assigned member) has not started yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "reason", rename_all = "camelCase")]
#[ts(export)]
pub enum SlotWait {
    /// No team member holds the slot.
    Empty,
    /// The slot's members are stopped by the person.
    Stopped { member: String },
    /// The slot's members are busy holding one or more in-hand tasks.
    Busy { member: String, holding: Vec<String> },
    /// The slot's members are resting on a board pause ([`Availability::Resting`]).
    Resting {
        member: String,
        /// Milliseconds since epoch when the earliest of those pauses (the one that frees the slot
        /// next) ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        until_ms: Option<u64>,
    },
    /// The slot's members have exhausted their usage or credit ([`Availability::Blocked`]).
    /// With automatic quota recovery enabled, unstarted work may move to the nearest available tier.
    Blocked { member: String },
    /// The owner's usage threshold pauses new assignments to these members.
    QuotaThreshold { member: String },
}

/// The role and tier a task was given by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RouteView {
    pub role: MemberRole,
    /// The resolved tier for this route.
    pub tier: Tier,
    /// The tier asked for, when nobody of the role holds it and it went to the nearest one
    /// held.
    pub asked: Option<Tier>,
    /// Read-only provenance when the stored route role differs from the effective projected `role`
    /// (e.g. legacy `advisor` projected onto `architect`). Omitted when equal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stored_role: Option<MemberRole>,
}

/// A finished task kept when clearing finished tasks, with why it stayed on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct KeptTask {
    pub id: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MessageView {
    /// `m-<n>`.
    pub id: String,
    pub from: String,
    /// The role of the team member it is from; none for the person or the board.
    pub from_role: Option<MemberRole>,
    pub to: String,
    pub task_id: Option<String>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    /// Kept, and never brought to its member, and why; none for every other message.
    #[serde(default)]
    #[ts(optional)]
    pub withheld: Option<Withheld>,
    /// When its recipient read this message (the delivery receipt); none while unread or withheld.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub read_at_ms: Option<u64>,
    /// True while the board has noted that this unread, non-withheld message did not arrive at its recipient's terminal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub unreached: bool,
    /// Of a Counsel's draft waiting for the person's approval, and of one written again since it
    /// was first written: how many times its Counsel wrote it again, in place (0 as first
    /// written). The person approves the revision reviewed ([`BoardCall::MessageApprove`]'s
    /// `reviewed`). Left out for every other message, and by a host from before (`T-606`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<u32>,
    /// True when the server compacted `body` into a short preview for compact log mode (`ITCS-01`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BoardView {
    pub project: ProjectView,
    pub members: Vec<MemberView>,
    pub tasks: Vec<TaskView>,
    /// Messages for the person that the person has not read.
    pub unread_for_you: u32,
    /// The number of the last change this board is as of. Changes are announced with their
    /// numbers, which count up for as long as the host runs: a board as of an older number
    /// than one announced since is out of date.
    #[ts(type = "number")]
    pub change: u64,
    /// Counsel draft messages awaiting the person's approval before delivery to the Chief.
    /// Populated for the person only; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pending_approvals: Option<Vec<MessageView>>,
    /// The slots of this project's team that differ from the host's saved Default Team
    /// ([`BoardCall::TeamApplyDefault`]). Empty where none differs or none is saved.
    #[serde(default)]
    pub default_team_differing: Vec<TeamSlot>,
    /// The project's consensus rounds, sealed positions included. `Caller::Person`-only: left out
    /// for every member, the Chief and the Consensus Coordinator among them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub consensus: Option<ConsensusView>,
    /// How many of the project's routines ask for a look: those the board turned off, and those
    /// whose last run brought no reply or was skipped. `Caller::Person`-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub routines_attention: Option<u32>,
}

/// A member that a Resume did not bring back, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NotStarted {
    pub member: String,
    pub why: String,
}

fn option_vec_empty<T>(value: &Option<Vec<T>>) -> bool {
    value.as_deref().is_none_or(<[T]>::is_empty)
}

/// One call on the board. Who may make it is the board's rule, not the caller's claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
// Reject stale request fields before a mutation can run with a different meaning.
#[serde(tag = "call", rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub enum BoardCall {
    /// The one project in a folder: not found where there is none, and refused, naming each,
    /// where several share it. Adds nothing, changes no team and starts no terminal. The person's
    /// alone.
    ProjectLookup {
        dir: String,
    },
    ProjectList,
    /// Resumes Chief, Counsel and members with unfinished work in their own conversations.
    /// Members stopped by the person stay stopped. The person's alone.
    ProjectResume,
    /// Ends every terminal of the project, and pauses it. No member is marked as stopped: one
    /// Resume brings them back. The person's alone.
    ProjectClose,
    /// Archives a closed project: it is kept whole (team, tasks, messages, history, files) and no
    /// terminal of it is started until it is restored. Refused while any of it runs. The person's
    /// alone.
    ProjectArchive,
    /// Restores an archived project to closed: it starts no terminal, and Resume stays the
    /// person's to give. The person's alone.
    ProjectRestore,
    /// Creates the project and its team together, then starts the Chief and any Counsel.
    /// The person's alone.
    ProjectStart {
        dir: String,
        name: Option<String>,
        members: Vec<MemberSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<MemberSessionSpec>>", optional)]
        sessions: Vec<MemberSessionSpec>,
        /// The rules its thread begins with, in place before any terminal starts; left out, none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        rules: Option<GlobalRules>,
    },
    /// Makes another thread of the project the named thread is of, in its folder, with its team and
    /// settings, and starts its Chief and Counsels. It shares the named thread's memory and specs.
    /// `fork`: with its rules and routines too.
    /// Answered as a [`BoardCall::ProjectStart`] is. The person's alone.
    ProjectThreadStart {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        description: Option<String>,
        fork: bool,
        /// The rules it begins with; left out, a copy of those of the thread it is made from, as they are
        /// now. A fork has those always: given any, it is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        rules: Option<GlobalRules>,
    },
    /// Another name for the project to be shown by. Its short name and its folder stay.
    /// `workspace`: for the project its threads are shown under instead, named by any one of them;
    /// a thread that still has its name takes the new one too. The person's alone.
    ProjectRename {
        name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        workspace: bool,
    },
    /// One line the person writes of the project, for themselves; empty takes it away. No
    /// member is told it. The person's alone.
    ProjectDescribe {
        description: String,
    },
    /// Owner policy for new usage limit incidents in this project.
    ProjectAutoQuotaRecovery {
        enabled: bool,
    },
    /// Remove the project from ConsensFlow: ends its running terminals and deletes its board
    /// rows and launch files. Its folder and files on disk are never touched. The person's alone.
    /// What the person was shown as they confirmed may be sent with it: one that no longer holds
    /// refuses the removal before anything is ended.
    ProjectRemove {
        /// Refused where the thread is no longer of this store ([`ProjectView::store_id`]): another
        /// may have taken its short name since.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        expected_store_id: Option<i64>,
        /// `false`: refused where no other thread, archived ones counted, shares its memory and
        /// specs, which would go with it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        allow_delete_store: Option<bool>,
    },
    /// The harnesses this host can run a member on.
    Harnesses,
    /// The models a harness lists, read from it now: one read per harness at a time, which an
    /// ask made before it began shares; `refresh` reads anew whatever is reading (Pi's first
    /// updates its own catalog).
    Models {
        harness: String,
        #[serde(default)]
        refresh: bool,
    },
    MemberAdd {
        name: String,
        role: MemberRole,
        /// For a member that takes tasks: its work tier; standard when none is named.
        #[serde(default)]
        tier: Option<Tier>,
        harness: String,
        model: Option<String>,
        /// The effort it runs at, one its model lists.
        #[serde(default)]
        effort: Option<String>,
        /// The read of the harness's models the model was picked from.
        #[serde(default)]
        read: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        session_id: Option<String>,
        args: Vec<String>,
        /// Adds the project's Consensus Coordinator ([`MemberSpec::is_consensus_coordinator`]);
        /// [`BoardCall::MemberRemove`] takes it off again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        is_consensus_coordinator: bool,
        /// Adds a Counsel that takes part in the Consensus Group ([`MemberSpec::in_consensus`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        in_consensus: bool,
    },
    /// Puts a Counsel in the Consensus Group, or takes it out. It is told nothing of the rounds
    /// before it joined. Taken out, it can still read the rounds it was in, and an active one that
    /// awaits its reply goes on without it, as with [`BoardCall::ConsensusSkip`]. The person's alone.
    MemberConsensusSet {
        name: String,
        in_consensus: bool,
    },
    /// Adds several members at once: all of them, or none where one is refused. One with a blank
    /// `name` is given a free one by its role (`w1`, `fe1`). The person's alone.
    MembersAdd {
        members: Vec<MemberSpec>,
    },
    /// What a member runs on from its next start, or its next task where it takes tasks: its
    /// harness, its model and effort, and the person's own arguments. A terminal that is running
    /// keeps what it was started with, and a task begun goes on in its conversation on what that
    /// was started on; only one that cannot go on there follows the change. The person's alone.
    MemberChange {
        name: String,
        /// Optional replacement handle when renaming a team member alongside (or without) a
        /// harness/model change. Omitted / `None` leaves `name` unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        new_name: Option<String>,
        harness: String,
        model: Option<String>,
        /// The effort it runs at, one its model lists.
        #[serde(default)]
        effort: Option<String>,
        /// The read of the harness's models the model was picked from.
        #[serde(default)]
        read: Option<String>,
        args: Vec<String>,
    },
    /// Moves the Chief or Counsel to another harness, or another model, on a new conversation
    /// that the board hands what is open, and that reads the earlier ones with `cf4 history`.
    /// Onto what it runs on now, it is a new session on the same runs. Its terminal is ended as
    /// a Close ends one: once it is at rest (kept until then, across a host started again), or
    /// `now`, cutting its turn off. The person's alone.
    MemberSwitch {
        name: String,
        harness: String,
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        /// The read of the harness's models the model was picked from.
        #[serde(default)]
        read: Option<String>,
        /// At once, cutting off a turn under way; else after its turn.
        #[serde(default)]
        now: bool,
        /// No hand-over is written: the earlier conversation is still kept for its history, and
        /// the new one starts idle, waiting for the person's message (or one already waiting).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        skip_history: bool,
    },
    /// Executes a pending after-turn person Switch immediately, cutting any turn under way,
    /// without re-probing harness models (`SW-02`). The person's alone.
    MemberSwitchNow {
        name: String,
    },
    /// Try again (`QM-05`): at most one protected attempt now on a blocked member's current
    /// incident ([`Availability::Blocked`]) and the work it holds, its inbox woken where that is
    /// allowed. Its block stays until that attempt succeeds. Refused, with nothing done, when
    /// `key` is not its current [`RetryKey`] (an attempt under way or ended since included). The
    /// person's alone.
    MemberRetry {
        name: String,
        key: RetryKey,
    },
    /// The person may check access once for a blocked task-taking member with no retry target.
    /// This uses the current retry key and a fresh run without a task, inbox or previous session.
    /// Only confirmed success can clear the block. Neither a schedule nor Retry all can request it.
    MemberVerifyAccess {
        name: String,
        key: RetryKey,
    },
    /// Schedules the one retry of a blocked member's current incident (`QM-06`, `QM-07`): at
    /// `at_ms`, the time the person chose, or with none at the provider's reliable reset, refused
    /// where none is known. A schedule already set is replaced. When due it is one attempt, as
    /// [`BoardCall::MemberRetry`] makes one. Refused, with nothing done, when `key` is not its
    /// current [`RetryKey`]. The person's alone.
    MemberRetrySchedule {
        name: String,
        key: RetryKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        at_ms: Option<u64>,
    },
    /// Cancels the scheduled retry of a blocked member's current incident (`QM-07`): its block
    /// stays, with no retry scheduled. Refused, with nothing done, when `key` is not its current
    /// [`RetryKey`]. The person's alone.
    MemberRetryCancel {
        name: String,
        key: RetryKey,
    },
    /// A standing member's conversations, the earlier ones (each ended by a Switch) and the one
    /// it is in: what the person and it said, from the board's copy of each harness's own record,
    /// with what was written on the board meanwhile: a page of them, the newest first, or what of
    /// them holds `find`, its tool calls too where `tools` asks for them. A member reads its own;
    /// the person names whose (`of`) unless reading one message. It only looks.
    History {
        /// Read one board message in full, without search, tools or paging.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message_id: Option<String>,
        #[serde(default)]
        of: Option<String>,
        /// 1 for the most recent (CLI/MCP plain-text pagination).
        #[serde(default)]
        page: Option<u32>,
        #[serde(default)]
        find: Option<String>,
        /// Its tool calls told too (each its name and call arguments only).
        #[serde(default)]
        tools: bool,
        /// Cursor: return structured items strictly older than this durable item id (`A2-16`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before: Option<String>,
        /// Maximum structured items to return per cursor window (also bounded under 1 MiB frame limit).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u32>,
        /// Filter history entries to those involving this participant (`ITCS-01`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        participant: Option<String>,
        /// Restrict history to conversational dialogue without tool/thinking/compaction/notice noise (`ITCS-01`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        dialogue: bool,
    },
    /// A member's work tier, changed at once: what it is given from now. Refused where that
    /// tier of one of its roles already holds [`MemberRole::slot_cap`] members (`slot-taken`).
    /// The person's alone.
    MemberTier {
        name: String,
        tier: Tier,
    },
    /// Removes a member other than the Chief. The person's alone.
    MemberRemove {
        name: String,
    },
    /// Ends a member's terminal and keeps it from being started for a message, until
    /// `MemberStart`. The person's alone.
    MemberStop {
        name: String,
    },
    /// Lets a stopped member be started again, and starts its terminal now when it has
    /// somewhere to work: Chief and Counsel always, others when holding a task. A terminal left in an
    /// ordinary error is started again once. It never retries a usage or credit block: that is
    /// [`BoardCall::MemberRetry`]. The person's alone.
    MemberStart {
        name: String,
    },
    Show {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tasks: Option<BoardTaskFilter>,
    },
    Say {
        to: String,
        body: String,
        /// For a taking member holding multiple concurrent tasks, routes the note to that task's
        /// terminal (`ARCH-19`).
        #[serde(default)]
        #[ts(optional)]
        task_id: Option<String>,
    },
    /// Creates a task in the backlog, routes it by role and tier, or continues earlier work
    /// with `after`. Only the person may name an `assignee` directly.
    TaskNew {
        title: String,
        brief: String,
        assignee: Option<String>,
        #[serde(default)]
        tier: Option<Tier>,
        #[serde(default)]
        role: Option<MemberRole>,
        /// Optional prerequisite tasks (`T-<n>`) that must reach Finished before this task
        /// is released from `lined` (`ARCH-21`).
        #[serde(default)]
        #[ts(optional)]
        needs: Option<Vec<String>>,
        /// Optional earlier task (`T-<n>`) whose active taking member and archived conversation this
        /// task continues (`A2-04`): bound to that member, never another, and waiting while it is
        /// not available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        after: Option<String>,
        /// Optional non-blocking task references (`T-<n>`) being checked (metadata only; max 8).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checks: Option<Vec<String>>,
        /// Optional Native Spec slugs (`--spec`) to link atomically when creating the task
        /// before routing/dispatch.
        #[serde(default, skip_serializing_if = "option_vec_empty")]
        #[ts(optional)]
        specs: Option<Vec<String>>,
        /// Persisted blind-review isolation (`tasks.blind = 1`): fresh session only, incompatible
        /// with `--after` or standing seats (`B2`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        blind: bool,
    },
    /// The person assigns a task to a named member, by role and tier, or using the existing
    /// route. A task held for a blocked member moves only once its run's end is proven.
    TaskAssign {
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        member: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<MemberRole>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tier: Option<Tier>,
    },
    /// Corrects a task's brief, its needs, its check references, or any combination, in one
    /// change, before it is given out: in the backlog or in line, by its owner or the person
    /// (`BCC-03`). `needs` and `checks` replace the existing list; empty clears, absent leaves
    /// unchanged.
    TaskEdit {
        task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        brief: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        needs: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checks: Option<Vec<String>>,
    },
    /// One task. With none named, the task the calling member holds.
    TaskShow {
        task_id: Option<String>,
    },
    /// Accepts a done task's result: the task is finished. The board changes nothing in
    /// the project's folder, where the work already is.
    TaskAccept {
        task_id: String,
        /// Confirms or corrects how its work came out (`TO-01`); absent leaves it as it was said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        outcome: Option<TaskOutcome>,
    },
    /// Returns a reported task to its member with instructions for rework.
    TaskRework {
        task_id: String,
        note: String,
    },
    TaskFinish {
        task_id: Option<String>,
        result: String,
        /// How the work came out (`TO-01`); absent, a success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        outcome: Option<TaskOutcome>,
        /// Optional structured CF4 Memory contribution saved atomically with the finish (`[OE-06]`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        memory: Option<MemoryContribution>,
    },
    /// Cancels an unfinished task, stopping its terminal and revoking its grant (`ARCH-21`).
    TaskCancel {
        task_id: String,
        #[serde(default)]
        #[ts(optional)]
        reason: Option<String>,
    },
    Inbox,
    /// Every message written to the person in the project, read or not, oldest first. Marks
    /// nothing read. The person's alone.
    ForYou,
    /// A member's harness started the board's server, in the session the harness names: the
    /// board hears the session before the agent calls it at all (Muse Code starts its servers
    /// as it starts). Nothing else is done. Only looks.
    Started,
    /// A member's harness asks, by its own hook, what its terminal's session is not known to have been
    /// told: of its role brief and the user's rules, and, for a standing member, of the team it may see
    /// (`BCC-05`). Without `told`, the news is given with its revision and is told nobody yet; with
    /// `told`, that revision is said to have been handed on, and the session has it from then on.
    /// `starts`: a session starts, and is given its role brief itself; as a turn starts it is told
    /// where to read that. `compacted`: the session was just compacted, and holds only what its harness
    /// brings into it: the whole team is given again. `ends`: as a turn ends, give only the role
    /// and rules the session lacks. Marks nothing read and changes nothing on the board: only looks.
    TeamNews {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        told: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        compacted: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        starts: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        ends: bool,
    },
    /// A member's harness asks, by its own hook between the tool calls of a turn, how many messages
    /// wait for it (`m-8191`), and, where it takes tasks, whether it is to read its role brief. Only
    /// looks: nothing is marked read.
    MidTurnCheck,
    /// One page of project messages, oldest first within the page, reading backwards from
    /// `before_id` (exclusive) and optionally restricted to `task_id` and to messages whose
    /// body contains `find` (case-insensitive substring). Marks nothing read.
    /// Allowed for the person and for Counsel (filtering sibling Counsels).
    LogPage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        find: Option<String>,
        /// Return compact single-line previews instead of full message bodies (`ITCS-01`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        compact: bool,
        /// Fetch one specific message in full under the same log authorization scope (`ITCS-01`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message_id: Option<String>,
    },
    /// A question about the caller's work. A task ID, if supplied, must match the held task.
    Ask {
        question: String,
        #[serde(default)]
        task_id: Option<String>,
    },
    Answer {
        message_id: String,
        body: String,
    },
    /// Asks the host for the calling member's live role brief and its content revision (`ARCH-15`/`ARCH-16`/`ARCH-18`).
    RoleBrief,
    /// Deletes one finished or cancelled task from the board. Does not touch files on
    /// disk or archived conversation transcripts. The person's alone.
    TaskDelete {
        task_id: String,
    },
    /// Deletes every deletable finished or cancelled task from the board. Keeps any
    /// task still referenced by an unfinished task (cancelled `--needs` or pending `--after`).
    /// Does not touch files on disk or archived conversation transcripts. The person's alone.
    TasksDeleteFinished,
    /// Lists files inside this project's effective specs folder on the host. The person's alone.
    SpecsTree,
    /// Reads one UTF-8 file inside this project's effective specs folder on the host. The person's alone.
    SpecsFile {
        path: String,
    },
    /// Lists the rule sets of this host (`crate::rules`): those ConsensFlow offers, then the person's
    /// own. Project-less. The person's alone.
    RuleSetsList,
    /// Makes a rule set of the person's own (no `id`), or changes and renames the one `id` names, every
    /// block of it: an empty (or only whitespace) block and a role left out are cleared. Each block is
    /// checked by [`crate::check_rules_block`]. Refused where `expected_revision` is not the set's
    /// [`RuleSetView::revision`] now, for a set ConsensFlow offers, and for a name another set has, in
    /// whatever case. No thread there is has its rules changed. Project-less. The person's alone.
    RuleSetSave {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        expected_revision: Option<String>,
        name: String,
        #[serde(deserialize_with = "crate::rules::as_written")]
        rules: GlobalRules,
    },
    /// Deletes a rule set of the person's own; a thread that was given a copy of it keeps its rules.
    /// Refused as a [`BoardCall::RuleSetSave`] of it is. Project-less. The person's alone.
    RuleSetDelete {
        id: String,
        expected_revision: String,
    },
    /// Reads the thread's own rules. The person's alone.
    ThreadRulesGet,
    /// Saves the thread's own rules, every block of them: an empty (or only whitespace) block and a
    /// role left out are cleared. Each block is checked as [`BoardCall::RuleSetSave`]'s. Refused where
    /// `expected_revision` is not [`GlobalRulesView::revision`] of the rules it has now. Its running
    /// standing members whose rules changed are given them with their next turn or inbox read, and none
    /// is woken for it; a task under way keeps the rules it began with, and no other thread is touched.
    /// The person's alone.
    ThreadRulesSet {
        expected_revision: Option<String>,
        all: String,
        roles: Vec<RoleRules>,
        consensus_coordinator: String,
    },
    /// Reads the person's Default Team on this host. Project-less. The person's alone.
    DefaultTeamGet,
    /// Saves the person's Default Team on this host; its members' `name`s are ignored. Refused
    /// where `expected_revision` is not that of the team saved now. Project-less. The person's
    /// alone.
    DefaultTeamSet {
        #[serde(default)]
        expected_revision: Option<String>,
        members: Vec<MemberSpec>,
    },
    /// Changes this project's team to the Default Team: in the `slots` listed, or in every one that
    /// differs ([`BoardView::default_team_differing`]) where none are. The person's alone.
    TeamApplyDefault {
        #[serde(default)]
        slots: Option<Vec<TeamSlot>>,
    },
    /// Reads the person's Default Counsel on this host. Project-less. The person's alone.
    DefaultCounselGet,
    /// Saves the person's Default Counsel on this host. A new project's form starts with it, and
    /// no project there is changes. Project-less. The person's alone.
    DefaultCounselSet {
        config: DefaultCounsel,
    },
    /// Marks one open question in the person's Inbox read without answering it. The person's alone.
    QuestionDismiss {
        message_id: String,
    },
    /// Approves a pending Counsel draft for delivery to the Chief. The person may replace
    /// the draft text with `body` before sending.
    MessageApprove {
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        body: Option<String>,
        /// The revision of the draft the person reviewed ([`MessageView::revision`]); left out,
        /// the draft as first written. Approval of any other revision is refused, and nothing is
        /// sent, even with `body` (`T-606`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reviewed: Option<u32>,
    },
    /// Writes a Counsel's own draft to its project's Chief again, in place, while it still waits
    /// for the person's approval: the same message, its revision one more. Nothing is delivered.
    /// The active Counsel that wrote it alone (`T-606`).
    MessageRevise {
        message_id: String,
        body: String,
    },
    /// Declines a pending draft message from Counsel so it is never delivered, and notifies
    /// Counsel with an optional reason. The person's alone.
    MessageDecline {
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
    /// Reads the rendered plain-text snapshot of a member's live terminal screen, or of its kept
    /// ended one, unmasked. The person's alone.
    Screen {
        member: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task_id: Option<String>,
    },
    /// Sends an explicit user-initiated copy of a snippet or conversation to a Counsel seat.
    /// Strictly the person's alone (`ITCS-01`).
    CounselCopy {
        to: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        source: Option<String>,
    },
    /// Searches project-scoped CF4 Memory over authorized rows only (`[OE-05]`). Read-only.
    MemorySearch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        kind: Option<MemoryKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        topic: Option<MemoryTopic>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        handle: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        history: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u32>,
    },
    /// Explicitly saves one project-scoped CF4 Memory entry (`[OE-05]`, `[OE-06]`).
    /// Durable mutation (returns non-sensitive [`MemorySavedAck`] with no `summary`).
    MemorySave {
        kind: MemoryKind,
        topic: MemoryTopic,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        basis: Option<MemoryBasis>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limitation: Option<MemoryLimitation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        attempt: Option<MemoryAttempt>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        verdict: Option<MemoryVerdict>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        supersedes: Option<String>,
    },
    /// Explicitly withdraws one project-scoped CF4 Memory entry (`[OE-11]`).
    /// Durable mutation (returns non-sensitive [`MemoryWithdrawnAck`] with no `summary`).
    MemoryWithdraw {
        handle: String,
    },
    /// Runs one action through the single host-managed CF4 Browser adapter (`BCU-08`).
    /// Ephemeral tool call (`is_read_only == false`, `is_durable_mutation == false`).
    BrowserRun {
        #[serde(default)]
        target: BrowserTarget,
        action: BrowserAction,
    },
    /// Runs one allowlisted host-private browser diagnostic (`BCU-08`).
    /// Ephemeral tool call (`is_read_only == false`, `is_durable_mutation == false`).
    BrowserDiagnose {
        #[serde(default)]
        target: BrowserTarget,
        kind: BrowserDiagnosticKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        url: Option<String>,
    },
    /// Runs one semantic desktop operation through the single host-managed CF4 Desktop interface
    /// (`BCU-09`). Ephemeral live host action (`is_read_only == false`, `is_durable_mutation == false`).
    DesktopRun {
        op: DesktopOp,
    },
    /// Reads the host's live Desktop Lease status snapshot for an authorized agent (`BCU-09`).
    /// Read-only.
    DesktopStatus,
    /// Releases this agent's active Desktop Lease cleanly (`BCU-09`).
    /// Ephemeral controller call (`is_read_only == false`, `is_durable_mutation == false`).
    DesktopDone,
    /// Lists host-stored Native Specs for this project (`[NS-01]`). Read-only.
    NativeSpecList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        status: Option<NativeSpecStatus>,
    },
    /// Reads one host-stored Native Spec by slug (`[NS-01]`). Read-only.
    /// For `--blind` task callers, returns a neutral blind-projected view.
    NativeSpecGet {
        slug: String,
    },
    /// Exports one or all host-stored Native Specs as a portable Markdown bundle (`[NS-04]`).
    /// Read-only.
    NativeSpecExport {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        slug: Option<String>,
    },
    /// Creates one host-stored Native Spec (`[NS-01]`). Durable mutation.
    NativeSpecCreate {
        slug: String,
        title: String,
        #[serde(default)]
        priority: NativeSpecPriority,
        #[serde(default)]
        objective: String,
        #[serde(default)]
        body_md: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<SpecMilestoneView>>", optional)]
        milestones: Vec<SpecMilestoneView>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<SpecCriterionInput>>", optional)]
        criteria: Vec<SpecCriterionInput>,
    },
    /// Updates metadata, Markdown body, milestones, and/or criteria of a Native Spec (`[NS-01]`).
    /// Refused where `expected_revision` is not [`NativeSpecView::revision`] now. Durable mutation.
    NativeSpecUpdate {
        slug: String,
        expected_revision: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        priority: Option<NativeSpecPriority>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        objective: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        body_md: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        milestones: Option<Vec<SpecMilestoneView>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        criteria: Option<Vec<SpecCriterionInput>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<u32>>", optional)]
        recheck_seqs: Vec<u32>,
    },
    /// Changes a Native Spec's lifecycle status (`active` / `paused` / `completed` / `archived`).
    /// Durable mutation.
    NativeSpecSetStatus {
        slug: String,
        status: NativeSpecStatus,
    },
    /// Explicitly accepts or unaccepts one acceptance criterion by sequence number (`[NS-01]`).
    /// Durable mutation.
    NativeSpecCriterionAccept {
        slug: String,
        seq: u32,
        accepted: bool,
    },
    /// Links a Board task of this thread (`T-<n>`) to a Native Spec. Durable mutation.
    NativeSpecLinkTask {
        slug: String,
        task_id: String,
    },
    /// Unlinks a Board task (`T-<n>`) from a Native Spec. Durable mutation.
    NativeSpecUnlinkTask {
        slug: String,
        task_id: String,
    },
    /// Links a CF4 Memory entry of the same store (`M-<seq>`) to a Native Spec. Durable mutation.
    NativeSpecLinkMemory {
        slug: String,
        handle: String,
    },
    /// Unlinks a CF4 Memory entry (`M-<seq>`) from a Native Spec. Durable mutation.
    NativeSpecUnlinkMemory {
        slug: String,
        handle: String,
    },
    /// Retry all (`QM-10`): one attempt, as [`BoardCall::MemberRetry`] makes one, on each current
    /// usage or credit block in this project that may be tried now. Skips everything else. The
    /// person's alone.
    ProjectRetryQuota,
    /// Asks the Consensus Group, or some of it. A `first` ask starts a round; a `followup` or a
    /// `verify` goes on with one that is open, and seals nothing again. The Consensus
    /// Coordinator's alone, as every call of a round is where nothing else is said.
    ConsensusAsk {
        #[serde(default)]
        #[ts(as = "Option<ConsensusCallKind>", optional)]
        kind: ConsensusCallKind,
        /// The noted topic a `first` ask starts, or the round a `followup` or `verify` goes on
        /// with; left out, a new round or the active one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        /// Left out only where a noted topic is asked as it was noted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        question: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        context: Option<String>,
        /// The participants who are to reply, by name. Where none is named: the whole group, or for
        /// a follow-up or a check all who were asked before and owe no reply.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<String>>", optional)]
        to: Vec<String>,
        /// The earlier round a new one takes up again: its saved synthesis goes along.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        parent: Option<u32>,
        /// Leaves the round that is active for this one. Refused without it while one is.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        replace: bool,
    },
    /// Adds to what a round asked, as its next version, and tells only those who have not
    /// answered.
    ConsensusAmend {
        /// The active round where none is named, here and in every call below.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        body: String,
    },
    /// Writes a topic down for later. It starts nothing, and nothing starts it by itself.
    ConsensusNote {
        title: String,
        question: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        context: Option<String>,
    },
    /// Ends a round, keeping its synthesis where one is given.
    ConsensusClose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        synthesis: Option<String>,
    },
    /// The rounds the caller may read: the person's and the Coordinator's are all of them, and a
    /// participant's are those it was in.
    ConsensusList,
    /// Finds rounds among those the caller may read ([`Self::ConsensusList`]), in what it may read of
    /// them, the highest number first. Upper and lower case are the same. Where one round a page is
    /// asked for, the round `query` numbers comes in its place by number, so that no page skips another.
    ConsensusSearch {
        /// Words that are each found in the round's title, question, context or synthesis, or in what
        /// was written on it. The number of a round (`12`, `#12`) finds that round as well, first of all
        /// where `before` is left out; a later page may bring it once more, in its place by number.
        /// Every round where left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        query: Option<String>,
        /// Only rounds numbered below this one: for the next page, the number of the last round given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before: Option<u32>,
        /// How many rounds at most: 20 where left out, and never more than 50.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u32>,
    },
    /// One round, with what the caller may read of it.
    ConsensusShow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
    },
    /// A participant's reply to what it was last asked on a round: its position, follow-up or
    /// verification. A participant's alone.
    ConsensusReply {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        body: String,
    },
    /// A participant's question to the person before it can reply. It is not sealed, and opens
    /// nothing. A participant's alone.
    ConsensusClarify {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        body: String,
    },
    /// Goes on without one participant. Positions stay sealed while another's is awaited. The
    /// person's alone.
    ConsensusSkip {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
        member: String,
    },
    /// Opens a round with the positions that are in, without waiting for the rest. The person's
    /// alone.
    ConsensusSummarizeNow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        round: Option<u32>,
    },
    /// The project's routines, by number. For the person and its Counsels. Every other call on a
    /// routine but [`Self::RoutineDraft`] is the person's alone.
    RoutineList,
    /// The runs of a routine, the last first.
    RoutineRuns {
        #[ts(type = "number")]
        id: i64,
        /// Only runs before this one: for the next page, the `id` of the last run given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        before: Option<i64>,
        /// How many runs at most: 20 where left out, and never more than 50.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u32>,
    },
    /// When a schedule would run next, whether or not a routine has it. Refused as saving it would be,
    /// and for one on demand, which has no next time.
    RoutinePreview {
        schedule: RoutineSchedule,
    },
    /// Writes a routine down, or changes the one `id` names. A run under way goes on as it was asked.
    RoutineSave {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        id: Option<i64>,
        routine: RoutineSpec,
    },
    /// A Counsel writes a new routine down for the person, who is told of it in the Inbox. It is off,
    /// whatever `routine` says, until the person turns it on.
    RoutineDraft {
        routine: RoutineSpec,
    },
    /// Turns a routine on or off. A run under way goes on.
    RoutineSetEnabled {
        #[ts(type = "number")]
        id: i64,
        enabled: bool,
    },
    /// Deletes a routine and its runs. The rounds of its runs stay, by their numbers.
    RoutineRemove {
        #[ts(type = "number")]
        id: i64,
    },
    /// Runs a routine at once, on or off. Refused while a routine of the project runs, and while the
    /// project is closed.
    RoutineRunNow {
        #[ts(type = "number")]
        id: i64,
    },
    /// A member's hook reports that its prompt can take messages while background work continues.
    /// Leaves the terminal working and marks nothing read.
    PromptOpen,
}

impl BoardCall {
    /// Whether the call changes the board, so that its caller sends an `op_id` with it and the
    /// host keeps its receipt (`operation_receipts`): a call sent twice is done once.
    pub fn is_durable_mutation(&self) -> bool {
        matches!(self.policy().effect, BoardCallEffect::PureLedger | BoardCallEffect::PaneIo)
    }

    /// Whether the call only looks: it changes nothing on the board and announces nothing, so it
    /// carries no `op_id`, and the host may be asked it again as it is.
    pub fn is_read_only(&self) -> bool {
        self.policy().effect == BoardCallEffect::ReadOnly
    }
}

fn default_one_page() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "reply", rename_all = "camelCase")]
#[ts(export)]
pub enum BoardReply {
    Projects {
        projects: Vec<ProjectView>,
    },
    Project {
        project: ProjectView,
    },
    /// A project has another name. `was` is the name it had; its short name is as it was. Where its
    /// workspace was renamed, `was` is the workspace's.
    ProjectRenamed {
        project: ProjectView,
        was: String,
    },
    /// What the person wrote of a project is saved, or taken away.
    ProjectDescribed {
        project: ProjectView,
    },
    /// A project was removed from ConsensFlow; its folder on disk was not touched.
    ProjectRemoved {
        project: ProjectView,
        /// Team members whose running terminals were ended as it was removed.
        ended: Vec<String>,
        /// Whether every running process recorded under those terminals was confirmed ended.
        all_ended: bool,
    },
    /// A member's history: plain-text CLI/MCP page plus structured cursor-paginated items
    /// generated from one unified assembler (`A2-16`).
    History {
        text: String,
        #[serde(default = "default_one_page")]
        page: u32,
        #[serde(default = "default_one_page")]
        pages: u32,
        /// Structured oldest-first items for the requested cursor window.
        #[serde(default)]
        items: Vec<HistoryItemView>,
        /// Durable cursor to pass as `before` to load earlier items; `None` when at the oldest item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        earlier: Option<String>,
    },
    /// A Chief or Counsel switched: done (`member` runs on what it was switched to), or waiting
    /// for its turn to end (`member.switching_to` says to what).
    MemberSwitched {
        member: MemberView,
        /// What became of starting the member's new terminal after a standing seat's Switch
        /// (`SW-04`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        start: Option<SwitchStart>,
    },
    /// What a member runs on was changed. It runs on it from its next start, or its next task where
    /// it takes tasks: `member.running` says whether a terminal started before is still up, and `member.restarts_at_rest`
    /// whether that terminal is started again on its conversation as soon as it is at rest.
    MemberChanged {
        member: MemberView,
    },
    /// A project was added with its staff. Its Chief's terminal is up unless `chief_failed`
    /// says why it could not be started; the project and its members are there either way.
    ProjectStarted {
        project: ProjectView,
        chief_failed: Option<String>,
        /// Each Counsel whose terminal could not be started with the project, and why.
        #[serde(default)]
        not_started: Vec<NotStarted>,
    },
    /// A project was resumed: the members whose terminals are up for it, and those that
    /// could not be started, each with why.
    ProjectResumed {
        project: ProjectView,
        started: Vec<String>,
        not_started: Vec<NotStarted>,
    },
    /// A project was closed: the members whose terminals were ended, and whether everything
    /// they had started is seen to be gone.
    ProjectClosed {
        project: ProjectView,
        ended: Vec<String>,
        all_ended: bool,
    },
    /// A project is archived (or already was): closed, kept whole, and started by nothing.
    ProjectArchived {
        project: ProjectView,
    },
    /// A project is restored (or was not archived): closed, with none of its terminals started.
    ProjectRestored {
        project: ProjectView,
    },
    Harnesses {
        harnesses: Vec<HarnessView>,
    },
    /// A harness's models as one read listed them, or no model and why. `read` names that read,
    /// for a pick to be checked against; none where nothing was listed.
    Models {
        harness: String,
        listing: crate::models::ModelListing,
        read: Option<String>,
    },
    Member {
        member: MemberView,
    },
    MemberStopped {
        member: MemberView,
        /// Whether everything its terminal started is seen to be gone. When not, something
        /// could not be ended, or the board could not tell.
        all_ended: bool,
    },
    /// A team member taken off the team.
    MemberRemoved {
        name: String,
    },
    /// The member is no longer stopped. Its terminal is up when `member.running`; when it could
    /// not be started, `failed` says why, and that is a failure to whoever asked.
    MemberStarted {
        member: MemberView,
        failed: Option<String>,
    },
    Board {
        board: BoardView,
    },
    Task {
        task: TaskView,
    },
    Message {
        message: MessageView,
        /// Transient send-time indicator that the recipient was mid-turn (`Hold::Working`),
        /// so the message is queued until the current turn ends or before finish (`ITCS-01`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        queued_while_working: bool,
    },
    /// What [`BoardCall::ForYou`] lists.
    ForYou {
        messages: Vec<MessageView>,
    },
    /// The board heard the session ([`BoardCall::Started`]) or the open prompt ([`BoardCall::PromptOpen`]).
    Heard,
    /// What [`BoardCall::TeamNews`] gives: what the terminal's session lacks of its role brief and
    /// rules, then the news of the team it has not been told, never more than a hook may print, with
    /// the revision that says it was handed on (`BCC-05`); neither where there is none, and for a
    /// revision said to have been handed on.
    TeamNews {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        news: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        revision: Option<String>,
    },
    /// What [`BoardCall::MidTurnCheck`] gives: how many messages wait, once for each new one. 0
    /// where the terminal was told of the newest already.
    /// `read_role`: its session is not known to have its role as it is now (one compacted, where its
    /// harness does not bring that back), and is to read it.
    MidTurn {
        count: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        read_role: bool,
    },
    /// What [`BoardCall::LogPage`] lists: messages in chronological (oldest-first) order, and
    /// whether older matching messages exist before the first item returned.
    LogPage {
        messages: Vec<MessageView>,
        has_more: bool,
    },
    Inbox {
        messages: Vec<MessageView>,
        /// The member's place on the board, given with the first read of a pane whose harness
        /// could not be handed it at launch.
        #[serde(default)]
        brief: Option<String>,
        /// The task the member holds, as it stands, given with the first read of a pane that
        /// was not there when the task was read: a harness started again remembers nothing.
        #[serde(default)]
        standing: Option<String>,
        /// How many more messages wait for the member. A member is brought one at a time, each
        /// in a turn of its own, and is brought the next when its turn ends. Always 0 for
        /// the person, who reads everything at once.
        #[serde(default)]
        more: u32,
        /// These are the messages the member was brought earlier in this same turn, given
        /// again because it asked again: an answer that was lost on its way is not a
        /// message lost. Nothing new is among them.
        #[serde(default)]
        again: bool,
    },
    /// A task whose result was accepted.
    Accept {
        task: TaskView,
    },
    /// One task cancelled before completion.
    TaskCancelled {
        task: TaskView,
    },
    /// The calling member's current live role brief and content revision.
    RoleBrief {
        brief: String,
        #[ts(type = "number")]
        revision: u64,
    },
    /// One or more finished or cancelled tasks deleted from the board (with any kept tasks
    /// and the reason each stayed).
    TasksDeleted {
        deleted: Vec<String>,
        #[serde(default)]
        kept: Vec<KeptTask>,
    },
    /// Directory listing of a project's effective specs folder.
    SpecsTree {
        tree: SpecsTreeView,
    },
    /// Contents of one file inside a project's effective specs folder.
    SpecsFile {
        file: SpecsFileView,
    },
    /// A thread's rules, of [`BoardCall::ThreadRulesGet`] or [`BoardCall::ThreadRulesSet`].
    ThreadRules {
        settings: GlobalRulesView,
        /// Each standing member running now whose session is given the changed rules with its next
        /// turn or inbox read (`<project-slug>/@<member>`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<String>>", optional)]
        notified: Vec<String>,
    },
    /// The rule sets of this host: those ConsensFlow offers, then the person's own as they were made.
    RuleSets {
        sets: Vec<RuleSetView>,
        /// The most one block may hold.
        block_max_bytes: u32,
        /// As [`GlobalRulesView::built_in`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        built_in: Option<GlobalRules>,
    },
    /// The rule set as it was saved, and all of them with it, as [`BoardReply::RuleSets`] has them.
    RuleSetSaved {
        set: RuleSetView,
        sets: Vec<RuleSetView>,
        block_max_bytes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        built_in: Option<GlobalRules>,
    },
    /// The rule set that was deleted, and all that are left, as [`BoardReply::RuleSets`] has them.
    RuleSetDeleted {
        id: String,
        sets: Vec<RuleSetView>,
        block_max_bytes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        built_in: Option<GlobalRules>,
    },
    /// The person's Default Team on this host, and the revision a save of it names; no `members`
    /// where none was ever saved.
    DefaultTeam {
        members: Option<Vec<MemberSpec>>,
        #[serde(default)]
        revision: Option<String>,
    },
    /// The Default Team as it was saved, and each project whose team was changed with it.
    DefaultTeamSaved {
        members: Vec<MemberSpec>,
        revision: String,
        #[serde(default)]
        updated_projects: Vec<String>,
    },
    /// The person's Default Counsel on this host; none where none was ever saved.
    DefaultCounsel {
        config: Option<DefaultCounsel>,
    },
    /// The members a call added or changed.
    Members {
        members: Vec<MemberView>,
    },
    /// Rendered plain-text screen of a member's live or kept ended terminal (unmasked).
    Screen {
        member: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task: Option<String>,
        text: String,
    },
    /// Project-scoped CF4 Memory search hits (`[OE-05]`).
    MemorySearch {
        hits: Vec<MemorySearchHit>,
        total_matched: u32,
        truncated: bool,
    },
    /// Non-sensitive acknowledgment for `BoardCall::MemorySave` (never contains `summary`).
    MemorySaved {
        saved: MemorySavedAck,
    },
    /// Non-sensitive acknowledgment for `BoardCall::MemoryWithdraw` (never contains `summary`).
    MemoryWithdrawn {
        withdrawn: MemoryWithdrawnAck,
    },
    /// Reply from `BoardCall::BrowserRun` (`BCU-08`).
    BrowserAction {
        result: BrowserActionResult,
    },
    /// Reply from `BoardCall::BrowserDiagnose` (`BCU-08`).
    BrowserDiagnostic {
        result: BrowserDiagnosticResult,
    },
    /// Reply from `BoardCall::DesktopRun` (`BCU-09`).
    DesktopRun {
        result: DesktopReply,
    },
    /// Reply from `BoardCall::DesktopStatus` (`BCU-09`, `T-1929`).
    DesktopStatus {
        snapshot: DesktopLeaseSnapshot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        availability: Option<crate::desktop::DesktopAvailability>,
    },
    /// Reply from `BoardCall::DesktopDone` (`BCU-09`).
    DesktopDone {
        snapshot: DesktopLeaseSnapshot,
    },
    /// Reply from `BoardCall::NativeSpecList` (`[NS-01]`).
    NativeSpecs {
        specs: Vec<NativeSpecSummary>,
    },
    /// Reply from `BoardCall::NativeSpecGet` and Native Spec write operations (`[NS-01]`).
    NativeSpec {
        spec: NativeSpecView,
    },
    /// Reply from `BoardCall::NativeSpecExport` (`[NS-04]`).
    NativeSpecExport {
        bundle: SpecExportBundle,
    },
    /// What [`BoardCall::ProjectRetryQuota`] did: the number of blocks it started one attempt on,
    /// before any of them succeeded or failed.
    QuotaRetries {
        requested: u32,
    },
    /// The rounds [`BoardCall::ConsensusList`] found, each with what the caller may read of it.
    ConsensusRounds {
        rounds: Vec<ConsensusRoundView>,
    },
    /// The rounds [`BoardCall::ConsensusSearch`] found.
    ConsensusSearch {
        rounds: Vec<ConsensusRoundSummary>,
        /// How many match in all, on the pages before this one as well.
        total_matches: u32,
        /// More match below these.
        has_more: bool,
    },
    /// One round, as a call read or left it, with what the caller may read of it.
    ConsensusRound {
        round: ConsensusRoundView,
        /// Nothing was recorded, as the round asks something the caller had not read yet: `round`
        /// holds the question and context as they are now. After an amendment that is the round's
        /// question; for a follow-up or a check, `round.question` is the further question or the
        /// claim.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        amended: bool,
    },
    /// Every routine of the project ([`BoardCall::RoutineList`]).
    Routines {
        routines: Vec<RoutineView>,
    },
    /// A page of a routine's runs ([`BoardCall::RoutineRuns`]).
    RoutineRuns {
        runs: Vec<RoutineRunView>,
        /// More runs are before these.
        has_more: bool,
    },
    /// The next three times a schedule runs at ([`BoardCall::RoutinePreview`]).
    RoutinePreview {
        #[ts(type = "Array<number>")]
        next_at_ms: Vec<u64>,
    },
    /// One routine, as a call left it.
    Routine {
        routine: RoutineView,
    },
    RoutineRemoved {
        #[ts(type = "number")]
        id: i64,
    },
}

/// `T-<n>` for a task's number.
pub fn task_label(id: i64) -> String {
    format!("T-{id}")
}

/// `m-<n>` for a message's number.
pub fn message_label(id: i64) -> String {
    format!("m-{id}")
}

/// The number in `T-<n>` or `m-<n>` (the letter and dash may be left out).
pub fn parse_label(prefix: char, text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text
        .strip_prefix(prefix)
        .or_else(|| text.strip_prefix(prefix.to_ascii_lowercase()))
        .or_else(|| text.strip_prefix(prefix.to_ascii_uppercase()))
        .map_or(text, |rest| rest.strip_prefix('-').unwrap_or(rest));
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::routines::{RoutineRunState, RoutineWeekday};

    #[test]
    fn labels_read_back_with_or_without_their_letter() {
        assert_eq!(task_label(7), "T-7");
        assert_eq!(parse_label('T', "T-7"), Some(7));
        assert_eq!(parse_label('T', "t-7"), Some(7));
        assert_eq!(parse_label('T', "7"), Some(7));
        assert_eq!(parse_label('m', "m-12"), Some(12));
        assert_eq!(parse_label('T', "T-0"), None);
        assert_eq!(parse_label('T', "T-x"), None);
    }

    /// `apps/ui/src/app/roles.ts` mirrors `MemberRole`'s capability methods line-for-line for all
    /// stored roles, and lists the exact selectable roles in `SELECTABLE_ROLES`.
    #[test]
    fn windows_role_table_matches_rust_capabilities() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/ui/src/app/roles.ts");
        let text = std::fs::read_to_string(path).unwrap();
        let mut seen = 0usize;
        for role in MemberRole::STORED_ALL {
            let prefix = format!("  {}: {{", role.word());
            let line = text
                .lines()
                .find(|line| line.starts_with(&prefix))
                .unwrap_or_else(|| panic!("missing role {:?} in {path}", role.word()));
            let expected = format!(
                "  {}: {{ coordinates: {}, outlivesTasks: {}, takesTasks: {}, slotCap: {} }},",
                role.word(),
                role.coordinates(),
                role.outlives_tasks(),
                role.takes_tasks(),
                role.slot_cap(),
            );
            assert_eq!(line, expected, "capability mismatch for role {} in {path}", role.word());
            seen += 1;
        }
        assert_eq!(seen, MemberRole::STORED_ALL.len());

        let start = "export const SELECTABLE_ROLES: readonly SelectableMemberRole[] = [";
        let block = text
            .split_once(start)
            .and_then(|(_, rest)| rest.split_once("];"))
            .map(|(block, _)| block)
            .unwrap_or_else(|| panic!("no SELECTABLE_ROLES in {path}"));
        let ui_selectable: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
        let rust_selectable: Vec<&str> = MemberRole::ALL.iter().map(|r| r.word()).collect();
        assert_eq!(ui_selectable, rust_selectable, "SELECTABLE_ROLES in {path} differs from MemberRole::ALL");
    }

    #[test]
    fn member_role_parsing_projection_and_capabilities() {
        assert_eq!(MemberRole::ALL.len(), 9);
        assert_eq!(MemberRole::STORED_ALL.len(), 10);
        assert_eq!(MemberRole::TAKING.len(), 7);
        assert!(!MemberRole::ALL.contains(&MemberRole::Advisor));
        assert!(!MemberRole::TAKING.contains(&MemberRole::Advisor));
        assert!(MemberRole::STORED_ALL.contains(&MemberRole::Advisor));
        assert_eq!(MemberRole::from_word("advisor"), None);
        assert_eq!(MemberRole::from_stored_word("advisor"), Some(MemberRole::Advisor));
        assert_eq!(MemberRole::Advisor.word(), "advisor");
        assert!(!MemberRole::Advisor.is_selectable());
        assert_eq!(MemberRole::Advisor.effective(), MemberRole::Architect);
        for role in MemberRole::ALL {
            assert!(role.is_selectable());
            assert_eq!(role.effective(), role);
            assert_eq!(MemberRole::from_word(role.word()), Some(role));
            assert_eq!(MemberRole::from_stored_word(role.word()), Some(role));
        }
        assert_eq!(MemberRole::Chief.slot_cap(), 1);
        assert_eq!(MemberRole::Counsel.slot_cap(), 12);
        for role in MemberRole::STORED_ALL {
            let taking = MemberRole::TAKING.contains(&role.effective());
            assert_eq!(role.coordinates(), role == MemberRole::Chief);
            assert_eq!(role.outlives_tasks(), !taking);
            assert_eq!(role.takes_tasks(), taking);
            if taking {
                assert_eq!(role.slot_cap(), 5);
            }
        }
        // No serde(alias): `"advisor"` stays `Advisor` on wire so callers reject retired input explicitly.
        assert_eq!(serde_json::from_str::<MemberRole>("\"advisor\"").unwrap(), MemberRole::Advisor);
        assert_eq!(serde_json::to_string(&MemberRole::Advisor).unwrap(), "\"advisor\"");
    }

    #[test]
    fn retired_roles_states_and_requests_are_rejected() {
        use serde_json::{from_value, json};

        assert_eq!(MemberRole::from_word("lead"), None);
        assert_eq!(MemberRole::from_stored_word("lead"), None);
        assert!(from_value::<MemberRole>(json!("lead")).is_err());
        for state in ["reopened", "checked"] {
            assert!(from_value::<TaskState>(json!(state)).is_err(), "{state}");
        }
        for wire in [
            json!({"call": "globalRulesGet"}),
            json!({"call": "globalRulesSet", "all": "x"}),
            json!({"call": "taskAssign", "task_id": "T-1", "role": "lead"}),
            json!({"call": "taskCheck", "task_id": "T-1", "what": "Reviewed"}),
            json!({"call": "teamNotify"}),
        ] {
            assert!(from_value::<BoardCall>(wire.clone()).is_err(), "{wire}");
        }
        assert!(from_value::<BoardReply>(json!({"reply":"teamNotified", "notified":[]})).is_err());
    }

    #[test]
    fn obsolete_fields_cannot_silently_change_a_write() {
        use serde_json::{from_value, json};

        for (request, fields, value) in [
            (json!({"call":"taskNew", "title":"Fix", "brief":"Do it"}), ["for_feature", "forFeature"], "T-1"),
            (json!({"call":"memberRemove", "name":"w1"}), ["handover_to", "handoverTo"], "chief"),
        ] {
            from_value::<BoardCall>(request.clone()).unwrap();
            for field in fields {
                let mut stale = request.clone();
                stale[field] = json!(value);
                let error = from_value::<BoardCall>(stale).unwrap_err();
                assert!(error.to_string().contains(field), "{error}");
            }
        }
    }

    #[test]
    fn routes_require_a_resolved_tier_and_preserve_fallback() {
        use serde_json::{from_value, json, to_value};

        let wire = json!({"role":"designer", "tier":"standard", "asked":"complex"});
        let route = from_value::<RouteView>(wire.clone()).unwrap();
        assert_eq!(route.tier, Tier::Standard);
        assert_eq!(route.asked, Some(Tier::Complex));
        assert_eq!(to_value(route).unwrap(), wire);
        assert!(from_value::<RouteView>(json!({"role":"designer", "tier":null})).is_err());
        assert!(from_value::<RouteView>(json!({"role":"designer"})).is_err());
    }

    /// One call of every kind [`BoardCall`] has; a test below fails when a kind is missing.
    pub(crate) fn one_call_of_each_kind() -> Vec<BoardCall> {
        let s = || "x".to_owned();
        vec![
            BoardCall::ProjectLookup { dir: s() },
            BoardCall::ProjectList,
            BoardCall::ProjectResume,
            BoardCall::ProjectRetryQuota,
            BoardCall::ProjectClose,
            BoardCall::ProjectArchive,
            BoardCall::ProjectRestore,
            BoardCall::ProjectStart { sessions: Vec::new(), dir: s(), name: None, members: Vec::new(), rules: None },
            BoardCall::ProjectThreadStart { name: s(), description: None, fork: true, rules: None },
            BoardCall::ProjectRename { name: s(), workspace: false },
            BoardCall::ProjectDescribe { description: s() },
            BoardCall::ProjectAutoQuotaRecovery { enabled: true },
            BoardCall::ProjectRemove { expected_store_id: Some(7), allow_delete_store: Some(false) },
            BoardCall::Harnesses,
            BoardCall::Models { harness: s(), refresh: false },
            BoardCall::MemberAdd {
                session_id: None,
                name: s(),
                role: MemberRole::Worker,
                tier: None,
                harness: s(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                is_consensus_coordinator: false,
                in_consensus: false,
            },
            BoardCall::MemberChange {
                name: s(),
                new_name: None,
                harness: s(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
            },
            BoardCall::MemberSwitch {
                name: s(),
                harness: s(),
                model: None,
                effort: None,
                read: None,
                now: false,
                skip_history: false,
            },
            BoardCall::MemberSwitchNow { name: s() },
            BoardCall::MemberRetry { name: s(), key: RetryKey { incident: 1, version: 1 } },
            BoardCall::MemberVerifyAccess { name: s(), key: RetryKey { incident: 1, version: 1 } },
            BoardCall::MemberRetrySchedule { name: s(), key: RetryKey { incident: 1, version: 1 }, at_ms: None },
            BoardCall::MemberRetryCancel { name: s(), key: RetryKey { incident: 1, version: 1 } },
            BoardCall::History {
                message_id: None,
                of: None,
                page: None,
                find: None,
                tools: false,
                before: None,
                limit: None,
                participant: None,
                dialogue: false,
            },
            BoardCall::MemberTier { name: s(), tier: Tier::Standard },
            BoardCall::MemberRemove { name: s() },
            BoardCall::MemberStop { name: s() },
            BoardCall::MemberStart { name: s() },
            BoardCall::Show { tasks: None },
            BoardCall::Say { to: s(), body: s(), task_id: None },
            BoardCall::TaskNew {
                title: s(),
                brief: s(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: false,
            },
            BoardCall::TaskAssign { task_id: s(), member: None, role: None, tier: None },
            BoardCall::TaskEdit { task_id: s(), brief: None, needs: None, checks: None },
            BoardCall::TaskShow { task_id: None },
            BoardCall::TaskAccept { task_id: s(), outcome: None },
            BoardCall::TaskRework { task_id: s(), note: s() },
            BoardCall::TaskFinish { task_id: None, result: s(), outcome: None, memory: None },
            BoardCall::TaskCancel { task_id: s(), reason: None },
            BoardCall::Inbox,
            BoardCall::ForYou,
            BoardCall::Started,
            BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
            BoardCall::MidTurnCheck,
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: None,
            },
            BoardCall::Ask { question: s(), task_id: None },
            BoardCall::Answer { message_id: s(), body: s() },
            BoardCall::RoleBrief,
            BoardCall::TaskDelete { task_id: s() },
            BoardCall::TasksDeleteFinished,
            BoardCall::SpecsTree,
            BoardCall::SpecsFile { path: s() },
            BoardCall::RuleSetsList,
            BoardCall::RuleSetSave { id: None, expected_revision: None, name: s(), rules: GlobalRules::default() },
            BoardCall::RuleSetDelete { id: s(), expected_revision: s() },
            BoardCall::ThreadRulesGet,
            BoardCall::ThreadRulesSet {
                expected_revision: Some(s()),
                all: s(),
                roles: Vec::new(),
                consensus_coordinator: s(),
            },
            BoardCall::DefaultTeamGet,
            BoardCall::DefaultTeamSet { expected_revision: None, members: Vec::new() },
            BoardCall::TeamApplyDefault { slots: None },
            BoardCall::DefaultCounselGet,
            BoardCall::DefaultCounselSet { config: DefaultCounsel::default() },
            BoardCall::MemberConsensusSet { name: s(), in_consensus: true },
            BoardCall::ConsensusAsk {
                kind: ConsensusCallKind::First,
                round: None,
                title: None,
                question: Some(s()),
                context: None,
                to: Vec::new(),
                parent: None,
                replace: false,
            },
            BoardCall::ConsensusAmend { round: None, body: s() },
            BoardCall::ConsensusNote { title: s(), question: s(), context: None },
            BoardCall::ConsensusClose { round: None, synthesis: None },
            BoardCall::ConsensusList,
            BoardCall::ConsensusSearch { query: None, before: None, limit: None },
            BoardCall::ConsensusShow { round: None },
            BoardCall::ConsensusReply { round: None, body: s() },
            BoardCall::ConsensusClarify { round: None, body: s() },
            BoardCall::ConsensusSkip { round: None, member: s() },
            BoardCall::ConsensusSummarizeNow { round: None },
            BoardCall::RoutineList,
            BoardCall::RoutineRuns { id: 1, before: None, limit: None },
            BoardCall::RoutinePreview { schedule: a_schedule() },
            BoardCall::RoutineSave { id: None, routine: a_routine() },
            BoardCall::RoutineDraft { routine: a_routine() },
            BoardCall::RoutineSetEnabled { id: 1, enabled: true },
            BoardCall::RoutineRemove { id: 1 },
            BoardCall::RoutineRunNow { id: 1 },
            BoardCall::PromptOpen,
            BoardCall::MembersAdd { members: Vec::new() },
            BoardCall::QuestionDismiss { message_id: s() },
            BoardCall::MessageApprove { message_id: s(), body: None, reviewed: None },
            BoardCall::MessageRevise { message_id: s(), body: s() },
            BoardCall::MessageDecline { message_id: s(), reason: None },
            BoardCall::Screen { member: s(), task_id: None },
            BoardCall::CounselCopy { to: s(), body: s(), source: None },
            BoardCall::MemorySearch {
                query: None,
                task_id: None,
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: None,
            },
            BoardCall::MemorySave {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: None,
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes: None,
            },
            BoardCall::MemoryWithdraw { handle: s() },
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: None,
            },
            BoardCall::DesktopRun { op: DesktopOp::ListApps },
            BoardCall::DesktopStatus,
            BoardCall::DesktopDone,
            BoardCall::NativeSpecList { status: None },
            BoardCall::NativeSpecGet { slug: s() },
            BoardCall::NativeSpecExport { slug: None },
            BoardCall::NativeSpecCreate {
                slug: s(),
                title: s(),
                priority: NativeSpecPriority::Medium,
                objective: s(),
                body_md: s(),
                milestones: Vec::new(),
                criteria: Vec::new(),
            },
            BoardCall::NativeSpecUpdate {
                slug: s(),
                expected_revision: 1,
                title: None,
                priority: None,
                objective: None,
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: Vec::new(),
            },
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
            BoardCall::NativeSpecCriterionAccept { slug: s(), seq: 1, accepted: true },
            BoardCall::NativeSpecLinkTask { slug: s(), task_id: s() },
            BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: s() },
            BoardCall::NativeSpecLinkMemory { slug: s(), handle: s() },
            BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: s() },
        ]
    }

    #[test]
    fn every_board_call_round_trips() {
        for call in one_call_of_each_kind() {
            let wire = serde_json::to_string(&call).unwrap();
            assert_eq!(serde_json::from_str::<BoardCall>(&wire).unwrap(), call);
        }
    }

    /// What was confirmed may be left out, and is then not sent: the call is as it was before.
    #[test]
    fn a_removal_says_what_was_confirmed_only_where_it_is_given() {
        for (wire, expected_store_id, allow_delete_store) in [
            (serde_json::json!({"call": "projectRemove"}), None, None),
            (
                serde_json::json!({"call": "projectRemove", "expected_store_id": 7, "allow_delete_store": false}),
                Some(7),
                Some(false),
            ),
        ] {
            let call = BoardCall::ProjectRemove { expected_store_id, allow_delete_store };
            assert_eq!(serde_json::to_value(&call).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
        }
    }

    #[test]
    fn question_dismiss_names_one_message_and_carries_no_answer() {
        let call = BoardCall::QuestionDismiss { message_id: "m-27".to_owned() };
        let wire = serde_json::json!({"call": "questionDismiss", "message_id": "m-27"});
        assert_eq!(serde_json::to_value(&call).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
        assert!(call.is_durable_mutation() && !call.is_read_only());
    }

    /// The words the window and the host say the Default Team in, and what may be left out.
    #[test]
    fn the_default_team_is_said_in_these_words() {
        use serde_json::{from_value, json, to_value};

        let slot = TeamSlot { role: MemberRole::Frontend, tier: Tier::Complex };
        let slots = json!([{"role": "frontend", "tier": "complex"}]);
        let apply = BoardCall::TeamApplyDefault { slots: Some(vec![slot]) };
        assert_eq!(to_value(&apply).unwrap(), json!({"call": "teamApplyDefault", "slots": slots}));
        for (short, call) in [
            (json!({"call": "teamApplyDefault"}), BoardCall::TeamApplyDefault { slots: None }),
            (
                json!({"call": "defaultTeamSet", "members": []}),
                BoardCall::DefaultTeamSet { expected_revision: None, members: Vec::new() },
            ),
        ] {
            assert_eq!(from_value::<BoardCall>(short).unwrap(), call);
        }
        let never = BoardReply::DefaultTeam { members: None, revision: None };
        assert_eq!(to_value(&never).unwrap(), json!({"reply": "defaultTeam", "members": null, "revision": null}));
        let saved =
            BoardReply::DefaultTeamSaved { members: Vec::new(), revision: "r1".to_owned(), updated_projects: vec![] };
        let wire = json!({"reply": "defaultTeamSaved", "members": [], "revision": "r1", "updated_projects": []});
        assert_eq!(to_value(&saved).unwrap(), wire);
    }

    /// The words the window and the host say the Default Counsel in, and what may be left out.
    #[test]
    fn the_default_counsel_is_said_in_these_words() {
        use serde_json::{from_value, json, to_value};

        use crate::default_counsel::{DefaultCoordinatorSpec, DefaultCounselSpec};

        let config = DefaultCounsel {
            coordinator: Some(DefaultCoordinatorSpec {
                harness: "claude".to_owned(),
                model: Some("opus".to_owned()),
                effort: Some("high".to_owned()),
                model_name: Some("Opus".to_owned()),
                args: vec!["--verbose".to_owned()],
            }),
            counsels: vec![DefaultCounselSpec {
                name: "c1".to_owned(),
                harness: "codex".to_owned(),
                model: None,
                effort: None,
                model_name: None,
                args: Vec::new(),
                in_consensus: true,
            }],
        };
        let wire = json!({
            "coordinator": {
                "harness": "claude", "model": "opus", "effort": "high", "modelName": "Opus", "args": ["--verbose"]
            },
            "counsels": [{
                "name": "c1", "harness": "codex", "model": null, "effort": null, "modelName": null, "args": [],
                "inConsensus": true
            }]
        });
        let set = BoardCall::DefaultCounselSet { config: config.clone() };
        assert_eq!(to_value(&set).unwrap(), json!({"call": "defaultCounselSet", "config": wire}));
        let short = json!({"call": "defaultCounselSet", "config": {"counsels": [{"name": "c1", "harness": "codex"}]}});
        let BoardCall::DefaultCounselSet { config: short } = from_value(short).unwrap() else { panic!("a set") };
        assert_eq!(short.coordinator, None);
        assert_eq!(short.counsels, [DefaultCounselSpec { in_consensus: false, ..config.counsels[0].clone() }]);

        let saved = BoardReply::DefaultCounsel { config: Some(config) };
        assert_eq!(to_value(&saved).unwrap(), json!({"reply": "defaultCounsel", "config": wire}));
        let never = BoardReply::DefaultCounsel { config: None };
        assert_eq!(to_value(&never).unwrap(), json!({"reply": "defaultCounsel", "config": null}));
    }

    /// The consensus marks are left off a call and a spec that has neither, so what was sent
    /// before them reads as it did; a member's view always says both.
    #[test]
    fn consensus_marks_are_said_only_where_they_are_set() {
        use serde_json::{from_value, json, to_value};

        let mut add = json!({
            "call": "memberAdd", "name": "c1", "role": "counsel", "tier": null, "harness": "claude", "model": null,
            "effort": null, "read": null, "args": []
        });
        let plain: BoardCall = from_value(add.clone()).unwrap();
        assert!(matches!(plain, BoardCall::MemberAdd { is_consensus_coordinator: false, in_consensus: false, .. }));
        assert_eq!(to_value(&plain).unwrap(), add);
        add["is_consensus_coordinator"] = json!(true);
        let coordinator: BoardCall = from_value(add.clone()).unwrap();
        assert!(matches!(
            coordinator,
            BoardCall::MemberAdd { is_consensus_coordinator: true, in_consensus: false, .. }
        ));
        assert_eq!(to_value(&coordinator).unwrap(), add);

        let mut spec = json!({
            "name": "c1", "role": "counsel", "harness": "claude", "model": null, "effort": null, "read": null,
            "args": [], "tier": null
        });
        assert_eq!(to_value(from_value::<MemberSpec>(spec.clone()).unwrap()).unwrap(), spec);
        spec["inConsensus"] = json!(true);
        let opted_in: MemberSpec = from_value(spec.clone()).unwrap();
        assert!(opted_in.in_consensus && !opted_in.is_consensus_coordinator);
        assert_eq!(to_value(&opted_in).unwrap(), spec);
        assert_eq!(
            to_value(BoardCall::MemberConsensusSet { name: "c1".to_owned(), in_consensus: false }).unwrap(),
            json!({"call": "memberConsensusSet", "name": "c1", "in_consensus": false})
        );
    }

    /// The shortest form of each call of a round, and a reply's mark of an amendment not seen yet.
    #[test]
    fn consensus_calls_leave_out_what_has_a_default() {
        use serde_json::{from_value, json, to_value};

        for (wire, call) in [
            (json!({"call": "consensusClose"}), BoardCall::ConsensusClose { round: None, synthesis: None }),
            (json!({"call": "consensusShow", "round": 3}), BoardCall::ConsensusShow { round: Some(3) }),
            (json!({"call": "consensusReply", "body": "Yes."}), {
                BoardCall::ConsensusReply { round: None, body: "Yes.".to_owned() }
            }),
            (json!({"call": "consensusSummarizeNow"}), BoardCall::ConsensusSummarizeNow { round: None }),
            (json!({"call": "consensusSearch"}), {
                BoardCall::ConsensusSearch { query: None, before: None, limit: None }
            }),
            (json!({"call": "consensusSearch", "query": "SQLite", "before": 7, "limit": 5}), {
                BoardCall::ConsensusSearch { query: Some("SQLite".to_owned()), before: Some(7), limit: Some(5) }
            }),
        ] {
            assert_eq!(from_value::<BoardCall>(wire.clone()).unwrap(), call);
            assert_eq!(to_value(&call).unwrap(), wire);
        }
        let ask: BoardCall = from_value(json!({"call": "consensusAsk", "question": "Which?"})).unwrap();
        assert!(
            matches!(&ask, BoardCall::ConsensusAsk { kind: ConsensusCallKind::First, to, replace: false, .. } if to.is_empty())
        );
        assert_eq!(to_value(&ask).unwrap(), json!({"call": "consensusAsk", "kind": "first", "question": "Which?"}));
        assert!(from_value::<BoardCall>(json!({"call": "consensusSkip"})).is_err(), "a skip names its member");

        let round = ConsensusRoundView {
            number: 1,
            title: "Store".to_owned(),
            question: "Which?".to_owned(),
            context: String::new(),
            version: 2,
            state: crate::ConsensusRoundState::Active,
            followup_count: 0,
            opened_at_ms: None,
            synthesis: None,
            parent: None,
            created_at_ms: 1,
            updated_at_ms: 2,
            closed_at_ms: None,
            participants: Vec::new(),
            entries: Vec::new(),
        };
        let told = to_value(BoardReply::ConsensusRound { round: round.clone(), amended: true }).unwrap();
        assert_eq!((&told["reply"], &told["amended"]), (&json!("consensusRound"), &json!(true)));
        let plain = to_value(BoardReply::ConsensusRound { round, amended: false }).unwrap();
        assert!(plain.get("amended").is_none());

        let summary = ConsensusRoundSummary {
            number: 7,
            title: "Store".to_owned(),
            state: crate::ConsensusRoundState::Closed,
            version: 2,
            targeted_count: 3,
            answered_count: 2,
            has_synthesis: true,
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        let found = BoardReply::ConsensusSearch { rounds: vec![summary], total_matches: 4, has_more: true };
        let wire = json!({
            "reply": "consensusSearch",
            "rounds": [{
                "number": 7, "title": "Store", "state": "closed", "version": 2, "targetedCount": 3,
                "answeredCount": 2, "hasSynthesis": true, "createdAtMs": 1, "updatedAtMs": 2
            }],
            "total_matches": 4, "has_more": true
        });
        assert_eq!(to_value(&found).unwrap(), wire);
        assert_eq!(from_value::<BoardReply>(wire).unwrap(), found);
        let search = BoardCall::ConsensusSearch { query: None, before: None, limit: None };
        assert!(search.is_read_only() && !search.is_durable_mutation());
    }

    fn a_schedule() -> RoutineSchedule {
        RoutineSchedule {
            days: vec![RoutineWeekday::Monday, RoutineWeekday::Friday],
            times: vec!["09:30".to_owned()],
            timezone: "Europe/Bucharest".to_owned(),
        }
    }

    fn a_routine() -> RoutineSpec {
        RoutineSpec {
            name: "Morning check".to_owned(),
            prompt: "What changed?".to_owned(),
            members: vec!["c1".to_owned()],
            coordinated: false,
            schedule: a_schedule(),
            timeout_minutes: 45,
            enabled: true,
        }
    }

    /// What a routine is on the wire: what is not there is left out, and the replies read back.
    #[test]
    fn routine_calls_leave_out_what_has_a_default() {
        use serde_json::{from_value, json, to_value};

        let routine = json!({
            "name": "Morning check", "prompt": "What changed?", "members": ["c1"], "coordinated": false,
            "schedule": {"days": ["monday", "friday"], "times": ["09:30"], "timezone": "Europe/Bucharest"},
            "timeoutMinutes": 45, "enabled": true
        });
        for (wire, call) in [
            (json!({"call": "routineList"}), BoardCall::RoutineList),
            (json!({"call": "routineRuns", "id": 4}), BoardCall::RoutineRuns { id: 4, before: None, limit: None }),
            (json!({"call": "routineSave", "routine": routine}), {
                BoardCall::RoutineSave { id: None, routine: a_routine() }
            }),
            (json!({"call": "routineSave", "id": 4, "routine": routine}), {
                BoardCall::RoutineSave { id: Some(4), routine: a_routine() }
            }),
            (json!({"call": "routineDraft", "routine": routine}), BoardCall::RoutineDraft { routine: a_routine() }),
        ] {
            assert_eq!(from_value::<BoardCall>(wire.clone()).unwrap(), call);
            assert_eq!(to_value(&call).unwrap(), wire);
        }

        let ran = RoutineRunView {
            id: 9,
            slot_at_ms: None,
            started_at_ms: 10,
            ended_at_ms: Some(20),
            state: RoutineRunState::NoReply,
            round: Some(3),
            asked: 1,
            answered: 0,
            note: None,
        };
        let shown = RoutineView {
            id: 4,
            routine: a_routine(),
            problem: None,
            auto_paused: false,
            next_run_at_ms: None,
            running: false,
            last_run: Some(ran.clone()),
        };
        let run = json!({"id": 9, "startedAtMs": 10, "endedAtMs": 20, "state": "no_reply", "round": 3, "asked": 1, "answered": 0});
        for (reply, wire) in [
            (BoardReply::Routine { routine: shown }, {
                let view = json!({"id": 4, "routine": routine, "autoPaused": false, "running": false, "lastRun": run});
                json!({"reply": "routine", "routine": view})
            }),
            (BoardReply::RoutineRuns { runs: vec![ran], has_more: true }, {
                json!({"reply": "routineRuns", "runs": [run], "has_more": true})
            }),
            (BoardReply::RoutinePreview { next_at_ms: vec![1, 2, 3] }, {
                json!({"reply": "routinePreview", "next_at_ms": [1, 2, 3]})
            }),
        ] {
            assert_eq!(to_value(&reply).unwrap(), wire);
            assert_eq!(from_value::<BoardReply>(wire).unwrap(), reply);
        }
    }

    /// `BCC-05`: a hook asks for its team news with no revision, and says it handed one on with
    /// it; its revision is a word, so that no reader loses a digit of it. Only looks, either way.
    #[test]
    fn team_news_is_asked_and_told_by_its_revision_and_only_looks() {
        let asked = BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false };
        let wire = serde_json::json!({"call": "teamNews"});
        assert_eq!(serde_json::to_value(&asked).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), asked);
        let compacted = BoardCall::TeamNews { told: None, compacted: true, starts: false, ends: false };
        let wire = serde_json::json!({"call": "teamNews", "compacted": true});
        assert_eq!(serde_json::to_value(&compacted).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), compacted);
        let starting = BoardCall::TeamNews { told: None, compacted: true, starts: true, ends: false };
        let wire = serde_json::json!({"call": "teamNews", "compacted": true, "starts": true});
        assert_eq!(serde_json::to_value(&starting).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), starting);
        let ending = BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: true };
        let wire = serde_json::json!({"call": "teamNews", "ends": true});
        assert_eq!(serde_json::to_value(&ending).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), ending);
        let told = BoardCall::TeamNews { told: Some("00ab".to_owned()), compacted: false, starts: false, ends: false };
        let wire = serde_json::json!({"call": "teamNews", "told": "00ab"});
        assert_eq!(serde_json::to_value(&told).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), told);
        for call in [asked, compacted, starting, ending, told] {
            assert!(call.is_read_only() && !call.is_durable_mutation(), "{call:?}");
        }
        let news = BoardReply::TeamNews { news: Some("Your team".to_owned()), revision: Some("00ab".to_owned()) };
        let wire = serde_json::json!({"reply": "teamNews", "news": "Your team", "revision": "00ab"});
        assert_eq!(serde_json::to_value(&news).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardReply>(wire).unwrap(), news);
        let none = BoardReply::TeamNews { news: None, revision: None };
        assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({"reply": "teamNews"}));
    }

    /// `m-8191`: a hook asks how many messages wait and is given the number, and that the role is to be
    /// read only where it is. Only looks.
    #[test]
    fn what_waits_in_a_turn_is_asked_and_told_as_a_number_and_only_looks() {
        let wire = serde_json::json!({"call": "midTurnCheck"});
        assert_eq!(serde_json::to_value(BoardCall::MidTurnCheck).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), BoardCall::MidTurnCheck);
        assert!(BoardCall::MidTurnCheck.is_read_only() && !BoardCall::MidTurnCheck.is_durable_mutation());
        let wire = serde_json::json!({"reply": "midTurn", "count": 2});
        let waits = BoardReply::MidTurn { count: 2, read_role: false };
        assert_eq!(serde_json::to_value(&waits).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardReply>(wire).unwrap(), waits);
        let wire = serde_json::json!({"reply": "midTurn", "count": 0, "read_role": true});
        let read_role = BoardReply::MidTurn { count: 0, read_role: true };
        assert_eq!(serde_json::to_value(&read_role).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardReply>(wire).unwrap(), read_role);
    }

    #[test]
    fn an_open_prompt_is_reported_as_a_read_only_call() {
        let wire = serde_json::json!({"call": "promptOpen"});
        assert_eq!(serde_json::to_value(BoardCall::PromptOpen).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), BoardCall::PromptOpen);
        assert!(BoardCall::PromptOpen.is_read_only() && !BoardCall::PromptOpen.is_durable_mutation());
    }

    /// `BCC-03`: an edit's `needs` absent leaves them as they are, and empty clears them: the two
    /// stay apart on the wire. Its brief absent is left out too.
    #[test]
    fn task_edit_keeps_needs_absent_apart_from_needs_cleared() {
        let edit = |brief: Option<&str>, needs: Option<Vec<&str>>| BoardCall::TaskEdit {
            task_id: "T-2".to_owned(),
            brief: brief.map(str::to_owned),
            needs: needs.map(|needs| needs.into_iter().map(str::to_owned).collect()),
            checks: None,
        };
        for (call, wire) in [
            (edit(Some("New"), None), serde_json::json!({"call": "taskEdit", "task_id": "T-2", "brief": "New"})),
            (edit(None, Some(vec![])), serde_json::json!({"call": "taskEdit", "task_id": "T-2", "needs": []})),
            (
                edit(None, Some(vec!["T-3"])),
                serde_json::json!({"call": "taskEdit", "task_id": "T-2", "needs": ["T-3"]}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&call).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
            assert!(call.is_durable_mutation() && !call.is_read_only());
        }
    }

    /// `SC-02`: a folder is looked up with a call that only looks; a project is made by
    /// `projectStart` alone.
    #[test]
    fn project_lookup_names_a_folder_and_only_looks() {
        let call = BoardCall::ProjectLookup { dir: "/work/demo".to_owned() };
        let wire = serde_json::json!({"call": "projectLookup", "dir": "/work/demo"});
        assert_eq!(serde_json::to_value(&call).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
        assert!(call.is_read_only() && !call.is_durable_mutation());
        // An unstaffed project can no longer be asked for.
        let add = serde_json::json!({"call": "projectAdd", "dir": "/work/demo", "name": null});
        assert!(serde_json::from_value::<BoardCall>(add).is_err());
    }

    #[test]
    fn history_omits_the_optional_message_id_for_old_callers() {
        let old = serde_json::json!({"call": "history", "of": null, "page": null, "find": null, "tools": false});
        let call: BoardCall = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(call, BoardCall::History { message_id: None, .. }));
        assert_eq!(serde_json::to_value(call).unwrap(), old);
        let query = serde_json::json!({"call": "history", "message_id": "m-27"});
        let call: BoardCall = serde_json::from_value(query).unwrap();
        assert!(matches!(call, BoardCall::History { message_id: Some(id), .. } if id == "m-27"));
    }

    /// The `"call"` tag a call goes by on the wire.
    pub(crate) fn wire_tag(call: &BoardCall) -> String {
        let value = serde_json::to_value(call).unwrap();
        value["call"].as_str().unwrap_or_else(|| panic!("{call:?} has no call tag: {value}")).to_owned()
    }

    #[test]
    fn one_call_of_each_kind_leaves_none_out() {
        use std::collections::BTreeSet;

        // Every kind of call the type has, as its own TypeScript says them (read from the type,
        // not from a binding on disk, which `scripts/check-bindings.sh` writes afresh).
        let declared: BTreeSet<String> = BoardCall::inline(&ts_rs::Config::new())
            .split("\"call\": \"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next().map(str::to_owned))
            .collect();
        let calls = one_call_of_each_kind();
        let sampled: BTreeSet<String> = calls.iter().map(wire_tag).collect();
        assert_eq!(sampled.len(), calls.len(), "one call of each kind, each once");
        assert_eq!(sampled, declared, "one_call_of_each_kind must hold one call of every kind BoardCall has");
    }

    #[test]
    fn message_view_delivery_receipt_fields_are_additive_and_omitted_when_empty() {
        let base = MessageView {
            id: "m-1".to_owned(),
            from: "chief".to_owned(),
            from_role: None,
            to: "w1".to_owned(),
            task_id: None,
            kind: MessageKind::Note,
            body: "hi".to_owned(),
            reply_to: None,
            created_at_ms: 1_000,
            withheld: None,
            read_at_ms: None,
            unreached: false,
            revision: None,
            truncated: false,
        };
        let value = serde_json::to_value(&base).unwrap();
        assert!(value.get("readAtMs").is_none(), "{value}");
        assert!(value.get("unreached").is_none(), "{value}");
        assert!(value.get("revision").is_none(), "{value}");
        assert!(value.get("truncated").is_none(), "{value}");

        let read = MessageView { read_at_ms: Some(2_000), unreached: true, ..base.clone() };
        let value = serde_json::to_value(&read).unwrap();
        assert_eq!(value["readAtMs"], serde_json::json!(2_000));
        assert_eq!(value["unreached"], serde_json::json!(true));
        let back: MessageView = serde_json::from_value(value).unwrap();
        assert_eq!(back.read_at_ms, Some(2_000));
        assert!(back.unreached);

        // Legacy JSON without either field deserializes to the empty receipt.
        let legacy = serde_json::json!({
            "id": "m-1", "from": "chief", "fromRole": null, "to": "w1", "taskId": null,
            "kind": "note", "body": "hi", "replyTo": null, "createdAtMs": 1000
        });
        let back: MessageView = serde_json::from_value(legacy).unwrap();
        assert_eq!(back.read_at_ms, None);
        assert!(!back.unreached);
        assert_eq!(back.withheld, None);
        assert_eq!(back.revision, None);
    }

    #[test]
    fn native_generation_capabilities_default_to_false_for_older_hosts() {
        let muse = HarnessView {
            id: "muse".to_owned(),
            display_name: "Muse Code".to_owned(),
            installed: true,
            supports_mcp: true,
            can_generate_images: true,
            can_generate_videos: true,
            version: None,
            readiness: None,
            detail: None,
        };
        let mut value = serde_json::to_value(&muse).unwrap();
        assert_eq!(value["canGenerateImages"], serde_json::json!(true));
        assert_eq!(value["canGenerateVideos"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<HarnessView>(value.clone()).unwrap(), muse);

        value.as_object_mut().unwrap().remove("canGenerateVideos");
        let older = serde_json::from_value::<HarnessView>(value.clone()).unwrap();
        assert_eq!(older, HarnessView { can_generate_videos: false, ..muse });
        value.as_object_mut().unwrap().remove("canGenerateImages");
        let oldest = serde_json::from_value::<HarnessView>(value).unwrap();
        assert_eq!(oldest, HarnessView { can_generate_images: false, ..older });
    }

    /// A project's being archived is additive under protocol 22: left off the wire when it is not,
    /// so a project not archived reads byte for byte as before, and one from an older host reads
    /// as not archived. Archiving and restoring change the board, with an `op_id`, and only look
    /// never.
    #[test]
    fn a_project_archived_is_additive_and_its_calls_change_the_board() {
        let project = ProjectView {
            auto_quota_recovery: None,
            slug: "alpha".to_owned(),
            name: "Alpha".to_owned(),
            dir: "/work/alpha".to_owned(),
            description: None,
            paused: true,
            inbox_for_you: None,
            archived: false,
            closed: false,
            workspace: None,
            forked_from: None,
            store_id: None,
        };
        let value = serde_json::to_value(&project).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"slug": "alpha", "name": "Alpha", "dir": "/work/alpha", "description": null, "paused": true})
        );
        assert_eq!(serde_json::from_value::<ProjectView>(value).unwrap(), project, "one from an older host");

        let closed = ProjectView { closed: true, ..project.clone() };
        let value = serde_json::to_value(&closed).unwrap();
        assert_eq!(value["closed"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<ProjectView>(value).unwrap(), closed);

        let thread = ProjectView {
            workspace: Some(WorkspaceRef { id: 3, name: "Site".to_owned() }),
            forked_from: Some("site".to_owned()),
            store_id: Some(7),
            ..project.clone()
        };
        let value = serde_json::to_value(&thread).unwrap();
        assert_eq!(value["workspace"], serde_json::json!({"id": 3, "name": "Site"}));
        assert_eq!(value["forkedFrom"], serde_json::json!("site"));
        assert_eq!(value["storeId"], serde_json::json!(7));
        assert_eq!(serde_json::from_value::<ProjectView>(value).unwrap(), thread);

        let archived = ProjectView { archived: true, ..project };
        let value = serde_json::to_value(&archived).unwrap();
        assert_eq!(value["archived"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<ProjectView>(value).unwrap(), archived);

        for (call, tag) in
            [(BoardCall::ProjectArchive, "projectArchive"), (BoardCall::ProjectRestore, "projectRestore")]
        {
            assert_eq!(serde_json::to_value(&call).unwrap(), serde_json::json!({ "call": tag }));
            assert!(call.is_durable_mutation() && !call.is_read_only(), "{call:?}");
        }
        let reply = BoardReply::ProjectArchived { project: archived.clone() };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["reply"], serde_json::json!("projectArchived"));
        assert_eq!(serde_json::from_value::<BoardReply>(value).unwrap(), reply);
        let value = serde_json::to_value(BoardReply::ProjectRestored { project: archived }).unwrap();
        assert_eq!(value["reply"], serde_json::json!("projectRestored"));
    }

    #[test]
    fn a_spec_update_says_the_revision_it_was_made_from() {
        use serde_json::{from_value, json, to_value};

        let wire = json!({"call": "nativeSpecUpdate", "slug": "auth", "expected_revision": 7, "title": "Sign-in"});
        let call = BoardCall::NativeSpecUpdate {
            slug: "auth".to_owned(),
            expected_revision: 7,
            title: Some("Sign-in".to_owned()),
            priority: None,
            objective: None,
            body_md: None,
            milestones: None,
            criteria: None,
            recheck_seqs: Vec::new(),
        };
        assert_eq!(to_value(&call).unwrap(), wire);
        assert_eq!(from_value::<BoardCall>(wire.clone()).unwrap(), call);

        let mut without = wire;
        without.as_object_mut().unwrap().remove("expected_revision");
        assert!(from_value::<BoardCall>(without).is_err());
    }

    #[test]
    fn a_kept_conversations_heading_names_the_thread_it_was_held_in() {
        use serde_json::{from_value, json, to_value};

        let own = HistoryItemMeta { runs_on: Some("codex".to_owned()), ..Default::default() };
        assert_eq!(to_value(&own).unwrap(), json!({"runsOn": "codex"}));

        let kept = HistoryItemMeta { origin_thread: Some("Billing".to_owned()), ..own };
        let wire = to_value(&kept).unwrap();
        assert_eq!(wire, json!({"runsOn": "codex", "originThread": "Billing"}));
        assert_eq!(from_value::<HistoryItemMeta>(wire).unwrap(), kept);
    }

    /// A thread is started by a call of its own, and a plain rename says nothing of a workspace.
    #[test]
    fn a_threads_start_and_renames_read_as_on_the_wire() {
        for (call, wire) in [
            (
                BoardCall::ProjectRename { name: "Site".to_owned(), workspace: false },
                serde_json::json!({"call": "projectRename", "name": "Site"}),
            ),
            (
                BoardCall::ProjectRename { name: "Site".to_owned(), workspace: true },
                serde_json::json!({"call": "projectRename", "name": "Site", "workspace": true}),
            ),
            (
                BoardCall::ProjectThreadStart {
                    name: "Billing".to_owned(),
                    description: None,
                    fork: false,
                    rules: None,
                },
                serde_json::json!({"call": "projectThreadStart", "name": "Billing", "fork": false}),
            ),
            (
                BoardCall::ProjectThreadStart {
                    name: "Billing".to_owned(),
                    description: None,
                    fork: false,
                    rules: Some(GlobalRules { all: "Be brief.".to_owned(), ..Default::default() }),
                },
                serde_json::json!({
                    "call": "projectThreadStart",
                    "name": "Billing",
                    "fork": false,
                    "rules": { "all": "Be brief.", "roles": [] }
                }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&call).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
            assert!(call.is_durable_mutation() && !call.is_read_only(), "{call:?}");
        }
    }

    /// `T-606`: a draft's revision, the revision an approval reviewed, and a Counsel's revise are
    /// additive: left off the wire when empty, so what an older client sends (and the digest of
    /// its receipt) is as it was.
    #[test]
    fn draft_revisions_are_additive_and_old_approvals_read_as_before() {
        let old = serde_json::json!({"call": "messageApprove", "message_id": "m-7"});
        let call: BoardCall = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(call, BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: None, reviewed: None });
        assert_eq!(serde_json::to_value(&call).unwrap(), old);
        let bound = BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: None, reviewed: Some(2) };
        assert_eq!(
            serde_json::to_value(&bound).unwrap(),
            serde_json::json!({"call": "messageApprove", "message_id": "m-7", "reviewed": 2})
        );
        let revise = BoardCall::MessageRevise { message_id: "m-7".to_owned(), body: "New.".to_owned() };
        let wire = serde_json::json!({"call": "messageRevise", "message_id": "m-7", "body": "New."});
        assert_eq!(serde_json::to_value(&revise).unwrap(), wire);
        assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), revise);
        assert!(revise.is_durable_mutation() && !revise.is_read_only());
        let view = serde_json::json!({
            "id": "m-7", "from": "counsel", "fromRole": "counsel", "to": "chief", "taskId": null,
            "kind": "note", "body": "New.", "replyTo": null, "createdAtMs": 1, "withheld": "pending",
            "revision": 0
        });
        let back: MessageView = serde_json::from_value(view.clone()).unwrap();
        assert_eq!(back.revision, Some(0));
        assert_eq!(serde_json::to_value(&back).unwrap(), view);
    }

    /// `AAD-04`: the answer-queued hint is additive, left off the wire while false.
    #[test]
    fn task_view_answer_queued_is_additive_and_omitted_when_false() {
        let legacy = serde_json::json!({
            "id": "T-1", "title": "Say hi", "state": "waiting", "assignee": "w1", "result": null,
            "changedAtMs": 0, "routed": null
        });
        let base: TaskView = serde_json::from_value(legacy).unwrap();
        assert!(!base.answer_queued);
        assert!(serde_json::to_value(&base).unwrap().get("answerQueued").is_none());
        let queued = TaskView { answer_queued: true, ..base };
        let value = serde_json::to_value(&queued).unwrap();
        assert_eq!(value["answerQueued"], serde_json::json!(true));
        assert!(serde_json::from_value::<TaskView>(value).unwrap().answer_queued);
    }

    /// `TO-01`: an outcome, and the needs held back by one, are additive: left
    /// off the wire when not said, so an older client's calls (and the digests of their receipts)
    /// and an older host's tasks read as they did.
    #[test]
    fn task_outcomes_are_additive_and_omitted_when_not_said() {
        for (outcome, word) in
            [(TaskOutcome::Success, "success"), (TaskOutcome::Partial, "partial"), (TaskOutcome::Blocked, "blocked")]
        {
            assert_eq!((outcome.word(), TaskOutcome::from_word(word)), (word, Some(outcome)));
            assert_eq!(serde_json::to_value(outcome).unwrap(), serde_json::json!(word));
        }
        assert_eq!((TaskOutcome::default(), TaskOutcome::from_word("done")), (TaskOutcome::Success, None));

        let (task_id, result) = ("T-1".to_owned(), "Half of it.".to_owned());
        let calls = |outcome: Option<TaskOutcome>| {
            [
                BoardCall::TaskFinish { task_id: Some(task_id.clone()), result: result.clone(), outcome, memory: None },
                BoardCall::TaskAccept { task_id: task_id.clone(), outcome },
            ]
        };
        let old = [
            serde_json::json!({"call": "taskFinish", "task_id": "T-1", "result": "Half of it."}),
            serde_json::json!({"call": "taskAccept", "task_id": "T-1"}),
        ];
        for ((plain, said), old) in calls(None).into_iter().zip(calls(Some(TaskOutcome::Partial))).zip(old) {
            assert_eq!(serde_json::to_value(&plain).unwrap(), old);
            assert_eq!(serde_json::from_value::<BoardCall>(old.clone()).unwrap(), plain);
            let mut wire = old;
            wire["outcome"] = serde_json::json!("partial");
            assert_eq!(serde_json::to_value(&said).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), said);
        }

        let old = serde_json::json!({
            "id": "T-2", "title": "Next", "brief": "", "state": "lined", "assignee": null, "result": null,
            "changedAtMs": 0, "routed": null, "needs": ["T-1"]
        });
        let plain: TaskView = serde_json::from_value(old.clone()).unwrap();
        assert_eq!((plain.outcome, plain.outcome_needs.len()), (None, 0));
        assert_eq!(serde_json::to_value(&plain).unwrap(), old);
        let held = TaskView {
            outcome: Some(TaskOutcome::Blocked),
            outcome_needs: vec![OutcomeNeed { id: task_id, outcome: TaskOutcome::Partial }],
            ..plain
        };
        let wire = serde_json::to_value(&held).unwrap();
        assert_eq!(wire["outcome"], serde_json::json!("blocked"));
        assert_eq!(wire["outcomeNeeds"], serde_json::json!([{"id": "T-1", "outcome": "partial"}]));
        assert_eq!(serde_json::from_value::<TaskView>(wire).unwrap(), held);
    }

    /// The calls on a thread's rules and their reply on the wire: a save holds every block, and
    /// `notified` is additive, left off the wire while empty.
    #[test]
    fn thread_rules_calls_and_reply_on_the_wire() {
        use crate::rules::GLOBAL_RULES_BLOCK_MAX_BYTES;

        let set = BoardCall::ThreadRulesSet {
            expected_revision: Some("r1".to_owned()),
            all: String::new(),
            roles: vec![RoleRules { role: MemberRole::Designer, text: "x".to_owned() }],
            consensus_coordinator: String::new(),
        };
        let wire = serde_json::json!({
            "call": "threadRulesSet", "expected_revision": "r1", "all": "",
            "roles": [{ "role": "designer", "text": "x" }], "consensus_coordinator": ""
        });
        assert_eq!(serde_json::to_value(&set).unwrap(), wire);
        assert!(set.is_durable_mutation() && BoardCall::ThreadRulesGet.is_read_only());
        for block in ["all", "roles", "consensus_coordinator"] {
            let mut without = wire.clone();
            without.as_object_mut().unwrap().remove(block);
            assert!(serde_json::from_value::<BoardCall>(without).is_err(), "{block}");
        }

        let settings = GlobalRulesView {
            rules: GlobalRules { all: "Be brief.".to_owned(), ..Default::default() },
            revision: None,
            block_max_bytes: GLOBAL_RULES_BLOCK_MAX_BYTES as u32,
            built_in: None,
            architect_archive: None,
        };
        let reply = BoardReply::ThreadRules { settings: settings.clone(), notified: Vec::new() };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["reply"], serde_json::json!("threadRules"));
        assert!(value.get("notified").is_none(), "{value}");
        assert_eq!(serde_json::from_value::<BoardReply>(value).unwrap(), reply);

        let told = BoardReply::ThreadRules { settings, notified: vec!["shop/@chief".to_owned()] };
        let value = serde_json::to_value(&told).unwrap();
        assert_eq!(value["notified"], serde_json::json!(["shop/@chief"]));
        assert_eq!(serde_json::from_value::<BoardReply>(value).unwrap(), told);
    }

    /// The calls on the rule sets and their replies on the wire: a save with no `id` makes one, a set
    /// ConsensFlow offers has no `revision`, and the person's own no `about`.
    #[test]
    fn rule_set_calls_and_replies_on_the_wire() {
        use serde_json::json;

        let rules = GlobalRules { all: "Be brief.".to_owned(), ..Default::default() };
        let calls = [
            (BoardCall::RuleSetsList, json!({"call": "ruleSetsList"})),
            (
                BoardCall::RuleSetSave {
                    id: Some("a1".to_owned()),
                    expected_revision: Some("r1".to_owned()),
                    name: "House".to_owned(),
                    rules: rules.clone(),
                },
                json!({
                    "call": "ruleSetSave", "id": "a1", "expected_revision": "r1", "name": "House",
                    "rules": { "all": "Be brief.", "roles": [] }
                }),
            ),
            (
                BoardCall::RuleSetDelete { id: "a1".to_owned(), expected_revision: "r1".to_owned() },
                json!({"call": "ruleSetDelete", "id": "a1", "expected_revision": "r1"}),
            ),
        ];
        for (call, wire) in calls {
            assert_eq!(serde_json::to_value(&call).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardCall>(wire).unwrap(), call);
            assert_eq!(call.is_durable_mutation(), call != BoardCall::RuleSetsList, "{call:?}");
        }
        let made = json!({"call": "ruleSetSave", "name": "House", "rules": {}});
        assert_eq!(
            serde_json::from_value::<BoardCall>(made).unwrap(),
            BoardCall::RuleSetSave {
                id: None,
                expected_revision: None,
                name: "House".to_owned(),
                rules: GlobalRules::default(),
            }
        );
        for incomplete in [
            json!({"call": "ruleSetSave", "name": "House"}),
            json!({"call": "ruleSetSave", "rules": {}}),
            json!({"call": "ruleSetDelete", "id": "a1"}),
        ] {
            assert!(serde_json::from_value::<BoardCall>(incomplete.clone()).is_err(), "{incomplete}");
        }

        let offered = RuleSetView {
            id: "software".to_owned(),
            name: "Software engineering".to_owned(),
            about: Some("For code.".to_owned()),
            built_in: true,
            revision: None,
            rules: rules.clone(),
        };
        let own = RuleSetView {
            id: "a1".to_owned(),
            name: "House".to_owned(),
            about: None,
            built_in: false,
            revision: Some("r1".to_owned()),
            rules,
        };
        let rules = json!({ "all": "Be brief.", "roles": [] });
        let shown = json!([
            { "id": "software", "name": "Software engineering", "about": "For code.", "builtIn": true, "rules": rules },
            { "id": "a1", "name": "House", "builtIn": false, "revision": "r1", "rules": rules },
        ]);
        let sets = vec![offered, own.clone()];
        let replies = [
            (
                BoardReply::RuleSets { sets: sets.clone(), block_max_bytes: 2_500, built_in: None },
                json!({"reply": "ruleSets", "sets": shown, "block_max_bytes": 2500}),
            ),
            (
                BoardReply::RuleSetSaved {
                    set: own,
                    sets: sets.clone(),
                    block_max_bytes: 2_500,
                    built_in: Some(GlobalRules::default()),
                },
                json!({
                    "reply": "ruleSetSaved", "set": shown[1], "sets": shown, "block_max_bytes": 2500,
                    "built_in": { "all": "", "roles": [] }
                }),
            ),
            (
                BoardReply::RuleSetDeleted { id: "a2".to_owned(), sets, block_max_bytes: 2_500, built_in: None },
                json!({"reply": "ruleSetDeleted", "id": "a2", "sets": shown, "block_max_bytes": 2500}),
            ),
        ];
        for (reply, wire) in replies {
            assert_eq!(serde_json::to_value(&reply).unwrap(), wire);
            assert_eq!(serde_json::from_value::<BoardReply>(wire).unwrap(), reply);
        }
    }

    /// `BC-12`: a member's board links are additive. `None` is left off the
    /// wire, so what an older client reads is as it was; a view from an older host, with no
    /// `boardLinks` or with `null`, reads as `None`; and every state and action has its one word.
    #[test]
    fn board_links_are_additive_and_every_state_and_action_round_trips() {
        let states = [
            (BoardLinkState::Connecting, "connecting"),
            (BoardLinkState::AwaitingReceipt, "awaitingReceipt"),
            (BoardLinkState::PromptHeld, "promptHeld"),
            (BoardLinkState::Unverified, "unverified"),
            (BoardLinkState::Lost, "lost"),
            (BoardLinkState::Restarting, "restarting"),
            (BoardLinkState::EndUnconfirmed, "endUnconfirmed"),
            (BoardLinkState::RestartFailed, "restartFailed"),
        ];
        let actions = [
            (BoardLinkAction::None, "none"),
            (BoardLinkAction::BoardRestartsWhenSafe, "boardRestartsWhenSafe"),
            (BoardLinkAction::PersonStopThenStart, "personStopThenStart"),
            (BoardLinkAction::PersonInspect, "personInspect"),
        ];
        for (state, word) in states {
            assert_eq!(serde_json::to_value(state).unwrap(), serde_json::json!(word));
            assert_eq!(serde_json::from_value::<BoardLinkState>(serde_json::json!(word)).unwrap(), state);
        }
        for (action, word) in actions {
            assert_eq!(serde_json::to_value(action).unwrap(), serde_json::json!(word));
            assert_eq!(serde_json::from_value::<BoardLinkAction>(serde_json::json!(word)).unwrap(), action);
        }
        // Each type's TypeScript names exactly the words above: nothing on the wire is left out.
        let words = |ts: String| -> Vec<String> { ts.split('"').skip(1).step_by(2).map(str::to_owned).collect() };
        assert_eq!(words(BoardLinkState::inline(&ts_rs::Config::new())), states.map(|(_, word)| word));
        assert_eq!(words(BoardLinkAction::inline(&ts_rs::Config::new())), actions.map(|(_, word)| word));
        for unknown in ["Lost", "lost-link", "needsPerson", ""] {
            assert!(serde_json::from_value::<BoardLinkState>(serde_json::json!(unknown)).is_err(), "{unknown}");
        }
        assert!(serde_json::from_value::<BoardLinkAction>(serde_json::json!("None")).is_err());

        // A view with no links: no `boardLinks`, or `null`.
        let legacy = serde_json::json!({
            "name": "w3", "role": "worker", "tier": "standard", "harness": "codex", "model": null,
            "args": [], "paneId": null, "running": false, "status": null, "unread": 0, "held": null,
            "stopped": false, "availability": {"state": "available"}
        });
        let old: MemberView = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(old.board_links, None);
        assert!(serde_json::to_value(&old).unwrap().get("boardLinks").is_none());
        let mut null = legacy;
        null["boardLinks"] = serde_json::Value::Null;
        assert_eq!(serde_json::from_value::<MemberView>(null).unwrap().board_links, None);

        // Include a standing member's own link, with its time in epoch milliseconds past 2^32.
        let links: Vec<BoardLinkView> = states
            .iter()
            .zip(actions.iter().cycle())
            .enumerate()
            .map(|(n, ((state, _), (action, _)))| BoardLinkView {
                task: (n > 0).then(|| format!("T-{n}")),
                state: *state,
                since_ms: 1_765_500_000_000 + n as u64,
                action: *action,
            })
            .collect();
        let linked = MemberView { board_links: Some(links.clone()), ..old };
        let value = serde_json::to_value(&linked).unwrap();
        assert_eq!(
            value["boardLinks"][0],
            serde_json::json!({"task": null, "state": "connecting", "sinceMs": 1_765_500_000_000_u64, "action": "none"})
        );
        assert_eq!(
            value["boardLinks"][4],
            serde_json::json!({"task": "T-4", "state": "lost", "sinceMs": 1_765_500_000_004_u64, "action": "none"})
        );
        assert_eq!(value["boardLinks"].as_array().map(Vec::len), Some(states.len()));
        let back: MemberView = serde_json::from_value(value).unwrap();
        assert_eq!(back, linked);
        assert_eq!(back.board_links.as_deref(), Some(&links[..]));
        // An empty list is said as one, and is not `None`.
        let empty = MemberView { board_links: Some(Vec::new()), ..linked };
        let value = serde_json::to_value(&empty).unwrap();
        assert_eq!(value["boardLinks"], serde_json::json!([]));
        assert_eq!(serde_json::from_value::<MemberView>(value).unwrap().board_links, Some(Vec::new()));
        // An entry is all four fields: one with no state or no time is refused, not guessed.
        for missing in ["state", "sinceMs", "action"] {
            let mut entry = serde_json::json!({"task": "T-9", "state": "lost", "sinceMs": 1, "action": "none"});
            entry.as_object_mut().unwrap().remove(missing);
            assert!(serde_json::from_value::<BoardLinkView>(entry).is_err(), "{missing}");
        }
        assert!(serde_json::from_value::<BoardLinkView>(
            serde_json::json!({"task": "T-9", "state": "lost", "sinceMs": -1, "action": "none"})
        )
        .is_err());
    }

    /// `QM-15`, `TEAM-9`: a member's availability is the host's one decision, required on every
    /// member: each state in its exact words, a block with its retry key, task, schedule, attempt
    /// and actions, a protected stop or transfer that bars a launch, times past 2^32, and nothing
    /// of the removed backup or cooldown fields. Unknown states, a block without its whole key and
    /// an action not listed are refused, not guessed.
    #[test]
    fn availability_is_one_required_decision_in_its_exact_words() {
        use serde_json::{from_value, json, to_value};
        let words = |ts: String| -> Vec<String> { ts.split('"').skip(1).step_by(2).map(str::to_owned).collect() };
        let config = ts_rs::Config::new();

        let blocked = Availability::Blocked {
            kind: LimitKind::Usage,
            key: RetryKey { incident: 7, version: 3 },
            task: Some("T-21".to_owned()),
            since_ms: 1_765_500_000_000,
            retry_at_ms: Some(1_765_512_000_000),
            retrying: true,
            actions: vec![BlockAction::TryAgain, BlockAction::CancelRetry, BlockAction::Reassign],
        };
        let states = [
            (Availability::Available, json!({"state": "available"})),
            (Availability::Stopped, json!({"state": "stopped"})),
            (Availability::Paused, json!({"state": "paused"})),
            (
                blocked,
                json!({
                    "state": "blocked", "kind": "usage", "key": {"incident": 7, "version": 3}, "task": "T-21",
                    "sinceMs": 1_765_500_000_000_u64, "retryAtMs": 1_765_512_000_000_u64, "retrying": true,
                    "actions": ["tryAgain", "cancelRetry", "reassign"]
                }),
            ),
            // A standing seat's own block, or a worker's whose task was reassigned away, seen by an
            // agent: no task, no schedule, no attempt and nothing it may do, each left off the wire.
            (
                Availability::Blocked {
                    kind: LimitKind::Credit,
                    key: RetryKey { incident: u64::from(u32::MAX) + 1, version: u64::from(u32::MAX) + 2 },
                    task: None,
                    since_ms: 1_765_500_000_000,
                    retry_at_ms: None,
                    retrying: false,
                    actions: Vec::new(),
                },
                json!({
                    "state": "blocked", "kind": "credit",
                    "key": {"incident": 4_294_967_296_u64, "version": 4_294_967_297_u64},
                    "sinceMs": 1_765_500_000_000_u64
                }),
            ),
            // A protected stop, alone or under a transfer of its task, bars a launch: never `available`.
            (Availability::Stopping { task: None, to: None }, json!({"state": "stopping"})),
            (
                Availability::Stopping { task: Some("T-5".to_owned()), to: Some("w2".to_owned()) },
                json!({"state": "stopping", "task": "T-5", "to": "w2"}),
            ),
            (
                Availability::Resting { kind: LimitKind::Model, until_ms: 1_765_586_400_000 },
                json!({"state": "resting", "kind": "model", "untilMs": 1_765_586_400_000_u64}),
            ),
        ];
        for (availability, value) in &states {
            assert_eq!(&to_value(availability).unwrap(), value);
            assert_eq!(&from_value::<Availability>(value.clone()).unwrap(), availability);
        }
        let ts = Availability::decl(&config);
        for state in ["available", "stopped", "paused", "blocked", "stopping", "resting"] {
            assert!(ts.contains(&format!("\"state\": \"{state}\"")), "{ts}");
        }
        assert!(ts.contains("key: RetryKey") && ts.contains("retryAtMs?: number"), "{ts}");
        let key_ts = RetryKey::decl(&config);
        assert!(key_ts.contains("incident: number") && key_ts.contains("version: number"), "{key_ts}");
        assert!(ts.contains("actions?: Array<BlockAction>") && ts.contains("retrying?: boolean"), "{ts}");

        let actions = [
            (BlockAction::TryAgain, "tryAgain"),
            (BlockAction::VerifyAccess, "verifyAccess"),
            (BlockAction::ScheduleRetry, "scheduleRetry"),
            (BlockAction::CancelRetry, "cancelRetry"),
            (BlockAction::Switch, "switch"),
            (BlockAction::Reassign, "reassign"),
        ];
        for (action, word) in actions {
            assert_eq!(
                (to_value(action).unwrap(), from_value::<BlockAction>(json!(word)).unwrap()),
                (json!(word), action)
            );
        }
        assert_eq!(words(BlockAction::inline(&config)), actions.map(|(_, word)| word));
        let kinds = [
            (LimitKind::Usage, "usage"),
            (LimitKind::Credit, "credit"),
            (LimitKind::Rate, "rate"),
            (LimitKind::Model, "model"),
            (LimitKind::Errors, "errors"),
            (LimitKind::Legacy, "legacy"),
        ];
        for (kind, word) in kinds {
            assert_eq!((to_value(kind).unwrap(), from_value::<LimitKind>(json!(word)).unwrap()), (json!(word), kind));
        }
        assert_eq!(words(LimitKind::inline(&config)), kinds.map(|(_, word)| word));

        for refused in [
            json!({"state": "Available"}),
            json!({"state": "cooldown"}),
            json!({"state": "ready"}),
            json!({"state": "blocked", "kind": "usage", "sinceMs": 1}),
            json!({"state": "blocked", "kind": "usage", "incident": 1, "sinceMs": 1}),
            json!({"state": "blocked", "kind": "usage", "key": {"incident": 1}, "sinceMs": 1}),
            json!({"state": "blocked", "kind": "usage", "key": {"version": 1}, "sinceMs": 1}),
            json!({"state": "blocked", "kind": "usage", "key": {"incident": -1, "version": 1}, "sinceMs": 1}),
            json!({
                "state": "blocked", "kind": "usage", "key": {"incident": 1, "version": 1}, "sinceMs": 1,
                "actions": ["useBackup"]
            }),
            json!({"state": "moving", "task": "T-5", "to": "w2"}),
            json!({"state": "resting", "kind": "model"}),
        ] {
            assert!(from_value::<Availability>(refused.clone()).is_err(), "{refused}");
        }
        for unknown in ["useBackup", "start", "TryAgain", ""] {
            assert!(from_value::<BlockAction>(json!(unknown)).is_err(), "{unknown}");
        }

        // Required on every member: a view without it is refused, and it is always sent.
        let member = json!({
            "name": "w3", "role": "worker", "tier": "standard", "harness": "codex", "model": null,
            "args": [], "paneId": null, "running": false, "status": null, "unread": 0, "held": null,
            "stopped": false
        });
        assert!(from_value::<MemberView>(member.clone()).is_err());
        let mut shown = member;
        shown["availability"] = json!({"state": "stopped"});
        let view: MemberView = from_value(shown.clone()).unwrap();
        assert_eq!(view.availability, Availability::Stopped);
        let value = to_value(&view).unwrap();
        assert_eq!(value["availability"], json!({"state": "stopped"}));
        for gone in ["backupOf", "cooldownReason", "cooldownUntilMs", "limit"] {
            assert!(value.get(gone).is_none(), "{gone}: {value}");
        }
        let member_ts = MemberView::decl(&config);
        assert!(member_ts.contains("availability: Availability,"), "{member_ts}");
        assert!(member_ts.contains("limit?: LimitView"), "{member_ts}");
        for gone in ["backupOf", "cooldownReason", "cooldownUntilMs"] {
            assert!(!member_ts.contains(gone), "{gone}: {member_ts}");
        }
    }

    /// `QM-07`: the owner's details of a limit, a held task's refusal and a slot that waits for a
    /// blocked member, each in its exact words, with no backup coverage, next try or "After turn"
    /// move left anywhere on the wire.
    #[test]
    fn limit_details_refusals_and_slot_waits_carry_no_backup() {
        use serde_json::{from_value, json, to_value};
        let config = ts_rs::Config::new();

        // The person's details: a refused attempt with its stated reset, a live rate limit, a pause.
        let details = [
            (
                LimitView {
                    kind: LimitKind::Usage,
                    heading: "Fable limit reached".to_owned(),
                    at_ms: Some(1_765_500_000_000),
                    task: Some("T-21".to_owned()),
                    provider_reset_ms: Some(1_765_512_000_000),
                    pause_until_ms: None,
                },
                json!({
                    "kind": "usage", "heading": "Fable limit reached", "atMs": 1_765_500_000_000_u64,
                    "task": "T-21", "providerResetMs": 1_765_512_000_000_u64
                }),
            ),
            (
                LimitView {
                    kind: LimitKind::Rate,
                    heading: "Rate limited by provider".to_owned(),
                    at_ms: None,
                    task: Some("T-9".to_owned()),
                    provider_reset_ms: None,
                    pause_until_ms: None,
                },
                json!({"kind": "rate", "heading": "Rate limited by provider", "task": "T-9"}),
            ),
            (
                LimitView {
                    kind: LimitKind::Model,
                    heading: "Model unavailable".to_owned(),
                    at_ms: None,
                    task: None,
                    provider_reset_ms: None,
                    pause_until_ms: Some(1_765_586_400_000),
                },
                json!({"kind": "model", "heading": "Model unavailable", "pauseUntilMs": 1_765_586_400_000_u64}),
            ),
        ];
        for (limit, value) in &details {
            assert_eq!(&to_value(limit).unwrap(), value);
            assert_eq!(&from_value::<LimitView>(value.clone()).unwrap(), limit);
        }
        assert!(from_value::<LimitView>(json!({"heading": "Rate limited by provider"})).is_err());
        let limit_ts = LimitView::decl(&config);
        assert!(!limit_ts.contains("coverage") && !limit_ts.contains("next"), "{limit_ts}");

        // Held with its blocked member, a reassignment's stages, and its provenance once made.
        let coverages = [
            (Coverage::Held { not_moved_to: None }, json!({"state": "held"})),
            (Coverage::Held { not_moved_to: Some("w2".to_owned()) }, json!({"state": "held", "notMovedTo": "w2"})),
            (Coverage::Moving { to: "w2".to_owned() }, json!({"state": "moving", "to": "w2"})),
            (Coverage::Blocked { to: "w2".to_owned() }, json!({"state": "blocked", "to": "w2"})),
            (
                Coverage::Moved { to: "w4".to_owned(), by: Some("chief".to_owned()) },
                json!({"state": "moved", "to": "w4", "by": "chief"}),
            ),
            (Coverage::Moved { to: "fe2".to_owned(), by: None }, json!({"state": "moved", "to": "fe2"})),
        ];
        for (coverage, value) in &coverages {
            assert_eq!(&to_value(coverage).unwrap(), value);
            assert_eq!(&from_value::<Coverage>(value.clone()).unwrap(), coverage);
        }
        for refused in
            [json!({"state": "swapped", "runsOn": "w1-b"}), json!({"state": "moved"}), json!({"state": "Held"})]
        {
            assert!(from_value::<Coverage>(refused.clone()).is_err(), "{refused}");
        }
        let task = json!({
            "id": "T-21", "title": "Build", "state": "working", "assignee": "w1", "result": null,
            "changedAtMs": 1, "routed": null
        });
        let plain: TaskView = from_value(task).unwrap();
        assert!(to_value(&plain).unwrap().get("refusal").is_none());
        let held = TaskView {
            refusal: Some(TaskRefusalView {
                member: "w1".to_owned(),
                heading: "On hold".to_owned(),
                at_ms: 1_765_500_000_000,
                coverage: Coverage::Held { not_moved_to: None },
            }),
            ..plain
        };
        let value = to_value(&held).unwrap();
        assert_eq!(
            value["refusal"],
            json!({"member": "w1", "heading": "On hold", "atMs": 1_765_500_000_000_u64, "coverage": {"state": "held"}})
        );
        assert_eq!(from_value::<TaskView>(value).unwrap(), held);

        // A task in line for a slot whose members are blocked, beside the other waits.
        let waits = [
            (SlotWait::Empty, json!({"reason": "empty"})),
            (SlotWait::Stopped { member: "w1".to_owned() }, json!({"reason": "stopped", "member": "w1"})),
            (
                SlotWait::Busy { member: "w1".to_owned(), holding: vec!["T-3".to_owned()] },
                json!({"reason": "busy", "member": "w1", "holding": ["T-3"]}),
            ),
            (
                SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(1_765_586_400_000) },
                json!({"reason": "resting", "member": "w1", "until_ms": 1_765_586_400_000_u64}),
            ),
            (SlotWait::QuotaThreshold { member: "w1".to_owned() }, json!({"reason": "quotaThreshold", "member": "w1"})),
            (SlotWait::Blocked { member: "w1, w2".to_owned() }, json!({"reason": "blocked", "member": "w1, w2"})),
        ];
        for (wait, value) in &waits {
            assert_eq!(&to_value(wait).unwrap(), value);
            assert_eq!(&from_value::<SlotWait>(value.clone()).unwrap(), wait);
        }
        assert!(from_value::<SlotWait>(json!({"reason": "blocked"})).is_err());

        // A terminal and a pending Switch say nothing of a backup's move or swap.
        let terminal = TerminalView {
            task: Some("T-9".to_owned()),
            pane_id: "pane-9".to_owned(),
            running: true,
            status: None,
            held: None,
            launch_warning: None,
            harness: None,
        };
        let mut wire = json!({"task": "T-9", "paneId": "pane-9", "running": true, "status": null, "held": null});
        assert_eq!(to_value(&terminal).unwrap(), wire);
        // A launch that lacked something says so, and only then.
        wire["launchWarning"] = json!("No hooks.");
        let warned = TerminalView { launch_warning: Some("No hooks.".to_owned()), ..terminal };
        assert_eq!(to_value(&warned).unwrap(), wire);
        assert_eq!(from_value::<TerminalView>(wire.clone()).unwrap(), warned);
        // What runs in it, where the host says it.
        wire["harness"] = json!("grok");
        let of_grok = TerminalView { harness: Some("grok".to_owned()), ..warned };
        assert_eq!(to_value(&of_grok).unwrap(), wire);
        assert_eq!(from_value::<TerminalView>(wire).unwrap(), of_grok);
        assert!(!TerminalView::decl(&config).contains("movingTo"));
        assert!(!PendingSwitchView::decl(&config).contains("swap"));
    }

    /// `QM-05`..`QM-07`, `QM-10`, `QM-11`: the person's Try again, Verify access, Schedule retry (at a chosen
    /// time or the provider's reliable reset), reschedule and cancel each carry the whole
    /// [`RetryKey`] their view showed, copied as it is, and change the board with a receipt, as
    /// Retry all does. A call without its whole key is refused before it reaches the board; one
    /// whose key a replacement schedule or an attempt has since moved on is the host's to refuse,
    /// by this one comparison. The backup calls and a retry from a message are gone.
    #[test]
    fn owner_recovery_calls_carry_their_retry_key_and_keep_receipts() {
        use serde_json::{from_value, json, to_value};
        let config = ts_rs::Config::new();
        let name = || "w1".to_owned();
        let key = RetryKey { incident: 7, version: 3 };
        let far = RetryKey { incident: u64::from(u32::MAX) + 1, version: u64::from(u32::MAX) + 2 };
        let calls = [
            (
                BoardCall::MemberRetry { name: name(), key },
                json!({"call": "memberRetry", "name": "w1", "key": {"incident": 7, "version": 3}}),
            ),
            (
                BoardCall::MemberVerifyAccess { name: name(), key },
                json!({"call": "memberVerifyAccess", "name": "w1", "key": {"incident": 7, "version": 3}}),
            ),
            (
                BoardCall::MemberRetrySchedule { name: name(), key, at_ms: None },
                json!({"call": "memberRetrySchedule", "name": "w1", "key": {"incident": 7, "version": 3}}),
            ),
            (
                BoardCall::MemberRetrySchedule { name: name(), key, at_ms: Some(1_765_512_000_000) },
                json!({
                    "call": "memberRetrySchedule", "name": "w1", "key": {"incident": 7, "version": 3},
                    "at_ms": 1_765_512_000_000_u64
                }),
            ),
            (
                BoardCall::MemberRetryCancel { name: name(), key: far },
                json!({
                    "call": "memberRetryCancel", "name": "w1",
                    "key": {"incident": 4_294_967_296_u64, "version": 4_294_967_297_u64}
                }),
            ),
            (BoardCall::ProjectRetryQuota, json!({"call": "projectRetryQuota"})),
        ];
        for (call, wire) in &calls {
            assert_eq!(&to_value(call).unwrap(), wire);
            assert_eq!(&from_value::<BoardCall>(wire.clone()).unwrap(), call);
            assert!(call.is_durable_mutation() && !call.is_read_only(), "{call:?}");
        }
        for refused in [
            json!({"call": "memberRetry", "name": "w1"}),
            json!({"call": "memberRetry", "name": "w1", "incident": 7}),
            json!({"call": "memberRetry", "name": "w1", "key": {"incident": 7}}),
            json!({"call": "memberVerifyAccess", "name": "w1"}),
            json!({"call": "memberVerifyAccess", "name": "w1", "key": {"version": 3}}),
            json!({"call": "memberVerifyAccess", "name": "w1", "key": {"incident": 7}}),
            json!({"call": "memberRetrySchedule", "name": "w1", "key": {"version": 3}, "at_ms": 1}),
            json!({"call": "memberRetryCancel", "name": "w1", "key": {"incident": 7, "version": -1}}),
            json!({"call": "memberRetryCancel", "key": {"incident": 7, "version": 3}}),
            json!({"call": "memberToBackup", "name": "w1", "now": false}),
            json!({"call": "memberBackup", "of": "w1", "harness": "codex", "model": null}),
        ] {
            assert!(from_value::<BoardCall>(refused.clone()).is_err(), "{refused}");
        }
        let call_ts = BoardCall::decl(&config);
        for tag in
            ["memberRetry", "memberVerifyAccess", "memberRetrySchedule", "memberRetryCancel", "projectRetryQuota"]
        {
            assert!(call_ts.contains(&format!("\"call\": \"{tag}\"")), "{tag}: {call_ts}");
        }
        for gone in ["memberToBackup", "memberBackup", "backup_of"] {
            assert!(!call_ts.contains(gone), "{gone}: {call_ts}");
        }
        assert!(call_ts.contains("key: RetryKey") && call_ts.contains("at_ms?: number"), "{call_ts}");

        // The key a window sends is the one its view showed. Once another window replaced the
        // schedule, or an attempt was claimed or failed, the current key has moved on: the stale
        // window's call no longer matches it, and the host refuses it with nothing done. A replay
        // with the same `op_id` is answered by its receipt instead.
        let view: Availability = from_value(json!({
            "state": "blocked", "kind": "usage", "key": {"incident": 7, "version": 3}, "sinceMs": 1,
            "retryAtMs": 2, "actions": ["tryAgain", "scheduleRetry", "cancelRetry"]
        }))
        .unwrap();
        let Availability::Blocked { key: shown, .. } = view else { panic!("{view:?}") };
        let cancel = BoardCall::MemberRetryCancel { name: name(), key: shown };
        let BoardCall::MemberRetryCancel { key: sent, .. } = from_value(to_value(&cancel).unwrap()).unwrap() else {
            panic!("{cancel:?}")
        };
        assert_eq!(sent, key, "the current key matches");
        for moved_on in [RetryKey { version: 4, ..key }, RetryKey { incident: 8, version: 1 }] {
            assert_ne!(sent, moved_on, "a replacement schedule, an attempt or a new incident moves the key on");
        }

        // Each answers with the member as it stands, its availability with it; Retry all with its count.
        let member: MemberView = from_value(json!({
            "name": "w1", "role": "worker", "tier": "standard", "harness": "codex", "model": null,
            "args": [], "paneId": null, "running": false, "status": null, "unread": 0, "held": null,
            "stopped": false,
            "availability": {
                "state": "blocked", "kind": "usage", "key": {"incident": 7, "version": 4}, "sinceMs": 1,
                "retrying": true
            }
        }))
        .unwrap();
        let reply = BoardReply::Member { member };
        let value = to_value(&reply).unwrap();
        assert_eq!(value["member"]["availability"]["retrying"], json!(true));
        assert_eq!(value["member"]["availability"]["key"], json!({"incident": 7, "version": 4}));
        assert_eq!(from_value::<BoardReply>(value).unwrap(), reply);
        let retried = BoardReply::QuotaRetries { requested: 2 };
        assert_eq!(to_value(&retried).unwrap(), json!({"reply": "quotaRetries", "requested": 2}));

        // No retry from a message, nor a backup on a removed member.
        let reply_ts = BoardReply::decl(&config);
        for gone in ["held_retry", "HeldRetry", "moves?:", "MoveView", "backup:"] {
            assert!(!reply_ts.contains(gone), "{gone}: {reply_ts}");
        }
        let removed = BoardReply::MemberRemoved { name: name() };
        let value = to_value(&removed).unwrap();
        assert_eq!(value, json!({"reply": "memberRemoved", "name": "w1"}));
        assert_eq!(from_value::<BoardReply>(value).unwrap(), removed);
    }

    /// `TEAM-4`, `TEAM-5`: a task is given on by role and tier, its own route's when neither is
    /// named, or to a member the person names; a task, and a project's staff, name no backup.
    #[test]
    fn task_assign_routes_by_role_and_tier_or_names_a_member() {
        use serde_json::{from_value, json, to_value};
        let assign = |member: Option<&str>, role: Option<MemberRole>, tier: Option<Tier>| BoardCall::TaskAssign {
            task_id: "T-5".to_owned(),
            member: member.map(str::to_owned),
            role,
            tier,
        };
        for (call, wire) in [
            (assign(Some("w2"), None, None), json!({"call": "taskAssign", "task_id": "T-5", "member": "w2"})),
            (
                assign(None, Some(MemberRole::Worker), Some(Tier::Complex)),
                json!({"call": "taskAssign", "task_id": "T-5", "role": "worker", "tier": "complex"}),
            ),
            (
                assign(None, Some(MemberRole::Designer), None),
                json!({"call": "taskAssign", "task_id": "T-5", "role": "designer"}),
            ),
            (assign(None, None, None), json!({"call": "taskAssign", "task_id": "T-5"})),
        ] {
            assert_eq!(to_value(&call).unwrap(), wire);
            assert_eq!(from_value::<BoardCall>(wire).unwrap(), call);
            assert!(call.is_durable_mutation() && !call.is_read_only());
        }
        assert!(from_value::<BoardCall>(json!({"call": "taskAssign", "task_id": "T-5", "tier": "top"})).is_err());

        let spec = MemberSpec {
            name: "w2".to_owned(),
            role: MemberRole::Worker,
            harness: "codex".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            tier: Some(Tier::Complex),
            is_consensus_coordinator: false,
            in_consensus: false,
        };
        let value = to_value(&spec).unwrap();
        assert!(value.get("backupOf").is_none(), "{value}");
        assert_eq!(from_value::<MemberSpec>(value).unwrap(), spec);
        assert!(!MemberSpec::decl(&ts_rs::Config::new()).contains("backupOf"));
    }

    #[test]
    fn continue_session_id_is_optional_on_the_wire() {
        use serde_json::{from_value, json, to_value};

        assert_eq!((crate::MIN_PROTOCOL_VERSION, crate::PROTOCOL_VERSION), (35, 35));
        let start = json!({"call":"projectStart","dir":"/work","name":null,"members":[]});
        let hire = json!({"call":"memberAdd","name":"peer","role":"counsel","tier":null,
                          "harness":"pi","model":null,"effort":null,"read":null,"args":[]});
        let sessions = json!([{"member":"chief","sessionId":"one"},{"member":"peer","sessionId":"two"}]);
        for (mut wire, field, value) in [(start, "sessions", sessions), (hire, "session_id", json!("two"))] {
            let fresh = from_value::<BoardCall>(wire.clone()).unwrap();
            assert_eq!(to_value(&fresh).unwrap(), wire);
            wire[field] = value;
            let resumed = from_value::<BoardCall>(wire.clone()).unwrap();
            assert_ne!(fresh, resumed);
            assert_eq!(to_value(&resumed).unwrap(), wire);
        }
        assert!(from_value::<MemberSessionSpec>(json!({"member":"chief","sessionId":"one","fork":true})).is_err());
    }

    /// Protocol 22 switch readiness/rest/outcomes: `Off::Starting`, `PendingSwitchView`,
    /// `MemberView.{at_rest, pending_switch}`, `BoardCall::MemberSwitchNow`, and
    /// `BoardReply::MemberSwitched.start` (`SwitchStart`) round-trip on JSON and TS while older
    /// payloads keep reading cleanly.
    #[test]
    fn protocol_22_switch_readiness_and_outcomes_round_trip() {
        use serde_json::{from_value, json, to_value};
        let config = ts_rs::Config::new();
        let words = |ts: String| -> Vec<String> { ts.split('"').skip(1).step_by(2).map(str::to_owned).collect() };

        // `Off::Starting` serializes as `"starting"` and matches its TypeScript union.
        let offs = [
            (Off::Stopped, "stopped"),
            (Off::Paused, "paused"),
            (Off::Starting, "starting"),
            (Off::Ready, "ready"),
            (Off::Ended, "ended"),
        ];
        for (off, word) in offs {
            assert_eq!(to_value(off).unwrap(), json!(word));
            assert_eq!(from_value::<Off>(json!(word)).unwrap(), off);
        }
        assert_eq!(words(Off::inline(&config)), offs.map(|(_, word)| word));

        // `BoardCall::MemberSwitchNow` is non-read-only and non-durable.
        let call = BoardCall::MemberSwitchNow { name: "chief".to_owned() };
        let call_wire = json!({"call": "memberSwitchNow", "name": "chief"});
        assert_eq!(to_value(&call).unwrap(), call_wire);
        assert_eq!(from_value::<BoardCall>(call_wire).unwrap(), call);
        assert!(!call.is_durable_mutation() && !call.is_read_only());

        // `PendingSwitchView` omits what is `None` and round-trips when populated.
        let bare = PendingSwitchView {
            to: "pi (openai/gpt-5.6-luna · low)".to_owned(),
            skip_history: true,
            ..Default::default()
        };
        let bare_wire = json!({"to": "pi (openai/gpt-5.6-luna · low)", "skipHistory": true});
        assert_eq!(to_value(&bare).unwrap(), bare_wire);
        assert_eq!(from_value::<PendingSwitchView>(bare_wire).unwrap(), bare);
        let waiting = PendingSwitchView {
            harness: Some("pi".to_owned()),
            model: Some("openai/gpt-5.6-luna".to_owned()),
            effort: Some("low".to_owned()),
            waiting_on: Some("working".to_owned()),
            ..bare.clone()
        };
        let waiting_wire = json!({
            "to": "pi (openai/gpt-5.6-luna · low)",
            "harness": "pi",
            "model": "openai/gpt-5.6-luna",
            "effort": "low",
            "skipHistory": true,
            "waitingOn": "working"
        });
        assert_eq!(to_value(&waiting).unwrap(), waiting_wire);
        assert_eq!(from_value::<PendingSwitchView>(waiting_wire).unwrap(), waiting);
        let pending_ts = PendingSwitchView::decl(&config);
        assert!(pending_ts.contains("skipHistory: boolean"), "{pending_ts}");
        for optional in ["harness", "model", "effort", "waitingOn"] {
            assert!(pending_ts.contains(&format!("{optional}?: string")), "{pending_ts}");
        }

        // A `MemberView` payload without `atRest` or `pendingSwitch` defaults cleanly.
        let legacy = json!({
            "name": "chief", "role": "chief", "tier": null, "harness": "claude", "model": null,
            "args": [], "paneId": "pane-1", "running": true, "status": null, "unread": 0, "held": null,
            "stopped": false, "availability": {"state": "available"}
        });
        let old: MemberView = from_value(legacy).unwrap();
        assert!(!old.at_rest);
        assert_eq!(old.pending_switch, None);
        assert!(to_value(&old).unwrap().get("pendingSwitch").is_none());

        let populated = MemberView { at_rest: true, pending_switch: Some(waiting.clone()), ..old };
        let pop_wire = to_value(&populated).unwrap();
        assert_eq!(pop_wire["atRest"], json!(true));
        assert_eq!(pop_wire["pendingSwitch"]["waitingOn"], json!("working"));
        assert_eq!(from_value::<MemberView>(pop_wire).unwrap(), populated);

        // Every `SwitchStart` variant round-trips on JSON and in `BoardReply::MemberSwitched`.
        let starts = [
            (SwitchStart::Deferred, json!({"kind": "deferred"})),
            (SwitchStart::HandoverQueued, json!({"kind": "handoverQueued"})),
            (SwitchStart::Spawned, json!({"kind": "spawned"})),
            (
                SwitchStart::NotStarted { why: "project is paused".to_owned() },
                json!({"kind": "notStarted", "why": "project is paused"}),
            ),
            (
                SwitchStart::StartFailed { why: "claude is not installed".to_owned() },
                json!({"kind": "startFailed", "why": "claude is not installed"}),
            ),
        ];
        for (start, expected) in &starts {
            assert_eq!(&to_value(start).unwrap(), expected);
            assert_eq!(&from_value::<SwitchStart>(expected.clone()).unwrap(), start);
            let reply = BoardReply::MemberSwitched { member: populated.clone(), start: Some(start.clone()) };
            let wire = to_value(&reply).unwrap();
            assert_eq!(&wire["start"], expected);
            assert_eq!(from_value::<BoardReply>(wire).unwrap(), reply);
        }
        assert!(from_value::<SwitchStart>(json!({"kind": "unknown"})).is_err());
        let start_ts = SwitchStart::decl(&config);
        for tag in ["deferred", "handoverQueued", "spawned", "notStarted", "startFailed"] {
            assert!(start_ts.contains(&format!("\"{tag}\"")), "{start_ts}");
        }
    }

    /// `ITCS-01`: Protocol 22 additive inspection & counsel-copy wire contract.
    /// Every new field omits cleanly when `None`/`false` and legacy payloads deserialize identically.
    #[test]
    fn protocol_22_inspection_and_counsel_copy_wire_contract() {
        use serde_json::{from_value, json, to_value};
        let config = ts_rs::Config::new();

        // `BoardTaskFilter` words and round-trip.
        for (filter, word) in [(BoardTaskFilter::Active, "active"), (BoardTaskFilter::Waiting, "waiting")] {
            assert_eq!((filter.word(), BoardTaskFilter::from_word(word)), (word, Some(filter)));
            assert_eq!(to_value(filter).unwrap(), json!(word));
            assert_eq!(from_value::<BoardTaskFilter>(json!(word)).unwrap(), filter);
        }
        assert_eq!(BoardTaskFilter::from_word("all"), None);
        assert!(from_value::<BoardTaskFilter>(json!("all")).is_err());

        // `BoardCall::Show { tasks: None }` is 100% wire-compatible with unit `{"call":"show"}`.
        let show_plain = BoardCall::Show { tasks: None };
        let show_wire = json!({"call": "show"});
        assert_eq!(to_value(&show_plain).unwrap(), show_wire);
        assert_eq!(from_value::<BoardCall>(show_wire).unwrap(), show_plain);
        assert_eq!(from_value::<BoardCall>(json!({"call": "show", "tasks": null})).unwrap(), show_plain);
        assert!(show_plain.is_read_only() && !show_plain.is_durable_mutation());
        for (filter, word) in [(BoardTaskFilter::Active, "active"), (BoardTaskFilter::Waiting, "waiting")] {
            let filtered = BoardCall::Show { tasks: Some(filter) };
            let wire = json!({"call": "show", "tasks": word});
            assert_eq!(to_value(&filtered).unwrap(), wire);
            assert_eq!(from_value::<BoardCall>(wire).unwrap(), filtered);
        }

        // `BoardCall::LogPage`: old payload without `compact`/`message_id` round-trips identically.
        let old_log = json!({"call": "logPage", "limit": 50});
        let parsed_log: BoardCall = from_value(old_log.clone()).unwrap();
        assert_eq!(
            parsed_log,
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: Some(50),
                find: None,
                compact: false,
                message_id: None,
            }
        );
        assert_eq!(to_value(&parsed_log).unwrap(), old_log);
        let compact_log = BoardCall::LogPage {
            task_id: Some("T-5".to_owned()),
            before_id: None,
            limit: Some(25),
            find: Some("auth".to_owned()),
            compact: true,
            message_id: Some("m-42".to_owned()),
        };
        let compact_wire = json!({"call": "logPage", "task_id": "T-5", "limit": 25, "find": "auth", "compact": true, "message_id": "m-42"});
        assert_eq!(to_value(&compact_log).unwrap(), compact_wire);
        assert_eq!(from_value::<BoardCall>(compact_wire).unwrap(), compact_log);

        // `BoardCall::History`: `participant` and `dialogue` omit when unset and round-trip when set.
        let old_hist = json!({"call": "history", "of": "chief", "page": 1, "find": null, "tools": false});
        let parsed_hist: BoardCall = from_value(old_hist.clone()).unwrap();
        assert!(matches!(parsed_hist, BoardCall::History { participant: None, dialogue: false, .. }));
        assert_eq!(to_value(&parsed_hist).unwrap(), old_hist);
        let filtered_hist = BoardCall::History {
            message_id: None,
            of: Some("chief".to_owned()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: Some(50),
            participant: Some("you".to_owned()),
            dialogue: true,
        };
        let hist_wire = to_value(&filtered_hist).unwrap();
        assert_eq!(hist_wire["participant"], json!("you"));
        assert_eq!(hist_wire["dialogue"], json!(true));
        assert_eq!(from_value::<BoardCall>(hist_wire).unwrap(), filtered_hist);

        // `BoardCall::CounselCopy`: durable mutation, optional `source`.
        let bare_copy =
            BoardCall::CounselCopy { to: "counsel2".to_owned(), body: "Check this.".to_owned(), source: None };
        let bare_wire = json!({"call": "counselCopy", "to": "counsel2", "body": "Check this."});
        assert_eq!(to_value(&bare_copy).unwrap(), bare_wire);
        assert_eq!(from_value::<BoardCall>(bare_wire).unwrap(), bare_copy);
        assert!(bare_copy.is_durable_mutation() && !bare_copy.is_read_only());
        let sourced_copy = BoardCall::CounselCopy {
            to: "counsel2".to_owned(),
            body: "Check this.".to_owned(),
            source: Some("from @counsel1".to_owned()),
        };
        let sourced_wire =
            json!({"call": "counselCopy", "to": "counsel2", "body": "Check this.", "source": "from @counsel1"});
        assert_eq!(to_value(&sourced_copy).unwrap(), sourced_wire);
        assert_eq!(from_value::<BoardCall>(sourced_wire).unwrap(), sourced_copy);

        // `MessageView::truncated` and `BoardReply::Message.queued_while_working`: additive & omitted when false.
        let legacy_msg = json!({
            "id": "m-9", "from": "chief", "fromRole": "chief", "to": "w1", "taskId": "T-1",
            "kind": "note", "body": "hello", "replyTo": null, "createdAtMs": 42
        });
        let view: MessageView = from_value(legacy_msg.clone()).unwrap();
        assert!(!view.truncated);
        assert!(to_value(&view).unwrap().get("truncated").is_none());
        let trunc = MessageView { truncated: true, ..view.clone() };
        let trunc_wire = to_value(&trunc).unwrap();
        assert_eq!(trunc_wire["truncated"], json!(true));
        assert_eq!(from_value::<MessageView>(trunc_wire).unwrap(), trunc);

        let legacy_reply = json!({"reply": "message", "message": legacy_msg});
        let reply: BoardReply = from_value(legacy_reply).unwrap();
        assert_eq!(reply, BoardReply::Message { message: view.clone(), queued_while_working: false });
        let reply_wire = to_value(&reply).unwrap();
        assert!(reply_wire.get("queued_while_working").is_none(), "{reply_wire}");
        assert_eq!(reply_wire, json!({"reply": "message", "message": to_value(&view).unwrap()}));
        let queued_reply = BoardReply::Message { message: view, queued_while_working: true };
        let queued_wire = to_value(&queued_reply).unwrap();
        assert_eq!(queued_wire["queued_while_working"], json!(true));
        assert_eq!(from_value::<BoardReply>(queued_wire).unwrap(), queued_reply);

        // TS declarations expose the new optional fields cleanly.
        let call_ts = BoardCall::decl(&config);
        assert!(call_ts.contains("tasks?: BoardTaskFilter"), "{call_ts}");
        assert!(call_ts.contains("\"call\": \"counselCopy\""), "{call_ts}");
        let msg_ts = MessageView::decl(&config);
        assert!(msg_ts.contains("truncated?: boolean"), "{msg_ts}");
        let reply_ts = BoardReply::decl(&config);
        assert!(reply_ts.contains("queued_while_working?: boolean"), "{reply_ts}");
    }

    #[test]
    fn memory_checks_and_blind_wire_fields_are_additive_and_round_trip() {
        use serde_json::{from_value, json, to_value};
        let config = ts_rs::Config::default();

        // Legacy TaskNew/TaskEdit/TaskFinish/TaskView omit new fields and parse cleanly.
        let old_new = json!({
            "call": "taskNew", "title": "Fix", "brief": "Do it", "assignee": null, "tier": null, "role": null, "needs": null
        });
        let parsed_new: BoardCall = from_value(old_new.clone()).unwrap();
        assert!(matches!(parsed_new, BoardCall::TaskNew { checks: None, specs: None, blind: false, .. }));
        assert_eq!(to_value(&parsed_new).unwrap(), old_new);
        let empty_specs_new = BoardCall::TaskNew {
            title: "Fix".to_owned(),
            brief: "Do it".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: Some(Vec::new()),
            blind: false,
        };
        assert_eq!(to_value(&empty_specs_new).unwrap(), old_new, "empty specs vec must omit wire field");

        let blind_new = BoardCall::TaskNew {
            title: "Audit".to_owned(),
            brief: "Verify behavior.".to_owned(),
            assignee: None,
            tier: Some(Tier::Complex),
            role: Some(MemberRole::Reviewer),
            needs: None,
            after: None,
            checks: Some(vec!["T-10".to_owned(), "T-11".to_owned()]),
            specs: Some(vec!["demo".to_owned(), "other".to_owned()]),
            blind: true,
        };
        let blind_wire = to_value(&blind_new).unwrap();
        assert_eq!(blind_wire["checks"], json!(["T-10", "T-11"]));
        assert_eq!(blind_wire["specs"], json!(["demo", "other"]));
        assert_eq!(blind_wire["blind"], json!(true));
        assert_eq!(from_value::<BoardCall>(blind_wire).unwrap(), blind_new);

        let edit_clear =
            BoardCall::TaskEdit { task_id: "T-2".to_owned(), brief: None, needs: None, checks: Some(Vec::new()) };
        assert_eq!(to_value(&edit_clear).unwrap(), json!({"call": "taskEdit", "task_id": "T-2", "checks": []}));
        assert_eq!(from_value::<BoardCall>(to_value(&edit_clear).unwrap()).unwrap(), edit_clear);

        let contrib = MemoryContribution {
            kind: MemoryKind::Verification,
            topic: MemoryTopic::Test,
            summary: Some("Offline suite green.".to_owned()),
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::Sample),
            attempt: None,
            verdict: Some(MemoryVerdict::Pass),
            supersedes: Some("M-1".to_owned()),
        };
        let finish_mem = BoardCall::TaskFinish {
            task_id: Some("T-5".to_owned()),
            result: "Done.".to_owned(),
            outcome: Some(TaskOutcome::Partial),
            memory: Some(contrib),
        };
        let finish_wire = to_value(&finish_mem).unwrap();
        assert_eq!(finish_wire["memory"]["kind"], json!("verification"));
        assert_eq!(finish_wire["memory"]["verdict"], json!("pass"));
        assert_eq!(finish_wire["memory"]["supersedes"], json!("M-1"));
        assert_eq!(from_value::<BoardCall>(finish_wire).unwrap(), finish_mem);

        // MemorySearch is read-only; MemorySave is a durable mutation.
        let search = BoardCall::MemorySearch {
            query: Some("metric".to_owned()),
            task_id: Some("T-7".to_owned()),
            kind: Some(MemoryKind::Decision),
            topic: Some(MemoryTopic::Choice),
            handle: None,
            history: false,
            limit: Some(5),
        };
        assert!(search.is_read_only() && !search.is_durable_mutation());
        let search_wire = to_value(&search).unwrap();
        assert!(search_wire.get("history").is_none());
        assert_eq!(from_value::<BoardCall>(search_wire).unwrap(), search);

        let save = BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some("Shared folder isolation.".to_owned()),
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::NoneStated),
            attempt: None,
            verdict: None,
            task_id: Some("T-7".to_owned()),
            supersedes: Some("M-1".to_owned()),
        };
        assert!(save.is_durable_mutation() && !save.is_read_only());
        assert_eq!(from_value::<BoardCall>(to_value(&save).unwrap()).unwrap(), save);

        let withdraw = BoardCall::MemoryWithdraw { handle: "M-2".to_owned() };
        assert!(withdraw.is_durable_mutation() && !withdraw.is_read_only());
        let withdraw_wire = to_value(&withdraw).unwrap();
        assert_eq!(withdraw_wire, json!({"call": "memoryWithdraw", "handle": "M-2"}));
        assert_eq!(from_value::<BoardCall>(withdraw_wire).unwrap(), withdraw);

        // TaskView additive checks & blind omit when empty/false.
        let legacy_task = json!({
            "id": "T-2", "title": "Next", "brief": "", "state": "lined", "assignee": null, "result": null,
            "changedAtMs": 0, "routed": null
        });
        let plain: TaskView = from_value(legacy_task.clone()).unwrap();
        assert!(plain.checks.is_empty() && !plain.blind);
        assert_eq!(to_value(&plain).unwrap(), legacy_task);
        let blind_view = TaskView { checks: vec!["T-1".to_owned()], blind: true, ..plain };
        let blind_view_wire = to_value(&blind_view).unwrap();
        assert_eq!(blind_view_wire["checks"], json!(["T-1"]));
        assert_eq!(blind_view_wire["blind"], json!(true));
        assert_eq!(from_value::<TaskView>(blind_view_wire).unwrap(), blind_view);

        // BoardReply variants round-trip.
        let saved_reply = BoardReply::MemorySaved {
            saved: MemorySavedAck {
                handle: "M-1".to_owned(),
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Project,
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                source_task_id: None,
                supersedes: None,
                detached_specs: Vec::new(),
            },
        };
        let saved_wire = to_value(&saved_reply).unwrap();
        assert_eq!(saved_wire["reply"], json!("memorySaved"));
        assert!(saved_wire["saved"].get("summary").is_none());
        assert_eq!(from_value::<BoardReply>(saved_wire).unwrap(), saved_reply);

        let withdrawn_reply = BoardReply::MemoryWithdrawn {
            withdrawn: MemoryWithdrawnAck {
                handle: "M-2".to_owned(),
                withdrawn_at_ms: 1_700_000_000_000,
                withdrawn_by_name: "chief".to_owned(),
                withdrawn_by_role: "chief".to_owned(),
                detached_specs: Vec::new(),
            },
        };
        let withdrawn_wire = to_value(&withdrawn_reply).unwrap();
        assert_eq!(withdrawn_wire["reply"], json!("memoryWithdrawn"));
        assert!(withdrawn_wire["withdrawn"].get("summary").is_none());
        assert_eq!(from_value::<BoardReply>(withdrawn_wire).unwrap(), withdrawn_reply);

        let search_reply = BoardReply::MemorySearch { hits: Vec::new(), total_matched: 0, truncated: false };
        let search_reply_wire = to_value(&search_reply).unwrap();
        assert_eq!(
            search_reply_wire,
            json!({"reply": "memorySearch", "hits": [], "total_matched": 0, "truncated": false})
        );
        assert_eq!(from_value::<BoardReply>(search_reply_wire).unwrap(), search_reply);

        // TS declarations expose the new optional fields & variants.
        let call_ts = BoardCall::decl(&config);
        assert!(call_ts.contains("\"call\": \"memorySearch\""), "{call_ts}");
        assert!(call_ts.contains("\"call\": \"memorySave\""), "{call_ts}");
        assert!(call_ts.contains("\"call\": \"memoryWithdraw\""), "{call_ts}");
        assert!(call_ts.contains("checks?: Array<string>"), "{call_ts}");
        assert!(call_ts.contains("blind?: boolean"), "{call_ts}");
        assert!(call_ts.contains("memory?: MemoryContribution"), "{call_ts}");
        let task_ts = TaskView::decl(&config);
        assert!(task_ts.contains("checks?: Array<string>"), "{task_ts}");
        assert!(task_ts.contains("blind?: boolean"), "{task_ts}");
    }

    #[test]
    fn alpha36_desktop_board_calls_round_trip() {
        use serde_json::{from_value, to_value};
        use ts_rs::TS;

        use crate::desktop::{DesktopActionDisposition, DesktopOp, DesktopReply, DesktopTextMode};
        use crate::lease::DesktopLeaseSnapshot;

        let run = BoardCall::DesktopRun {
            op: DesktopOp::SetText {
                element_handle: "el-7".into(),
                text: "hello".into(),
                mode: DesktopTextMode::Replace,
            },
        };
        assert!(!run.is_read_only() && !run.is_durable_mutation());
        assert_eq!(from_value::<BoardCall>(to_value(&run).unwrap()).unwrap(), run);

        let status = BoardCall::DesktopStatus;
        assert!(status.is_read_only() && !status.is_durable_mutation());
        assert_eq!(from_value::<BoardCall>(to_value(&status).unwrap()).unwrap(), status);

        let done = BoardCall::DesktopDone;
        assert!(!done.is_read_only() && !done.is_durable_mutation());
        assert_eq!(from_value::<BoardCall>(to_value(&done).unwrap()).unwrap(), done);

        let replies = [
            BoardReply::DesktopRun {
                result: DesktopReply {
                    ok: true,
                    target_label: "Desktop · mac".into(),
                    disposition: DesktopActionDisposition::DeliveredVerified,
                    apps: Vec::new(),
                    windows: Vec::new(),
                    root: None,
                    matches: None,
                    frame: None,
                    image: None,
                    truncated: false,
                    incomplete_reason: None,
                    message: "ok".into(),
                    error_code: None,
                },
            },
            BoardReply::DesktopStatus { snapshot: DesktopLeaseSnapshot::default(), availability: None },
            BoardReply::DesktopDone { snapshot: DesktopLeaseSnapshot::default() },
        ];
        for reply in replies {
            let val = to_value(&reply).unwrap();
            assert_eq!(from_value::<BoardReply>(val).unwrap(), reply);
        }

        let config = ts_rs::Config::new();
        let call_ts = BoardCall::decl(&config);
        for variant in ["desktopRun", "desktopStatus", "desktopDone"] {
            assert!(call_ts.contains(&format!("\"call\": \"{variant}\"")), "missing {variant} in {call_ts}");
        }
    }
}
