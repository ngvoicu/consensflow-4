use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorktreeRecord {
    pub task_id: String,
    pub path: String,
    pub branch: String,
    pub base_commit: String,
    pub carried_paths: Vec<String>,
    pub uncopied_main_changes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum FileChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorktreeDiff {
    pub task_id: String,
    pub branch: String,
    pub base_commit: String,
    pub files: Vec<FileChange>,
    pub patch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum AcceptOutcome {
    Merged {
        merged_commit: String,
        committed_leftovers: bool,
    },
    Conflict {
        conflicting_paths: Vec<String>,
        message: String,
    },
    BlockedByMainFiles {
        paths: Vec<String>,
        message: String,
    },
    /// The branch's own commits hold files under names that are only lent to the copy.
    /// Whether what they hold is the person's private file or a file of the worker's own
    /// that had the name first is not known, and is not said.
    CarriedPathsCommitted {
        paths: Vec<String>,
        message: String,
    },
    HeadMoved {
        expected: String,
        actual: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "reason", rename_all = "camelCase")]
#[ts(export)]
pub enum RemoveOutcome {
    Removed,
    Kept {
        explanation: String,
        blocking_paths: Vec<String>,
    },
}
