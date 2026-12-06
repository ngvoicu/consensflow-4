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
        })
    }

    /// Gives a project another name to be shown by. Its short name and its folder stay.
    pub fn project_rename(&self, id: i64, name: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])
    }

    /// Writes down what the person says of a project, or takes it away.
    pub fn project_describe(&self, id: i64, description: Option<&str>) -> Result<(), LedgerError> {
        self.exec("UPDATE projects SET description = ?2 WHERE id = ?1", params![id, description])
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
