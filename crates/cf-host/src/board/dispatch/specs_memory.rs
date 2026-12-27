//! The project's memory, and the legacy specs settings and files (its Native Specs are in
//! `board/specs.rs`).

use super::*;

impl BoardRuntime {
    /// `SpecsGet` and `SpecsSet`: the specs settings of every project on this host.
    pub(super) fn host_specs_call(&self, caller: &Caller, call: BoardCall) -> Result<BoardReply, BoardError> {
        match call {
            BoardCall::SpecsGet => {
                let app = self.board.app_specs(caller)?;
                Ok(BoardReply::SpecsSettings { settings: self.specs_settings_view(app) })
            }
            // Kept for legacy callers: the saved setting names the folder the specs viewer reads
            // legacy specs from. No role brief or launch reads it (`[NS-05]`).
            BoardCall::SpecsSet { on, folder, variant } => {
                let before_app = self.board.app_specs(caller)?;
                let projects = self.board.ledger().projects()?;
                let next_app = self.board.app_specs_set(caller, on, folder.as_deref(), variant)?;
                for proj in projects.iter().filter(|p| p.effective_specs(&before_app) != p.effective_specs(&next_app)) {
                    self.touched(proj);
                }
                Ok(BoardReply::SpecsSettings { settings: self.specs_settings_view(next_app) })
            }
            _ => Err(misrouted("host specs")),
        }
    }

    /// `ProjectSpecsSet`, `SpecsTree` and `SpecsFile`.
    pub(super) fn specs_call(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        match call {
            // Kept for legacy callers, as `SpecsSet` is: no role brief or launch reads it.
            BoardCall::ProjectSpecsSet { on, folder, variant } => {
                let (updated, effective) = board.project_specs_set(caller, project, on, folder.as_deref(), variant)?;
                Ok(BoardReply::ProjectSpecs { project: self.project_shown(&updated, caller), effective })
            }
            BoardCall::SpecsTree => {
                let app = board.app_specs(caller)?;
                let effective = project.effective_specs(&app);
                let tree = crate::specs::read_specs_tree(Path::new(&project.dir), effective).map_err(refused)?;
                Ok(BoardReply::SpecsTree { tree })
            }
            BoardCall::SpecsFile { path } => {
                let app = board.app_specs(caller)?;
                let effective = project.effective_specs(&app);
                let file = crate::specs::read_specs_file(Path::new(&project.dir), &effective.folder, &path)
                    .map_err(refused)?;
                Ok(BoardReply::SpecsFile { file })
            }
            _ => Err(misrouted("specs")),
        }
    }

    /// `MemorySearch`, `MemorySave` and `MemoryWithdraw`.
    pub(super) fn memory_call(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, pass, project, .. } = on;
        let board = &self.board;
        match call {
            BoardCall::MemorySearch { query, task_id, kind, topic, handle, history, limit } => {
                let task_id = task_id.as_deref().map(|raw| Self::task_id_no_echo(raw, "memory task id")).transpose()?;
                let handle_seq = handle.as_deref().map(Self::memory_handle_no_echo).transpose()?;
                // Revalidate live grant, member identity, project incarnation, blind/unclassified
                // state, and search results inside ONE consistent read-only SQLite snapshot.
                let found = board.ledger().read_snapshot(|| -> Result<_, BoardError> {
                    if let Caller::Member(was) = caller {
                        match board.caller(pass)? {
                            Caller::Member(now)
                                if !now.left
                                    && now.id == was.id
                                    && now.scope == was.scope
                                    && now.role == was.role
                                    && now.project_id == project.id => {}
                            _ => {
                                return Err(BoardError::NotAllowed(
                                    "this terminal's pass is no longer valid for memory search".to_owned(),
                                ));
                            }
                        }
                    }
                    if board
                        .ledger()
                        .project(project.id)?
                        .is_none_or(|p| p.created_at_ms != project.created_at_ms || p.slug != project.slug)
                    {
                        return Err(BoardError::NotFound("this project is no longer on this board".to_owned()));
                    }
                    board.memory_search(
                        caller,
                        project,
                        &cf_engine::MemorySearchQuery {
                            query: query.as_deref(),
                            task_id,
                            kind,
                            topic,
                            handle_seq,
                            history,
                            limit,
                        },
                    )
                })?;
                Ok(BoardReply::MemorySearch {
                    hits: found.hits,
                    total_matched: found.total_matched,
                    truncated: found.truncated,
                })
            }
            BoardCall::MemorySave {
                kind,
                topic,
                summary,
                basis,
                limitation,
                attempt,
                verdict,
                task_id,
                supersedes,
            } => {
                let task_id = task_id.as_deref().map(|raw| Self::task_id_no_echo(raw, "memory task id")).transpose()?;
                let supersedes_seq = supersedes.as_deref().map(Self::memory_handle_no_echo).transpose()?;
                let saved = board.memory_save(
                    caller,
                    project,
                    &cf_engine::MemorySaveInput {
                        kind,
                        topic,
                        summary: summary.as_deref(),
                        basis,
                        limitation,
                        attempt,
                        verdict,
                        task_id,
                        supersedes_seq,
                    },
                )?;
                Ok(BoardReply::MemorySaved { saved })
            }
            BoardCall::MemoryWithdraw { handle } => {
                let handle_seq = Self::memory_handle_no_echo(&handle)?;
                let withdrawn = board.memory_withdraw(caller, project, handle_seq)?;
                Ok(BoardReply::MemoryWithdrawn { withdrawn })
            }
            _ => Err(misrouted("memory")),
        }
    }

    pub(super) fn memory_handle_no_echo(text: &str) -> Result<i64, BoardError> {
        cf_proto::parse_memory_label(text).ok_or_else(|| refused("invalid memory handle (expected M-<n>)"))
    }
}
