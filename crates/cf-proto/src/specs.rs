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
}
