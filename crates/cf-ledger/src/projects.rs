//! Project rows in the board store (`ARCH-25`).

use rusqlite::{params, OptionalExtension as _};

use crate::receipts::project_incarnation_scope_range;
use crate::schema::{from_ms, ms, project_row, PROJECT_COLS};
use crate::{Ledger, LedgerError, Project};

/// Structured read-only state of the person's host-wide global rules from
/// `app_settings['global_rules']`, keeping raw `architect` and legacy `advisor` blocks intact
/// before filtering/canonicalization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalRulesState {
    /// Effective canonical rules for currently selectable roles (`MemberRole::ALL`).
    /// While `architect_conflict.is_some()`, `architect` is omitted here so neither original
    /// silently overwrites the other.
    pub rules: cf_proto::GlobalRules,
    /// Raw stored non-empty `roles.architect` text, if present.
    pub architect_raw: Option<String>,
    /// Raw stored non-empty `roles.advisor` text, if present.
    pub advisor_raw: Option<String>,
    /// Set to `Some(MemberRole::Advisor)` when a sole legacy `advisor` block supplies the
    /// effective `architect` rules without having been canonically rewritten on disk.
    pub architect_origin: Option<cf_proto::MemberRole>,
    /// Present when distinct non-empty `roles.architect` and `roles.advisor` blocks coexist.
    pub architect_conflict: Option<cf_proto::RoleRulesConflict>,
    /// Read-only archive of both original blocks recorded when an `architect`/`advisor` conflict
    /// was explicitly resolved.
    pub architect_archive: Option<cf_proto::RoleRulesArchive>,
}

impl GlobalRulesState {
    /// Resolves `(all, role_text)` for a member whose primary seat has raw stored role
    /// `primary_stored_role`. During an unresolved conflict, keeps already-assigned `architect`
    /// and `advisor` seats (and their backups) on their respective original blocks; otherwise uses
    /// the effective canonical rules.
    pub fn for_stored_role(&self, primary_stored_role: cf_proto::MemberRole) -> (&str, &str) {
        if self.architect_conflict.is_some() {
            return match primary_stored_role {
                cf_proto::MemberRole::Architect => {
                    (self.rules.all.as_str(), self.architect_raw.as_deref().unwrap_or(""))
                }
                cf_proto::MemberRole::Advisor => (self.rules.all.as_str(), self.advisor_raw.as_deref().unwrap_or("")),
                other => self.rules.for_role(other),
            };
        }
        self.rules.for_role(primary_stored_role.effective())
    }
}

/// Deterministic SHA-256 hex token over the length-delimited `(architect, advisor)` conflict pair
/// so stale or altered conflict resolutions are rejected without leaking private rule text.
fn conflict_token(architect: &str, advisor: &str) -> String {
    let mut input = Vec::with_capacity(32 + architect.len() + advisor.len());
    input.extend_from_slice(b"cf4-arch-adv-v1:");
    input.extend_from_slice(architect.len().to_string().as_bytes());
    input.push(b':');
    input.extend_from_slice(architect.as_bytes());
    input.push(b':');
    input.extend_from_slice(advisor.len().to_string().as_bytes());
    input.push(b':');
    input.extend_from_slice(advisor.as_bytes());
    sha256_hex(&input)
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write as _;

    use sha2::{Digest as _, Sha256};

    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn parse_global_rules_state(stored: &serde_json::Value) -> GlobalRulesState {
    use cf_proto::{GlobalRules, MemberRole, RoleRules, RoleRulesArchive, RoleRulesConflict};

    let all = stored.get("all").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let roles_obj = stored.get("roles").and_then(serde_json::Value::as_object);

    // Read raw `architect` and legacy `advisor` blocks BEFORE filtering/canonicalizing.
    let architect_raw = roles_obj
        .and_then(|m| m.get("architect"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let advisor_raw = roles_obj
        .and_then(|m| m.get("advisor"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut roles: Vec<RoleRules> = roles_obj
        .into_iter()
        .flatten()
        .filter_map(|(word, text)| {
            let role = MemberRole::from_word(word)?;
            if role == MemberRole::Architect {
                return None;
            }
            Some(RoleRules { role, text: text.as_str()?.to_owned() })
        })
        .collect();

    let (architect_origin, architect_conflict) = match (architect_raw.as_deref(), advisor_raw.as_deref()) {
        (None, None) => (None, None),
        (Some(arch), None) => {
            roles.push(RoleRules { role: MemberRole::Architect, text: arch.to_owned() });
            (None, None)
        }
        (None, Some(adv)) => {
            roles.push(RoleRules { role: MemberRole::Architect, text: adv.to_owned() });
            (Some(MemberRole::Advisor), None)
        }
        (Some(arch), Some(adv)) if arch == adv => {
            roles.push(RoleRules { role: MemberRole::Architect, text: arch.to_owned() });
            (None, None)
        }
        (Some(arch), Some(adv)) => {
            let conflict = RoleRulesConflict {
                architect: arch.to_owned(),
                architect_bytes: u32::try_from(arch.len()).unwrap_or(u32::MAX),
                advisor: adv.to_owned(),
                advisor_bytes: u32::try_from(adv.len()).unwrap_or(u32::MAX),
                token: conflict_token(arch, adv),
            };
            (None, Some(conflict))
        }
    };

    let architect_archive = stored.get("architect_merge_archive").and_then(|val| {
        let obj = val.as_object()?;
        if obj.get("v").and_then(serde_json::Value::as_u64) != Some(1) {
            return None;
        }
        Some(RoleRulesArchive {
            resolved_at_ms: obj.get("resolved_at_ms")?.as_u64()?,
            architect: obj.get("architect")?.as_str()?.to_owned(),
            advisor: obj.get("advisor")?.as_str()?.to_owned(),
        })
    });

    GlobalRulesState {
        rules: GlobalRules { all, roles }.canonical(),
        architect_raw,
        advisor_raw,
        architect_origin,
        architect_conflict,
        architect_archive,
    }
}

impl Ledger {
    pub fn project_add(&self, slug: &str, name: &str, dir: &str, now_ms: u64) -> Result<Project, LedgerError> {
        let conn = self.conn();
        conn.prepare_cached("INSERT INTO projects (slug, name, dir, created_at_ms) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![slug, name, dir, ms(now_ms)])?;
        Ok(Project {
            id: conn.last_insert_rowid(),
            slug: slug.to_owned(),
            name: name.to_owned(),
            dir: dir.to_owned(),
            description: None,
            specs_on: None,
            specs_folder: None,
            specs_variant: None,
            archived: false,
            created_at_ms: now_ms,
        })
    }

    /// Gives a project another name to be shown by. Its short name and its folder stay.
    pub fn project_rename(&self, id: i64, name: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])
    }

    /// Archives a project as of `archived_at_ms`, or restores it with none. Nothing else of it
    /// changes: its team, tasks, messages and history stay as they are.
    pub fn project_set_archived(&self, id: i64, archived_at_ms: Option<u64>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET archived_at_ms = ?2 WHERE id = ?1", params![id, archived_at_ms.map(ms)])
    }

    /// Writes down what the person says of a project, or takes it away.
    pub fn project_describe(&self, id: i64, description: Option<&str>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET description = ?2 WHERE id = ?1", params![id, description])
    }

    /// Sets a project's Specmint overrides (`None` means follow the host's app-wide setting).
    pub fn project_specs_set(
        &self,
        id: i64,
        on: Option<bool>,
        folder: Option<&str>,
        variant: Option<cf_proto::SpecVariant>,
    ) -> Result<(), LedgerError> {
        let on_int = on.map(i64::from);
        let variant_str = variant.map(cf_proto::SpecVariant::as_str);
        self.exec(
            "UPDATE projects SET specs_on = ?2, specs_folder = ?3, specs_variant = ?4 WHERE id = ?1",
            params![id, on_int, folder, variant_str],
        )
    }

    /// Reads the host-wide default Specmint settings from `app_settings`.
    pub fn app_specs(&self) -> Result<cf_proto::AppSpecs, LedgerError> {
        let raw: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = 'specs'", [], |row| Ok(Ok(row.get(0)?)))?;
        match raw {
            None => Ok(cf_proto::AppSpecs::default()),
            Some(json) => serde_json::from_str(&json)
                .map_err(|why| LedgerError::Unknown(format!("app_settings.specs invalid JSON: {why}"))),
        }
    }

    /// Persists the host-wide default Specmint settings in `app_settings`.
    pub fn app_specs_set(&self, specs: &cf_proto::AppSpecs) -> Result<(), LedgerError> {
        let json = serde_json::to_string(specs)
            .map_err(|why| LedgerError::Unknown(format!("app_settings.specs encode: {why}")))?;
        self.exec(
            "INSERT INTO app_settings (key, value) VALUES ('specs', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )
    }

    /// Reads the full structured state of the person's host-wide global rules from
    /// `app_settings['global_rules']`, preserving raw `architect`/`advisor` blocks before
    /// canonicalizing. Never reports a valid conflict as a read error and never mutates on read.
    pub fn global_rules_state(&self) -> Result<GlobalRulesState, LedgerError> {
        let Some(stored) = self.global_rules_row()? else {
            return Ok(GlobalRulesState::default());
        };
        Ok(parse_global_rules_state(&stored))
    }

    /// Reads the person's host-wide global rules from `app_settings['global_rules']`, in
    /// canonical form ([`cf_proto::GlobalRules::canonical`]); none stored reads as empty. A role
    /// word this build does not know, or a block that is not text, is skipped, not refused: a
    /// later build may store more roles than this one has.
    pub fn global_rules(&self) -> Result<cf_proto::GlobalRules, LedgerError> {
        Ok(self.global_rules_state()?.rules)
    }

    /// Changes only the blocks given in `app_settings['global_rules']` and returns the resulting
    /// [`GlobalRulesState`]. Refuses setting/clearing `architect` while an unresolved
    /// `architect`/`advisor` conflict exists (unrelated roles and `all` remain editable). When a
    /// sole legacy `advisor` block (or identical pair) exists without conflict and `architect` is
    /// explicitly patched (set or cleared), writes/removes active `roles.architect` and removes
    /// active `roles.advisor`, preserving all unknown JSON fields.
    pub fn global_rules_patch_state(
        &self,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
    ) -> Result<GlobalRulesState, LedgerError> {
        use serde_json::{Map, Value};
        fn put(blocks: &mut Map<String, Value>, key: &str, text: &str) {
            if text.is_empty() {
                blocks.remove(key);
            } else {
                blocks.insert(key.to_owned(), text.into());
            }
        }
        let not_patched = |what: &str| {
            LedgerError::Unknown(format!("app_settings.global_rules {what}: it is left as it is, not overwritten"))
        };
        self.atomic(|| {
            let existing = self.global_rules_row()?;
            let current = existing.as_ref().map(parse_global_rules_state).unwrap_or_default();
            if current.architect_conflict.is_some()
                && roles.iter().any(|block| block.role == cf_proto::MemberRole::Architect)
            {
                return Err(LedgerError::RulesConflict);
            }
            let mut stored = match existing {
                None => Map::from_iter([("v".to_owned(), Value::from(1))]),
                Some(Value::Object(stored)) => stored,
                Some(_) => return Err(not_patched("is not a JSON object")),
            };
            if let Some(all) = all {
                if stored.get("all").is_some_and(|v| !v.is_string()) {
                    return Err(LedgerError::RulesRepairRequired(
                        "app_settings.global_rules has a non-string `all` block: it is left as it is, not overwritten; \
                         repair the row before editing it"
                            .to_owned(),
                    ));
                }
                put(&mut stored, "all", all);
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
                        return Err(LedgerError::RulesRepairRequired(format!(
                            "app_settings.global_rules has a non-string `roles.{key}` block: it is left as it is, \
                             not overwritten; repair the row before editing it"
                        )));
                    }
                    if block.role == cf_proto::MemberRole::Architect
                        && blocks.get("advisor").is_some_and(|v| !v.is_string())
                    {
                        return Err(LedgerError::RulesRepairRequired(
                            "app_settings.global_rules has a non-string `roles.advisor` block: it is left as it is, \
                             not overwritten; repair the row before editing architect rules"
                                .to_owned(),
                        ));
                    }
                }
                for block in roles {
                    put(&mut blocks, block.role.word(), &block.text);
                    if block.role == cf_proto::MemberRole::Architect {
                        blocks.remove("advisor");
                    }
                }
                if !blocks.is_empty() {
                    stored.insert("roles".to_owned(), blocks.into());
                }
            }
            let json = Value::Object(stored).to_string();
            self.exec(
                "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![json],
            )?;
            self.global_rules_state()
        })
    }

    /// Changes only the blocks given in `app_settings['global_rules']` and returns the effective
    /// canonical rules ([`Self::global_rules_patch_state`]).
    pub fn global_rules_patch(
        &self,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
    ) -> Result<cf_proto::GlobalRules, LedgerError> {
        Ok(self.global_rules_patch_state(all, roles)?.rules)
    }

    /// Atomically resolves an unresolved Architect / Advisor global rules conflict: verifies in
    /// one transaction that the conflict still exists and matches `expected_token`, validates any
    /// replacement text, writes the versioned `"architect_merge_archive"` inside the same settings
    /// JSON object, writes the chosen active `roles.architect` (or removes on `Clear`), removes
    /// active `roles.advisor`, and preserves all unknown JSON fields.
    pub fn global_rules_resolve(
        &self,
        choice: &cf_proto::RulesConflictChoice,
        expected_token: &str,
        now_ms: u64,
    ) -> Result<GlobalRulesState, LedgerError> {
        use cf_proto::RulesConflictChoice;
        use serde_json::{Map, Value};
        let not_patched = |what: &str| {
            LedgerError::Unknown(format!("app_settings.global_rules {what}: it is left as it is, not overwritten"))
        };
        let replacement = match choice {
            RulesConflictChoice::Replace { text } => {
                let normalized = cf_proto::check_rules_block(text).map_err(LedgerError::RulesBlockTooLarge)?;
                if normalized.is_empty() {
                    return Err(LedgerError::RulesReplaceEmpty);
                }
                Some(normalized)
            }
            _ => None,
        };
        self.atomic(|| {
            let Some(existing) = self.global_rules_row()? else {
                return Err(LedgerError::RulesConflictNotActive);
            };
            let current = parse_global_rules_state(&existing);
            let Some(conflict) = current.architect_conflict else {
                return Err(LedgerError::RulesConflictNotActive);
            };
            if conflict.token != expected_token {
                return Err(LedgerError::RulesConflictStale);
            }
            let Value::Object(mut stored) = existing else {
                return Err(not_patched("is not a JSON object"));
            };
            if stored.contains_key("architect_merge_archive") {
                return Err(LedgerError::RulesRepairRequired(
                    "app_settings.global_rules already contains an `architect_merge_archive` entry: it is left as it \
                     is, not overwritten; repair or remove the existing archive before resolving this conflict"
                        .to_owned(),
                ));
            }
            let next_architect: Option<String> = match choice {
                RulesConflictChoice::KeepArchitect => Some(conflict.architect.clone()),
                RulesConflictChoice::KeepAdvisor => Some(conflict.advisor.clone()),
                RulesConflictChoice::Replace { .. } => replacement.clone(),
                RulesConflictChoice::Clear => None,
            };
            let mut archive = Map::new();
            archive.insert("v".to_owned(), Value::from(1));
            archive.insert("resolved_at_ms".to_owned(), Value::from(now_ms));
            archive.insert("architect".to_owned(), Value::from(conflict.architect));
            archive.insert("advisor".to_owned(), Value::from(conflict.advisor));
            stored.insert("architect_merge_archive".to_owned(), Value::Object(archive));

            let mut blocks = match stored.remove("roles") {
                None => Map::new(),
                Some(Value::Object(blocks)) => blocks,
                Some(_) => return Err(not_patched("has `roles` that are not a JSON object")),
            };
            blocks.remove("advisor");
            match next_architect {
                Some(text) => {
                    blocks.insert("architect".to_owned(), Value::from(text));
                }
                None => {
                    blocks.remove("architect");
                }
            }
            if !blocks.is_empty() {
                stored.insert("roles".to_owned(), Value::Object(blocks));
            }
            let json = Value::Object(stored).to_string();
            self.exec(
                "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![json],
            )?;
            self.global_rules_state()
        })
    }

    /// The `'global_rules'` row as JSON, or `None` with no row.
    fn global_rules_row(&self) -> Result<Option<serde_json::Value>, LedgerError> {
        let raw: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = 'global_rules'", [], |row| Ok(Ok(row.get(0)?)))?;
        raw.map(|json| {
            serde_json::from_str(&json)
                .map_err(|why| LedgerError::Unknown(format!("app_settings.global_rules invalid JSON: {why}")))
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
    /// earlier conversations, tasks, members, and cascading per-member/per-task tables) atomically.
    /// Never touches disk folders.
    pub fn project_remove(&self, id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let created_at_ms: Option<i64> = conn
                .prepare_cached("SELECT created_at_ms FROM projects WHERE id = ?1")?
                .query_row([id], |row| row.get(0))
                .optional()?;
            if let Some(created_at_ms) = created_at_ms {
                let (low, high) = project_incarnation_scope_range(id, from_ms(created_at_ms));
                conn.prepare_cached("DELETE FROM operation_receipts WHERE caller_scope >= ?1 AND caller_scope < ?2")?
                    .execute(params![low, high])?;
            }
            let blind_low = format!("blind_session:{id}:");
            let blind_high = format!("blind_session:{id};");
            conn.prepare_cached("DELETE FROM app_settings WHERE key >= ?1 AND key < ?2")?
                .execute(params![blind_low, blind_high])?;
            conn.prepare_cached("UPDATE project_memory SET supersedes_id = NULL WHERE project_id = ?1")?
                .execute([id])?;
            conn.prepare_cached("DELETE FROM project_memory WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("UPDATE messages SET reply_to = NULL WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM messages WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached(
                "DELETE FROM earlier_conversations WHERE member_id IN (SELECT id FROM members WHERE project_id = ?1)",
            )?
            .execute([id])?;
            conn.prepare_cached(
                "UPDATE tasks SET parent_feature_id = NULL, continue_from_task_id = NULL WHERE project_id = ?1",
            )?
            .execute([id])?;
            conn.prepare_cached("DELETE FROM tasks WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("UPDATE members SET backup_of = NULL WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM members WHERE project_id = ?1")?.execute([id])?;
            conn.prepare_cached("DELETE FROM projects WHERE id = ?1")?.execute([id])?;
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
