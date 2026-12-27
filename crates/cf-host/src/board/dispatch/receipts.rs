//! What makes a call safe to send again (`ARCH-08`): the receipt its reply is kept in under its
//! `op_id`, and the claim on that `op_id` while the call is carried out.

use super::*;

/// Stable scope key for caller-scoped `op_id` receipts (`ARCH-08`).
pub(in crate::board) fn caller_scope(caller: &Caller) -> String {
    match caller {
        Caller::Person => "person".to_owned(),
        Caller::Member(member) => match member.scope {
            Some(task_id) => format!("m:{}:t:{task_id}", member.id),
            None => format!("m:{}", member.id),
        },
    }
}

/// SHA-256 hex digest of `(project, call)` so reusing an `op_id` for a different request is refused.
pub(in crate::board) fn request_digest(project: Option<&str>, call: &BoardCall) -> String {
    request_digest_with_incarnation(project, None, call)
}

/// SHA-256 hex digest of `(project, incarnation, call)` — binds `MemorySave`/`MemoryWithdraw`
/// and Native Spec digests to the exact project incarnation `(project.id, project.created_at_ms)`
/// so deleting and recreating a project with the same slug can never replay an earlier
/// incarnation's receipt.
fn request_digest_with_incarnation(project: Option<&str>, incarnation: Option<(i64, u64)>, call: &BoardCall) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    let encoded = match incarnation {
        Some((id, created_at_ms)) => serde_json::to_vec(&(project, id, created_at_ms, call)),
        None => serde_json::to_vec(&(project, call)),
    };
    if let Ok(bytes) = encoded {
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// A call's `op_id` while the call is carried out (`ARCH-08`, T-943): from its look at its
/// receipt under the turn, through every off-turn wait, until its reply is saved. Released on
/// every return, before the turn is let go: a call that fails leaves nothing claimed.
///
/// A host's alone, never saved. A host that ends while a call waits leaves no receipt of it, and
/// none is made up: after a reopen the same `op_id` is a new request, met by the ledger's stages
/// and stop protections as any other is (`QM-05`: blocked without its run's proof, made once with
/// it). A held assignment's reservation is the ledger's own, pending until its owner finishes it
/// ([`BoardRuntime::replay_receipt`]).
pub(super) struct OpClaim<'a> {
    claims: &'a Mutex<HashMap<(String, String), String>>,
    key: (String, String),
}

impl Drop for OpClaim<'_> {
    fn drop(&mut self) {
        self.claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.key);
    }
}

/// The same request again while it is carried out: nothing is done again, and nothing claimed.
fn still_under_way(op_id: &str) -> BoardError {
    refused(format!("op_id {op_id:?} is still being carried out: nothing was done again; ask again for its reply"))
}

fn used_for_another(op_id: &str) -> BoardError {
    refused(format!("op_id {op_id:?} was already used for a different request"))
}

impl BoardRuntime {
    /// Computes the `(caller_scope, op_id, digest)` receipt key for `call`.
    /// For [`ReceiptScope::ProjectIncarnation`], binds the scope and digest to the resolved project
    /// incarnation `(project.id, project.created_at_ms)` so deleting and recreating a project with
    /// the same slug can never replay an earlier incarnation's receipt.
    pub(super) fn receipt_key_for(
        &self,
        caller: &Caller,
        project: Option<&str>,
        op_id: Option<&str>,
        call: &BoardCall,
    ) -> Option<ReceiptKey> {
        let id = op_id.filter(|id| !id.is_empty())?;
        let (scope, digest) = match call.policy().receipt_scope {
            ReceiptScope::None => return None,
            ReceiptScope::Global => (caller_scope(caller), request_digest(project, call)),
            ReceiptScope::ProjectIncarnation => {
                let proj = self.project_for(caller, project).ok()?;
                let scope = cf_ledger::project_incarnation_receipt_scope(&proj, &caller_scope(caller));
                (scope, request_digest_with_incarnation(project, Some((proj.id, proj.created_at_ms)), call))
            }
        };
        Some((scope, id.to_owned(), digest))
    }

    pub(in crate::board) fn replay_receipt(
        &self,
        scope: &str,
        op_id: &str,
        digest: &str,
    ) -> Result<Option<BoardReply>, BoardError> {
        let Some(receipt) = self.board.ledger().operation_receipt_get(scope, op_id)? else {
            return Ok(None);
        };
        if receipt.request_digest != digest {
            return Err(used_for_another(op_id));
        }
        // Reserved, its reply not written yet: a held assignment that waits for its stop. Its
        // owner alone finishes it; nothing of it is done, replayed or removed here.
        if receipt.pending_stage.is_some() {
            return Err(still_under_way(op_id));
        }
        let reply = serde_json::from_str(&receipt.reply_json)
            .map_err(|e| BoardError::Refused(format!("corrupt operation receipt for {op_id:?}: {e}")))?;
        Ok(Some(reply))
    }

    /// The reply kept under `receipt`, if any, for a caller whose terminal is still the one it called
    /// from.
    pub(super) fn replay(
        &self,
        request: &Request<'_>,
        legacy: Option<&LegacyRun>,
        receipt: Option<&ReceiptKey>,
    ) -> Result<Option<BoardReply>, BoardError> {
        if let Some(run) = legacy {
            run.check(self, request.pass)?;
        }
        let Some((scope, id, digest)) = receipt else { return Ok(None) };
        let reply = self.replay_receipt(scope, id, digest)?;
        request.check_line(self)?;
        Ok(reply)
    }

    /// With the turn held, where no receipt of `op_id` is saved: `op_id` made this call's, or
    /// refused (the same request or another) while a call of the same caller is still carried out
    /// under it ([`OpClaim`]). Only ever looked at with the turn held: a claim seen then belongs
    /// to a call that let the turn go for a wait, and one that keeps the turn until its receipt
    /// is saved is waited for, its receipt replayed.
    pub(super) fn claim_op(&self, scope: &str, op_id: &str, digest: &str) -> Result<OpClaim<'_>, BoardError> {
        let mut claims = self.op_claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (scope.to_owned(), op_id.to_owned());
        match claims.get(&key) {
            Some(claimed) if claimed == digest => Err(still_under_way(op_id)),
            Some(_) => Err(used_for_another(op_id)),
            None => {
                claims.insert(key.clone(), digest.to_owned());
                Ok(OpClaim { claims: &self.op_claims, key })
            }
        }
    }

    /// Keeps a reply that says what followed its commit in the receipt, for a retry of its call.
    pub(super) fn keep_reply_again(&self, reply: &BoardReply, receipt: Option<&ReceiptKey>) {
        if let (Some((scope, id, digest)), Ok(json)) = (receipt, serde_json::to_string(reply)) {
            let kept = self.board.ledger().operation_receipt_update_reply(scope, id, digest, &json);
            warn_err("receipt_reply_again", kept);
        }
    }

    /// Shows a member as it is once what its call's commit let be started is, in the reply to that
    /// call and in its receipt. The change stands: a view that fails leaves both as they were.
    pub(super) fn show_member_again(&self, reply: &mut BoardReply, member_id: i64, receipt: Option<&ReceiptKey>) {
        let shown = match reply {
            BoardReply::Member { member } | BoardReply::MemberChanged { member } => std::slice::from_mut(member),
            BoardReply::Members { members } => members,
            _ => return,
        };
        let ledger = self.board.ledger();
        let again = || -> Result<Option<cf_proto::MemberView>, BoardError> {
            ledger.member(member_id)?.map(|member| self.member_view(&member, Viewer::Person)).transpose()
        };
        let now = match again() {
            Ok(now) => now,
            Err(error) => return tracing::warn!(member = member_id, %error, "could not show the member again"),
        };
        let Some(now) = now else { return };
        let Some(shown) = shown.iter_mut().find(|shown| shown.name == now.name) else { return };
        *shown = now;
        self.keep_reply_again(reply, receipt);
    }
}
