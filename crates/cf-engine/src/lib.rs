//! The board's rules: who may do what, when a task changes state, and when a pane may be
//! told that it has something to read. No terminal, no git and no process is touched here;
//! the host does those and asks this crate what is allowed.

pub mod board;
pub mod delivery;
pub mod history;
pub mod schedule;
pub mod telling;
pub mod text;
pub mod unsent;

pub use board::{
    compact_preview, memory_record_view, normalize_search_text, project_spec_blind, reads_diagnostics,
    require_selectable_role, retry_key_shown, task_matches_filter, tokenize_query, validate_memory_summary, Attention,
    Board, BoardError, Caller, Cause, ConsensusAsk, ExhaustedDispatch, ExhaustedStage, MemorySaveInput,
    MemorySearchQuery, MemorySearchResult, NamesConversation, NativeSpecCreateInput, NativeSpecUpdateInput, ReadsRuns,
    RefusalCause, RoutineTick, Runs, RunsAs, RuntimeState, Said, SlotPlan, Switching, TaskNewOptions, ThreadStart,
    Trouble, BLIND_MEMORY_HANDLE, COMPACT_PREVIEW_CHARS, COUNSEL_COPY_MAX_BYTES, TASK_SPECS_MAX,
};
pub use delivery::{may_point, turn_ended, GaveUp, Hold, PaneFacts};
pub use telling::{Outcome, Proof, RestBlocker, Step, Telling, Way};
pub use unsent::{is_report, UnsentInput};
