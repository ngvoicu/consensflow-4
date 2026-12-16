//! Project rows in the board store (`ARCH-25`).

use rusqlite::params;

use crate::schema::{ms, project_row, PROJECT_COLS};
use crate::{Ledger, LedgerError, Project};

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

    /// Reads the person's host-wide global rules from `app_settings['global_rules']`, in
    /// canonical form ([`cf_proto::GlobalRules::canonical`]); none stored reads as empty. A role
    /// word this build does not know, or a block that is not text, is skipped, not refused: a
    /// later build may store more roles than this one has.
    pub fn global_rules(&self) -> Result<cf_proto::GlobalRules, LedgerError> {
        let Some(stored) = self.global_rules_row()? else {
            return Ok(cf_proto::GlobalRules::default());
        };
        let all = stored.get("all").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
        let roles = stored
            .get("roles")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(word, text)| {
                let role = cf_proto::MemberRole::from_word(word)?;
                Some(cf_proto::RoleRules { role, text: text.as_str()?.to_owned() })
            })
            .collect();
        Ok(cf_proto::GlobalRules { all, roles }.canonical())
    }

    /// Changes only the blocks given in `app_settings['global_rules']`: `all` when it is given,
    /// and each role in `roles`, a block given empty taken out. Everything else in the row stays
    /// as it is, what this build does not know included (its `v`, other fields, the roles of a
    /// later build): a save made here loses nothing a later build wrote. A first row is written
    /// as `{"v":1,…}`. Gives the rules as they then read. The blocks are taken as given: the
    /// engine checks each ([`cf_proto::check_rules_block`]) before.
    pub fn global_rules_patch(
        &self,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
    ) -> Result<cf_proto::GlobalRules, LedgerError> {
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
            let mut stored = match self.global_rules_row()? {
                None => Map::from_iter([("v".to_owned(), Value::from(1))]),
                Some(Value::Object(stored)) => stored,
                Some(_) => return Err(not_patched("is not a JSON object")),
            };
            if let Some(all) = all {
                put(&mut stored, "all", all);
            }
            if !roles.is_empty() {
                let mut blocks = match stored.remove("roles") {
                    None => Map::new(),
                    Some(Value::Object(blocks)) => blocks,
                    Some(_) => return Err(not_patched("has `roles` that are not a JSON object")),
                };
                for block in roles {
                    put(&mut blocks, block.role.word(), &block.text);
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
            self.global_rules()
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

    /// Removes a project and all of its board rows (messages, earlier conversations, tasks,
    /// members, and cascading per-member/per-task tables) atomically. Never touches disk folders.
    pub fn project_remove(&self, id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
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
