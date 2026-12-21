//! An unbound worker has no terminal or task to resume. Its explicit check gets
//! a private working directory and no board grants, hooks, inbox or project files.
use super::*;
use crate::capabilities::ProbeTempDir;
use cf_harness::AccessRequest;
use cf_ledger::RetryAttempt;
use cf_process::{Heard, Program};

const LIMIT: Duration = Duration::from_secs(30);

pub(super) struct ActiveCheck {
    attempt: RetryAttempt,
    root: Option<cf_process::tree::Root>,
    cancelled: bool,
}

impl RunsOn {
    fn access_request<'a>(&'a self, prompt: &'a str) -> AccessRequest<'a> {
        AccessRequest { model: self.model.as_deref(), effort: self.effort.as_deref(), args: &self.args, prompt }
    }
}

impl BoardRuntime {
    pub(super) fn supports_access_check(&self, member: &Member) -> bool {
        self.harnesses
            .get(member.harness.as_str())
            .is_some_and(|adapter| adapter.supports_access_probe(&self.runs_on(member).access_request("")))
    }

    fn checks(&self) -> std::sync::MutexGuard<'_, HashMap<i64, ActiveCheck>> {
        self.access_checks.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn checking_access(&self, member_id: i64) -> bool {
        self.checks().contains_key(&member_id)
    }

    pub(super) fn stop_access_check(&self, member_id: i64) -> bool {
        let root = {
            let mut checks = self.checks();
            let Some(check) = checks.get_mut(&member_id) else { return true };
            check.cancelled = true;
            check.root.clone()
        };
        root.as_ref().is_some_and(end_program)
    }

    pub(super) fn end_access_checks(&self) {
        let members: Vec<_> = self.checks().keys().copied().collect();
        for member in members {
            self.stop_access_check(member);
        }
    }

    /// Start under the same board turn as the committed claim. Only the bounded
    /// wait and process cleanup happen off turn. Never use a normal member launch.
    pub(super) fn verify_access(self: &Arc<Self>, member: &Member, attempt: &RetryAttempt) -> Result<(), BoardError> {
        let harness = self.harnesses.get(member.harness.as_str()).ok_or_else(|| refused("Harness unavailable."))?;
        let runs = self.runs_on(member);
        let token = Uuid::new_v4().simple().to_string();
        let prompt = format!("Reply with only OK- followed immediately by this code, with no spaces or punctuation after it. Code {token}");
        let request = runs.access_request(&prompt);
        let probe = harness
            .access_probe(&request)
            .ok_or_else(|| refused("This configuration has no isolated access check."))?;
        let env = &self.cfg.env;
        let found = find_program(env, &probe.program).ok_or_else(|| refused("Harness executable unavailable."))?;
        let binary = harness.resolve_executable(found).map_err(|_| refused("Harness executable unavailable."))?;
        let temp = ProbeTempDir::new("access").map_err(|_| refused("Cannot create the access check folder."))?;
        let mut command = Program::new(binary).clear_env().cwd(temp.path()).args(probe.args);
        // Use the host snapshot without board grants or the parent session.
        for (name, value) in env.iter() {
            if !private_variable(name) {
                command = command.env(name, value);
            }
        }
        command = command.env("PATH", crate::found::programs_path(env));
        self.retry_member(attempt)?;
        let mut checks = self.checks();
        if self.is_closing() || checks.contains_key(&member.id) {
            return Err(refused("An access check cannot start now."));
        }
        let mut child = command.converse().map_err(|_| refused("The access check could not start."))?;
        child.close_input();
        checks.insert(member.id, ActiveCheck { attempt: *attempt, root: child.root().cloned(), cancelled: false });
        drop(checks);
        let rt = Arc::clone(self);
        let attempt = *attempt;
        self.rt.spawn_blocking(move || {
            let confirmed = confirmed_response(child, &format!("OK-{token}"), LIMIT);
            drop(temp);
            let _turn = rt.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            rt.finish_access_check(&attempt, confirmed);
        });
        Ok(())
    }

    /// The process has been reaped. An old callback must not remove a later
    /// check for the same member, even if both belong to the same incident.
    fn finish_access_check(&self, attempt: &RetryAttempt, confirmed: bool) {
        let cancelled = {
            let mut checks = self.checks();
            let std::collections::hash_map::Entry::Occupied(check) = checks.entry(attempt.member_id) else {
                return;
            };
            if check.get().attempt != *attempt {
                return;
            }
            check.remove().cancelled
        };
        let recovered = confirmed && !cancelled && self.retry_member(attempt).is_ok();
        self.settle_retry(attempt, recovered);
    }
}

pub(super) fn private_variable(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().to_ascii_uppercase().starts_with("CF4_")
        || cf_panes::session_variables::is_session_variable(name)
}

/// A successful exit without an answer, an echoed prompt, or an answer followed
/// by an error is insufficient. Neither the response nor stderr goes on the board.
fn confirmed_response(mut child: cf_process::Conversation, expected: &str, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    let left = || end.saturating_duration_since(Instant::now());
    let answered = matches!(child.hear(left()), Heard::Line(answer) if answer.trim() == expected)
        && child.hear(left()) == Heard::Ended
        && child.finished_within(left());
    let outcome = child.end();
    answered && outcome.by_itself && outcome.code == Some(0)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{file_runtime_at, member_on, project_with_chief, routed_task_on};
    use super::*;
    use cf_base::time::ManualClock;
    use cf_ledger::{BlockEvidence, RefusalKind, RetryTrigger};

    #[tokio::test]
    async fn stale_or_cancelled_success_cannot_verify_a_changed_member() {
        for case in ["stop", "pause", "new work", "new model", "cancel", "reopen", "superseded", "failed", "current"] {
            let tmp = tempfile::tempdir().unwrap();
            let (rt, db) = file_runtime_at(tmp.path(), Arc::new(ManualClock::at(100)));
            let project = project_with_chief(&rt, tmp.path(), "p");
            let member = member_on(&rt, &project, "w", MemberRole::Worker, "mock", None);
            let id = member.id;
            let ledger = rt.board.ledger();
            let evidence = BlockEvidence {
                kind: RefusalKind::Usage,
                heading: "Usage limit reached",
                at_ms: 10,
                provider_reset_ms: None,
            };
            let (block, _) = ledger.member_block_record(id, None, &evidence).unwrap();
            let attempt = ledger.member_retry_claim(block.key(), RetryTrigger::VerifyAccess, 20).unwrap();
            let _turn = rt.turn.lock().unwrap();
            let install = |attempt: &RetryAttempt| {
                rt.checks().insert(id, ActiveCheck { attempt: *attempt, root: None, cancelled: false });
            };
            install(&attempt);
            match case {
                "stop" => {
                    ledger.member_set_stopped(id, true).unwrap();
                    ledger.member_set_stopped(id, false).unwrap();
                }
                "pause" => rt.set_paused(project.id, true),
                "new work" => {
                    let key = routed_task_on(&rt, &project, &member);
                    ledger.member_block_record(id, key.task, &evidence).unwrap();
                }
                "new model" => ledger.member_change(id, "mock", Some("other"), None, None, &[]).unwrap(),
                "cancel" => {
                    rt.stop_access_check(id);
                }
                "reopen" => {
                    drop(Ledger::open(&db).unwrap());
                }
                "superseded" => {
                    ledger.member_retry_failed(&attempt, None).unwrap();
                    let key = ledger.member_block(id).unwrap().unwrap().key();
                    let next = ledger.member_retry_claim(key, RetryTrigger::VerifyAccess, 30).unwrap();
                    install(&next);
                    rt.finish_access_check(&attempt, true);
                    assert_eq!(rt.checks().get(&id).unwrap().attempt, next);
                    assert_eq!(ledger.member_block(id).unwrap().unwrap().attempt, Some(next));
                    continue;
                }
                "failed" | "current" => (),
                _ => unreachable!(),
            }
            rt.finish_access_check(&attempt, case != "failed");
            assert!(!rt.checking_access(id), "{case}");
            let remaining = ledger.member_block(id).unwrap();
            assert_eq!(remaining.is_none(), case == "current", "{case}");
            assert!(remaining.is_none_or(|b| b.attempt.is_none()), "{case}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_single_matching_response_and_a_clean_exit_prove_access() {
        for (script, confirmed) in [
            ("printf 'OK-fresh-code\\n'", true),
            ("exit 0", false),
            ("printf 'OK-older-code\\n'", false),
            ("printf 'OK-fresh-code\\n'; exit 1", false),
            ("printf 'OK-fresh-code\\nfailed\\n'", false),
            ("printf 'Reply with only OK- followed by fresh-code\\n'", false),
        ] {
            let child = Program::new("/bin/sh").args(["-c", script]).converse().unwrap();
            assert_eq!(confirmed_response(child, "OK-fresh-code", Duration::from_secs(5)), confirmed, "{script}");
        }
    }

    #[test]
    fn leave_out_board_and_parent_session_identity() {
        for variable in ["CF4_TASK", "CF4_MEMBER", "CF4_BOARD", "PI_SESSION_ID", "CODEX_THREAD_ID"] {
            assert!(private_variable(variable.as_ref()), "{variable}");
        }
        assert!(!private_variable("PI_CODING_AGENT_DIR".as_ref()));
    }
}
