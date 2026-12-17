//! The board's rules: who may do what, when a task changes state, and when a pane may be
//! told that it has something to read. No terminal, no git and no process is touched here;
//! the host does those and asks this crate what is allowed.

pub mod board;
pub mod delivery;
pub mod history;
pub mod telling;
pub mod text;
pub mod unsent;

pub use board::{
    compact_preview, reads_diagnostics, require_selectable_role, task_matches_filter, Attention, Board, BoardError,
    Caller, Cause, ExhaustedDispatch, ExhaustedStage, MemberRemoval, OwnedCause, RefusalCause, Runs, Said, SwitchCause,
    Switching, Trouble, ARCHITECT_RULES_CONFLICT_EDIT_REFUSAL, ARCHITECT_RULES_CONFLICT_TASK_REFUSAL,
    COMPACT_PREVIEW_CHARS, COUNSEL_COPY_MAX_BYTES,
};
pub use delivery::{may_point, turn_ended, GaveUp, Hold, PaneFacts};
pub use telling::{Outcome, Proof, RestBlocker, Step, Telling, Way};
pub use unsent::{is_report, UnsentInput};
