//! Team member, cooldown, and switch rows in the board store (`ARCH-25`).

use cf_proto::{MemberRole, Tier};
use rusqlite::{params, OptionalExtension};

use crate::schema::{from_ms, list_text, member_row, ms, role_text, roles_text, MEMBER_COLS};
use crate::{Ledger, LedgerError, Member, MemberCooldown, NewMember, Switch};

impl Ledger {
    /// Writes down a Chief's or a lead's "do with your own hands".
    pub fn member_set_own_hands(&self, id: i64, on: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE members SET own_hands = ?2 WHERE id = ?1", params![id, i64::from(on)])
    }

    /// Writes a member down. One of the same name that the person removed comes back as itself,
    /// on what it is given now: what it did on the board stays its.
    pub fn member_add(&self, member: &NewMember<'_>, now_ms: u64) -> Result<Member, LedgerError> {
        let conn = self.conn();
        let roles = member.roles_held();
        let role = roles.first().copied().unwrap_or(member.role);
        let left: Option<i64> = conn
            .prepare_cached("SELECT id FROM members WHERE project_id = ?1 AND name = ?2 AND left_at_ms IS NOT NULL")?
            .query_row(params![member.project_id, member.name], |row| row.get(0))
            .optional()?;
        let id = match left {
            Some(id) => {
                conn.prepare_cached(
                    "UPDATE members SET role = ?2, harness = ?3, model = ?4, args = ?5, pass = ?6, tier = ?7, effort = ?8,
                         model_name = ?9, roles = ?10, backup_of = ?11, stopped = 0, own_hands = ?12, left_at_ms = NULL
                     WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    role_text(role),
                    member.harness,
                    member.model,
                    list_text(member.args),
                    member.pass,
                    member.tier.map(Tier::word),
                    member.effort,
                    member.model_name,
                    roles_text(&roles),
                    member.backup_of,
                    i64::from(member.own_hands && role.has_own_hands())
                ])?;
                id
            }
            None => {
                conn.prepare_cached(
                    "INSERT INTO members (project_id, name, role, harness, model, args, pass, created_at_ms, own_hands, tier, effort, model_name, roles, backup_of)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                )?
                .execute(params![
                    member.project_id,
                    member.name,
                    role_text(role),
                    member.harness,
                    member.model,
                    list_text(member.args),
                    member.pass,
                    ms(now_ms),
                    i64::from(member.own_hands && role.has_own_hands()),
                    member.tier.map(Tier::word),
                    member.effort,
                    member.model_name,
                    roles_text(&roles),
                    member.backup_of
                ])?;
                conn.last_insert_rowid()
            }
        };
        drop(conn);
        self.member(id)?.ok_or_else(|| LedgerError::Unknown(format!("team member {id}, just written")))
    }

    /// Every role a member holds, its first its role. Its backup's role follows its first.
    pub fn member_set_roles(&self, id: i64, roles: &[MemberRole]) -> Result<(), LedgerError> {
        let Some(first) = roles.first() else {
            return Err(LedgerError::Unknown("a team member with no role".to_owned()));
        };
        let conn = self.conn();
        conn.prepare_cached("UPDATE members SET role = ?2, roles = ?3 WHERE id = ?1")?.execute(params![
            id,
            role_text(*first),
            roles_text(roles)
        ])?;
        conn.prepare_cached("UPDATE members SET role = ?2 WHERE backup_of = ?1 AND left_at_ms IS NULL")?
            .execute(params![id, role_text(*first)])?;
        Ok(())
    }

    /// A member's work tier, and its backup's, which is its member's.
    pub fn member_set_tier(&self, id: i64, tier: Tier) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE members SET tier = ?2 WHERE id = ?1 OR (backup_of = ?1 AND left_at_ms IS NULL)",
            params![id, tier.word()],
        )
    }

    /// The person removes a member from the team, and its backup with it. Its row stays, for
    /// what it did on the board; its conversations are forgotten.
    pub fn member_leave(&self, id: i64, now_ms: u64) -> Result<(), LedgerError> {
        let conn = self.conn();
        conn.prepare_cached(
            "UPDATE members SET left_at_ms = ?2 WHERE (id = ?1 OR backup_of = ?1) AND left_at_ms IS NULL",
        )?
        .execute(params![id, ms(now_ms)])?;
        conn.prepare_cached(
            "DELETE FROM conversations WHERE member_id = ?1 OR member_id IN (SELECT id FROM members WHERE backup_of = ?1)",
        )?
        .execute([id])?;
        Ok(())
    }

    /// A member's backup, while it is on the team.
    pub fn backup_of(&self, member_id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMBER_COLS} FROM members WHERE backup_of = ?1 AND left_at_ms IS NULL ORDER BY id LIMIT 1"
            ),
            [member_id],
            member_row,
        )
    }

    /// What a member runs on from its next start: its harness, its model, its effort, the
    /// model's listed name, and the person's own arguments. Its name, its role and its pass
    /// stay.
    pub fn member_change(
        &self,
        id: i64,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
        model_name: Option<&str>,
        args: &[String],
    ) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE members SET harness = ?2, model = ?3, args = ?4, effort = ?5, model_name = ?6 WHERE id = ?1",
            params![id, harness, model, list_text(args), effort, model_name],
        )
    }

    /// Renames a member in place; every task, message, conversation, and transcript row keeps
    /// pointing at its immutable `members.id`.
    pub fn member_rename(&self, id: i64, new_name: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE members SET name = ?2 WHERE id = ?1", params![id, new_name])
    }

    /// Writes down that the person stopped a member, or started it again.
    pub fn member_set_stopped(&self, id: i64, stopped: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE members SET stopped = ?2 WHERE id = ?1", params![id, i64::from(stopped)])
    }

    pub fn member(&self, id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(&format!("SELECT {MEMBER_COLS} FROM members WHERE id = ?1"), [id], member_row)
    }

    /// The member a pass names, while it is on the team: a removed member's pass names nobody.
    pub fn member_by_pass(&self, pass: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE pass = ?1 AND left_at_ms IS NULL"),
            [pass],
            member_row,
        )
    }

    /// The member of a name, while it is on the team.
    pub fn member_by_name(&self, project_id: i64, name: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND name = ?2 AND left_at_ms IS NULL"),
            params![project_id, name],
            member_row,
        )
    }

    /// The project's team: every member on it, backups too, the earliest added first.
    pub fn members(&self, project_id: i64) -> Result<Vec<Member>, LedgerError> {
        self.many(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND left_at_ms IS NULL ORDER BY id"),
            [project_id],
            member_row,
        )
    }

    /// Every member ever recorded in a project (including those who left), keyed for fast batch
    /// view construction without N+1 queries (`ARCH-24`).
    pub fn all_members_in_project(&self, project_id: i64) -> Result<Vec<Member>, LedgerError> {
        self.many(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            member_row,
        )
    }

    pub fn chief(&self, project_id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND role = 'chief' AND left_at_ms IS NULL LIMIT 1"
            ),
            [project_id],
            member_row,
        )
    }

    /// A Switch asked for after the coordinator's turn: kept until it is done, or another is
    /// asked for in its place.
    pub fn switch_set(&self, member_id: i64, switch: &Switch) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms, swap, why, skip_history)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (member_id) DO UPDATE SET harness = excluded.harness, model = excluded.model,
                 effort = excluded.effort, model_name = excluded.model_name, asked_at_ms = excluded.asked_at_ms,
                 swap = excluded.swap, why = excluded.why, skip_history = excluded.skip_history",
            params![
                member_id,
                switch.harness,
                switch.model,
                switch.effort,
                switch.model_name,
                ms(switch.asked_at_ms),
                i64::from(switch.swap),
                switch.why,
                i64::from(switch.skip_history),
            ],
        )
    }

    /// The Switch that waits for a member's turn to end, if one does.
    pub fn switch_of(&self, member_id: i64) -> Result<Option<Switch>, LedgerError> {
        Ok(self.switches_where("WHERE member_id = ?1", [member_id])?.into_iter().next().map(|(_, switch)| switch))
    }

    /// Every Switch that waits, with its member.
    pub fn switches(&self) -> Result<Vec<(i64, Switch)>, LedgerError> {
        self.switches_where("", [])
    }

    fn switches_where(&self, filter: &str, args: impl rusqlite::Params) -> Result<Vec<(i64, Switch)>, LedgerError> {
        self.many(
            &format!(
                "SELECT member_id, harness, model, effort, model_name, asked_at_ms, swap, why, skip_history FROM switches {filter} ORDER BY asked_at_ms"
            ),
            args,
            |row| {
                let swap: i64 = row.get(6)?;
                let skip_history: i64 = row.get(8)?;
                Ok(Ok((
                    row.get(0)?,
                    Switch {
                        harness: row.get(1)?,
                        model: row.get(2)?,
                        effort: row.get(3)?,
                        model_name: row.get(4)?,
                        asked_at_ms: from_ms(row.get(5)?),
                        swap: swap != 0,
                        why: row.get(7)?,
                        skip_history: skip_history != 0,
                    },
                )))
            },
        )
    }

    /// Forgets the Switch that waited for a member: done, or not wanted now.
    pub fn switch_clear(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM switches WHERE member_id = ?1", [member_id])
    }

    pub fn member_cooldown_set(&self, member_id: i64, until_ms: u64, reason: &str) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO member_cooldowns (member_id, until_ms, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT (member_id) DO UPDATE SET until_ms = excluded.until_ms, reason = excluded.reason",
            params![member_id, ms(until_ms), reason],
        )
    }

    pub fn member_cooldown_active(&self, member_id: i64, now_ms: u64) -> Result<Option<MemberCooldown>, LedgerError> {
        self.one(
            "SELECT member_id, until_ms, reason FROM member_cooldowns WHERE member_id = ?1 AND until_ms > ?2",
            params![member_id, ms(now_ms)],
            |row| {
                Ok(Ok(MemberCooldown { member_id: row.get(0)?, until_ms: from_ms(row.get(1)?), reason: row.get(2)? }))
            },
        )
    }

    /// When the earliest active cooldown ends on a member of a project that has work waiting
    /// in line: the moment that work may go to it. `None` when no such rest holds anything back.
    pub fn cooldown_holding_work_until(&self, now_ms: u64) -> Result<Option<u64>, LedgerError> {
        let until: Option<i64> = self
            .one(
                "SELECT MIN(c.until_ms) FROM member_cooldowns AS c JOIN members AS m ON m.id = c.member_id
             WHERE c.until_ms > ?1
               AND EXISTS (SELECT 1 FROM tasks AS t WHERE t.project_id = m.project_id AND t.state = 'lined')",
                [ms(now_ms)],
                |row| Ok(Ok(row.get(0)?)),
            )?
            .flatten();
        Ok(until.map(from_ms))
    }

    pub fn member_cooldown_clear(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM member_cooldowns WHERE member_id = ?1", [member_id])
    }
}
