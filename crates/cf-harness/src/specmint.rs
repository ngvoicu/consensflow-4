//! Vendored Specmint `v3.0.1` skill bundle, global skill discovery, and atomic per-harness placement.
//!
//! All four Specmint variants (`core`, `core-html`, `tdd`, `tdd-html`) are embedded directly into
//! `cf-host` from `skill/specmint/<variant>` along with `skill/specmint/manifest.json` so
//! installed apps, standalone binaries, and remote SSH hosts work offline with zero downloads.
//!
//! Placement rules (matching ConsensFlow 3):
//! 1. When a project keeps specs in the default `.specs` folder and the harness already has a
//!    user-installed global skill whose `SKILL.md` frontmatter `name` matches `specmint-<variant>`,
//!    that installed copy is used as-is and nothing is written.
//! 2. Otherwise (no global match, OR the project uses a custom folder like `docs/specs`),
//!    ConsensFlow writes its own copy under
//!    `<cf_home>/integrations/specmint/<harness>/<variant>-<commit>[-<hash12>]/.claude/skills/specmint-<variant>/`,
//!    rewriting `.specs` → `<folder>` whenever `folder != ".specs"`.
//! 3. Files are written atomically (sibling temp file + rename) and only when missing or differing,
//!    and sit outside per-launch directories so paths stay identical across resumes.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cf_proto::{BundledSpecVariant, BundledSpecmint, SpecVariant, DEFAULT_SPECS_FOLDER};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::HostEnv;

/// Embedded manifest pinning upstream commit SHAs and SHA-256 hashes of every shipped file.
pub const MANIFEST: &str = include_str!("../../../skill/specmint/manifest.json");

type Shipped = (&'static str, &'static [u8]);

macro_rules! shipped {
    ($variant:literal: $($file:literal),+ $(,)?) => {
        &[$((
            $file,
            include_bytes!(concat!("../../../skill/specmint/", $variant, "/", $file)),
        )),+]
    };
}

const CORE: &[Shipped] = shipped!("core":
    "LICENSE",
    "SKILL.md",
    "references/command-contracts.md",
    "references/researcher.md",
    "references/spec-format.md",
);

const CORE_HTML: &[Shipped] = shipped!("core-html":
    "LICENSE",
    "SKILL.md",
    "assets/spec-runtime.js",
    "assets/spec-styles.css",
    "references/command-contracts.md",
    "references/edit-recipes.md",
    "references/html-template.html",
    "references/mockup-library.md",
    "references/researcher.md",
    "references/spec-format.md",
    "references/validate.md",
    "references/wireframe-library.md",
);

const TDD: &[Shipped] = shipped!("tdd":
    "LICENSE",
    "SKILL.md",
    "references/command-contracts.md",
    "references/researcher.md",
    "references/spec-format.md",
    "references/testing-knowledge.md",
);

const TDD_HTML: &[Shipped] = shipped!("tdd-html":
    "LICENSE",
    "SKILL.md",
    "assets/spec-runtime.js",
    "assets/spec-styles.css",
    "references/command-contracts.md",
    "references/edit-recipes.md",
    "references/html-template.html",
    "references/mockup-library.md",
    "references/researcher.md",
    "references/spec-format.md",
    "references/testing-knowledge.md",
    "references/validate.md",
    "references/wireframe-library.md",
);

const SHORT_COMMIT: usize = 7;
const FRONTMATTER_BYTES: u64 = 4096;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// All shipped embedded files for `variant`.
pub fn shipped_files(variant: SpecVariant) -> &'static [Shipped] {
    match variant {
        SpecVariant::Core => CORE,
        SpecVariant::CoreHtml => CORE_HTML,
        SpecVariant::Tdd => TDD,
        SpecVariant::TddHtml => TDD_HTML,
    }
}

/// Pinned upstream hex commit for `variant` from [`MANIFEST`].
pub fn commit_of(variant: SpecVariant) -> Result<String, String> {
    commit_in(MANIFEST, variant)
}

fn commit_in(manifest: &str, variant: SpecVariant) -> Result<String, String> {
    let parsed: Value =
        serde_json::from_str(manifest).map_err(|why| format!("Specmint manifest is not valid JSON: {why}"))?;
    parsed[variant.as_str()]["commit"]
        .as_str()
        .filter(|commit| !commit.is_empty() && commit.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .ok_or_else(|| format!("Specmint manifest pins no valid commit for {}", variant.as_str()))
}

/// Reads metadata for all four bundled Specmint variants directly from the embedded files.
pub fn bundled_specmint() -> BundledSpecmint {
    let variants: Vec<BundledSpecVariant> = SpecVariant::ALL
        .into_iter()
        .map(|variant| {
            let version = shipped_files(variant)
                .iter()
                .find(|(name, _)| *name == "SKILL.md")
                .and_then(|(_, bytes)| std::str::from_utf8(bytes).ok())
                .and_then(frontmatter_version)
                .map(str::to_owned);
            let commit = commit_of(variant).ok().map(|c| c.chars().take(SHORT_COMMIT).collect());
            BundledSpecVariant {
                name: variant,
                skill: variant.skill_name().to_owned(),
                version,
                commit,
                about: variant.about().to_owned(),
                details: variant.details().to_owned(),
                is_html: variant.is_html(),
                is_tdd: variant.is_tdd(),
            }
        })
        .collect();
    let mut versions: Vec<&str> = Vec::new();
    for v in variants.iter().filter_map(|row| row.version.as_deref()) {
        if !versions.contains(&v) {
            versions.push(v);
        }
    }
    BundledSpecmint { version: (!versions.is_empty()).then(|| versions.join(", ")), variants }
}

/// Where a resolved Specmint skill lives for one `(harness, variant, folder)` launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedSpecmint {
    pub variant: SpecVariant,
    pub folder: String,
    /// Full path to `SKILL.md` (named directly inside the coordinator's role brief).
    pub skill_file: PathBuf,
    /// ConsensFlow's own workspace/skill root containing `.claude/skills/specmint-<variant>`,
    /// passed via `--add-dir` (Claude, agy) when not reusing a user-installed global skill.
    pub own_root: Option<PathBuf>,
}

/// Resolves the stable Specmint skill location for `(harness_id, variant, folder)` without writing.
pub fn resolve(
    cf_home: &Path,
    host_env: Option<&HostEnv<'_>>,
    harness_id: &str,
    variant: SpecVariant,
    folder: &str,
) -> Result<PlacedSpecmint, String> {
    // Only reuse a user's global skill when the project uses the canonical `.specs` folder;
    // custom folders always get ConsensFlow's own rewritten copy without editing user files.
    if folder == DEFAULT_SPECS_FOLDER {
        if let Some(env) = host_env {
            let roots = global_skill_roots(harness_id, env);
            if let Some(skill_file) = find_installed(&roots, variant) {
                return Ok(PlacedSpecmint { variant, folder: folder.to_owned(), skill_file, own_root: None });
            }
        }
    }
    let commit = commit_of(variant)?;
    let dir_name = if folder == DEFAULT_SPECS_FOLDER {
        format!("{}-{commit}", variant.as_str())
    } else {
        format!("{}-{commit}-{}", variant.as_str(), folder_key(folder))
    };
    let safe_harness = harness_dir_name(harness_id);
    let root = cf_home.join("integrations").join("specmint").join(safe_harness).join(dir_name);
    let skill_dir = root.join(".claude").join("skills").join(variant.skill_name());
    let skill_file = skill_dir.join("SKILL.md");
    Ok(PlacedSpecmint { variant, folder: folder.to_owned(), skill_file, own_root: Some(root) })
}

/// Ensures ConsensFlow's own Specmint skill files exist and match this build's embedded bytes
/// (rewriting `.specs` → `folder` when custom). No-op when reusing a user-installed global skill.
pub fn ensure_placed(placed: &PlacedSpecmint) -> Result<(), String> {
    let Some(skill_dir) = placed.skill_file.parent() else {
        return Err("Invalid Specmint skill path.".to_owned());
    };
    if placed.own_root.is_none() {
        return Ok(());
    }
    for &(rel_path, raw_bytes) in shipped_files(placed.variant) {
        let target = skill_dir.join(rel_path);
        let desired = rewrite_folder(raw_bytes, &placed.folder);
        if fs::read(&target).ok().as_deref() == Some(desired.as_ref()) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|why| format!("Could not create Specmint folder {}: {why}", parent.display()))?;
        }
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{seq}",
            target.file_name().and_then(|n| n.to_str()).unwrap_or("specmint"),
            std::process::id()
        );
        let tmp = target.with_file_name(tmp_name);
        fs::write(&tmp, desired.as_ref())
            .map_err(|why| format!("Could not write Specmint file {}: {why}", tmp.display()))?;
        if let Err(why) = fs::rename(&tmp, &target) {
            let _ = fs::remove_file(&tmp);
            // Another concurrent launch may have placed the exact same bytes simultaneously.
            if fs::read(&target).ok().as_deref() != Some(desired.as_ref()) {
                return Err(format!("Could not install Specmint file {}: {why}", target.display()));
            }
        }
    }
    Ok(())
}

/// Convenience helper: resolves and immediately materializes the Specmint skill if needed.
pub fn resolve_and_place(
    cf_home: &Path,
    host_env: Option<&HostEnv<'_>>,
    harness_id: &str,
    variant: SpecVariant,
    folder: &str,
) -> Result<PlacedSpecmint, String> {
    let placed = resolve(cf_home, host_env, harness_id, variant, folder)?;
    ensure_placed(&placed)?;
    Ok(placed)
}

fn harness_dir_name(harness_id: &str) -> &str {
    match harness_id {
        "claude" | "codex" | "pi" | "devin" | "muse" | "agy" => harness_id,
        _ => "other",
    }
}

/// User-level skill directories searched by each harness (read-only).
fn global_skill_roots(harness_id: &str, env: &HostEnv<'_>) -> Vec<PathBuf> {
    let home = env.profile_or_home();
    match harness_id {
        "claude" => vec![env.path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")).join("skills")],
        "codex" => vec![
            env.path("CODEX_HOME").unwrap_or_else(|| home.join(".codex")).join("skills"),
            home.join(".agents").join("skills"),
        ],
        "pi" => vec![
            env.path("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi").join("agent")).join("skills"),
            home.join(".agents").join("skills"),
        ],
        "devin" => vec![
            env.config_home().join("devin").join("skills"),
            home.join(".devin").join("skills"),
            home.join(".agents").join("skills"),
        ],
        "muse" => vec![
            env.config_home().join("muse").join("skills"),
            home.join(".muse").join("skills"),
            home.join(".agents").join("skills"),
        ],
        "agy" => vec![
            home.join(".gemini").join("config").join("skills"),
            home.join(".gemini").join("antigravity").join("skills"),
            home.join(".agents").join("skills"),
        ],
        _ => Vec::new(),
    }
}

fn find_installed(roots: &[PathBuf], variant: SpecVariant) -> Option<PathBuf> {
    let expected = variant.skill_name();
    roots.iter().find_map(|root| {
        let mut entries: Vec<String> = fs::read_dir(root)
            .ok()?
            .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
            .collect();
        entries.sort();
        entries.into_iter().find_map(|name| {
            let file = root.join(name).join("SKILL.md");
            (frontmatter_name_of(&file).as_deref() == Some(expected)).then_some(file)
        })
    })
}

fn frontmatter_name_of(file: &Path) -> Option<String> {
    let mut head = Vec::new();
    File::open(file).ok()?.take(FRONTMATTER_BYTES).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    frontmatter_name(&text).map(str::to_owned)
}

fn frontmatter_name(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    for line in lines {
        if line.trim_end() == "---" {
            return None;
        }
        if let Some(name) = line.strip_prefix("name:") {
            let clean = uncommented(name).trim().trim_matches(['"', '\'']);
            return (!clean.is_empty()).then_some(clean);
        }
    }
    None
}

fn frontmatter_version(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut in_metadata = false;
    for line in lines.map(uncommented) {
        if line.trim_end() == "---" {
            return None;
        }
        if line.trim().is_empty() {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if !indented {
            in_metadata = line.trim_end() == "metadata:";
        }
        if indented && !in_metadata {
            continue;
        }
        if let Some(version) = line.trim_start().strip_prefix("version:") {
            let clean = version.trim().trim_matches(['"', '\'']);
            return (!clean.is_empty()).then_some(clean);
        }
    }
    None
}

fn uncommented(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    match line.find(" #").or_else(|| line.find("\t#")) {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn folder_key(folder: &str) -> String {
    Sha256::digest(folder.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Replaces literal `.specs` references with `folder` so custom-folder projects never write into `.specs`.
fn rewrite_folder<'a>(bytes: &'a [u8], folder: &str) -> Cow<'a, [u8]> {
    let needle = DEFAULT_SPECS_FOLDER.as_bytes();
    if folder == DEFAULT_SPECS_FOLDER || !bytes.windows(needle.len()).any(|w| w == needle) {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx..].starts_with(needle) {
            out.extend_from_slice(folder.as_bytes());
            idx += needle.len();
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn vendored_files_match_manifest_hashes_and_embedded_tables() {
        let parsed: Value = serde_json::from_str(MANIFEST).expect("valid manifest JSON");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skill/specmint");
        for variant in SpecVariant::ALL {
            let entry = &parsed[variant.as_str()];
            let commit = commit_of(variant).expect("pinned hex commit");
            assert_eq!(commit.len(), 40, "{variant:?}");
            let files_obj = entry["files"].as_object().expect("manifest files map");
            let shipped = shipped_files(variant);
            assert_eq!(shipped.len(), files_obj.len(), "embedded table matches manifest for {variant:?}");
            for &(rel, bytes) in shipped {
                let expected = files_obj.get(rel).and_then(Value::as_str).expect("hash in manifest");
                assert_eq!(hex_sha256(bytes), expected, "{variant:?}/{rel}");
                let on_disk = fs::read(root.join(variant.as_str()).join(rel)).expect("file on disk");
                assert_eq!(on_disk.as_slice(), bytes, "disk matches embedded {variant:?}/{rel}");
            }
        }
        let meta = bundled_specmint();
        assert_eq!(meta.version.as_deref(), Some("3.0.1"));
        assert_eq!(meta.variants.len(), 4);
        assert!(meta.variants.iter().all(|v| v.version.as_deref() == Some("3.0.1")));
        assert!(meta.variants.iter().all(|v| v.commit.as_deref().is_some_and(|c| c.len() == 7)));
    }

    #[test]
    fn resolves_global_skill_for_default_folder_and_rewrites_copy_for_custom_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let cf_home = tmp.path().join("cf4");
        let home = tmp.path().join("home");
        let global_skill = home.join(".claude").join("skills").join("my-core").join("SKILL.md");
        fs::create_dir_all(global_skill.parent().unwrap()).unwrap();
        fs::write(&global_skill, "---\nname: specmint-core\nversion: 3.0.1\n---\n").unwrap();

        let env = HostEnv::empty(&home);
        // Default folder reuses user's installed global skill without creating own copy.
        let reused = resolve_and_place(&cf_home, Some(&env), "claude", SpecVariant::Core, ".specs").unwrap();
        assert_eq!(reused.own_root, None);
        assert_eq!(reused.skill_file, global_skill);

        // Another variant not installed globally gets ConsensFlow's vendored copy.
        let own = resolve_and_place(&cf_home, Some(&env), "claude", SpecVariant::Tdd, ".specs").unwrap();
        assert!(own.own_root.is_some());
        assert!(own.skill_file.is_file());
        let tdd_text = fs::read_to_string(&own.skill_file).unwrap();
        assert!(tdd_text.contains("specmint-tdd"));

        // Custom folder always creates ConsensFlow's own rewritten copy with `.specs` replaced.
        let custom = resolve_and_place(&cf_home, Some(&env), "claude", SpecVariant::Core, "docs/specs").unwrap();
        assert!(custom.own_root.is_some());
        let custom_text = fs::read_to_string(&custom.skill_file).unwrap();
        assert!(custom_text.contains("docs/specs"));
        assert!(!custom_text.contains(".specs"));
        // Calling twice is idempotent and keeps the exact same path.
        let custom2 = resolve_and_place(&cf_home, Some(&env), "claude", SpecVariant::Core, "docs/specs").unwrap();
        assert_eq!(custom, custom2);
    }

    #[test]
    fn adapters_attach_own_specmint_copy_and_omit_flags_when_reusing_global_skill() {
        use crate::{Agy, Claude, Harness, MemberLaunch, OwnSettings, Pi};

        let own = PlacedSpecmint {
            variant: SpecVariant::CoreHtml,
            folder: ".specs".to_owned(),
            skill_file: PathBuf::from("/cf4/integrations/specmint/x/.claude/skills/specmint-core-html/SKILL.md"),
            own_root: Some(PathBuf::from("/cf4/integrations/specmint/x")),
        };
        let global = PlacedSpecmint { own_root: None, ..own.clone() };
        let base = |specmint| MemberLaunch {
            model: None,
            effort: None,
            args: &[],
            cwd: Path::new("/work/proj"),
            launch_dir: Path::new("/launch/chief"),
            cf4: Path::new("/bin/cf4"),
            agent_env: &[],
            mcp: None,
            role_brief: "Chief brief.",
            own_settings: OwnSettings::None,
            conversation: None,
            via_batch_shim: false,
            specmint,
        };

        let claude_own = Claude.launch(&base(Some(&own)));
        assert!(claude_own.args.windows(2).any(|w| w == ["--add-dir", "/cf4/integrations/specmint/x"]));
        let claude_global = Claude.launch(&base(Some(&global)));
        assert!(!claude_global.args.iter().any(|a| a == "--add-dir"));

        let agy_own = Agy.launch(&base(Some(&own)));
        assert!(agy_own.args.windows(2).any(|w| w == ["--add-dir", "/cf4/integrations/specmint/x"]));
        let settings_val = agy_own
            .args
            .windows(2)
            .find_map(|w| (w[0] == "--settings").then_some(w[1].as_str()))
            .expect("agy --settings");
        assert!(settings_val.contains("/cf4/integrations/specmint/x"), "{settings_val}");

        let pi_own = Pi.launch(&base(Some(&own)));
        assert!(pi_own.args.windows(2).any(|w| {
            w == ["--skill", "/cf4/integrations/specmint/x/.claude/skills/specmint-core-html/SKILL.md"]
        }));
        let pi_global = Pi.launch(&base(Some(&global)));
        assert!(!pi_global.args.iter().any(|a| a == "--skill"));
    }
}
