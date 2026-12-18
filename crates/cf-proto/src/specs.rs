//! Specmint settings, variant metadata, folder validation, and specs viewer wire types.
//!
//! A project may turn specs on or off on its own, and pick its own specs folder and Specmint
//! variant ([`SpecsOverride`]); anything left `None` follows the host's app-wide defaults
//! ([`AppSpecs`]), which in turn fall back to [`DEFAULT_SPECS_FOLDER`] (`.specs`) and
//! [`SpecVariant::DEFAULT`] (`core`). Never more than one variant is given to a coordinator.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Default relative folder where a project keeps its specs and registry (`registry.md`).
pub const DEFAULT_SPECS_FOLDER: &str = ".specs";

/// Maximum length of a project's relative specs folder path in Unicode scalar values.
pub const MAX_SPECS_FOLDER_CHARS: usize = 200;

/// One of the four vendored Specmint skill variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SpecVariant {
    Core,
    CoreHtml,
    Tdd,
    TddHtml,
}

impl SpecVariant {
    /// All four variants in UI display order.
    pub const ALL: [Self; 4] = [Self::Core, Self::CoreHtml, Self::Tdd, Self::TddHtml];

    /// Default variant used when neither project nor app picks one.
    pub const DEFAULT: Self = Self::Core;

    /// Kebab-case wire & storage identifier (`core`, `core-html`, `tdd`, `tdd-html`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::CoreHtml => "core-html",
            Self::Tdd => "tdd",
            Self::TddHtml => "tdd-html",
        }
    }

    /// Parses a variant name (case-sensitive kebab-case).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|variant| variant.as_str() == name)
    }

    /// Frontmatter `name` in `SKILL.md` and folder name (`specmint-core`, etc.).
    pub const fn skill_name(self) -> &'static str {
        match self {
            Self::Core => "specmint-core",
            Self::CoreHtml => "specmint-core-html",
            Self::Tdd => "specmint-tdd",
            Self::TddHtml => "specmint-tdd-html",
        }
    }

    /// Short label shown beside the variant name.
    pub const fn about(self) -> &'static str {
        match self {
            Self::Core => "Markdown specs",
            Self::CoreHtml => "Interactive HTML spec pages",
            Self::Tdd => "Test-first Markdown specs",
            Self::TddHtml => "Test-first HTML spec pages",
        }
    }

    /// Plain-language guidance helping the person choose between the 2×2 variants.
    pub const fn details(self) -> &'static str {
        match self {
            Self::Core => "Writes phased SPEC.md files and a registry.md table. Lightest in git diffs and token cost; best default for general coding.",
            Self::CoreHtml => "Writes rich SPEC.html pages with shared CSS/JS assets, wireframes, mockups, and interactive phase navigation.",
            Self::Tdd => "Like core (Markdown), plus red-green-refactor rules, test-first phase contracts, and verification requirements.",
            Self::TddHtml => "Combines test-first TDD contracts with interactive SPEC.html pages, wireframes, and shared CSS/JS assets.",
        }
    }

    /// Whether this variant outputs interactive `SPEC.html` files (vs `SPEC.md`).
    pub const fn is_html(self) -> bool {
        matches!(self, Self::CoreHtml | Self::TddHtml)
    }

    /// Whether this variant enforces test-first TDD workflow rules.
    pub const fn is_tdd(self) -> bool {
        matches!(self, Self::Tdd | Self::TddHtml)
    }
}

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

/// Per-project specs overrides. Any `None` field inherits the host's [`AppSpecs`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecsOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub on: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub variant: Option<SpecVariant>,
}

impl SpecsOverride {
    /// True when the project overrides nothing (fully follows the app setting).
    pub fn is_empty(&self) -> bool {
        self.on.is_none() && self.folder.is_none() && self.variant.is_none()
    }

    /// Returns `Some(self)` when at least one field overrides the app setting.
    pub fn into_option(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }

    /// Resolves effective specs settings by layering this project override over `app`.
    pub fn resolve(&self, app: &AppSpecs) -> EffectiveSpecs {
        EffectiveSpecs {
            on: self.on.unwrap_or(app.on),
            folder: self.folder.clone().unwrap_or_else(|| app.folder_or_default().to_owned()),
            variant: self.variant.unwrap_or_else(|| app.variant_or_default()),
        }
    }
}

/// Host-wide default specs settings applied to any project that does not override a field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AppSpecs {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub variant: Option<SpecVariant>,
}

impl AppSpecs {
    pub fn folder_or_default(&self) -> &str {
        self.folder.as_deref().unwrap_or(DEFAULT_SPECS_FOLDER)
    }

    pub fn variant_or_default(&self) -> SpecVariant {
        self.variant.unwrap_or(SpecVariant::DEFAULT)
    }

    pub fn effective(&self) -> EffectiveSpecs {
        EffectiveSpecs { on: self.on, folder: self.folder_or_default().to_owned(), variant: self.variant_or_default() }
    }
}

/// Fully resolved specs setting for a project (or for the app when no project overrides apply).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EffectiveSpecs {
    pub on: bool,
    pub folder: String,
    pub variant: SpecVariant,
}

/// Metadata for one bundled Specmint variant read directly from the embedded files & manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BundledSpecVariant {
    pub name: SpecVariant,
    pub skill: String,
    pub version: Option<String>,
    pub commit: Option<String>,
    pub about: String,
    pub details: String,
    pub is_html: bool,
    pub is_tdd: bool,
}

/// The Specmint bundle embedded in this build of `cf-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BundledSpecmint {
    pub version: Option<String>,
    pub variants: Vec<BundledSpecVariant>,
}

/// Complete app-level specs snapshot returned by `SpecsGet` and `SpecsSet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecsSettingsView {
    pub app: AppSpecs,
    pub applied: EffectiveSpecs,
    pub specmint: BundledSpecmint,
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

/// Derived summary of one CF4 Memory entry linked to a Native Spec.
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
/// `blind_projected == true` and zero linked tasks, linked memory, acceptors, or verdicts.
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
    #[serde(default)]
    pub milestones: Vec<SpecMilestoneView>,
    #[serde(default)]
    pub criteria: Vec<SpecCriterionView>,
    #[serde(default)]
    pub linked_tasks: Vec<SpecLinkedTaskView>,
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

/// Input source for explicit Native Specs import (`[NS-05]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum SpecImportSource {
    /// Reads an untouched legacy `.specs/` folder on disk inside the project (defaulting to the
    /// project's effective legacy folder when `folder` is omitted).
    LegacyFolder {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        folder: Option<String>,
    },
    /// Imports a portable Markdown export bundle uploaded as UTF-8 relative files.
    PortableBundle {
        files: Vec<SpecExportFile>,
    },
}

/// How Native Specs import handles a spec slug that already exists in the target project (`[NS-05]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SpecImportCollisionPolicy {
    #[default]
    SkipExisting,
    OverwriteExisting,
}

impl SpecImportCollisionPolicy {
    pub const ALL: [Self; 2] = [Self::SkipExisting, Self::OverwriteExisting];

    pub const fn word(self) -> &'static str {
        match self {
            Self::SkipExisting => "skipExisting",
            Self::OverwriteExisting => "overwriteExisting",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "skipExisting" | "skip-existing" | "skip" => Some(Self::SkipExisting),
            "overwriteExisting" | "overwrite-existing" | "overwrite" => Some(Self::OverwriteExisting),
            _ => None,
        }
    }
}

/// Preview metadata for one spec discovered during `BoardCall::NativeSpecImportPreview` (`[NS-05]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecImportItemPreview {
    pub slug: String,
    pub title: String,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: String,
    pub criteria_count: u32,
    pub milestones_count: u32,
    #[serde(default)]
    pub related_files: Vec<String>,
    pub source_path: String,
    pub already_exists: bool,
    pub will_import: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// One unsupported or skipped file surfaced upfront during Native Specs import (`[NS-05]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecImportUnsupportedFile {
    pub path: String,
    pub reason: String,
}

/// Read-only preview and validation report returned by `BoardCall::NativeSpecImportPreview` (`[NS-05]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecImportPreview {
    pub source_label: String,
    #[serde(default)]
    pub specs: Vec<SpecImportItemPreview>,
    #[serde(default)]
    pub unsupported_files: Vec<SpecImportUnsupportedFile>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub skipped_private_history: bool,
    pub total_files_scanned: u32,
    pub valid: bool,
}

/// Durable outcome summary returned by `BoardCall::NativeSpecImportApply` (`[NS-05]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SpecImportResult {
    #[serde(default)]
    pub imported_slugs: Vec<String>,
    #[serde(default)]
    pub skipped_slugs: Vec<String>,
    #[serde(default)]
    pub overwritten_slugs: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub unsupported_files: Vec<SpecImportUnsupportedFile>,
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
            milestones: Vec::new(),
            criteria: Vec::new(),
            linked_tasks: Vec::new(),
            linked_memory: Vec::new(),
            progress: SpecProgressView::default(),
            created_at_ms: 10,
            updated_at_ms: 20,
            blind_projected: false,
        };
        let normal = serde_json::to_value(&view).unwrap();
        assert!(normal.get("blindProjected").is_none());
        assert_eq!(serde_json::from_value::<NativeSpecView>(normal).unwrap(), view);

        let blind_view = NativeSpecView { blind_projected: true, ..view };
        let blind_json = serde_json::to_value(&blind_view).unwrap();
        assert_eq!(blind_json["blindProjected"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<NativeSpecView>(blind_json).unwrap(), blind_view);
    }

    #[test]
    fn resolves_project_override_over_app_defaults() {
        let app = AppSpecs { on: true, folder: Some("docs/specs".to_owned()), variant: Some(SpecVariant::Tdd) };
        let empty = SpecsOverride::default();
        assert_eq!(
            empty.resolve(&app),
            EffectiveSpecs { on: true, folder: "docs/specs".to_owned(), variant: SpecVariant::Tdd }
        );

        let custom = SpecsOverride { on: Some(false), folder: None, variant: Some(SpecVariant::CoreHtml) };
        assert_eq!(
            custom.resolve(&app),
            EffectiveSpecs { on: false, folder: "docs/specs".to_owned(), variant: SpecVariant::CoreHtml }
        );
    }

    #[test]
    fn spec_import_contracts_round_trip() {
        for policy in SpecImportCollisionPolicy::ALL {
            assert_eq!(SpecImportCollisionPolicy::from_word(policy.word()), Some(policy));
            assert_eq!(serde_json::to_value(policy).unwrap(), serde_json::json!(policy.word()));
        }
        assert_eq!(SpecImportCollisionPolicy::default(), SpecImportCollisionPolicy::SkipExisting);

        let legacy = SpecImportSource::LegacyFolder { folder: Some(".specs".into()) };
        let legacy_val = serde_json::to_value(&legacy).unwrap();
        assert_eq!(legacy_val["kind"], "legacyFolder");
        assert_eq!(serde_json::from_value::<SpecImportSource>(legacy_val).unwrap(), legacy);

        let bundle = SpecImportSource::PortableBundle {
            files: vec![SpecExportFile { path: "auth/SPEC.md".into(), content: "# Auth".into() }],
        };
        let bundle_val = serde_json::to_value(&bundle).unwrap();
        assert_eq!(bundle_val["kind"], "portableBundle");
        assert_eq!(serde_json::from_value::<SpecImportSource>(bundle_val).unwrap(), bundle);

        let preview = SpecImportPreview {
            source_label: ".specs".into(),
            specs: vec![SpecImportItemPreview {
                slug: "auth".into(),
                title: "Auth".into(),
                status: NativeSpecStatus::Active,
                priority: NativeSpecPriority::High,
                objective: "Sign users in.".into(),
                criteria_count: 3,
                milestones_count: 2,
                related_files: vec!["auth/eval-01.md".into()],
                source_path: "auth/SPEC.md".into(),
                already_exists: false,
                will_import: true,
                warnings: vec!["relative link preserved".into()],
            }],
            unsupported_files: vec![SpecImportUnsupportedFile {
                path: "auth/diagram.png".into(),
                reason: "binary image excluded from UTF-8 bundle".into(),
            }],
            warnings: vec!["1 unsupported file skipped".into()],
            skipped_private_history: true,
            total_files_scanned: 4,
            valid: true,
        };
        let preview_val = serde_json::to_value(&preview).unwrap();
        assert_eq!(preview_val["sourceLabel"], ".specs");
        assert_eq!(preview_val["skippedPrivateHistory"], true);
        assert_eq!(serde_json::from_value::<SpecImportPreview>(preview_val).unwrap(), preview);

        let result = SpecImportResult {
            imported_slugs: vec!["auth".into()],
            skipped_slugs: vec!["billing".into()],
            overwritten_slugs: Vec::new(),
            warnings: Vec::new(),
            unsupported_files: preview.unsupported_files.clone(),
        };
        let res_val = serde_json::to_value(&result).unwrap();
        assert_eq!(res_val["importedSlugs"], serde_json::json!(["auth"]));
        assert_eq!(serde_json::from_value::<SpecImportResult>(res_val).unwrap(), result);
    }
}
