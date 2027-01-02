//! Project rows in the board store (`ARCH-25`).

use rusqlite::{params, OptionalExtension as _};
use sha2::{Digest, Sha256};

use crate::receipts::project_incarnation_scope_range;
use crate::schema::{from_ms, ms, project_row, PROJECT_COLS};
use crate::{Ledger, LedgerError, Project};

/// Structured read-only state of a thread's rules (`projects.rules`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalRulesState {
    /// Effective canonical rules for currently selectable roles (`MemberRole::ALL`).
    pub rules: cf_proto::GlobalRules,
    /// Read-only backup of previous `architect` and/or legacy `advisor` rules kept outside
    /// active rules.
    pub architect_archive: Option<cf_proto::RoleRulesArchive>,
}

impl GlobalRulesState {
    /// What names these very rules: a save says which ones it was made from. None where there are none.
    pub fn revision(&self) -> Option<String> {
        let json = (!self.rules.is_empty()).then(|| serde_json::json!(self.rules).to_string())?;
        Some(Sha256::digest(json).iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

fn sqlite_epoch_ms(tx: &rusqlite::Transaction<'_>) -> u64 {
    tx.query_row("SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)", [], |row| row.get::<_, i64>(0))
        .ok()
        .map_or(0, from_ms)
}

fn parse_v1_archive(val: &serde_json::Value) -> Option<cf_proto::RoleRulesArchive> {
    let obj = val.as_object()?;
    if obj.get("v").and_then(serde_json::Value::as_u64) != Some(1) {
        return None;
    }
    let resolved_at_ms = obj.get("resolved_at_ms")?.as_u64()?;
    let architect = obj.get("architect")?.as_str()?.to_owned();
    let advisor = obj.get("advisor")?.as_str()?.to_owned();
    if architect.is_empty() && advisor.is_empty() {
        return None;
    }
    Some(cf_proto::RoleRulesArchive { resolved_at_ms, architect, advisor })
}

fn make_v1_archive_value(resolved_at_ms: u64, architect: String, advisor: String) -> serde_json::Value {
    let mut entry = serde_json::Map::new();
    entry.insert("v".to_owned(), serde_json::Value::from(1));
    entry.insert("resolved_at_ms".to_owned(), serde_json::Value::from(resolved_at_ms));
    entry.insert("architect".to_owned(), serde_json::Value::from(architect));
    entry.insert("advisor".to_owned(), serde_json::Value::from(advisor));
    serde_json::Value::Object(entry)
}

/// Whole-block equality check: a single v1 backup entry covers `(old_arch, old_adv)` ONLY when
/// every non-empty incoming block matches the entry's entire corresponding block verbatim.
/// Never splits on Markdown delimiters such as `---`.
fn archive_covers_whole(archive: &cf_proto::RoleRulesArchive, old_arch: &str, old_adv: &str) -> bool {
    (old_arch.is_empty() || archive.architect == old_arch) && (old_adv.is_empty() || archive.advisor == old_adv)
}

fn collect_v1_archives(stored: &serde_json::Map<String, serde_json::Value>) -> Vec<cf_proto::RoleRulesArchive> {
    let mut out = Vec::new();
    if let Some(a) = stored.get("architect_merge_archive").and_then(parse_v1_archive) {
        out.push(a);
    }
    if let Some(a) = stored.get("architect_transition_backup").and_then(parse_v1_archive) {
        out.push(a);
    }
    if let Some(arr) = stored.get("architect_transition_backups").and_then(serde_json::Value::as_array) {
        for item in arr {
            if let Some(a) = parse_v1_archive(item) {
                out.push(a);
            }
        }
    }
    out
}

/// One-time `[OE-09]` transition of the rules a host had for all its threads
/// (`app_settings['global_rules']`), run before an upgrade gives each thread a copy of them: clears legacy `roles.advisor` (and paired
/// `roles.architect`) so the unified Architect / Advisor field starts empty, preserving any existing
/// backup key(s) verbatim and storing uncovered active whole blocks separately outside active rules.
/// Never fails database open on malformed, non-text, or invalid UTF-8 values.
pub(crate) fn transition_legacy_architect_advisor_rules(tx: &rusqlite::Transaction<'_>) -> Result<(), LedgerError> {
    use rusqlite::types::ValueRef;
    use serde_json::{Map, Value};

    let raw: Option<String> = tx
        .query_row("SELECT value FROM app_settings WHERE key = 'global_rules'", [], |row| {
            let text = match row.get_ref(0)? {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
                _ => None,
            };
            Ok(text)
        })
        .optional()?
        .flatten();
    let Some(raw) = raw else {
        return Ok(());
    };
    let Ok(Value::Object(mut stored)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    let Some(roles) = stored.get_mut("roles").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let Some(old_adv) = roles.get("advisor").and_then(Value::as_str).map(str::to_owned) else {
        return Ok(());
    };

    let backup = if old_adv.is_empty() {
        roles.remove("advisor");
        None
    } else {
        let old_arch = match roles.get("architect") {
            None => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Ok(()),
        };
        Some((old_arch, old_adv))
    };

    if let Some((old_arch, old_adv)) = backup {
        let existing_archives = collect_v1_archives(&stored);
        let already_covered = existing_archives.iter().any(|a| archive_covers_whole(a, &old_arch, &old_adv));
        if !already_covered {
            let entry = make_v1_archive_value(sqlite_epoch_ms(tx), old_arch, old_adv);
            if !stored.contains_key("architect_merge_archive") {
                stored.insert("architect_merge_archive".to_owned(), entry);
            } else if !stored.contains_key("architect_transition_backup") {
                stored.insert("architect_transition_backup".to_owned(), entry);
            } else {
                // Both primary and secondary backup keys are already occupied (e.g. a different
                // v1 backup or an unrecognized future/custom value): preserve both verbatim and
                // append to a structured array without overwriting anything.
                match stored.get_mut("architect_transition_backups") {
                    Some(Value::Array(arr)) => arr.push(entry),
                    None => {
                        stored.insert("architect_transition_backups".to_owned(), Value::Array(vec![entry]));
                    }
                    // Every dedicated backup slot already holds an unrecognized non-array value:
                    // refuse to erase active rules rather than silently lose user text.
                    Some(_) => return Ok(()),
                }
            }
        }
        if let Some(roles) = stored.get_mut("roles").and_then(Value::as_object_mut) {
            roles.remove("architect");
            roles.remove("advisor");
        }
    }

    if stored.get("roles").and_then(Value::as_object).is_some_and(Map::is_empty) {
        stored.remove("roles");
    }

    let updated = Value::Object(stored).to_string();
    tx.execute(
        "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![updated],
    )?;
    Ok(())
}

fn parse_global_rules_state(stored: &serde_json::Value) -> GlobalRulesState {
    use cf_proto::{GlobalRules, MemberRole, RoleRules, RoleRulesArchive};

    let all = stored.get("all").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let roles: Vec<RoleRules> = stored
        .get("roles")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(word, text)| {
            let role = MemberRole::from_word(word)?;
            Some(RoleRules { role, text: text.as_str()?.to_owned() })
        })
        .collect();

    let archives = stored.as_object().map(collect_v1_archives).unwrap_or_default();
    let architect_archive = if archives.is_empty() {
        None
    } else {
        let mut resolved_at_ms = 0u64;
        let mut arch_blocks: Vec<&str> = Vec::new();
        let mut adv_blocks: Vec<&str> = Vec::new();
        for a in &archives {
            resolved_at_ms = resolved_at_ms.max(a.resolved_at_ms);
            if !a.architect.is_empty() && !arch_blocks.contains(&a.architect.as_str()) {
                arch_blocks.push(&a.architect);
            }
            if !a.advisor.is_empty() && !adv_blocks.contains(&a.advisor.as_str()) {
                adv_blocks.push(&a.advisor);
            }
        }
        // Display-only separator when multiple distinct whole backup entries coexist; stored JSON
        // always keeps every whole block in its own separate object.
        Some(RoleRulesArchive {
            resolved_at_ms,
            architect: arch_blocks.join("\n\n---\n\n"),
            advisor: adv_blocks.join("\n\n---\n\n"),
        })
    };

    let consensus_coordinator =
        stored.get("consensus_coordinator").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    GlobalRulesState { rules: GlobalRules { all, roles, consensus_coordinator }.canonical(), architect_archive }
}

impl Ledger {
    /// The store whose memory and specs a thread has with the others of it; none where the thread is gone.
    pub(crate) fn store_of(&self, project_id: i64) -> Result<Option<i64>, LedgerError> {
        self.one("SELECT store_id FROM projects WHERE id = ?1", [project_id], |row| Ok(Ok(row.get(0)?)))
    }

    /// The threads that share a thread's memory and specs and are not archived: itself first.
    pub fn threads_of_store(&self, project_id: i64) -> Result<Vec<Project>, LedgerError> {
        self.many(
            &format!(
                "SELECT {PROJECT_COLS} FROM projects
                 WHERE store_id = (SELECT store_id FROM projects WHERE id = ?1) AND archived_at_ms IS NULL
                 ORDER BY id IS ?1 DESC, id"
            ),
            [project_id],
            |row| project_row(row).map(Ok),
        )
    }

    /// Whether any other thread, archived ones counted, shares the store of the thread `project_id`: removed
    /// without one, a thread takes its memory and its specs with it ([`Self::project_remove`]).
    pub fn store_has_other_threads(&self, project_id: i64) -> Result<bool, LedgerError> {
        let found = self.one(
            "SELECT EXISTS (
                 SELECT 1 FROM projects WHERE store_id = (SELECT store_id FROM projects WHERE id = ?1) AND id <> ?1
             )",
            [project_id],
            |row| Ok(Ok(row.get(0)?)),
        )?;
        Ok(found.unwrap_or_default())
    }

    /// Writes down a project as the one thread of a new workspace of its name, with a store of its own.
    pub fn project_add(&self, slug: &str, name: &str, dir: &str, now_ms: u64) -> Result<Project, LedgerError> {
        self.atomic(|| {
            self.exec("INSERT INTO workspaces (name) VALUES (?1)", [name])?;
            let workspace_id = self.conn().last_insert_rowid();
            self.exec("INSERT INTO project_stores DEFAULT VALUES", [])?;
            let store_id = self.conn().last_insert_rowid();
            self.exec(
                "INSERT INTO projects (workspace_id, store_id, slug, name, dir, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![workspace_id, store_id, slug, name, dir, ms(now_ms)],
            )?;
            self.project_just_added()
        })
    }

    /// Writes down another thread of `source`'s workspace, in its folder: an empty board, which shares
    /// its memory and specs, and names it where it is a fork of it.
    pub fn project_thread_add(
        &self,
        source: i64,
        fork: bool,
        slug: &str,
        name: &str,
        now_ms: u64,
    ) -> Result<Project, LedgerError> {
        self.atomic(|| {
            let added = self
                .conn()
                .prepare_cached(
                    "INSERT INTO projects (workspace_id, store_id, forked_from_id, slug, name, dir, created_at_ms)
                     SELECT workspace_id, store_id, iif(?2, id, NULL), ?3, ?4, dir, ?5 FROM projects WHERE id = ?1",
                )?
                .execute(params![source, fork, slug, name, ms(now_ms)])?;
            if added == 0 {
                return Err(LedgerError::Unknown(format!("project {source} is gone")));
            }
            self.project_just_added()
        })
    }

    fn project_just_added(&self) -> Result<Project, LedgerError> {
        let id = self.conn().last_insert_rowid();
        self.project(id)?.ok_or_else(|| LedgerError::Unknown(format!("project {id}, just written")))
    }

    /// Gives a thread (`projects` row) another name to be shown by, without changing its
    /// workspace's name (even when it is the workspace's only thread). Its short name and its
    /// folder stay.
    pub fn project_rename(&self, id: i64, name: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])
    }

    /// Gives a workspace (the project grouping its threads) another name, and updates each of its
    /// threads whose name still matched the old workspace name so custom thread names are kept.
    /// Returns every thread of the workspace by id, since each is shown under the workspace's name.
    pub fn workspace_rename(&self, workspace_id: i64, name: &str) -> Result<Vec<i64>, LedgerError> {
        self.atomic(|| {
            self.exec(
                "UPDATE projects SET name = ?2
                 WHERE workspace_id = ?1 AND name = (SELECT name FROM workspaces WHERE id = ?1)",
                params![workspace_id, name],
            )?;
            self.exec("UPDATE workspaces SET name = ?2 WHERE id = ?1", params![workspace_id, name])?;
            self.many("SELECT id FROM projects WHERE workspace_id = ?1 ORDER BY id", [workspace_id], |row| {
                Ok(Ok(row.get(0)?))
            })
        })
    }

    /// Archives a project as of `archived_at_ms`, or restores it with none. Nothing else of it
    /// changes: its team, tasks, messages and history stay as they are.
    pub fn project_set_archived(&self, id: i64, archived_at_ms: Option<u64>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET archived_at_ms = ?2 WHERE id = ?1", params![id, archived_at_ms.map(ms)])
    }

    /// Writes down that the person closed a project as of `closed_at_ms`, or opened it with none.
    pub fn project_set_closed_at(&self, id: i64, closed_at_ms: Option<u64>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET closed_at_ms = ?2 WHERE id = ?1", params![id, closed_at_ms.map(ms)])
    }

    /// Writes down what the person says of a project, or takes it away.
    pub fn project_describe(&self, id: i64, description: Option<&str>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET description = ?2 WHERE id = ?1", params![id, description])
    }

    /// Writes down a project's own specs setting: a new thread's, as its source's is. With none, it has
    /// the host's.
    pub fn project_specs_set(&self, id: i64, on: Option<bool>, folder: Option<&str>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET specs_on = ?2, specs_folder = ?3 WHERE id = ?1", params![id, on, folder])
    }

    /// The specs setting an earlier build saved for `project`, else the one it saved for the whole host
    /// in `app_settings['specs']`, else off and in [`cf_proto::DEFAULT_SPECS_FOLDER`].
    pub fn effective_specs(&self, project: &Project) -> Result<cf_proto::EffectiveSpecs, LedgerError> {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct HostSpecs {
            on: bool,
            folder: Option<String>,
        }
        let saved: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = 'specs'", [], |row| Ok(Ok(row.get(0)?)))?;
        let host: HostSpecs = match saved {
            None => HostSpecs::default(),
            Some(json) => serde_json::from_str(&json)
                .map_err(|why| LedgerError::Unknown(format!("app_settings.specs invalid JSON: {why}")))?,
        };
        let folder = project.specs_folder.clone().or(host.folder);
        Ok(cf_proto::EffectiveSpecs {
            on: project.specs_on.unwrap_or(host.on),
            folder: folder.unwrap_or_else(|| cf_proto::DEFAULT_SPECS_FOLDER.to_owned()),
        })
    }

    /// The rules of the thread `id`, and any backup kept beside them. Never mutates on read.
    pub fn project_rules_state(&self, id: i64) -> Result<GlobalRulesState, LedgerError> {
        Ok(self.project_rules_row(id)?.as_ref().map(parse_global_rules_state).unwrap_or_default())
    }

    /// The rules of the thread `id` in canonical form ([`cf_proto::GlobalRules::canonical`]); one that
    /// has none reads as empty. A role word this build does not know, or a block that is not text, is
    /// skipped, not refused: a later build may store more roles than this one has.
    pub fn project_rules(&self, id: i64) -> Result<cf_proto::GlobalRules, LedgerError> {
        Ok(self.project_rules_state(id)?.rules)
    }

    /// Makes `rules` those of the thread `id`. Only the blocks that differ are written: whatever else is
    /// stored beside them stays, `architect_merge_archive` and fields this build does not know included.
    pub fn project_rules_set(&self, id: i64, rules: &cf_proto::GlobalRules) -> Result<GlobalRulesState, LedgerError> {
        self.atomic(|| {
            let saved = self.project_rules(id)?;
            let roles: Vec<cf_proto::RoleRules> = cf_proto::MemberRole::ALL
                .into_iter()
                .filter_map(|role| {
                    let text = rules.for_role(role).1;
                    (text != saved.for_role(role).1).then(|| cf_proto::RoleRules { role, text: text.to_owned() })
                })
                .collect();
            let all = (rules.all != saved.all).then_some(rules.all.as_str());
            let consensus_coordinator = (rules.consensus_coordinator != saved.consensus_coordinator)
                .then_some(rules.consensus_coordinator.as_str());
            self.project_rules_patch(id, all, &roles, consensus_coordinator)
        })
    }

    /// Gives the thread `to` a copy of the rules of the thread `from`, whole, as they are stored now.
    pub fn project_rules_copy(&self, from: i64, to: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET rules = (SELECT rules FROM projects WHERE id = ?1) WHERE id = ?2", [from, to])
    }

    fn project_rules_patch(
        &self,
        id: i64,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
        consensus_coordinator: Option<&str>,
    ) -> Result<GlobalRulesState, LedgerError> {
        use serde_json::{Map, Value};
        fn put(blocks: &mut Map<String, Value>, key: &str, text: &str) {
            if text.is_empty() {
                blocks.remove(key);
            } else {
                blocks.insert(key.to_owned(), text.into());
            }
        }
        let not_patched =
            |what: &str| LedgerError::Unknown(format!("projects.rules {what}: it is left as it is, not overwritten"));
        let not_text = |block: &str| {
            LedgerError::RulesRepairRequired(format!(
                "projects.rules has a non-string `{block}` block: it is left as it is, not overwritten; repair the row \
                 before editing it"
            ))
        };
        self.atomic(|| {
            let mut stored = match self.project_rules_row(id)? {
                None => Map::from_iter([("v".to_owned(), Value::from(1))]),
                Some(Value::Object(stored)) => stored,
                Some(_) => return Err(not_patched("is not a JSON object")),
            };
            for (key, text) in [("all", all), ("consensus_coordinator", consensus_coordinator)] {
                let Some(text) = text else { continue };
                if stored.get(key).is_some_and(|v| !v.is_string()) {
                    return Err(not_text(key));
                }
                put(&mut stored, key, text);
            }
            if !roles.is_empty() {
                let mut blocks = match stored.remove("roles") {
                    None => Map::new(),
                    Some(Value::Object(blocks)) => blocks,
                    Some(_) => return Err(not_patched("has `roles` that are not a JSON object")),
                };
                for block in roles {
                    let key = block.role.word();
                    if blocks.get(key).is_some_and(|v| !v.is_string()) {
                        return Err(not_text(&format!("roles.{key}")));
                    }
                }
                for block in roles {
                    put(&mut blocks, block.role.word(), &block.text);
                }
                if !blocks.is_empty() {
                    stored.insert("roles".to_owned(), blocks.into());
                }
            }
            let json = Value::Object(stored).to_string();
            self.exec("UPDATE projects SET rules = ?2 WHERE id = ?1", params![id, json])?;
            self.project_rules_state(id)
        })
    }

    /// The rules of the thread `id` as they are stored, or `None` with none.
    fn project_rules_row(&self, id: i64) -> Result<Option<serde_json::Value>, LedgerError> {
        let raw: Option<Option<String>> =
            self.one("SELECT rules FROM projects WHERE id = ?1", [id], |row| Ok(Ok(row.get(0)?)))?;
        raw.flatten()
            .map(|json| {
                serde_json::from_str(&json)
                    .map_err(|why| LedgerError::Unknown(format!("projects.rules invalid JSON: {why}")))
            })
            .transpose()
    }

    /// Records that this host created a fresh `Named::AsAsked` session `name` on `harness` for a
    /// blind task `(project_id, member_id, task_id)` so `lifecycle.rs` only ever allows `TakeUp`
    /// of host-originated blind sessions (`B2` / T-1500).
    pub fn blind_session_mark(
        &self,
        project_id: i64,
        member_id: i64,
        task_id: i64,
        harness: &str,
        name: &str,
    ) -> Result<(), LedgerError> {
        let key = format!("blind_session:{project_id}:{task_id}:{member_id}");
        let value = format!("{harness}\n{name}");
        self.conn()
            .prepare_cached(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![key, value])?;
        Ok(())
    }

    /// Returns `true` iff `(harness, name)` matches the host-created fresh blind session recorded
    /// for `(project_id, member_id, task_id)`.
    pub fn blind_session_matches(
        &self,
        project_id: i64,
        member_id: i64,
        task_id: i64,
        harness: &str,
        name: &str,
    ) -> Result<bool, LedgerError> {
        let key = format!("blind_session:{project_id}:{task_id}:{member_id}");
        let expected = format!("{harness}\n{name}");
        let stored: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = ?1", [key], |row| Ok(Ok(row.get(0)?)))?;
        Ok(stored.as_deref() == Some(expected.as_str()))
    }

    /// Removes a project and all of its board rows (incarnation-scoped receipts, memory, messages,
    /// earlier conversations, tasks, members, and cascading per-member/per-task tables) atomically,
    /// and its workspace with the last thread of it. Its forks stay whole.
    /// Never touches disk folders.
    pub fn project_remove(&self, id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let Some((created_at_ms, workspace_id, store_id)) = conn
                .prepare_cached("SELECT created_at_ms, workspace_id, store_id FROM projects WHERE id = ?1")?
                .query_row([id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)))
                .optional()?
            else {
                return Ok(());
            };
            let (low, high) = project_incarnation_scope_range(id, from_ms(created_at_ms));
            conn.prepare_cached("DELETE FROM operation_receipts WHERE caller_scope >= ?1 AND caller_scope < ?2")?
                .execute(params![low, high])?;
            let blind_low = format!("blind_session:{id}:");
            let blind_high = format!("blind_session:{id};");
            conn.prepare_cached("DELETE FROM app_settings WHERE key >= ?1 AND key < ?2")?
                .execute(params![blind_low, blind_high])?;
            // What the other threads of its store keep of it, while its tasks and its name are still there. The
            // memory of a cancelled task stays out of sight.
            conn.prepare_cached(
                "UPDATE project_memory SET source_cancelled = 1
                 WHERE source_task_id IN (SELECT id FROM tasks WHERE project_id = ?1 AND state = 'cancelled')",
            )?
            .execute([id])?;
            // What a spec shows of its tasks' memory it shows by hand from here on.
            conn.prepare_cached(
                "INSERT OR IGNORE INTO spec_memory_links (spec_id, memory_id)
                 SELECT l.spec_id, m.id
                 FROM tasks AS t
                 JOIN spec_task_links AS l ON l.task_id = t.id
                 JOIN project_memory AS m ON m.source_task_id = t.id
                 WHERE t.project_id = ?1 AND m.source_cancelled = 0",
            )?
            .execute([id])?;
            conn.prepare_cached(
                "UPDATE project_memory SET origin_thread = (SELECT name FROM projects WHERE id = ?1)
                 WHERE project_id = ?1",
            )?
            .execute([id])?;
            // With their members and runs, which name the members and rounds deleted below.
            conn.prepare_cached("DELETE FROM project_routines WHERE project_id = ?1")?.execute([id])?;
            // With their participants, who name the members deleted below.
            conn.prepare_cached("DELETE FROM consensus_rounds WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("UPDATE messages SET reply_to = NULL WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM messages WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached(
                "DELETE FROM earlier_conversations WHERE member_id IN (SELECT id FROM members WHERE project_id = ?1)",
            )?
            .execute([id])?;
            conn.prepare_cached("UPDATE tasks SET continue_from_task_id = NULL WHERE project_id = ?1")?
                .execute([id])?;
            conn.prepare_cached("DELETE FROM tasks WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM members WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM projects WHERE id = ?1")?.execute([id])?;
            // With its memory and its specs.
            conn.prepare_cached(
                "DELETE FROM project_stores WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM projects WHERE store_id = ?1)",
            )?
            .execute([store_id])?;
            conn.prepare_cached(
                "DELETE FROM workspaces WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM projects WHERE workspace_id = ?1)",
            )?
            .execute([workspace_id])?;
            Ok(())
        })
    }

    pub fn projects(&self) -> Result<Vec<Project>, LedgerError> {
        self.many(&format!("SELECT {PROJECT_COLS} FROM projects ORDER BY id"), [], |row| project_row(row).map(Ok))
    }

    pub fn project(&self, id: i64) -> Result<Option<Project>, LedgerError> {
        self.one(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"), [id], |row| project_row(row).map(Ok))
    }

    pub fn project_by_slug(&self, slug: &str) -> Result<Option<Project>, LedgerError> {
        self.one(&format!("SELECT {PROJECT_COLS} FROM projects WHERE slug = ?1"), [slug], |row| {
            project_row(row).map(Ok)
        })
    }
}
