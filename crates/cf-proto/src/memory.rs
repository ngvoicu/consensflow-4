//! Project-scoped CF4 Memory wire types, enums, and label helpers (`[OE-05]`, `[OE-06]`, `B1`).
//!
//! Strictly model-free Variant A: compact typed records with optional bounded plain-text
//! `summary` (up to [`MEMORY_SUMMARY_MAX_BYTES`] UTF-8 bytes), explicit separation of `basis`
//! (`reported` vs `observed`) and `task_outcome` vs `verdict`, and non-sensitive save
//! acknowledgments ([`MemorySavedAck`] never echoes `summary`).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::{parse_label, TaskOutcome};

/// Hard ceiling on a memory record's normalized plain-text `summary` in UTF-8 bytes (`B1`).
pub const MEMORY_SUMMARY_MAX_BYTES: usize = 1_024;

/// Hard ceiling on a free-text memory search query in UTF-8 bytes (`m-4627`).
pub const MEMORY_QUERY_MAX_BYTES: usize = 256;

/// Maximum normalized search terms extracted from a free-text memory search query.
pub const MEMORY_QUERY_MAX_TERMS: usize = 12;

/// Default maximum hits returned by `BoardCall::MemorySearch`.
pub const MEMORY_SEARCH_DEFAULT_LIMIT: u32 = 5;

/// Hard maximum hits returned by `BoardCall::MemorySearch`.
pub const MEMORY_SEARCH_MAX_LIMIT: u32 = 20;

/// Maximum non-blocking check targets (`--checks`) attached to one task (`B2`).
pub const TASK_CHECKS_MAX: usize = 8;

/// Kind of a project-scoped CF4 Memory record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryKind {
    Decision,
    Finding,
    Attempt,
    Verification,
}

impl MemoryKind {
    pub const ALL: [Self; 4] = [Self::Decision, Self::Finding, Self::Attempt, Self::Verification];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Finding => "finding",
            Self::Attempt => "attempt",
            Self::Verification => "verification",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "decision" => Some(Self::Decision),
            "finding" => Some(Self::Finding),
            "attempt" => Some(Self::Attempt),
            "verification" => Some(Self::Verification),
            _ => None,
        }
    }
}

/// Closed topic vocabulary for project-scoped CF4 Memory records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryTopic {
    Requirement,
    Choice,
    Change,
    Risk,
    Test,
    Gap,
}

impl MemoryTopic {
    pub const ALL: [Self; 6] = [Self::Requirement, Self::Choice, Self::Change, Self::Risk, Self::Test, Self::Gap];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Requirement => "requirement",
            Self::Choice => "choice",
            Self::Change => "change",
            Self::Risk => "risk",
            Self::Test => "test",
            Self::Gap => "gap",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "requirement" => Some(Self::Requirement),
            "choice" => Some(Self::Choice),
            "change" => Some(Self::Change),
            "risk" => Some(Self::Risk),
            "test" => Some(Self::Test),
            "gap" => Some(Self::Gap),
            _ => None,
        }
    }
}

/// Epistemic basis of a memory record: reported by someone else vs. directly observed by the author
/// (labelled "author observed", never "host verified").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryBasis {
    #[default]
    Reported,
    Observed,
}

impl MemoryBasis {
    pub const ALL: [Self; 2] = [Self::Reported, Self::Observed];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Reported => "reported",
            Self::Observed => "observed",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "reported" => Some(Self::Reported),
            "observed" => Some(Self::Observed),
            _ => None,
        }
    }
}

/// Stated scope/coverage limitation of a memory record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryLimitation {
    #[default]
    Unknown,
    Partial,
    Sample,
    Environment,
    NoneStated,
}

impl MemoryLimitation {
    pub const ALL: [Self; 5] = [Self::Unknown, Self::Partial, Self::Sample, Self::Environment, Self::NoneStated];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Partial => "partial",
            Self::Sample => "sample",
            Self::Environment => "environment",
            Self::NoneStated => "none_stated",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "unknown" => Some(Self::Unknown),
            "partial" => Some(Self::Partial),
            "sample" => Some(Self::Sample),
            "environment" => Some(Self::Environment),
            "none_stated" => Some(Self::NoneStated),
            _ => None,
        }
    }
}

/// Required status when `kind == MemoryKind::Attempt`; forbidden otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryAttempt {
    Tried,
    Failed,
    Succeeded,
    Cancelled,
}

impl MemoryAttempt {
    pub const ALL: [Self; 4] = [Self::Tried, Self::Failed, Self::Succeeded, Self::Cancelled];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Tried => "tried",
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "tried" => Some(Self::Tried),
            "failed" => Some(Self::Failed),
            "succeeded" => Some(Self::Succeeded),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Required explicit verdict when `kind == MemoryKind::Verification`; forbidden otherwise.
/// Strictly separate from `TaskOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryVerdict {
    Pass,
    Fail,
    Inconclusive,
    NotRun,
}

impl MemoryVerdict {
    pub const ALL: [Self; 4] = [Self::Pass, Self::Fail, Self::Inconclusive, Self::NotRun];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Inconclusive => "inconclusive",
            Self::NotRun => "not_run",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "inconclusive" => Some(Self::Inconclusive),
            "not_run" => Some(Self::NotRun),
            _ => None,
        }
    }
}

/// How a memory record was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryOrigin {
    Save,
    Finish,
    /// Historical provenance only. New memory records come from Save or Finish.
    Check,
}

impl MemoryOrigin {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Finish => "finish",
            Self::Check => "check",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "save" => Some(Self::Save),
            "finish" => Some(Self::Finish),
            "check" => Some(Self::Check),
            _ => None,
        }
    }
}

/// Scope of a memory record: project-wide (explicit `save` by Person/Chief) or task-linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryScope {
    Project,
    Task,
}

impl MemoryScope {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Task => "task",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "project" => Some(Self::Project),
            "task" => Some(Self::Task),
            _ => None,
        }
    }
}

/// Optional memory contribution attached to `BoardCall::TaskFinish`.
/// Unknown fields are rejected so callers never silently drop fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct MemoryContribution {
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    /// Optional intentional plain-text summary (up to [`MEMORY_SUMMARY_MAX_BYTES`] UTF-8 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    /// Defaults to [`MemoryBasis::Reported`] when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub basis: Option<MemoryBasis>,
    /// Defaults to [`MemoryLimitation::Unknown`] when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limitation: Option<MemoryLimitation>,
    /// Required iff `kind == MemoryKind::Attempt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt: Option<MemoryAttempt>,
    /// Required iff `kind == MemoryKind::Verification`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verdict: Option<MemoryVerdict>,
    /// Optional handle (`M-<seq>`) of an earlier authorized memory record that this
    /// contribution atomically supersedes in the same transaction (`[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub supersedes: Option<String>,
}

/// One authorized memory record returned by `BoardCall::MemorySearch`: of the thread that reads it, or of
/// one that shares its memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemoryRecordView {
    /// Handle (`M-<seq>`), counted from 1 over the threads that share their memory.
    pub handle: String,
    /// Immutable historical author name snapshot recorded at write time (`"you"` for the person).
    pub author: String,
    /// Immutable historical author role word snapshot recorded at write time (`"person"` for the person).
    pub author_role: String,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    pub origin: MemoryOrigin,
    pub scope: MemoryScope,
    /// Task (`T-<n>`) this record cites, if still present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_task_id: Option<String>,
    /// True when `scope == Task` and its source task was deleted since (`ON DELETE SET NULL`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub source_removed: bool,
    /// True when the source task is `Cancelled`, or was when its thread was removed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub source_cancelled: bool,
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub limitation: MemoryLimitation,
    pub basis: MemoryBasis,
    /// Execution outcome recorded at the time of the report, strictly separate from `verdict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_outcome: Option<TaskOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt: Option<MemoryAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verdict: Option<MemoryVerdict>,
    /// Handle (`M-<seq>`) of the earlier record this record supersedes, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub supersedes: Option<String>,
    /// Handle (`M-<seq>`) of the later record that superseded this record, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub superseded_by: Option<String>,
    /// Author name of the superseding record (`superseded_by`), when superseded (`[OE-10]`, `[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub superseded_by_author: Option<String>,
    /// Author role word of the superseding record (`superseded_by`), when superseded (`[OE-10]`, `[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub superseded_by_role: Option<String>,
    /// Timestamp (ms since Unix epoch) when this record was explicitly withdrawn (`[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub withdrawn_at_ms: Option<u64>,
    /// Actor name who explicitly withdrew this record (`"you"` for the person) (`[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub withdrawn_by_name: Option<String>,
    /// Actor role word who explicitly withdrew this record (`"person"` for the person) (`[OE-11]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub withdrawn_by_role: Option<String>,
    /// The thread it was saved in, where that is another one or was removed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin_thread: Option<String>,
}

/// One ranked search hit returned by `BoardCall::MemorySearch`, always reporting `matched_terms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemorySearchHit {
    pub record: MemoryRecordView,
    /// Normalized query terms that matched this record (empty when no free-text query was given).
    #[serde(default)]
    pub matched_terms: Vec<String>,
}

/// Non-sensitive acknowledgment returned by `BoardCall::MemorySave` (and safe to persist in
/// `operation_receipts`): NEVER includes `summary` or any free-text content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemorySavedAck {
    /// Handle (`M-<seq>`).
    pub handle: String,
    pub origin: MemoryOrigin,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub supersedes: Option<String>,
    /// Spec slugs for the CLI and MCP relink notice to Counsel. Absent on older receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub detached_specs: Vec<String>,
}

/// Non-sensitive acknowledgment returned by `BoardCall::MemoryWithdraw` (safe to persist in
/// `operation_receipts`): NEVER includes `summary` or any free-text content (`[OE-11]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MemoryWithdrawnAck {
    /// Handle (`M-<seq>`).
    pub handle: String,
    /// Timestamp (ms since Unix epoch) when this record was withdrawn.
    #[ts(type = "number")]
    pub withdrawn_at_ms: u64,
    /// Actor name who withdrew this record (`"you"` for the person).
    pub withdrawn_by_name: String,
    /// Actor role word who withdrew this record (`"person"` for the person).
    pub withdrawn_by_role: String,
    /// Spec slugs for the CLI and MCP relink notice to Counsel. Absent on older receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub detached_specs: Vec<String>,
}

/// `M-<seq>` for a memory sequence number.
pub fn memory_label(seq: i64) -> String {
    format!("M-{seq}")
}

/// The positive sequence number in `M-<seq>` (matching [`parse_label`] conventions: accepts
/// `M-<n>`, `m-<n>`, `M<n>`, or `<n>`).
pub fn parse_memory_label(raw: &str) -> Option<i64> {
    parse_label('M', raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_labels_round_trip_like_task_labels() {
        assert_eq!(memory_label(1), "M-1");
        assert_eq!(memory_label(42), "M-42");
        assert_eq!(parse_memory_label("M-1"), Some(1));
        assert_eq!(parse_memory_label("m-42"), Some(42));
        assert_eq!(parse_memory_label("M42"), Some(42));
        assert_eq!(parse_memory_label("42"), Some(42));
        assert_eq!(parse_memory_label(" M-7 "), Some(7));
        assert_eq!(parse_memory_label("M-0"), None);
        assert_eq!(parse_memory_label("M--1"), None);
        assert_eq!(parse_memory_label("T-7"), None);
        assert_eq!(parse_memory_label("M-abc"), None);
        assert_eq!(parse_memory_label(""), None);
    }

    #[test]
    fn memory_enums_round_trip_wire_words() {
        for kind in MemoryKind::ALL {
            assert_eq!(MemoryKind::from_word(kind.word()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(kind.word()));
            assert_eq!(serde_json::from_value::<MemoryKind>(serde_json::json!(kind.word())).unwrap(), kind);
        }
        for topic in MemoryTopic::ALL {
            assert_eq!(MemoryTopic::from_word(topic.word()), Some(topic));
            assert_eq!(serde_json::to_value(topic).unwrap(), serde_json::json!(topic.word()));
            assert_eq!(serde_json::from_value::<MemoryTopic>(serde_json::json!(topic.word())).unwrap(), topic);
        }
        for basis in MemoryBasis::ALL {
            assert_eq!(MemoryBasis::from_word(basis.word()), Some(basis));
            assert_eq!(serde_json::to_value(basis).unwrap(), serde_json::json!(basis.word()));
        }
        for limitation in MemoryLimitation::ALL {
            assert_eq!(MemoryLimitation::from_word(limitation.word()), Some(limitation));
            assert_eq!(serde_json::to_value(limitation).unwrap(), serde_json::json!(limitation.word()));
        }
        for attempt in MemoryAttempt::ALL {
            assert_eq!(MemoryAttempt::from_word(attempt.word()), Some(attempt));
            assert_eq!(serde_json::to_value(attempt).unwrap(), serde_json::json!(attempt.word()));
        }
        for verdict in MemoryVerdict::ALL {
            assert_eq!(MemoryVerdict::from_word(verdict.word()), Some(verdict));
            assert_eq!(serde_json::to_value(verdict).unwrap(), serde_json::json!(verdict.word()));
        }
    }

    #[test]
    fn memory_contribution_rejects_unknown_fields_and_omits_absent_optionals() {
        let minimal = MemoryContribution {
            kind: MemoryKind::Verification,
            topic: MemoryTopic::Test,
            summary: None,
            basis: Some(MemoryBasis::Observed),
            limitation: Some(MemoryLimitation::Sample),
            attempt: None,
            verdict: Some(MemoryVerdict::Fail),
            supersedes: None,
        };
        let wire = serde_json::json!({
            "kind": "verification",
            "topic": "test",
            "basis": "observed",
            "limitation": "sample",
            "verdict": "fail"
        });
        assert_eq!(serde_json::to_value(&minimal).unwrap(), wire);
        assert_eq!(serde_json::from_value::<MemoryContribution>(wire).unwrap(), minimal);

        let with_supersedes = MemoryContribution { supersedes: Some("M-4".to_owned()), ..minimal };
        let sup_wire = serde_json::to_value(&with_supersedes).unwrap();
        assert_eq!(sup_wire["supersedes"], serde_json::json!("M-4"));
        assert_eq!(serde_json::from_value::<MemoryContribution>(sup_wire).unwrap(), with_supersedes);

        let with_unknown = serde_json::json!({
            "kind": "finding",
            "topic": "gap",
            "unexpected": true
        });
        assert!(serde_json::from_value::<MemoryContribution>(with_unknown).is_err());
    }

    #[test]
    fn historical_check_origin_remains_readable() {
        assert_eq!(MemoryOrigin::from_word("check"), Some(MemoryOrigin::Check));
        assert_eq!(serde_json::from_value::<MemoryOrigin>(serde_json::json!("check")).unwrap(), MemoryOrigin::Check);
        assert_eq!(MemoryOrigin::Check.word(), "check");
    }

    #[test]
    fn memory_withdrawn_ack_round_trips_without_summary() {
        let ack = MemoryWithdrawnAck {
            handle: "M-5".to_owned(),
            withdrawn_at_ms: 1_700_000_005_000,
            withdrawn_by_name: "w1".to_owned(),
            withdrawn_by_role: "worker".to_owned(),
            detached_specs: Vec::new(),
        };
        let val = serde_json::to_value(&ack).unwrap();
        assert_eq!(
            val,
            serde_json::json!({
                "handle": "M-5",
                "withdrawnAtMs": 1_700_000_005_000_u64,
                "withdrawnByName": "w1",
                "withdrawnByRole": "worker"
            })
        );
        assert!(val.get("summary").is_none());
        assert_eq!(serde_json::from_value::<MemoryWithdrawnAck>(val).unwrap(), ack);
    }

    #[test]
    fn memory_saved_ack_contains_no_summary_field() {
        let ack = MemorySavedAck {
            handle: "M-3".to_owned(),
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            source_task_id: Some("T-9".to_owned()),
            supersedes: Some("M-2".to_owned()),
            detached_specs: Vec::new(),
        };
        let val = serde_json::to_value(&ack).unwrap();
        assert_eq!(
            val,
            serde_json::json!({
                "handle": "M-3",
                "origin": "save",
                "scope": "task",
                "kind": "decision",
                "topic": "choice",
                "sourceTaskId": "T-9",
                "supersedes": "M-2"
            })
        );
        assert!(val.get("summary").is_none());
        assert_eq!(serde_json::from_value::<MemorySavedAck>(val).unwrap(), ack);
    }

    #[test]
    fn memory_search_hit_serializes_matched_terms_and_accepts_legacy_freshness() {
        let hit = MemorySearchHit {
            record: MemoryRecordView {
                handle: "M-1".to_owned(),
                author: "you".to_owned(),
                author_role: "person".to_owned(),
                created_at_ms: 1_700_000_000_000,
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Project,
                source_task_id: None,
                source_removed: false,
                source_cancelled: false,
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Requirement,
                summary: Some("Use metric units.".to_owned()),
                limitation: MemoryLimitation::NoneStated,
                basis: MemoryBasis::Observed,
                task_outcome: None,
                attempt: None,
                verdict: None,
                supersedes: None,
                superseded_by: None,
                superseded_by_author: None,
                superseded_by_role: None,
                withdrawn_at_ms: None,
                withdrawn_by_name: None,
                withdrawn_by_role: None,
                origin_thread: None,
            },
            matched_terms: Vec::new(),
        };
        let val = serde_json::to_value(&hit).unwrap();
        assert_eq!(val["matchedTerms"], serde_json::json!([]));
        assert!(val["record"].get("freshness").is_none());
        assert!(val["record"].get("sourceRemoved").is_none());
        assert!(val["record"].get("sourceCancelled").is_none());
        assert!(val["record"].get("supersededByAuthor").is_none());
        assert!(val["record"].get("withdrawnAtMs").is_none());
        assert!(val["record"].get("originThread").is_none());
        assert_eq!(serde_json::from_value::<MemorySearchHit>(val.clone()).unwrap(), hit);

        let mut elsewhere = hit.clone();
        elsewhere.record.origin_thread = Some("Billing".to_owned());
        let theirs = serde_json::to_value(&elsewhere).unwrap();
        assert_eq!(theirs["record"]["originThread"], serde_json::json!("Billing"));
        assert_eq!(serde_json::from_value::<MemorySearchHit>(theirs).unwrap(), elsewhere);

        // Older Protocol 29 hosts always sent this field.
        let mut legacy = val;
        legacy["record"]["freshness"] = serde_json::json!("unknown");
        assert_eq!(serde_json::from_value::<MemorySearchHit>(legacy).unwrap(), hit);
    }
}
