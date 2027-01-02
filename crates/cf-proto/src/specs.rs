//! A project's specs folder and its viewer, and its Native Specs, on the wire.
//!
//! The folder and whether it is on are what an earlier build saved for the project or for the whole
//! host ([`EffectiveSpecs`]): nothing changes them now, and a project with none has
//! [`DEFAULT_SPECS_FOLDER`].

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Default relative folder where a project keeps its specs and registry (`registry.md`).
pub const DEFAULT_SPECS_FOLDER: &str = ".specs";

/// Maximum length of a project's relative specs folder path in Unicode scalar values.
pub const MAX_SPECS_FOLDER_CHARS: usize = 200;

/// Validates and normalizes a relative specs folder path inside a project (`/` separators,
/// no absolute paths, no `~`, no drive letters, no backslashes, no `.` or `..` segments).
pub fn check_specs_folder(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Specs folder cannot be empty (leave unset to use the default).".to_owned());
    }
    if trimmed.chars().count() > MAX_SPECS_FOLDER_CHARS {
        return Err(format!("Specs folder is longer than {MAX_SPECS_FOLDER_CHARS} characters."));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Specs folder cannot contain control characters.".to_owned());
    }
    if trimmed.contains('\\') {
        return Err("Use forward slashes (`/`) in the specs folder path, not backslashes.".to_owned());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        return Err(
            "Specs folder must be relative to the project folder (for example `.specs` or `docs/specs`).".to_owned()
        );
    }
    if trimmed.as_bytes().get(1) == Some(&b':') {
        return Err("Specs folder must be relative to the project folder, with no drive letter.".to_owned());
    }
    let without_trailing = trimmed.trim_end_matches('/');
    if without_trailing.is_empty() {
        return Err("Specs folder must be inside the project folder.".to_owned());
    }
    let mut parts = Vec::new();
    for segment in without_trailing.split('/') {
        if segment.is_empty() {
            return Err("Specs folder cannot contain empty path segments (`//`).".to_owned());
        }
        if segment == "." || segment == ".." {
            return Err("Specs folder cannot contain `.` or `..`.".to_owned());
        }
        parts.push(segment);
    }
    Ok(parts.join("/"))
}

/// A project's saved specs setting: its own, else the host's, else off and [`DEFAULT_SPECS_FOLDER`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EffectiveSpecs {
    /// Whether a handover names the active specs of the folder's `registry.md`, where the project has
    /// no Native Specs.
    pub on: bool,
    pub folder: String,
}

/// One file or folder inside a project's specs directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecEntry {
    pub name: String,
    /// Relative slash-separated path inside the specs folder (e.g. `registry.md` or `auth/SPEC.md`).
    pub path: String,
    /// `"dir"` or `"file"`.
    pub kind: String,
    #[ts(type = "number | null")]
    pub size: Option<u64>,
    #[serde(default)]
    pub entries: Vec<SpecEntry>,
}

/// Tree listing of a project's effective specs folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecsTreeView {
    pub folder: String,
    pub effective: EffectiveSpecs,
    pub exists: bool,
    pub entries: Vec<SpecEntry>,
    pub truncated: bool,
}

/// One UTF-8 file read from a project's effective specs folder (for the UI Specs viewer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecsFileView {
    pub folder: String,
    pub path: String,
    pub content: String,
    /// When `is_html` is true and sibling `assets/spec-styles.css` or `assets/spec-runtime.js`
    /// exist inside the specs folder, `rendered_html` holds a self-contained copy with those
    /// local relative `<link>`/`<script>` references inlined for sandboxed `srcDoc` viewing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rendered_html: Option<String>,
    pub is_html: bool,
    /// When the file is a supported image (`png`, `jpg`, `jpeg`, `gif`, `webp`, `svg`) within
    /// the host size cap, holds its base64-encoded bytes for safe inline `<img>` rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_base64: Option<String>,
    /// MIME type pairing with `image_base64` (e.g. `image/png`, `image/svg+xml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_mime: Option<String>,
    #[ts(type = "number")]
    pub size: u64,
    pub truncated: bool,
}

/// Maximum length of a native spec slug in ASCII bytes (`a-z0-9-`).
pub const MAX_NATIVE_SPEC_SLUG_LEN: usize = 80;

/// Lifecycle status of a host-stored Native Spec (`[NS-01]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum NativeSpecStatus {
    #[default]
    Active,
    Paused,
    Completed,
    Archived,
}

impl NativeSpecStatus {
    pub const ALL: [Self; 4] = [Self::Active, Self::Paused, Self::Completed, Self::Archived];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Archived => "archived",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "completed" => Some(Self::Completed),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

/// Priority of a host-stored Native Spec (`[NS-01]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum NativeSpecPriority {
    High,
    #[default]
    Medium,
    Low,
}

impl NativeSpecPriority {
    pub const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    pub const fn word(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "high" => Some(Self::High),
            "medium" => Some(Self::Medium),
            "low" => Some(Self::Low),
            _ => None,
        }
    }
}

/// Validates and normalizes a Native Spec slug: lowercase ASCII kebab-case (`a-z`, `0-9`, single
/// internal hyphens), bounded length (`1..=80`), no path separators or traversal.
pub fn check_native_spec_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Spec slug cannot be empty.".to_owned());
    }
    if trimmed.len() > MAX_NATIVE_SPEC_SLUG_LEN {
        return Err(format!("Spec slug exceeds {MAX_NATIVE_SPEC_SLUG_LEN} characters."));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err("Spec slug cannot contain path separators or traversal segments.".to_owned());
    }
    let bytes = trimmed.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphanumeric) || !bytes.last().is_some_and(u8::is_ascii_alphanumeric) {
        return Err("Spec slug must start and end with a lowercase ASCII letter or digit.".to_owned());
    }
    let mut prev_dash = false;
    for &b in bytes {
        let valid = b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if !valid {
            return Err("Spec slug must be lowercase ASCII kebab-case (a-z, 0-9, and single hyphens).".to_owned());
        }
        if b == b'-' {
            if prev_dash {
                return Err("Spec slug cannot contain consecutive hyphens (`--`).".to_owned());
            }
            prev_dash = true;
        } else {
            prev_dash = false;
        }
    }
    if matches!(
        trimmed,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    ) {
        return Err(
            "Spec slug cannot be a reserved Windows device name (con, prn, aux, nul, com1-com9, lpt1-lpt9).".to_owned()
        );
    }
    Ok(trimmed.to_owned())
}

/// One milestone entry stored inside a Native Spec's `milestones_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecMilestoneView {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
}

/// Input row for creating or updating one acceptance criterion on a Native Spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecCriterionInput {
    /// Existing 1-based criterion sequence number when updating in place; omitted for a new row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<u32>,
    pub text: String,
}

/// One acceptance criterion on a Native Spec, including explicit acceptance provenance and
/// targeted change-recheck status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecCriterionView {
    pub seq: u32,
    pub text: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub accepted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub accepted_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub needs_recheck: bool,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

/// Derived summary of one Board task linked to a Native Spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecLinkedTaskView {
    /// `T-<n>`.
    pub id: String,
    pub title: String,
    pub state: crate::board::TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outcome: Option<crate::board::TaskOutcome>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub blocked_by_paused_spec: bool,
}

/// Derived summary of one current CF4 Memory entry a Native Spec shows: linked by hand,
/// derived from a linked task, or both. Each entry appears once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecLinkedMemoryView {
    /// `M-<seq>`.
    pub handle: String,
    pub kind: crate::memory::MemoryKind,
    pub topic: crate::memory::MemoryTopic,
    pub author: String,
    pub author_role: String,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub basis: crate::memory::MemoryBasis,
    pub limitation: crate::memory::MemoryLimitation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verdict: Option<crate::memory::MemoryVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt: Option<crate::memory::MemoryAttempt>,
    /// Linked to the spec by hand (`spec_link_memory`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub explicit_link: bool,
    /// `T-<n>`: the linked task that supplied this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub via_task_id: Option<String>,
    /// The thread it was saved in, where that is another one or was removed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin_thread: Option<String>,
}

/// Live derived progress counters computed strictly from stored criteria and linked Board tasks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecProgressView {
    pub criteria_total: u32,
    pub criteria_accepted: u32,
    pub criteria_recheck: u32,
    pub tasks_total: u32,
    pub tasks_finished: u32,
    pub tasks_active: u32,
    pub tasks_cancelled: u32,
}

/// Compact list entry returned by `BoardCall::NativeSpecList`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NativeSpecSummary {
    pub slug: String,
    pub title: String,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: String,
    pub progress: SpecProgressView,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

/// Complete Native Spec detail view returned by `BoardCall::NativeSpecGet` and Native Spec write
/// operations. For `--blind` task callers, the host returns a neutral projection with
/// `blind_projected == true` and zero linked tasks, linked memory, acceptors, or verdicts, and no
/// revision or count of other threads' tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NativeSpecView {
    pub slug: String,
    pub title: String,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: String,
    pub body_md: String,
    /// Counted up by each update, and by nothing else: what an update gives back as its
    /// `expected_revision`. 0 in a blind view.
    pub revision: u32,
    #[serde(default)]
    pub milestones: Vec<SpecMilestoneView>,
    #[serde(default)]
    pub criteria: Vec<SpecCriterionView>,
    /// The linked tasks of the thread it is read in.
    #[serde(default)]
    pub linked_tasks: Vec<SpecLinkedTaskView>,
    /// How many unfinished linked tasks the other threads that share the spec have.
    #[serde(default, skip_serializing_if = "crate::host::is_zero")]
    #[ts(as = "Option<u32>", optional)]
    pub tasks_elsewhere: u32,
    #[serde(default)]
    pub linked_memory: Vec<SpecLinkedMemoryView>,
    pub progress: SpecProgressView,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub blind_projected: bool,
}

/// One portable UTF-8 file inside a [`SpecExportBundle`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecExportFile {
    pub path: String,
    pub content: String,
}

/// Portable Markdown export bundle returned by `BoardCall::NativeSpecExport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecExportBundle {
    pub project_slug: String,
    #[ts(type = "number")]
    pub exported_at_ms: u64,
    pub spec_count: u32,
    pub files: Vec<SpecExportFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_specs_folder() {
        assert_eq!(check_specs_folder(".specs"), Ok(".specs".to_owned()));
        assert_eq!(check_specs_folder("  docs/specs/ "), Ok("docs/specs".to_owned()));
        assert_eq!(check_specs_folder("planning/.specs"), Ok("planning/.specs".to_owned()));

        for bad in [
            "",
            "   ",
            "/",
            "/etc/specs",
            "~/specs",
            "C:specs",
            "C:/specs",
            "docs\\specs",
            ".",
            "..",
            "a/../b",
            "a/./b",
            "a//b",
            "a\nb",
        ] {
            assert!(check_specs_folder(bad).is_err(), "expected error for {bad:?}");
        }
        assert!(check_specs_folder(&"a".repeat(MAX_SPECS_FOLDER_CHARS + 1)).is_err());
    }

    #[test]
    fn validates_native_spec_slug() {
        assert_eq!(check_native_spec_slug("native-specs"), Ok("native-specs".to_owned()));
        assert_eq!(check_native_spec_slug("  bcu-07-v2  "), Ok("bcu-07-v2".to_owned()));
        assert_eq!(check_native_spec_slug("a"), Ok("a".to_owned()));
        assert_eq!(check_native_spec_slug("0"), Ok("0".to_owned()));
        assert_eq!(check_native_spec_slug("con-1"), Ok("con-1".to_owned()));
        assert_eq!(check_native_spec_slug("console"), Ok("console".to_owned()));
        assert_eq!(check_native_spec_slug("com0"), Ok("com0".to_owned()));
        assert_eq!(check_native_spec_slug("com10"), Ok("com10".to_owned()));
        assert_eq!(check_native_spec_slug("lpt0"), Ok("lpt0".to_owned()));
        assert_eq!(check_native_spec_slug("lpt10"), Ok("lpt10".to_owned()));

        for bad in [
            "",
            "   ",
            "-leading",
            "trailing-",
            "double--dash",
            "Upper-Case",
            "under_score",
            "has space",
            "a/b",
            "a\\b",
            "..",
            "a..b",
            "a\nb",
            "con",
            "prn",
            "aux",
            "nul",
            "com1",
            "com2",
            "com3",
            "com4",
            "com5",
            "com6",
            "com7",
            "com8",
            "com9",
            "lpt1",
            "lpt2",
            "lpt3",
            "lpt4",
            "lpt5",
            "lpt6",
            "lpt7",
            "lpt8",
            "lpt9",
        ] {
            assert!(check_native_spec_slug(bad).is_err(), "expected error for {bad:?}");
        }
        assert!(check_native_spec_slug(&"a".repeat(MAX_NATIVE_SPEC_SLUG_LEN + 1)).is_err());
    }

    #[test]
    fn native_spec_enums_and_blind_projected_flag_round_trip() {
        for status in NativeSpecStatus::ALL {
            assert_eq!(NativeSpecStatus::from_word(status.word()), Some(status));
            assert_eq!(serde_json::to_value(status).unwrap(), serde_json::json!(status.word()));
        }
        for priority in NativeSpecPriority::ALL {
            assert_eq!(NativeSpecPriority::from_word(priority.word()), Some(priority));
            assert_eq!(serde_json::to_value(priority).unwrap(), serde_json::json!(priority.word()));
        }
        let view = NativeSpecView {
            slug: "native-specs".to_owned(),
            title: "Native Specs".to_owned(),
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::High,
            objective: "Store specs on host.".to_owned(),
            body_md: "# Body".to_owned(),
            revision: 7,
            milestones: Vec::new(),
            criteria: Vec::new(),
            linked_tasks: Vec::new(),
            tasks_elsewhere: 0,
            linked_memory: Vec::new(),
            progress: SpecProgressView::default(),
            created_at_ms: 10,
            updated_at_ms: 20,
            blind_projected: false,
        };
        let normal = serde_json::to_value(&view).unwrap();
        assert!(normal.get("blindProjected").is_none());
        assert_eq!(normal["revision"], serde_json::json!(7));
        assert!(normal.get("tasksElsewhere").is_none());
        assert_eq!(serde_json::from_value::<NativeSpecView>(normal).unwrap(), view);

        let busy = NativeSpecView { tasks_elsewhere: 3, ..view.clone() };
        let busy_json = serde_json::to_value(&busy).unwrap();
        assert_eq!(busy_json["tasksElsewhere"], serde_json::json!(3));
        assert_eq!(serde_json::from_value::<NativeSpecView>(busy_json).unwrap(), busy);

        let blind_view = NativeSpecView { blind_projected: true, revision: 0, ..view };
        let blind_json = serde_json::to_value(&blind_view).unwrap();
        assert_eq!(blind_json["blindProjected"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<NativeSpecView>(blind_json).unwrap(), blind_view);
    }

    #[test]
    fn linked_memory_provenance_is_optional_on_the_wire() {
        // An older host sends neither field; a view with neither set sends neither.
        let older = serde_json::json!({
            "handle": "M-1",
            "kind": "decision",
            "topic": "choice",
            "author": "chief",
            "authorRole": "chief",
            "createdAtMs": 5,
            "basis": "reported",
            "limitation": "none_stated",
        });
        let neither = serde_json::from_value::<SpecLinkedMemoryView>(older.clone()).unwrap();
        assert_eq!((neither.explicit_link, neither.via_task_id.as_deref()), (false, None));
        assert_eq!(serde_json::to_value(&neither).unwrap(), older);

        let both = SpecLinkedMemoryView {
            explicit_link: true,
            via_task_id: Some("T-1807".to_owned()),
            origin_thread: Some("Billing".to_owned()),
            ..neither
        };
        let json = serde_json::to_value(&both).unwrap();
        assert_eq!(json["explicitLink"], true);
        assert_eq!(json["viaTaskId"], "T-1807");
        assert_eq!(json["originThread"], "Billing");
        assert_eq!(serde_json::from_value::<SpecLinkedMemoryView>(json).unwrap(), both);
    }
}
