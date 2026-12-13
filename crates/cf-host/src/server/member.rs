//! Dedicated member socket. One request at a time, retaining the read side even while a
//! blocking validation waits behind launch. No route back to legacy request dispatch.

use super::*;
use crate::board::{BoundMember, LinkConn};
use cf_proto::HostErrorCode as Code;

pub(super) fn refusal(code: Code) -> HostResponse {
    HostResponse::Error { code: code.as_str().into(), message: "member board connection refused".into() }
}

pub(crate) fn board_response(result: Result<cf_proto::BoardReply, cf_engine::BoardError>) -> HostResponse {
    match result {
        Ok(reply) => HostResponse::Board { reply: Box::new(reply) },
        Err(error) => HostResponse::Error {
            code: error.code().to_owned(),
            message: match error {
                cf_engine::BoardError::Ledger(_) => "board store failed".to_owned(),
                _ => error.to_string(),
            },
        },
    }
}

/// Never detach the writer or subscriptions if the task owning this client is cancelled.
pub(super) struct AbortOnDrop(pub tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Socket<'a> {
    board: &'a Arc<BoardRuntime>,
    conn: LinkConn,
    bound: Option<BoundMember>,
    ready: bool,
}

impl Drop for Socket<'_> {
    fn drop(&mut self) {
        self.conn.close();
        if let Some(scope) = &self.bound {
            self.board.member_closed(scope);
        }
    }
}

// Cancel work that is still queued. A running blocking check cannot be interrupted,
// so its publication also compares the socket's open flag under slots.
async fn validate<T: Send + 'static>(check: impl FnOnce() -> Result<T, Code> + Send + 'static) -> Result<T, Code> {
    let task = tokio::task::spawn_blocking(check);
    let _cancel = AbortOnDrop(task.abort_handle());
    task.await.map_err(|_| Code::BoardFailed)?
}

impl Socket<'_> {
    async fn request(&mut self, pid: u32, req: HostRequest) -> Result<HostResponse, Code> {
        match (self.bound.as_ref(), req) {
            (None, HostRequest::MemberMcpBind { member, role, prior }) => {
                let board = Arc::clone(self.board);
                let conn = self.conn.clone();
                let bound = validate(move || board.bind_member(pid, conn, member, role, prior)).await?;
                self.bound = Some(bound);
                Ok(HostResponse::MemberMcpBound { link: self.conn.id })
            }
            (Some(scope), HostRequest::MemberMcpReady) if !self.ready => {
                let board = Arc::clone(self.board);
                let scope = scope.clone();
                validate(move || board.ready_member(&scope)).await?;
                self.ready = true;
                Ok(HostResponse::Ok)
            }
            (Some(scope), HostRequest::Board { member, project, session, op_id, call }) if self.ready => {
                let board = Arc::clone(self.board);
                let scope = scope.clone();
                validate(move || {
                    let result = board.handle_member(
                        &scope,
                        member.as_deref(),
                        project.as_deref(),
                        session.as_deref(),
                        op_id.as_deref(),
                        call,
                    );
                    Ok(board_response(result))
                })
                .await
            }
            (bound, req) => {
                if let Some(scope) = bound {
                    self.board.check_member_socket(scope, self.ready)?;
                }
                Err(if matches!(req, HostRequest::Board { .. }) { Code::LinkNotReady } else { Code::InvalidFrame })
            }
        }
    }
}

pub(super) async fn serve(
    board: &Arc<BoardRuntime>,
    pid: u32,
    conn: LinkConn,
    reader: &mut BufReader<tokio::io::ReadHalf<Accepted>>,
    out: &mpsc::Sender<WireFrame>,
    first: (u64, HostRequest),
) {
    let mut socket = Socket { board, conn, bound: None, ready: false };
    let (mut id, mut req) = first;
    let mut buf = Vec::new();
    loop {
        // read_bounded_line is not cancellation-safe. Keep this same future (including
        // partial input) across the response. A pipelined frame cannot prove readiness.
        let read = wire::read_bounded_line(reader, &mut buf, wire::MAX_REQUEST_LINE_BYTES);
        tokio::pin!(read);
        let handshake = matches!(req, HostRequest::MemberMcpReady) && !socket.ready;
        let line = tokio::select! {
            biased;
            next = &mut read => {
                if let Ok(LineRead::Line(line)) = next {
                    if let Ok(WireFrame::Request { id, req }) = serde_json::from_str(&line) {
                        let code = if matches!(req, HostRequest::Board { .. }) { Code::LinkNotReady } else { Code::InvalidFrame };
                        let _ = out.try_send(WireFrame::Response { id, res: refusal(code) });
                    }
                }
                return;
            }
            result = socket.request(pid, req) => {
                let failed = result.is_err();
                if out.try_send(WireFrame::Response { id, res: result.unwrap_or_else(refusal) }).is_err() {
                    return;
                }
                if failed && (handshake || socket.bound.is_none()) {
                    return;
                }
                read.await
            }
        };
        let line = match line {
            Ok(LineRead::Line(line)) => line,
            Ok(LineRead::TooLong) => {
                let _ = out.try_send(WireFrame::Response { id: 0, res: refusal(Code::FrameTooLarge) });
                return;
            }
            _ => return,
        };
        match serde_json::from_str(&line) {
            Ok(WireFrame::Request { id: next_id, req: next }) => {
                id = next_id;
                req = next;
            }
            _ => {
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v.get("id")?.as_u64())
                    .unwrap_or(0);
                let _ = out.try_send(WireFrame::Response { id, res: refusal(Code::InvalidFrame) });
                return;
            }
        }
    }
}
