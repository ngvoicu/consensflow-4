//! The Counsel Consensus Group on the wire: one question asked of several Counsels at once, whose
//! first positions stay sealed from each other until all have answered, then go to the project's
//! Consensus Coordinator together.
//!
//! A project has at most one active round of the Coordinator's own, and one of a routine
//! ([`crate::RoutineRunView`]). A round names who takes part as it starts, so a Counsel that joins the
//! group later is told nothing of the rounds before.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The rounds a board holds at most ([`ConsensusView::rounds`]).
pub const CONSENSUS_RECENT_ROUNDS_LIMIT: usize = 10;
/// The rounds one search brings where it does not say how many.
pub const CONSENSUS_SEARCH_DEFAULT_LIMIT: u32 = 20;
/// The rounds one search brings at most, whatever it asks for.
pub const CONSENSUS_SEARCH_MAX_LIMIT: u32 = 50;

/// Where a round stands. A project has at most one `active` round of the Coordinator's own, and one of
/// a routine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusRoundState {
    /// Asked, and not closed yet.
    Active,
    /// A topic written down for later. Nothing starts it but the Coordinator.
    Noted,
    /// Ended, with its synthesis where one was saved.
    Closed,
    /// Left for another round while it was active. Late replies to it stay on it.
    Superseded,
}

impl ConsensusRoundState {
    pub const ALL: [Self; 4] = [Self::Active, Self::Noted, Self::Closed, Self::Superseded];

    /// The word it is written with, on the wire and in the store.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Noted => "noted",
            Self::Closed => "closed",
            Self::Superseded => "superseded",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.word() == word)
    }
}

/// What the participants of a round are asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusCallKind {
    /// A first position, sealed until the round opens.
    #[default]
    First,
    /// A further question on a round that is open.
    Followup,
    /// A check of a claim made on a round that is open.
    Verify,
}

/// Whether a member of the group owes a reply to a round, or only reads it. Kept as the round
/// started: it is what lets its member read the round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusParticipantRole {
    Targeted,
    Observer,
}

impl ConsensusParticipantRole {
    pub const ALL: [Self; 2] = [Self::Targeted, Self::Observer];

    /// The word it is written with, on the wire and in the store.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Targeted => "targeted",
            Self::Observer => "observer",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.word() == word)
    }
}

/// What a round still waits for from a participant, as the store keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusParticipantStatus {
    /// Its reply is awaited.
    Pending,
    /// It asked the person something, and is not reminded until that is answered.
    WaitingForOwner,
    Answered,
    /// The round goes on without it: the person skipped it or ended the wait, or it left the group
    /// or the team.
    Skipped,
    /// It owes no reply ([`ConsensusParticipantRole::Observer`]).
    Observer,
}

impl ConsensusParticipantStatus {
    pub const ALL: [Self; 5] = [Self::Pending, Self::WaitingForOwner, Self::Answered, Self::Skipped, Self::Observer];

    /// The word it is written with, on the wire and in the store.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::WaitingForOwner => "waiting_for_owner",
            Self::Answered => "answered",
            Self::Skipped => "skipped",
            Self::Observer => "observer",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.word() == word)
    }
}

/// What the person is shown of a participant: its [`ConsensusParticipantStatus`] with what its
/// terminal says now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusParticipantLiveState {
    Working,
    WaitingForOwner,
    Answered,
    Skipped,
    /// Its terminal cannot go on by itself now: it waits for a permission, an answer or a login,
    /// is at a usage or credit limit (a usage limit may be retried at its reset), was stopped, is
    /// paused with its project, reports an error, or did not start
    /// ([`ConsensusParticipantView::block_reason`]).
    Blocked,
    /// Text typed in its terminal and not sent holds its prompt back.
    UnsentDraft,
    /// Its reply is awaited, and its terminal is at rest.
    Idle,
    Observer,
}

/// What a participant wrote on a round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConsensusEntryKind {
    /// Its first position ([`ConsensusCallKind::First`]).
    Position,
    /// A question to the person, never sealed.
    Clarification,
    /// Its reply to a [`ConsensusCallKind::Followup`].
    Followup,
    /// Its reply to a [`ConsensusCallKind::Verify`].
    Verification,
}

impl ConsensusEntryKind {
    pub const ALL: [Self; 4] = [Self::Position, Self::Clarification, Self::Followup, Self::Verification];

    /// The word it is written with, on the wire and in the store.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::Clarification => "clarification",
            Self::Followup => "followup",
            Self::Verification => "verification",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.word() == word)
    }
}

/// One participant of a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConsensusParticipantView {
    /// Its member's name.
    pub member: String,
    pub role: ConsensusParticipantRole,
    pub status: ConsensusParticipantStatus,
    pub live_state: ConsensusParticipantLiveState,
    /// Why it is [`ConsensusParticipantLiveState::Blocked`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub block_reason: Option<String>,
    /// The last version of the question it was given; `0` before it was given any.
    pub seen_version: u32,
    /// The version its last reply answers. Below [`ConsensusRoundView::version`], it was written
    /// before an amendment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub answered_version: Option<u32>,
}

/// One text a participant wrote on a round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConsensusEntryView {
    /// The member who wrote it.
    pub member: String,
    pub kind: ConsensusEntryKind,
    /// The version of the question it answers.
    pub version: u32,
    pub body: String,
    #[ts(type = "number")]
    pub created_at_ms: u64,
}

/// One round: what was asked, of whom, and what came back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConsensusRoundView {
    /// Its number in its project, from 1: what every call names it by.
    pub number: u32,
    pub title: String,
    pub question: String,
    /// The context sent with the question, amendments included; empty when none was.
    pub context: String,
    /// Counts up with each amendment, from 1.
    pub version: u32,
    pub state: ConsensusRoundState,
    /// The automatic follow-ups made since the person last wrote to the Coordinator.
    pub followup_count: u32,
    /// When its first positions were opened to the Coordinator; none while they are sealed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub opened_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub synthesis: Option<String>,
    /// The number of the earlier round this one takes up again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent: Option<u32>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub closed_at_ms: Option<u64>,
    pub participants: Vec<ConsensusParticipantView>,
    /// Oldest first, and only what its reader may read: a sealed position is its writer's and the
    /// person's alone.
    pub entries: Vec<ConsensusEntryView>,
}

/// A round in a line, as a search brings it. It tells its reader no more of the round than
/// [`ConsensusRoundView`] does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConsensusRoundSummary {
    pub number: u32,
    pub title: String,
    pub state: ConsensusRoundState,
    pub version: u32,
    /// The participants whose reply was asked for. A participant is told of itself alone until the
    /// round opens.
    pub targeted_count: u32,
    /// Those of them who replied to what they were last asked.
    pub answered_count: u32,
    pub has_synthesis: bool,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

/// A project's last rounds, as the person is shown them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConsensusView {
    /// The last rounds by number, the active one always among them, the lowest number first. A search
    /// (`consensusSearch`) finds the others.
    pub rounds: Vec<ConsensusRoundView>,
    /// How many rounds the project has in all. Left out by a host from before that search, whose
    /// `rounds` are every one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total_rounds: Option<u32>,
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, to_value};

    use super::*;

    /// The word a state is stored with is its word on the wire, and each reads back as itself.
    #[test]
    fn stored_words_are_the_wire_words() {
        macro_rules! same_words {
            ($($kind:ty),+) => {$(
                for one in <$kind>::ALL {
                    assert_eq!(to_value(one).unwrap(), json!(one.word()));
                    assert_eq!(<$kind>::from_word(one.word()), Some(one));
                }
                assert_eq!(<$kind>::from_word("Active"), None);
            )+};
        }
        same_words!(ConsensusRoundState, ConsensusParticipantRole, ConsensusParticipantStatus, ConsensusEntryKind);
        for (state, word) in [
            (ConsensusParticipantLiveState::WaitingForOwner, "waiting_for_owner"),
            (ConsensusParticipantLiveState::UnsentDraft, "unsent_draft"),
            (ConsensusParticipantLiveState::Blocked, "blocked"),
        ] {
            assert_eq!(to_value(state).unwrap(), json!(word));
        }
        assert_eq!(to_value(ConsensusCallKind::default()).unwrap(), json!("first"));
    }

    /// What is not there yet is left off the wire, and reads back as none.
    #[test]
    fn a_round_under_way_names_only_what_it_has() {
        let round = ConsensusRoundView {
            number: 2,
            title: "Store".to_owned(),
            question: "SQLite or files?".to_owned(),
            context: String::new(),
            version: 1,
            state: ConsensusRoundState::Active,
            followup_count: 0,
            opened_at_ms: None,
            synthesis: None,
            parent: None,
            created_at_ms: 5,
            updated_at_ms: 6,
            closed_at_ms: None,
            participants: vec![ConsensusParticipantView {
                member: "c1".to_owned(),
                role: ConsensusParticipantRole::Targeted,
                status: ConsensusParticipantStatus::Pending,
                live_state: ConsensusParticipantLiveState::Working,
                block_reason: None,
                seen_version: 1,
                answered_version: None,
            }],
            entries: Vec::new(),
        };
        let wire = json!({
            "number": 2, "title": "Store", "question": "SQLite or files?", "context": "", "version": 1,
            "state": "active", "followupCount": 0, "createdAtMs": 5, "updatedAtMs": 6,
            "participants": [{
                "member": "c1", "role": "targeted", "status": "pending", "liveState": "working", "seenVersion": 1
            }],
            "entries": []
        });
        assert_eq!(to_value(&round).unwrap(), wire);
        assert_eq!(from_value::<ConsensusRoundView>(wire).unwrap(), round);
    }

    /// A board of a host from before the search says nothing of how many rounds there are.
    #[test]
    fn a_board_says_how_many_rounds_there_are_where_it_knows() {
        let of_before: ConsensusView = from_value(json!({ "rounds": [] })).unwrap();
        assert_eq!(of_before, ConsensusView::default());
        assert_eq!(to_value(of_before).unwrap(), json!({ "rounds": [] }));
        let bounded = ConsensusView { rounds: Vec::new(), total_rounds: Some(12) };
        assert_eq!(to_value(bounded).unwrap(), json!({ "rounds": [], "totalRounds": 12 }));
    }
}
