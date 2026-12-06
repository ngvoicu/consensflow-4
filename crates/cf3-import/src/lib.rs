//! Standalone, easily-removable ConsensFlow 3 → ConsensFlow 4 importer (`A2-18`).
//!
//! # Zero side-file writes (`#13`)
//! This crate NEVER opens `~/.consensflow/consensflow.db` directly with SQLite. Instead it copies
//! `consensflow.db` (and sibling `consensflow.db-wal` if present) into a private
//! `tempfile::TempDir`, validates the copy, and queries only the temporary copy — guaranteeing
//! zero added/modified `-shm`/`-wal` side-files inside the user's CF3 directory.
//!
//! See `REMOVAL.md` for the 4-step procedure to delete this crate cleanly once CF3 is retired.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cf_proto::board::MemberSpec;
use cf_proto::{check_specs_folder, Cf3MemberPreview, Cf3ProjectPreview, MemberRole, SpecVariant, SpecsOverride, Tier};
use rusqlite::{Connection, OpenFlags};
use thiserror::Error;

const KNOWN_HARNESSES: &[&str] = &["claude", "codex", "pi", "devin", "muse", "agy"];
const MAX_HANDLE_LEN: usize = 32;
const MAX_LEADS: usize = 2;
const MAX_PER_SLOT: usize = 5;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("ConsensFlow 3 database not found at {0}")]
    NotFound(PathBuf),
    #[error("path is not a regular file: {0}")]
    NotAFile(PathBuf),
    #[error("could not create private temp copy of CF3 database: {0}")]
    Copy(#[from] std::io::Error),
    #[error("not a valid ConsensFlow 3 database ({0})")]
    InvalidSchema(String),
    #[error("could not read CF3 database copy: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Pure, validated plan produced from a read-only snapshot of a CF3 database.
/// Applied by `cf-host` via existing `Board::project_start` in paused state (`#12`).
#[derive(Debug, Clone)]
pub struct ImportPlan {
    pub db_path: PathBuf,
    pub projects: Vec<PlannedProject>,
}

/// One planned CF3 project carrying both wire preview metadata and CF4 `MemberSpec` list.
#[derive(Debug, Clone)]
pub struct PlannedProject {
    pub preview: Cf3ProjectPreview,
    pub specs: Vec<MemberSpec>,
    /// Per-project Specmint override imported from CF3 (`project.specs`, `specs_folder`, `specs_variant`), if any.
    pub project_specs: Option<SpecsOverride>,
}

/// Default CF3 database path under a user's home folder: `~/.consensflow/consensflow.db`.
pub fn default_db_path(home: &Path) -> PathBuf {
    home.join(".consensflow").join("consensflow.db")
}

/// Copies `db_path` (and sibling `-wal`, if present) into a private `TempDir` and returns the
/// `TempDir` guard plus the temporary DB path. Never opens or creates files in `db_path`'s folder.
fn copy_db_to_temp(db_path: &Path) -> Result<(tempfile::TempDir, PathBuf), ImportError> {
    if !db_path.exists() {
        return Err(ImportError::NotFound(db_path.to_path_buf()));
    }
    let meta = std::fs::metadata(db_path)?;
    if !meta.is_file() {
        return Err(ImportError::NotAFile(db_path.to_path_buf()));
    }
    let tmp = tempfile::tempdir()?;
    let tmp_db = tmp.path().join("consensflow.db");
    std::fs::copy(db_path, &tmp_db)?;

    // Copy `-wal` alongside when present so uncommitted WAL transactions are visible in our
    // private temp copy without touching or checkpointing the source CF3 database (`#13`).
    // Never copy `-shm`; SQLite creates a fresh private `-shm` inside `tmp` if needed.
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let src_wal = PathBuf::from(wal_os);
    if src_wal.is_file() {
        let _ = std::fs::copy(&src_wal, tmp.path().join("consensflow.db-wal"))?;
    }
    Ok((tmp, tmp_db))
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool, rusqlite::Error> {
    let found: Option<String> =
        conn.query_row("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0)).ok();
    Ok(found.is_some())
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, rusqlite::Error> {
    // Only invoked with compile-time constant table names ("project", "participant", "lead").
    let sql = format!("PRAGMA table_info(\"{table}\")");
    let mut stmt = conn.prepare(&sql)?;
    let cols = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<HashSet<_>, _>>()?;
    Ok(cols)
}

#[derive(Debug)]
struct RawProject {
    id: i64,
    directory: String,
    name: String,
    description: Option<String>,
    own_hands: bool,
    specs_on: Option<bool>,
    specs_folder: Option<String>,
    specs_variant: Option<String>,
}

#[derive(Debug)]
struct RawParticipant {
    id: i64,
    handle: String,
    role: String,
    roles_json: Option<String>,
    harness: Option<String>,
    tier: Option<String>,
    designer_flag: bool,
    model: Option<String>,
    effort: Option<String>,
    backup_of: Option<i64>,
    lead_own_hands: Option<bool>,
}

fn canonical_key(dir: &str) -> String {
    let path = Path::new(dir);
    let resolved = cf_base::paths::canonical(path).unwrap_or_else(|_| PathBuf::from(dir));
    resolved.to_string_lossy().into_owned()
}

/// Sanitizes a CF3 handle to CF4 rules: lowercase `[a-z0-9-]`, max 32 chars, no leading/trailing `-`.
pub fn sanitize_handle(raw: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::with_capacity(raw.len().min(MAX_HANDLE_LEN));
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            base.push(lower);
            last_dash = false;
        } else if !last_dash && !base.is_empty() {
            base.push('-');
            last_dash = true;
        }
    }
    let trimmed = base.trim_matches('-');
    let seed = if trimmed.is_empty() { "member" } else { trimmed };
    let base_capped: String = seed.chars().take(MAX_HANDLE_LEN).collect::<String>().trim_end_matches('-').to_owned();
    let base_final = if base_capped.is_empty() { "member".to_owned() } else { base_capped };

    if used.insert(base_final.clone()) {
        return base_final;
    }
    for n in 2..10_000usize {
        let suffix = format!("-{n}");
        let keep = MAX_HANDLE_LEN.saturating_sub(suffix.len());
        let prefix = base_final.chars().take(keep).collect::<String>().trim_end_matches('-').to_owned();
        let candidate = format!("{prefix}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    base_final
}

fn map_role(raw: &str, designer_flag: bool) -> Option<MemberRole> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "chief" => Some(MemberRole::Chief),
        "lead" => Some(MemberRole::Lead),
        "worker" => Some(MemberRole::Worker),
        "frontend" => Some(MemberRole::Frontend),
        "architect" => Some(MemberRole::Architect),
        "researcher" => Some(MemberRole::Researcher),
        "advisor" => Some(MemberRole::Advisor),
        "reviewer" => Some(MemberRole::Reviewer),
        "tester" => Some(MemberRole::Tester),
        "integrator" => Some(MemberRole::Integrator),
        "designer" => Some(MemberRole::Designer),
        _ if designer_flag => Some(MemberRole::Designer),
        _ => None,
    }
}

fn map_tier(raw: Option<&str>) -> Option<Tier> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("critical") => Some(Tier::Critical),
        Some("complex") => Some(Tier::Complex),
        Some("standard") => Some(Tier::Standard),
        Some("light") => Some(Tier::Light),
        _ => None,
    }
}

fn map_harness(raw: Option<&str>) -> Option<String> {
    let h = raw?.trim().to_ascii_lowercase();
    if h.is_empty() {
        return None;
    }
    let mapped = match h.as_str() {
        "claude-code" => "claude",
        other => other,
    };
    KNOWN_HARNESSES.contains(&mapped).then(|| mapped.to_owned())
}

fn extra_roles(primary_raw: &str, roles_json: Option<&str>) -> Vec<String> {
    let Some(json) = roles_json else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(json) else {
        return Vec::new();
    };
    let primary = primary_raw.trim().to_ascii_lowercase();
    list.into_iter().filter(|r| !r.trim().is_empty() && r.trim().to_ascii_lowercase() != primary).collect()
}

/// Inspects a ConsensFlow 3 SQLite database via a private temporary copy and produces a pure
/// [`ImportPlan`] without modifying any file in the source directory (`#13`).
pub fn plan_import(db_path: &Path, existing_cf4_dirs: &[String]) -> Result<ImportPlan, ImportError> {
    let (_tmp_guard, tmp_db) = copy_db_to_temp(db_path)?;
    // Open the private temp copy read-write so SQLite can cleanly replay any copied `-wal` frames
    // inside `TempDir`, while the user's real `~/.consensflow/` directory is never touched.
    let conn = Connection::open_with_flags(&tmp_db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;

    if !table_exists(&conn, "project")? || !table_exists(&conn, "participant")? {
        return Err(ImportError::InvalidSchema("missing expected `project` or `participant` table".to_owned()));
    }

    let proj_cols = table_columns(&conn, "project")?;
    for required in ["id", "directory", "name"] {
        if !proj_cols.contains(required) {
            return Err(ImportError::InvalidSchema(format!("`project` table missing `{required}` column")));
        }
    }
    let part_cols = table_columns(&conn, "participant")?;
    for required in ["id", "project_id", "handle", "role"] {
        if !part_cols.contains(required) {
            return Err(ImportError::InvalidSchema(format!("`participant` table missing `{required}` column")));
        }
    }
    let has_lead_table = table_exists(&conn, "lead")?;
    let lead_cols = if has_lead_table { table_columns(&conn, "lead")? } else { HashSet::new() };
    let has_lead_hands = has_lead_table && lead_cols.contains("participant_id") && lead_cols.contains("own_hands");

    let proj_desc_expr = if proj_cols.contains("description") { "description" } else { "NULL" };
    let proj_hands_expr = if proj_cols.contains("own_hands") { "COALESCE(own_hands, 0)" } else { "0" };
    let proj_specs_expr = if proj_cols.contains("specs") { "specs" } else { "NULL" };
    let proj_specs_folder_expr = if proj_cols.contains("specs_folder") { "specs_folder" } else { "NULL" };
    let proj_specs_variant_expr = if proj_cols.contains("specs_variant") { "specs_variant" } else { "NULL" };
    let proj_sql = format!(
        "SELECT id, directory, name, {proj_desc_expr}, {proj_hands_expr}, {proj_specs_expr}, {proj_specs_folder_expr}, {proj_specs_variant_expr} FROM project ORDER BY id ASC"
    );
    let mut proj_stmt = conn.prepare(&proj_sql)?;
    let raw_projects: Vec<RawProject> = proj_stmt
        .query_map([], |row| {
            Ok(RawProject {
                id: row.get(0)?,
                directory: row.get(1)?,
                name: row.get(2)?,
                description: row.get::<_, Option<String>>(3)?.filter(|s| !s.trim().is_empty()),
                own_hands: row.get::<_, i64>(4)? != 0,
                specs_on: row.get::<_, Option<i64>>(5)?.map(|v| v != 0),
                specs_folder: row.get::<_, Option<String>>(6)?.filter(|s| !s.trim().is_empty()),
                specs_variant: row.get::<_, Option<String>>(7)?.filter(|s| !s.trim().is_empty()),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let existing_keys: HashSet<String> = existing_cf4_dirs.iter().map(|d| canonical_key(d)).collect();

    let roles_expr = if part_cols.contains("roles") { "p.roles" } else { "NULL" };
    let harness_expr = if part_cols.contains("harness") { "p.harness" } else { "NULL" };
    let tier_expr = if part_cols.contains("tier") { "p.tier" } else { "NULL" };
    let designer_expr = if part_cols.contains("designer") { "COALESCE(p.designer, 0)" } else { "0" };
    let model_expr = if part_cols.contains("model") { "p.model" } else { "NULL" };
    let effort_expr = if part_cols.contains("effort") { "p.effort" } else { "NULL" };
    let backup_expr = if part_cols.contains("backup_of") { "p.backup_of" } else { "NULL" };
    let lead_join = if has_lead_hands { "LEFT JOIN lead l ON l.participant_id = p.id" } else { "" };
    let lead_hands_expr = if has_lead_hands { "l.own_hands" } else { "NULL" };
    let mut where_clauses = vec!["p.project_id = ?1", "lower(p.role) <> 'human'"];
    if part_cols.contains("member_id") {
        where_clauses.push("p.member_id IS NULL");
    }
    if part_cols.contains("left_at") {
        where_clauses.push("p.left_at IS NULL");
    }
    let part_sql = format!(
        "SELECT p.id, p.handle, p.role, {roles_expr}, {harness_expr}, {tier_expr}, {designer_expr},
                {model_expr}, {effort_expr}, {backup_expr}, {lead_hands_expr}
           FROM participant p
           {lead_join}
          WHERE {}
          ORDER BY p.id ASC",
        where_clauses.join(" AND ")
    );
    let mut part_stmt = conn.prepare(&part_sql)?;

    let mut projects = Vec::with_capacity(raw_projects.len());
    for raw_proj in raw_projects {
        let dir_exists = Path::new(&raw_proj.directory).is_dir();
        let already_exists = existing_keys.contains(&canonical_key(&raw_proj.directory));
        let mut warnings = Vec::new();
        if !dir_exists {
            warnings.push(format!("Project folder does not exist on disk: {}", raw_proj.directory));
        }
        if already_exists {
            warnings.push("A CF4 project already uses this folder; will skip without overwriting.".to_owned());
        }

        let raw_parts: Vec<RawParticipant> = part_stmt
            .query_map([raw_proj.id], |row| {
                Ok(RawParticipant {
                    id: row.get(0)?,
                    handle: row.get(1)?,
                    role: row.get(2)?,
                    roles_json: row.get(3)?,
                    harness: row.get(4)?,
                    tier: row.get(5)?,
                    designer_flag: row.get::<_, i64>(6)? != 0,
                    model: row.get(7)?,
                    effort: row.get(8)?,
                    backup_of: row.get(9)?,
                    lead_own_hands: row.get::<_, Option<i64>>(10)?.map(|v| v != 0),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let (primaries, backups): (Vec<_>, Vec<_>) = raw_parts.into_iter().partition(|p| p.backup_of.is_none());
        let mut used_handles = HashSet::new();
        let mut cf3_id_to_primary: HashMap<i64, (String, MemberRole)> = HashMap::new();
        let mut occupied_slots: HashMap<(&'static str, Option<&'static str>), Vec<String>> = HashMap::new();
        let mut has_chief = false;
        let mut lead_count = 0usize;
        let mut backup_for_primary: HashSet<i64> = HashSet::new();

        let mut specs = Vec::new();
        let mut previews = Vec::new();

        for part in primaries {
            let Some(role) = map_role(&part.role, part.designer_flag) else {
                warnings.push(format!("Skipped @{} (unknown CF3 role '{}').", part.handle, part.role));
                continue;
            };

            let extras = extra_roles(&part.role, part.roles_json.as_deref());
            if !extras.is_empty() {
                warnings.push(format!(
                    "Flattened multi-role @{} to primary role {} (dropped secondary role(s): {}).",
                    part.handle,
                    role.word(),
                    extras.join(", ")
                ));
            }

            if role == MemberRole::Chief {
                if has_chief {
                    warnings.push(format!("Skipped extra Chief @{} (CF4 allows one Chief per project).", part.handle));
                    continue;
                }
                has_chief = true;
            } else if role == MemberRole::Lead {
                if lead_count >= MAX_LEADS {
                    warnings.push(format!("Skipped extra Lead @{} (CF4 allows up to {MAX_LEADS} leads).", part.handle));
                    continue;
                }
                lead_count += 1;
            }

            let (harness, model, effort, tier) = if role == MemberRole::Designer {
                let raw_h = part.harness.as_deref().unwrap_or("");
                if !raw_h.is_empty() && raw_h != "codex" {
                    warnings.push(format!(
                        "Mapped Image Designer @{} from harness '{raw_h}' to Codex (untiered).",
                        part.handle
                    ));
                }
                ("codex".to_owned(), None, None, None)
            } else {
                let Some(harness) = map_harness(part.harness.as_deref()) else {
                    warnings.push(format!(
                        "Skipped @{} (unsupported or missing harness '{}').",
                        part.handle,
                        part.harness.as_deref().unwrap_or("none")
                    ));
                    continue;
                };
                let tier = if role.coordinates() {
                    None
                } else {
                    match map_tier(part.tier.as_deref()) {
                        Some(t) => Some(t),
                        None => {
                            warnings.push(format!(
                                "Defaulted @{} ({}) tier to standard (CF3 tier was '{}').",
                                part.handle,
                                role.word(),
                                part.tier.as_deref().unwrap_or("none")
                            ));
                            Some(Tier::Standard)
                        }
                    }
                };
                let model = part.model.clone().filter(|s| !s.trim().is_empty());
                let effort = if model.is_some() { part.effort.clone().filter(|s| !s.trim().is_empty()) } else { None };
                (harness, model, effort, tier)
            };

            // Enforce up to MAX_PER_SLOT (5) primary instances per tiered (role, tier) slot,
            // and 1 for the tier-less image designer.
            if !role.coordinates() {
                let slot = (role.word(), tier.map(Tier::word));
                let limit = if role.has_tier() { MAX_PER_SLOT } else { 1 };
                let existing = occupied_slots.entry(slot).or_default();
                if existing.len() >= limit {
                    let slot_label = match tier {
                        Some(t) => format!("{} {}", t.word(), role.word()),
                        None => role.word().to_owned(),
                    };
                    let names = existing.iter().map(|h| format!("@{h}")).collect::<Vec<_>>().join(", ");
                    warnings.push(format!(
                        "Skipped extra {slot_label} @{}; slot already full ({}/{limit}: {names}).",
                        part.handle,
                        existing.len()
                    ));
                    continue;
                }
                let handle = sanitize_handle(&part.handle, &mut used_handles);
                existing.push(handle.clone());
                cf3_id_to_primary.insert(part.id, (handle.clone(), role));
                let spec = MemberSpec {
                    name: handle.clone(),
                    role,
                    tier,
                    harness: harness.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    read: None,
                    args: Vec::new(),
                    backup_of: None,
                    own_hands: false,
                };
                previews.push(Cf3MemberPreview {
                    name: handle,
                    role,
                    tier,
                    harness,
                    model,
                    effort,
                    own_hands: false,
                    backup_of: None,
                });
                specs.push(spec);
            } else {
                let handle = sanitize_handle(&part.handle, &mut used_handles);
                let own_hands = match role {
                    MemberRole::Chief => raw_proj.own_hands,
                    MemberRole::Lead => part.lead_own_hands.unwrap_or(false),
                    _ => false,
                };
                cf3_id_to_primary.insert(part.id, (handle.clone(), role));
                let spec = MemberSpec {
                    name: handle.clone(),
                    role,
                    tier: None,
                    harness: harness.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    read: None,
                    args: Vec::new(),
                    backup_of: None,
                    own_hands,
                };
                previews.push(Cf3MemberPreview {
                    name: handle,
                    role,
                    tier: None,
                    harness,
                    model,
                    effort,
                    own_hands,
                    backup_of: None,
                });
                specs.push(spec);
            }
        }

        // Backups come strictly after primaries so `Board::project_start` resolves `backup_of`.
        for part in backups {
            let Some(parent_id) = part.backup_of else {
                continue;
            };
            let Some((parent_name, parent_role)) = cf3_id_to_primary.get(&parent_id).cloned() else {
                warnings.push(format!("Skipped backup @{} (its primary member was not imported).", part.handle));
                continue;
            };
            if parent_role.coordinates() || parent_role == MemberRole::Designer {
                warnings
                    .push(format!("Skipped backup @{} (@{} cannot hold a backup in CF4).", part.handle, parent_name));
                continue;
            }
            if !backup_for_primary.insert(parent_id) {
                warnings
                    .push(format!("Skipped extra backup @{} (@{} already has a backup).", part.handle, parent_name));
                continue;
            }
            let Some(harness) = map_harness(part.harness.as_deref()) else {
                warnings.push(format!(
                    "Skipped backup @{} (unsupported or missing harness '{}').",
                    part.handle,
                    part.harness.as_deref().unwrap_or("none")
                ));
                continue;
            };
            let handle = sanitize_handle(&part.handle, &mut used_handles);
            let model = part.model.clone().filter(|s| !s.trim().is_empty());
            let effort = if model.is_some() { part.effort.clone().filter(|s| !s.trim().is_empty()) } else { None };
            specs.push(MemberSpec {
                name: handle.clone(),
                role: parent_role,
                tier: None,
                harness: harness.clone(),
                model: model.clone(),
                effort: effort.clone(),
                read: None,
                args: Vec::new(),
                backup_of: Some(parent_name.clone()),
                own_hands: false,
            });
            previews.push(Cf3MemberPreview {
                name: handle,
                role: parent_role,
                tier: None,
                harness,
                model,
                effort,
                own_hands: false,
                backup_of: Some(parent_name),
            });
        }

        let has_coordinator = specs.iter().any(|s| s.role.coordinates());
        if !has_coordinator {
            warnings
                .push("No active Chief or Lead found — project cannot be imported without a coordinator.".to_owned());
        }
        let importable = has_coordinator && !already_exists && dir_exists;

        let project_specs = SpecsOverride {
            on: raw_proj.specs_on,
            folder: raw_proj.specs_folder.as_deref().and_then(|f| check_specs_folder(f).ok()),
            variant: raw_proj.specs_variant.as_deref().and_then(SpecVariant::from_name),
        }
        .into_option();

        projects.push(PlannedProject {
            preview: Cf3ProjectPreview {
                cf3_id: raw_proj.id,
                name: raw_proj.name,
                dir: raw_proj.directory,
                description: raw_proj.description,
                dir_exists,
                already_exists,
                importable,
                members: previews,
                warnings,
            },
            specs,
            project_specs,
        });
    }

    Ok(ImportPlan { db_path: db_path.to_path_buf(), projects })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::SystemTime;

    use super::*;

    type DirSnapshot = BTreeMap<String, (u64, SystemTime, Vec<u8>)>;

    fn snapshot_dir(dir: &Path) -> DirSnapshot {
        let mut map = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            let bytes = if meta.is_file() { std::fs::read(entry.path()).unwrap() } else { Vec::new() };
            map.insert(entry.file_name().to_string_lossy().into_owned(), (meta.len(), meta.modified().unwrap(), bytes));
        }
        map
    }

    #[test]
    fn wal_mode_fixture_source_directory_is_100_percent_untouched_and_maps_all_roles() {
        let tmp = tempfile::tempdir().unwrap();
        let cf3_dir = tmp.path().join("cf3-home");
        let proj_a = tmp.path().join("proj-alpha");
        let proj_b = tmp.path().join("proj-existing");
        std::fs::create_dir_all(&cf3_dir).unwrap();
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();

        let db_path = cf3_dir.join("consensflow.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            // Force WAL mode and disable auto-checkpoint so uncommitted frames live in `-wal`!
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE project (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     directory TEXT NOT NULL,
                     name TEXT NOT NULL,
                     state TEXT NOT NULL,
                     description TEXT,
                     own_hands INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE participant (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     project_id INTEGER NOT NULL,
                     handle TEXT NOT NULL,
                     role TEXT NOT NULL,
                     roles TEXT NOT NULL DEFAULT '[]',
                     harness TEXT,
                     tier TEXT,
                     member_id INTEGER,
                     left_at TEXT,
                     designer INTEGER NOT NULL DEFAULT 0,
                     model TEXT,
                     effort TEXT,
                     backup_of INTEGER
                 );
                 CREATE TABLE lead (
                     participant_id INTEGER PRIMARY KEY,
                     scope TEXT NOT NULL,
                     own_hands INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .unwrap();

            conn.execute(
                "INSERT INTO project (id, directory, name, state, description, own_hands) VALUES
                 (1, ?1, 'Alpha App', 'open', 'Main app', 1),
                 (2, ?2, 'Existing App', 'suspended', NULL, 0)",
                [proj_a.to_string_lossy().as_ref(), proj_b.to_string_lossy().as_ref()],
            )
            .unwrap();

            // Active Chief, Active Lead (with lead.own_hands=1), claude-code Worker + Backup,
            // Image Designer, multi-role reviewer, duplicate worker, left member, task instance, human.
            conn.execute_batch(
                "INSERT INTO participant (id, project_id, handle, role, roles, harness, tier, member_id, left_at, designer, model, effort, backup_of) VALUES
                 (1, 1, 'human', 'human', '[]', NULL, NULL, NULL, NULL, 0, NULL, NULL, NULL),
                 (2, 1, 'Chief_Main!', 'chief', '[]', 'claude-code', NULL, NULL, NULL, 0, 'claude-opus-4-6', 'high', NULL),
                 (3, 1, 'lead-api', 'lead', '[]', 'codex', NULL, NULL, NULL, 0, 'gpt-5', 'medium', NULL),
                 (4, 1, 'Worker One', 'worker', '[]', 'claude-code', 'standard', NULL, NULL, 0, 'claude-sonnet-4-6', NULL, NULL),
                 (5, 1, 'worker-one-bak', 'worker', '[]', 'pi', 'standard', NULL, NULL, 0, NULL, NULL, 4),
                 (6, 1, 'Worker_Two', 'worker', '[]', 'codex', 'standard', NULL, NULL, 0, NULL, NULL, NULL),
                 (13, 1, 'Worker_Three', 'worker', '[]', 'codex', 'standard', NULL, NULL, 0, NULL, NULL, NULL),
                 (14, 1, 'Worker_Four', 'worker', '[]', 'codex', 'standard', NULL, NULL, 0, NULL, NULL, NULL),
                 (15, 1, 'Worker_Five', 'worker', '[]', 'codex', 'standard', NULL, NULL, 0, NULL, NULL, NULL),
                 (16, 1, 'Worker_Six', 'worker', '[]', 'codex', 'standard', NULL, NULL, 0, NULL, NULL, NULL),
                 (7, 1, 'rev-multi', 'reviewer', '[\"reviewer\",\"tester\"]', 'claude-code', 'complex', NULL, NULL, 0, NULL, NULL, NULL),
                 (8, 1, 'img-art', 'designer', '[]', 'claude-code', 'light', NULL, NULL, 1, 'ignored-model', 'high', NULL),
                 (9, 1, 'gone-worker', 'worker', '[]', 'codex', 'light', NULL, '2026-01-01T00:00:00Z', 0, NULL, NULL, NULL),
                 (10, 1, 'task-clone', 'worker', '[]', 'codex', 'light', 4, NULL, 0, NULL, NULL, NULL),
                 (11, 2, 'chief-b', 'chief', '[]', 'claude-code', NULL, NULL, NULL, 0, NULL, NULL, NULL);
                 INSERT INTO lead (participant_id, scope, own_hands) VALUES (3, 'backend', 1);",
            )
            .unwrap();
            // Keep `-wal` alive with real data before closing? Drop connection cleanly — note with
            // wal_autocheckpoint=0, closing the last connection might checkpoint unless we keep a
            // second read connection open while testing!
            let _reader = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            // Write one more row while reader holds WAL open so `-wal` definitely holds live frames.
            conn.execute(
                "INSERT INTO participant (id, project_id, handle, role, roles, harness, tier, member_id, left_at, designer, model, effort, backup_of)
                 VALUES (12, 1, 'arch-crit', 'architect', '[]', 'codex', 'critical', NULL, NULL, 0, NULL, NULL, NULL)",
                [],
            )
            .unwrap();

            assert!(cf3_dir.join("consensflow.db-wal").exists(), "WAL file must exist during test");
            let before = snapshot_dir(&cf3_dir);

            let plan = plan_import(&db_path, &[proj_b.to_string_lossy().into_owned()]).unwrap();

            // Source directory must be 100% identical: zero added/removed/modified files (`#13`)!
            let after = snapshot_dir(&cf3_dir);
            assert_eq!(before, after, "CF3 source directory must be 100% untouched");

            assert_eq!(plan.projects.len(), 2);

            let p1 = &plan.projects[0];
            assert!(p1.preview.importable);
            assert!(!p1.preview.already_exists);
            assert_eq!(p1.preview.description.as_deref(), Some("Main app"));

            // Verify mapped members & order (primaries before backups; WAL-inserted `arch-crit` present!).
            let names: Vec<&str> = p1.specs.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(
                names,
                vec![
                    "chief-main",
                    "lead-api",
                    "worker-one",
                    "worker-two",
                    "rev-multi",
                    "img-art",
                    "arch-crit",
                    "worker-three",
                    "worker-four",
                    "worker-five",
                    "worker-one-bak"
                ]
            );

            // Verify Chief & Lead `own_hands`, `claude-code -> claude`, Designer -> codex untiered, backup_of!
            assert_eq!(p1.specs[0].harness, "claude");
            assert!(p1.specs[0].own_hands, "Chief inherits project.own_hands");
            assert!(p1.specs[1].own_hands, "Lead inherits lead.own_hands");
            assert_eq!(p1.specs[2].harness, "claude");
            assert_eq!(p1.specs[5].role, MemberRole::Designer);
            assert_eq!(p1.specs[5].harness, "codex");
            assert_eq!(p1.specs[5].tier, None);
            assert_eq!(p1.specs[5].model, None);
            assert_eq!(p1.specs[10].backup_of.as_deref(), Some("worker-one"));

            // Warnings capture >5 slot overflow & flattened multi-role
            assert!(p1.preview.warnings.iter().any(|w| w.contains("Flattened multi-role @rev-multi")));
            assert!(p1.preview.warnings.iter().any(|w| w.contains("Skipped extra standard worker @Worker_Six")));

            // Existing CF4 project dir is flagged already_exists & not importable
            let p2 = &plan.projects[1];
            assert!(p2.preview.already_exists);
            assert!(!p2.preview.importable);
        }
    }

    #[test]
    fn older_cf3_schema_without_lead_or_backup_tables_imports_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("legacy-proj");
        std::fs::create_dir_all(&proj).unwrap();
        let db = tmp.path().join("old.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE project (id INTEGER PRIMARY KEY, directory TEXT NOT NULL, name TEXT NOT NULL);
             CREATE TABLE participant (
                 id INTEGER PRIMARY KEY,
                 project_id INTEGER NOT NULL,
                 handle TEXT NOT NULL,
                 role TEXT NOT NULL,
                 harness TEXT,
                 tier TEXT
             );",
        )
        .unwrap();
        conn.execute("INSERT INTO project VALUES (1, ?1, 'Old Proj')", [proj.to_string_lossy().as_ref()]).unwrap();
        conn.execute_batch(
            "INSERT INTO participant VALUES (1, 1, 'boss', 'chief', 'claude-code', NULL);
             INSERT INTO participant VALUES (2, 1, 'dev', 'worker', 'codex', NULL);",
        )
        .unwrap();
        drop(conn);

        let plan = plan_import(&db, &[]).unwrap();
        assert_eq!(plan.projects.len(), 1);
        assert!(plan.projects[0].preview.importable);
        assert_eq!(plan.projects[0].specs.len(), 2);
        assert_eq!(plan.projects[0].specs[0].harness, "claude");
        assert_eq!(plan.projects[0].specs[1].tier, Some(Tier::Standard));
    }
}
