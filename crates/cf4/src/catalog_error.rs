//! The coded errors `cf4` serves, and the host codes they stand for (`BC-01`).

/// Structured error returned when validating or dispatching a catalog operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    pub code: &'static str,
    pub message: String,
    /// A genuine board refusal's own code from the host (`_meta.hostCode`), allowlisted in
    /// [`HOST_REASONS`]; none for anything else.
    pub host_code: Option<&'static str>,
}

impl CatalogError {
    pub const UNKNOWN_TOOL: &'static str = "UNKNOWN_TOOL";
    pub const MISSING_ARGUMENT: &'static str = "MISSING_ARGUMENT";
    pub const INVALID_ARGUMENT: &'static str = "INVALID_ARGUMENT";
    pub const BOARD_REFUSED: &'static str = "BOARD_REFUSED";
    /// The board's store or the host's own handling failed, or the host gave a code this `cf4`
    /// does not know.
    pub const BOARD_FAILED: &'static str = "BOARD_FAILED";
    /// The host on the socket runs no board.
    pub const NO_BOARD: &'static str = "NO_BOARD";
    // The member's own board connection (`board-connection` reason table).
    pub const MEMBER_CONTEXT_MISSING: &'static str = "MEMBER_CONTEXT_MISSING";
    pub const GRANT_INVALID: &'static str = "GRANT_INVALID";
    pub const SCOPE_MISMATCH: &'static str = "SCOPE_MISMATCH";
    pub const PANE_GONE: &'static str = "PANE_GONE";
    pub const PEER_UNVERIFIED: &'static str = "PEER_UNVERIFIED";
    pub const CONNECTION_REPLACED: &'static str = "CONNECTION_REPLACED";
    pub const LINK_NOT_READY: &'static str = "LINK_NOT_READY";
    // `cf4`'s own: what happened to the connection, with no word from the host.
    pub const HOST_UNAVAILABLE: &'static str = "HOST_UNAVAILABLE";
    pub const HOST_CLOSED: &'static str = "HOST_CLOSED";
    pub const HOST_TIMEOUT: &'static str = "HOST_TIMEOUT";
    pub const HOST_PROTOCOL: &'static str = "HOST_PROTOCOL";
    pub const HOST_UNSUPPORTED: &'static str = "HOST_UNSUPPORTED";
    /// `cf4 spec export --out`: the bundle came back, and was not written whole.
    pub const EXPORT_NOT_WRITTEN: &'static str = "EXPORT_NOT_WRITTEN";

    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), host_code: None }
    }

    /// An argument that is not what the tool takes.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Self::INVALID_ARGUMENT, message)
    }

    /// A tool that is not there, or not for this team member.
    pub fn unknown_tool(name: &str) -> Self {
        Self::new(Self::UNKNOWN_TOOL, format!("the board has no tool named {name} for this team member"))
    }

    /// Formats the error as `[CODE] message` for tool output text.
    pub fn display_text(&self) -> String {
        format!("[{}] {}", self.code, self.message)
    }
}

/// One error code the host may answer a board call with (`HostResponse::Error { code }`), as
/// `cf4` serves it. Only a code in [`HOST_REASONS`] is ever passed on; any other is served as
/// [`UNKNOWN_HOST_CODE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostReason {
    /// The host's word on the wire, matched exactly.
    pub wire: &'static str,
    /// What MCP gives as `_meta.errorCode`, and the command line as the code.
    pub code: &'static str,
    /// What is said in place of the host's own words. `None` only for a genuine board refusal,
    /// whose words are the board's answer and are kept, and whose `wire` goes as `hostCode`.
    pub says: Option<&'static str>,
}

/// Every host code `cf4` knows, and how it is served. The genuine refusals are
/// `BoardError::code` (`cf-engine` `board/mod.rs`) and the server's refusal of a call only the
/// person may make; the route codes are `board-connection`'s; the rest are the host's own
/// (`HostErrorCode`, and the remote proxy's `proxy-disconnected`).
///
/// The words are of this attempt alone: where the host did not take it, that it did not;
/// where it may have, that this is not known and the board is to be looked at first. They name
/// no remedy that may not be the one (no restart, no blind call again).
pub const HOST_REASONS: &[HostReason] = &[
    // A genuine board refusal: the board's own words, with its code.
    HostReason { wire: "not-allowed", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "not-found", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "refused", code: CatalogError::BOARD_REFUSED, says: None },
    HostReason { wire: "slot-taken", code: CatalogError::BOARD_REFUSED, says: None },
    // The member's own board connection, refused before the call was looked at.
    HostReason {
        wire: "member-context-missing",
        code: CatalogError::MEMBER_CONTEXT_MISSING,
        says: Some(
            "this connection carries no team member's pass, so the board cannot tell who is calling and did not \
             take this attempt.",
        ),
    },
    HostReason {
        wire: "grant-invalid",
        code: CatalogError::GRANT_INVALID,
        says: Some(
            "this connection's pass is not this terminal's current one, so the board did not take this attempt.",
        ),
    },
    HostReason {
        wire: "scope-mismatch",
        code: CatalogError::SCOPE_MISMATCH,
        says: Some(
            "this connection is not for the task or role this terminal now holds, so the board did not take this \
             attempt.",
        ),
    },
    HostReason {
        wire: "pane-gone",
        code: CatalogError::PANE_GONE,
        says: Some(
            "this team member's terminal run has ended, or the host is closing, so the board did not take this \
             attempt.",
        ),
    },
    HostReason {
        wire: "peer-unverified",
        code: CatalogError::PEER_UNVERIFIED,
        says: Some(
            "the board could not confirm that this connection comes from this team member's own terminal, so it \
             did not take this attempt.",
        ),
    },
    HostReason {
        wire: "connection-replaced",
        code: CatalogError::CONNECTION_REPLACED,
        says: Some(
            "a newer board connection of this terminal replaced this one, so the board did not take this attempt.",
        ),
    },
    HostReason {
        wire: "link-not-ready",
        code: CatalogError::LINK_NOT_READY,
        says: Some("this board connection was not ready yet, so the board did not take this attempt."),
    },
    // The board's store, or the host's own handling.
    HostReason {
        wire: "store-failed",
        code: CatalogError::BOARD_FAILED,
        says: Some(
            "the board could not read or save its records. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
    HostReason {
        wire: "board-failed",
        code: CatalogError::BOARD_FAILED,
        says: Some(
            "the board failed while handling this attempt. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
    HostReason {
        wire: "no-board",
        code: CatalogError::NO_BOARD,
        says: Some("the host on this socket runs no board, so it did not take this attempt."),
    },
    // The host could not take the request as it was sent.
    HostReason {
        wire: "handshake-required",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host did not take this attempt as cf4 sent it."),
    },
    HostReason {
        wire: "protocol-mismatch",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host is of another ConsensFlow 4 and did not take this attempt."),
    },
    HostReason {
        wire: "invalid-frame",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the host did not take this attempt as cf4 sent it."),
    },
    HostReason {
        wire: "frame-too-large",
        code: CatalogError::HOST_PROTOCOL,
        says: Some("the request is larger than the host takes, so it did not take this attempt."),
    },
    // A remote machine's proxy lost its line to the host under the call.
    HostReason {
        wire: "proxy-disconnected",
        code: CatalogError::HOST_CLOSED,
        says: Some(
            "the remote host's line closed before it answered. Whether this attempt was done is not known: \
             look at the board before sending it again.",
        ),
    },
];

/// What is said for a code the host gave that is not in [`HOST_REASONS`] (unknown, empty or
/// malformed): its words are not shown, and its code is not passed on.
pub const UNKNOWN_HOST_CODE: HostReason = HostReason {
    wire: "",
    code: CatalogError::BOARD_FAILED,
    says: Some(
        "the host refused this attempt for a reason this cf4 does not know. Whether this attempt was done is \
         not known: look at the board before sending it again.",
    ),
};

/// The host's `wire` code as `cf4` knows it: its entry in [`HOST_REASONS`], matched exactly (no
/// trimming, no case folding). None for any other, which is served as [`UNKNOWN_HOST_CODE`].
pub fn host_reason(wire: &str) -> Option<HostReason> {
    HOST_REASONS.iter().find(|reason| reason.wire == wire).copied()
}
