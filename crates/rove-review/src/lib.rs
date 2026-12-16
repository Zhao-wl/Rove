//! Core analysis engine for Rove Review Workbench (GPUI-free core crate).
//!
//! All Git inspection is strictly read-only and respects `Workspace::rules`
//! (`files.exclude` / `rove.files.extraExclude`) without reading `.gitignore`.

use rove_base::WorkspacePath;
use serde::{Deserialize, Serialize};

/// Git revision identifier (commit OID or ref name).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GitRev(pub String);

/// Right-hand comparison target of a review range.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewTarget {
    WorkingTree,
    Commit(GitRev),
}

/// Comparison range for a branch review snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewRange {
    pub base: GitRev,
    pub target: ReviewTarget,
}

/// High-level file change classification in a review range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// A single workspace-relative changed file included in a review snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: WorkspacePath,
    pub kind: ChangeKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_range_distinguishes_working_tree_and_commit_targets() {
        let base = GitRev("main".into());
        let wt = ReviewRange {
            base: base.clone(),
            target: ReviewTarget::WorkingTree,
        };
        let commit = ReviewRange {
            base,
            target: ReviewTarget::Commit(GitRev("HEAD".into())),
        };
        assert_ne!(wt, commit);
    }
}
