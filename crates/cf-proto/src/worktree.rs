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
    /// Git's own name for the copy's checkout. It stays the same when the checkout is moved,
    /// so the copy is found by it and not taken for whatever stands at its folder. Not known
    /// for a copy made before names were kept.
    #[serde(default)]
    pub git_name: Option<String>,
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
    /// What the work is compared with: the newest commit the copy and the project's
    /// checked-out commit both come from, which is what a merge goes by.
    pub base_commit: String,
    pub files: Vec<FileChange>,
    pub patch: String,
    /// What whoever looks must know and the patch does not show: lent files that were
    /// staged, a repository of its own inside the copy.
    #[serde(default)]
    pub notes: Vec<String>,
    /// Where the work conflicts with the project, when it cannot be merged as it is: what
    /// is shown is then what the work itself changed, and an accept is refused.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Nothing of the work is drawn: it holds files that are only lent to its copy, and a
    /// merge may carry their text anywhere. `files` and `patch` are empty for that reason,
    /// not because nothing was changed; `notes` says which files.
    #[serde(default)]
    pub withheld: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
#[ts(export)]
pub enum AcceptOutcome {
    Merged {
        /// The commit the work is in: the one the accept made, or, when there was nothing
        /// to land, what the project had checked out.
        merged_commit: String,
        committed_leftovers: bool,
        /// Merging the work changed nothing in the project, and no commit was made.
        #[serde(default)]
        nothing_landed: bool,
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
    /// The copy's folder and git's checkout of it are gone, seen after the removing.
    Removed {
        /// Why the task's branch is still there, when it is: it is deleted only when
        /// nothing in it would be lost, or when it is what the copy had checked out and the
        /// person said to remove the copy with what it holds.
        branch_left: Option<String>,
    },
    /// There was no copy to remove: git has no such checkout any more and nothing is at its
    /// folder. The board no longer lists it. The task's branch may have been there still:
    /// `branch_deleted` names it when it was deleted now, `branch_left` says why it stays.
    NotThere {
        branch_deleted: Option<String>,
        branch_left: Option<String>,
    },
    Kept {
        explanation: String,
        blocking_paths: Vec<String>,
        /// Whether the person's word (`cf4 copy remove <T-n> --anyway`) would remove it.
        anyway_removes: bool,
    },
}

impl RemoveOutcome {
    /// Whether the board still has a copy to list.
    pub fn copy_is_gone(&self) -> bool {
        !matches!(self, Self::Kept { .. })
    }
}
