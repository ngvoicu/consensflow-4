//! Transport-independent multiplexed `HostSession` client (`RM-03`, `RM-04`).
//!
//! Speaks ConsensFlow 4's line-delimited wire protocol over any `AsyncRead + AsyncWrite` stream:
//! local Unix sockets, Windows named pipes, or a single persistent hardened `ssh -T` process.
//! Enforces `[min_protocol, max_protocol]` negotiation, exposes active `Ping`/`Pong` heartbeats,
//! and tears down wedged streams cleanly on close or heartbeat failure.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cf_base::time::{Clock as _, SystemClock};
use cf_proto::{
    HostErrorCode, HostEvent, HostRequest, HostResponse, SessionMode, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION,
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::server::WireFrame;
use crate::ssh::{classify_ssh_stderr, SshConfig, SshError, SshStream};
use crate::wire::{self, LineRead};

/// Default timeout for the initial `Hello` handshake (slightly generous for WAN SSH).
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(20);
/// Default heartbeat cadence (`RM-04`).
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// Default max consecutive missed `Pong`s before declaring the session unreachable (30 s).
pub const DEFAULT_HEARTBEAT_MAX_MISSES: u32 = 3;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("IPC connect error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("host connection closed")]
    Closed,
    #[error("host request timed out after {0:?}")]
    Timeout(Duration),
    #[error("the host here is of another ConsensFlow 4 ({0})")]
    Protocol(String),
    #[error("{0}")]
    Ssh(#[from] SshError),
}

impl SessionError {
    /// Whether retrying blindly with backoff cannot succeed without human intervention.
    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Protocol(_) => true,
            Self::Ssh(ssh) => ssh.is_terminal(),
            _ => false,
        }
    }
}

/// Client parameters sent in the mandatory first `Hello` request (`RM-01`).
#[derive(Debug, Clone)]
pub struct HelloOptions {
    pub client_name: String,
    pub client_version: String,
    pub min_protocol: u32,
    pub max_protocol: u32,
    pub session_mode: SessionMode,
    /// Whether to request global `BoardChanged` / `DesktopLeaseChanged` pushes (honored only
    /// for verified Person connections outside team member terminals).
    pub subscribe_events: bool,
}

impl HelloOptions {
    pub fn local(client_name: impl Into<String>) -> Self {
        Self {
            client_name: client_name.into(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            min_protocol: MIN_PROTOCOL_VERSION,
            max_protocol: PROTOCOL_VERSION,
            session_mode: SessionMode::Local,
            subscribe_events: false,
        }
    }

    pub fn remote_desktop(client_name: impl Into<String>) -> Self {
        Self {
            client_name: client_name.into(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            min_protocol: MIN_PROTOCOL_VERSION,
            max_protocol: PROTOCOL_VERSION,
            session_mode: SessionMode::RemoteDesktop,
            subscribe_events: true,
        }
    }

    pub fn remote_cli(client_name: impl Into<String>) -> Self {
        Self {
            client_name: client_name.into(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            min_protocol: MIN_PROTOCOL_VERSION,
            max_protocol: PROTOCOL_VERSION,
            session_mode: SessionMode::RemoteCli,
            subscribe_events: false,
        }
    }

    /// Sets whether this session requests global `BoardChanged` / `DesktopLeaseChanged` pushes.
    pub fn with_events(mut self, subscribe_events: bool) -> Self {
        self.subscribe_events = subscribe_events;
        self
    }
}

/// Structured host identity & capabilities returned by `HostResponse::Hello` (`RM-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostHelloInfo {
    pub protocol_version: u32,
    pub min_protocol: u32,
    pub max_protocol: u32,
    pub host_id: String,
    pub boot_id: String,
    pub host_version: String,
    pub host_pid: u32,
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub home_dir: String,
    pub path_sep: String,
    pub capabilities: Vec<String>,
    pub max_frame_bytes: u64,
}

impl HostHelloInfo {
    pub fn from_response(res: &HostResponse) -> Option<Self> {
        let HostResponse::Hello {
            protocol_version,
            min_protocol,
            max_protocol,
            host_id,
            boot_id,
            host_version,
            host_pid,
            os,
            arch,
            hostname,
            home_dir,
            path_sep,
            capabilities,
            max_frame_bytes,
        } = res
        else {
            return None;
        };
        Some(Self {
            protocol_version: *protocol_version,
            min_protocol: *min_protocol,
            max_protocol: *max_protocol,
            host_id: host_id.clone(),
            boot_id: boot_id.clone(),
            host_version: host_version.clone(),
            host_pid: *host_pid,
            os: os.clone(),
            arch: arch.clone(),
            hostname: hostname.clone(),
            home_dir: home_dir.clone(),
            path_sep: path_sep.clone(),
            capabilities: capabilities.clone(),
            max_frame_bytes: *max_frame_bytes,
        })
    }

    pub fn to_response(&self) -> HostResponse {
        HostResponse::Hello {
            protocol_version: self.protocol_version,
            min_protocol: self.min_protocol,
            max_protocol: self.max_protocol,
            host_id: self.host_id.clone(),
            boot_id: self.boot_id.clone(),
            host_version: self.host_version.clone(),
            host_pid: self.host_pid,
            os: self.os.clone(),
            arch: self.arch.clone(),
            hostname: self.hostname.clone(),
            home_dir: self.home_dir.clone(),
            path_sep: self.path_sep.clone(),
            capabilities: self.capabilities.clone(),
            max_frame_bytes: self.max_frame_bytes,
        }
    }
}

/// Live liveness status produced by `HostSession::start_heartbeat` (`RM-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionHealth {
    Connected { last_seen_ms: i64 },
    Degraded { missed_pongs: u32, last_seen_ms: i64 },
    Unreachable { last_seen_ms: i64 },
}

fn now_epoch_ms() -> i64 {
    i64::try_from(SystemClock.now_ms()).unwrap_or(i64::MAX)
}

#[derive(Default)]
struct PendingState {
    closed: bool,
    map: HashMap<u64, oneshot::Sender<HostResponse>>,
}

/// Transport-independent multiplexed connection to one `cf-host`.
pub struct HostSession {
    next_id: AtomicU64,
    out_tx: mpsc::Sender<WireFrame>,
    pending: Arc<Mutex<PendingState>>,
    events: broadcast::Sender<HostEvent>,
    gone: watch::Receiver<bool>,
    close_tx: watch::Sender<bool>,
    hello_info: Option<HostHelloInfo>,
}

impl HostSession {
    /// Connects over any `AsyncRead + AsyncWrite` stream and sends `Hello`, returning the raw
    /// `Hello` or `Error` response without failing on protocol mismatch (used for `connect_any`).
    pub async fn from_stream_any<S>(stream: S, opts: HelloOptions) -> Result<(Self, HostResponse), SessionError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (read_half, mut write_half) = tokio::io::split(stream);
        let (out_tx, mut out_rx) = mpsc::channel::<WireFrame>(256);
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let (events, _) = broadcast::channel(512);
        let (gone_tx, gone) = watch::channel(false);
        let (close_tx, mut close_writer) = watch::channel(false);
        let mut close_reader = close_tx.subscribe();

        let pending_writer = Arc::clone(&pending);
        tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    _ = async {
                        let _ = close_writer.wait_for(|c| *c).await;
                    } => break,
                    maybe = out_rx.recv() => match maybe {
                        Some(frame) => frame,
                        None => break,
                    }
                };
                let Ok(mut line) = serde_json::to_string(&frame) else {
                    continue;
                };
                line.push('\n');
                // The host lets go of a client whose line is past its limit, and cannot say whose
                // request it was. A board request that long is refused here instead, none of it sent.
                if let WireFrame::Request { id, req: HostRequest::Board { .. } } = &frame {
                    if line.len() > wire::MAX_REQUEST_LINE_BYTES {
                        let tx = pending_writer.lock().ok().and_then(|mut state| state.map.remove(id));
                        if let Some(tx) = tx {
                            let _ = tx.send(HostResponse::Error {
                                code: HostErrorCode::FrameTooLarge.as_str().to_owned(),
                                message: format!("IPC frame exceeded {} bytes", wire::MAX_REQUEST_LINE_BYTES),
                            });
                        }
                        continue;
                    }
                }
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
            let _ = write_half.shutdown().await;
        });

        let pending_reader = Arc::clone(&pending);
        let events_reader = events.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut line_buf = Vec::new();
            loop {
                let read = tokio::select! {
                    biased;
                    _ = async {
                        let _ = close_reader.wait_for(|c| *c).await;
                    } => break,
                    line = wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_IPC_LINE_BYTES) => match line {
                        Ok(LineRead::Line(line)) => line,
                        _ => break,
                    }
                };
                let Ok(frame) = serde_json::from_str::<WireFrame>(&read) else {
                    continue;
                };
                match frame {
                    WireFrame::Response { id, res } => {
                        let tx = pending_reader.lock().ok().and_then(|mut state| state.map.remove(&id));
                        if let Some(tx) = tx {
                            let _ = tx.send(res);
                        }
                    }
                    WireFrame::Event { ev } => {
                        let _ = events_reader.send(ev);
                    }
                    WireFrame::Request { .. } => {}
                }
            }
            // Mark closed under the same lock that guards `pending.map` so no concurrent
            // `request()` can insert a waiter after `map.clear()`.
            if let Ok(mut state) = pending_reader.lock() {
                state.closed = true;
                state.map.clear();
            }
            let _ = gone_tx.send(true);
        });

        let mut session =
            Self { next_id: AtomicU64::new(1), out_tx, pending, events, gone, close_tx, hello_info: None };
        let hello = session
            .request_timeout(
                HostRequest::Hello {
                    protocol_version: opts.max_protocol,
                    client_name: opts.client_name,
                    min_protocol: Some(opts.min_protocol),
                    max_protocol: Some(opts.max_protocol),
                    client_version: Some(opts.client_version),
                    session_mode: Some(opts.session_mode),
                    subscribe_events: Some(opts.subscribe_events),
                },
                HELLO_TIMEOUT,
            )
            .await?;
        session.hello_info = HostHelloInfo::from_response(&hello);
        Ok((session, hello))
    }

    /// Connects over any `AsyncRead + AsyncWrite` stream and enforces compatible `[min, max]`
    /// protocol negotiation.
    pub async fn from_stream<S>(stream: S, opts: HelloOptions) -> Result<(Self, HostHelloInfo), SessionError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let min_p = opts.min_protocol;
        let max_p = opts.max_protocol;
        let (session, hello) = Self::from_stream_any(stream, opts).await?;
        match &hello {
            HostResponse::Hello { protocol_version, .. }
                if (*protocol_version >= min_p && *protocol_version <= max_p) =>
            {
                let info = HostHelloInfo::from_response(&hello)
                    .ok_or_else(|| SessionError::Protocol("missing hello info".into()))?;
                Ok((session, info))
            }
            HostResponse::Hello { protocol_version, .. } => Err(SessionError::Protocol(format!(
                "it speaks protocol {protocol_version}, this one {min_p}..={max_p}"
            ))),
            HostResponse::Error { message, .. } => Err(SessionError::Protocol(message.clone())),
            other => Err(SessionError::Protocol(format!("it greeted with {other:?}"))),
        }
    }

    /// Connects to a local `cf-host` over Unix domain socket or Windows named pipe.
    pub async fn connect_local(
        socket_path: impl AsRef<Path>,
        opts: HelloOptions,
    ) -> Result<(Self, HostHelloInfo), SessionError> {
        let stream = crate::wire::connect(socket_path.as_ref()).await?;
        Self::from_stream(stream, opts).await
    }

    /// Connects to a local `cf-host` regardless of protocol version (for `cf4 host stop`).
    pub async fn connect_local_any(
        socket_path: impl AsRef<Path>,
        opts: HelloOptions,
    ) -> Result<(Self, HostResponse), SessionError> {
        let stream = crate::wire::connect(socket_path.as_ref()).await?;
        Self::from_stream_any(stream, opts).await
    }

    /// Connects to a remote `cf-host` over a single persistent hardened `ssh -T` process (`RM-03`).
    pub async fn connect_ssh(config: &SshConfig, opts: HelloOptions) -> Result<(Self, HostHelloInfo), SessionError> {
        let ssh_stream = SshStream::spawn(config)?;
        let stderr_handle = ssh_stream.stderr_handle();
        match Self::from_stream(ssh_stream, opts).await {
            Ok(connected) => Ok(connected),
            Err(SessionError::Closed | SessionError::Io(_)) => {
                // Give stderr reader a brief moment to flush SSH's final error line.
                tokio::time::sleep(Duration::from_millis(40)).await;
                let stderr = stderr_handle.lock().map(|b| b.clone()).unwrap_or_default();
                Err(SessionError::Ssh(classify_ssh_stderr(&stderr)))
            }
            Err(other) => Err(other),
        }
    }

    /// Negotiated host metadata from `Hello`, when handshake succeeded.
    pub fn hello_info(&self) -> Option<&HostHelloInfo> {
        self.hello_info.as_ref()
    }

    /// Subscribes to server-pushed `HostEvent`s on this session.
    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.events.subscribe()
    }

    /// Resolves once the underlying transport closes.
    pub async fn closed(&self) {
        let mut gone = self.gone.clone();
        let _ = gone.wait_for(|gone| *gone).await;
    }

    /// Returns `true` if the transport has already closed.
    pub fn is_closed(&self) -> bool {
        *self.gone.borrow()
    }

    /// Explicitly tears down the underlying transport stream (closing socket / killing SSH child).
    pub fn close(&self) {
        let _ = self.close_tx.send(true);
    }

    /// Sends one RPC request and awaits its response.
    ///
    /// A board request whose line would be past the host's limit is not sent: it is answered with
    /// the host's own `frame-too-large`, and the connection stays as it was.
    pub async fn request(&self, req: HostRequest) -> Result<HostResponse, SessionError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut state) = self.pending.lock() else {
                return Err(SessionError::Closed);
            };
            if state.closed {
                return Err(SessionError::Closed);
            }
            state.map.insert(id, tx);
        }
        struct PendingGuard<'a> {
            pending: &'a Mutex<PendingState>,
            id: u64,
        }
        impl Drop for PendingGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut state) = self.pending.lock() {
                    state.map.remove(&self.id);
                }
            }
        }
        let _guard = PendingGuard { pending: &self.pending, id };
        self.out_tx.send(WireFrame::Request { id, req }).await.map_err(|_| SessionError::Closed)?;
        rx.await.map_err(|_| SessionError::Closed)
    }

    /// Sends one RPC request bounded by `timeout`.
    pub async fn request_timeout(&self, req: HostRequest, timeout: Duration) -> Result<HostResponse, SessionError> {
        tokio::time::timeout(timeout, self.request(req)).await.map_err(|_| SessionError::Timeout(timeout))?
    }

    /// Spawns an active `Ping`/`Pong` heartbeat task (`RM-04`).
    /// Marks `Degraded` on missed pongs and `Unreachable { last_seen_ms }` after `max_misses`,
    /// closing the underlying transport so wedged SSH processes are torn down cleanly.
    pub fn start_heartbeat(
        self: &Arc<Self>,
        interval: Duration,
        pong_timeout: Duration,
        max_misses: u32,
    ) -> watch::Receiver<ConnectionHealth> {
        let max_misses = max_misses.max(1);
        let initial_ms = now_epoch_ms();
        let (health_tx, health_rx) = watch::channel(ConnectionHealth::Connected { last_seen_ms: initial_ms });
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut last_seen_ms = initial_ms;
            let mut misses: u32 = 0;
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate first tick since Hello just succeeded.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(session) = weak.upgrade() else {
                    break;
                };
                if session.is_closed() {
                    let _ = health_tx.send(ConnectionHealth::Unreachable { last_seen_ms });
                    break;
                }
                match session.request_timeout(HostRequest::Ping, pong_timeout).await {
                    Ok(HostResponse::Pong) => {
                        misses = 0;
                        last_seen_ms = now_epoch_ms();
                        let _ = health_tx.send(ConnectionHealth::Connected { last_seen_ms });
                    }
                    Ok(_) | Err(SessionError::Timeout(_)) => {
                        misses += 1;
                        if misses >= max_misses {
                            tracing::warn!(misses, last_seen_ms, "heartbeat unreachable; closing session");
                            let _ = health_tx.send(ConnectionHealth::Unreachable { last_seen_ms });
                            session.close();
                            break;
                        }
                        let _ = health_tx.send(ConnectionHealth::Degraded { missed_pongs: misses, last_seen_ms });
                    }
                    Err(_) => {
                        let _ = health_tx.send(ConnectionHealth::Unreachable { last_seen_ms });
                        session.close();
                        break;
                    }
                }
            }
        });
        health_rx
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        let _ = self.close_tx.send(true);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    use cf_proto::BoardCall;
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    use super::*;

    const MOST: usize = wire::MAX_REQUEST_LINE_BYTES;

    /// The host's end of a connection, read as the host reads it.
    struct Host {
        read: BufReader<ReadHalf<DuplexStream>>,
        write: WriteHalf<DuplexStream>,
    }

    impl Host {
        /// The next request the host takes, and how many bytes its line is, its newline with them.
        async fn next(&mut self, most: usize) -> (u64, HostRequest, usize) {
            let line = match wire::read_bounded_line(&mut self.read, &mut Vec::new(), most).await.unwrap() {
                LineRead::Line(line) => line,
                other => panic!("the host lets this client go: {other:?}"),
            };
            let Ok(WireFrame::Request { id, req }) = serde_json::from_str(&line) else { panic!("no request") };
            (id, req, line.len() + 1)
        }

        async fn answer(&mut self, id: u64, res: HostResponse) {
            let line = serde_json::to_string(&WireFrame::Response { id, res }).unwrap() + "\n";
            self.write.write_all(line.as_bytes()).await.unwrap();
        }
    }

    async fn connected() -> (HostSession, Host) {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(far);
        let mut host = Host { read: BufReader::new(read), write };
        let hello = HostHelloInfo {
            protocol_version: PROTOCOL_VERSION,
            min_protocol: MIN_PROTOCOL_VERSION,
            max_protocol: PROTOCOL_VERSION,
            host_id: "h".into(),
            boot_id: "b".into(),
            host_version: "4.0.0".into(),
            host_pid: 1,
            os: String::new(),
            arch: String::new(),
            hostname: String::new(),
            home_dir: String::new(),
            path_sep: "/".into(),
            capabilities: Vec::new(),
            max_frame_bytes: MOST as u64,
        };
        let (session, ()) = tokio::join!(HostSession::from_stream(near, HelloOptions::local("test")), async {
            let (id, _, _) = host.next(MOST).await;
            host.answer(id, hello.to_response()).await;
        });
        (session.unwrap().0, host)
    }

    /// Nothing here is timed: this only bounds a failure.
    async fn within<T>(test: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(60), test).await.expect("waited too long")
    }

    /// A finished task whose result is `unit` over and over, which as request `id` is a line of
    /// exactly `bytes`, its newline with them.
    fn finish(id: u64, unit: &str, bytes: usize) -> HostRequest {
        let with = |result: String| HostRequest::Board {
            member: Some("rg-test".into()),
            project: None,
            session: None,
            op_id: Some("op".into()),
            call: BoardCall::TaskFinish { task_id: None, result, outcome: None, memory: None },
        };
        let line = |req: HostRequest| serde_json::to_string(&WireFrame::Request { id, req }).unwrap().len() + 1;
        let empty = line(with(String::new()));
        let each = line(with(unit.to_owned())) - empty;
        let room = bytes - empty;
        let req = with(unit.repeat(room / each) + &"x".repeat(room % each));
        assert_eq!(line(req.clone()), bytes);
        req
    }

    fn next_id(session: &HostSession) -> u64 {
        session.next_id.load(Ordering::Relaxed)
    }

    fn waiting(session: &HostSession) -> usize {
        session.pending.lock().unwrap().map.len()
    }

    #[track_caller]
    fn refused(answer: Result<HostResponse, SessionError>) {
        let Ok(HostResponse::Error { code, message }) = answer else { panic!("{answer:?}") };
        assert_eq!(code, "frame-too-large");
        assert_eq!(message, "IPC frame exceeded 1048576 bytes");
    }

    /// The host takes a line of its limit, newline and all, and lets go of a client whose line is
    /// one byte more. So the first is sent, and the second is refused here with none of it sent:
    /// the next thing the host hears is the request after it. What counts is the line as it is
    /// sent, whatever the text in it takes there.
    #[tokio::test]
    async fn a_board_request_past_the_hosts_limit_is_refused_and_not_sent() {
        within(async {
            let (session, mut host) = connected().await;
            for unit in ["x", "\n", "\"", "\u{1}", "é", "😀"] {
                let id = next_id(&session);
                let fits = finish(id, unit, MOST);
                let (answer, ()) = tokio::join!(session.request(fits.clone()), async {
                    assert!(host.next(MOST).await == (id, fits, MOST), "{unit:?}: not what was sent");
                    host.answer(id, HostResponse::Ok).await;
                });
                assert_eq!(answer.unwrap(), HostResponse::Ok, "{unit:?}");

                let over = finish(id + 1, unit, MOST + 1);
                let (answer, after, ()) =
                    tokio::join!(session.request(over), session.request(HostRequest::Ping), async {
                        let (heard, req, _) = host.next(MOST).await;
                        assert_eq!((heard, req), (id + 2, HostRequest::Ping), "{unit:?}");
                        host.answer(heard, HostResponse::Pong).await;
                    });
                refused(answer);
                assert_eq!(after.unwrap(), HostResponse::Pong, "{unit:?}");
            }
            assert!(!session.is_closed());
        })
        .await;
    }

    /// Each refusal is its own request's alone: one already with the host, and one asked after,
    /// get their own answers, in whatever order the host gives them.
    #[tokio::test]
    async fn a_refused_board_request_leaves_the_others_their_own_answers() {
        within(async {
            let (session, mut host) = connected().await;
            let id = next_id(&session);
            let (before, one, other, after, ()) = tokio::join!(
                session.request(finish(id, "x", 1024)),
                session.request(finish(id + 1, "x", MOST + 1)),
                session.request(finish(id + 2, "é", 2 * MOST)),
                session.request(HostRequest::Ping),
                async {
                    let heard = [host.next(MOST).await.0, host.next(MOST).await.0];
                    assert_eq!(heard, [id, id + 3]);
                    // The two refused came before the last of these, and are done with.
                    assert_eq!(waiting(&session), 2);
                    host.answer(id + 3, HostResponse::Pong).await;
                    host.answer(id, HostResponse::Ok).await;
                }
            );
            refused(one);
            refused(other);
            assert_eq!((before.unwrap(), after.unwrap()), (HostResponse::Ok, HostResponse::Pong));
            assert_eq!(waiting(&session), 0);
        })
        .await;
    }

    /// One given up before it is refused leaves nothing behind, and the connection goes on. On one
    /// that has ended, a large request is told so as any other is: it was not too large to send,
    /// there was nowhere to send it.
    #[tokio::test]
    async fn a_large_board_request_given_up_or_on_an_ended_connection() {
        within(async {
            let (session, mut host) = connected().await;
            let id = next_id(&session);
            let mut given_up = Box::pin(session.request(finish(id, "x", MOST + 1)));
            assert!(poll_fn(|cx| Poll::Ready(given_up.as_mut().poll(cx).is_pending())).await);
            assert_eq!(waiting(&session), 1);
            drop(given_up);
            assert_eq!(waiting(&session), 0);
            let (after, ()) = tokio::join!(session.request(HostRequest::Ping), async {
                assert_eq!(host.next(MOST).await.0, id + 1);
                host.answer(id + 1, HostResponse::Pong).await;
            });
            assert_eq!(after.unwrap(), HostResponse::Pong);

            drop(host);
            session.closed().await;
            let ended = session.request(finish(id + 2, "x", MOST + 1)).await;
            assert!(matches!(ended, Err(SessionError::Closed)), "{ended:?}");
        })
        .await;
    }

    /// Only the board's requests are looked at: any other goes out whole, as it always did.
    #[tokio::test]
    async fn a_large_request_that_is_not_the_boards_is_still_sent() {
        within(async {
            let (session, mut host) = connected().await;
            let typed = HostRequest::PaneInput { pane_id: "p".into(), data_base64: "A".repeat(MOST) };
            let (answer, ()) = tokio::join!(session.request(typed.clone()), async {
                let (id, req, bytes) = host.next(wire::MAX_IPC_LINE_BYTES).await;
                assert!(req == typed && bytes > MOST, "{bytes}");
                host.answer(id, HostResponse::Ok).await;
            });
            assert_eq!(answer.unwrap(), HostResponse::Ok);
        })
        .await;
    }
}
