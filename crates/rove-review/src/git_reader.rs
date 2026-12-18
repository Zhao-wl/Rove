//! Read-only Git inspection for Review Workbench.
//!
//! Guarantees:
//! - Strictly read-only (never mutates Git refs, index, or working tree).
//! - Never reads `.gitignore`; filters strictly through `Workspace::rules`
//!   (`files.exclude` / `rove.files.extraExclude`).
//! - `ReviewTarget::Commit(oid)` strictly reads old and new text from Git tree blobs
//!   and never touches working disk files.

use crate::model::{
    detect_language, io_other, ChangeKind, ChangedFile, DiffHunk, GitRev, LineSpan, ReviewRange,
    ReviewTarget,
};
use git2::{BranchType, Delta, DiffFindOptions, DiffOptions, Oid, Repository, Sort, Tree};
use rayon::prelude::*;
use rove_base::{Cancellation, Error, Result, WorkspacePath};
use rove_buffer::diff::{compare, Comparison};
use rove_workspace::{RuleSet, Workspace, WorkspaceConfig};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Summary metadata for a commit on the current branch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub oid: String,
    pub short_oid: String,
    pub summary: String,
    pub author: String,
    pub timestamp_secs: i64,
}

/// Output of reading a `ReviewRange` from Git.
#[derive(Clone, Debug)]
pub struct GitChanges {
    pub repo_prefix: PathBuf,
    pub resolved_base_oid: String,
    pub resolved_target_key: String,
    pub files: Vec<ChangedFile>,
}

/// Discovers the enclosing non-bare Git repository for `root` and returns
/// `(repo, prefix)` where `prefix` is `root` relative to the repository workdir.
pub fn workspace_repository(
    root: &Path,
) -> std::result::Result<(Repository, PathBuf), git2::Error> {
    let repo = Repository::discover(root)?;
    let workdir = repo
        .workdir()
        .ok_or_else(|| git2::Error::from_str("bare repository"))?;
    let root = root
        .canonicalize()
        .map_err(|err| git2::Error::from_str(&err.to_string()))?;
    let workdir = workdir
        .canonicalize()
        .map_err(|err| git2::Error::from_str(&err.to_string()))?;
    let prefix = root
        .strip_prefix(workdir)
        .map_err(|_| git2::Error::from_str("workspace is outside the repository"))?
        .to_owned();
    Ok((repo, prefix))
}

/// Converts a repository-relative path into a workspace-relative `WorkspacePath`.
pub fn relative_path(path: &Path, prefix: &Path) -> Option<WorkspacePath> {
    let rel = path.strip_prefix(prefix).ok()?.to_str()?;
    let normalized = rel.replace([std::path::MAIN_SEPARATOR, '\\'], "/");
    WorkspacePath::new(&normalized).ok()
}

/// Auto-detects the review base commit (`merge-base(HEAD, main|origin/main|master|origin/master|origin/HEAD)`)
/// or resolves an explicit revision / branch specification.
pub fn detect_base_commit(repo: &Repository, preferred: Option<&str>) -> Result<GitRev> {
    let head_oid = repo
        .head()
        .ok()
        .and_then(|h| h.peel_to_commit().ok())
        .map(|c| c.id());

    if let Some(spec) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        if !spec.eq_ignore_ascii_case("auto") {
            let commit = repo
                .revparse_single(spec)
                .map_err(map_git_err)?
                .peel_to_commit()
                .map_err(map_git_err)?;
            let is_branch_ref = repo.find_branch(spec, BranchType::Local).is_ok()
                || repo.find_branch(spec, BranchType::Remote).is_ok()
                || repo.find_reference(spec).is_ok();
            if is_branch_ref {
                if let Some(head) = head_oid {
                    if head != commit.id() {
                        if let Ok(mb) = repo.merge_base(head, commit.id()) {
                            return Ok(GitRev(mb.to_string()));
                        }
                    }
                }
            }
            return Ok(GitRev(commit.id().to_string()));
        }
    }

    let head = head_oid.ok_or(Error::NotFound)?;
    for candidate in [
        "main",
        "origin/main",
        "master",
        "origin/master",
        "origin/HEAD",
    ] {
        let Ok(obj) = repo.revparse_single(candidate) else {
            continue;
        };
        let Ok(commit) = obj.peel_to_commit() else {
            continue;
        };
        let cand_oid = commit.id();
        if cand_oid == head {
            return Ok(GitRev(head.to_string()));
        }
        if let Ok(mb) = repo.merge_base(head, cand_oid) {
            return Ok(GitRev(mb.to_string()));
        }
        return Ok(GitRev(cand_oid.to_string()));
    }

    // Fallback: first parent of HEAD, or HEAD itself for single-commit repos.
    let head_commit = repo.find_commit(head).map_err(map_git_err)?;
    if let Ok(parent) = head_commit.parent_id(0) {
        Ok(GitRev(parent.to_string()))
    } else {
        Ok(GitRev(head.to_string()))
    }
}

/// Lists commits reachable from `HEAD` (stopping at `base` if provided), newest first.
pub fn list_branch_commits(
    repo: &Repository,
    base: Option<&GitRev>,
    limit: usize,
) -> Result<Vec<CommitInfo>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let head_oid = repo
        .head()
        .map_err(map_git_err)?
        .peel_to_commit()
        .map_err(map_git_err)?
        .id();
    let mut walk = repo.revwalk().map_err(map_git_err)?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)
        .map_err(map_git_err)?;
    walk.push(head_oid).map_err(map_git_err)?;

    if let Some(base_rev) = base {
        if let Ok(base_commit) = repo
            .revparse_single(base_rev.as_str())
            .and_then(|o| o.peel_to_commit())
        {
            if base_commit.id() != head_oid {
                let _ = walk.hide(base_commit.id());
            }
        }
    }

    let mut out = Vec::new();
    for oid_res in walk {
        if out.len() >= limit {
            break;
        }
        let oid = oid_res.map_err(map_git_err)?;
        let commit = repo.find_commit(oid).map_err(map_git_err)?;
        let oid_str = oid.to_string();
        let short_oid = oid_str.chars().take(7).collect();
        let summary = commit.summary().unwrap_or_default().to_owned();
        let author = commit.author().name().unwrap_or_default().to_owned();
        let timestamp_secs = commit.time().seconds();
        out.push(CommitInfo {
            oid: oid_str,
            short_oid,
            summary,
            author,
            timestamp_secs,
        });
    }
    Ok(out)
}

/// Reads workspace file text as of a review target: `WorkingTree` from disk, `Commit` strictly
/// from that commit's Git tree (the disk may hold a different revision). Used for snippets
/// outside the diff itself (blast-radius context, detour cards, test-layer fallback scans).
pub struct TargetSource {
    root: PathBuf,
    kind: TargetSourceKind,
}

enum TargetSourceKind {
    Disk,
    Tree {
        repo: std::sync::Mutex<Repository>,
        tree: Oid,
        prefix: PathBuf,
    },
    /// A commit target whose tree could not be resolved: reads nothing rather than
    /// silently falling back to the (wrong) working-tree contents.
    Unavailable,
}

impl TargetSource {
    pub fn working_tree(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            kind: TargetSourceKind::Disk,
        }
    }

    pub fn for_target(root: &Path, target: &ReviewTarget) -> Self {
        let ReviewTarget::Commit(rev) = target else {
            return Self::working_tree(root);
        };
        let kind = workspace_repository(root)
            .ok()
            .and_then(|(repo, prefix)| {
                let tree = repo
                    .revparse_single(rev)
                    .ok()?
                    .peel_to_commit()
                    .ok()?
                    .tree_id();
                Some(TargetSourceKind::Tree {
                    repo: std::sync::Mutex::new(repo),
                    tree,
                    prefix,
                })
            })
            .unwrap_or(TargetSourceKind::Unavailable);
        Self {
            root: root.to_path_buf(),
            kind,
        }
    }

    /// `true` when reads come from a commit tree rather than the working disk.
    pub fn is_commit(&self) -> bool {
        !matches!(self.kind, TargetSourceKind::Disk)
    }

    /// Text of the workspace-relative `rel_path` at the target (lossy UTF-8 for blobs).
    pub fn read_to_string(&self, rel_path: &str) -> Option<String> {
        match &self.kind {
            TargetSourceKind::Disk => fs::read_to_string(self.root.join(rel_path)).ok(),
            TargetSourceKind::Tree { repo, tree, prefix } => {
                let repo = repo.lock().unwrap_or_else(|e| e.into_inner());
                let tree = repo.find_tree(*tree).ok()?;
                let entry = tree
                    .get_path(Path::new(&tree_path(prefix, rel_path)))
                    .ok()?;
                let blob = repo.find_blob(entry.id()).ok()?;
                Some(String::from_utf8_lossy(blob.content()).into_owned())
            }
            TargetSourceKind::Unavailable => None,
        }
    }

    /// All workspace files in the commit tree (`None` for the working tree: callers enumerate
    /// the workspace as usual).
    pub fn list_files(&self) -> Option<Vec<WorkspacePath>> {
        match &self.kind {
            TargetSourceKind::Disk => None,
            TargetSourceKind::Unavailable => Some(Vec::new()),
            TargetSourceKind::Tree { repo, tree, prefix } => {
                let repo = repo.lock().unwrap_or_else(|e| e.into_inner());
                let Ok(tree) = repo.find_tree(*tree) else {
                    return Some(Vec::new());
                };
                let mut out = Vec::new();
                let _ = tree.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
                    if entry.kind() == Some(git2::ObjectType::Blob) {
                        if let Some(name) = entry.name() {
                            let full = PathBuf::from(format!("{dir}{name}"));
                            if let Some(rel) = relative_path(&full, prefix) {
                                out.push(rel);
                            }
                        }
                    }
                    git2::TreeWalkResult::Ok
                });
                Some(out)
            }
        }
    }
}

/// Repository tree path for a workspace-relative path. libgit2 splits tree paths on `/` only,
/// while `prefix` comes from a canonicalized Windows path (`\` separators).
fn tree_path(prefix: &Path, rel_path: &str) -> String {
    let prefix = prefix.to_string_lossy().replace('\\', "/");
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        rel_path.to_owned()
    } else {
        format!("{prefix}/{rel_path}")
    }
}

/// Reads an exact file blob from a Git revision's tree (never touches working disk).
pub fn read_blob_at_rev(
    repo: &Repository,
    rev: &str,
    repo_rel_path: &Path,
) -> Result<Option<Vec<u8>>> {
    let commit = repo
        .revparse_single(rev)
        .map_err(map_git_err)?
        .peel_to_commit()
        .map_err(map_git_err)?;
    let tree = commit.tree().map_err(map_git_err)?;
    let Ok(entry) = tree.get_path(repo_rel_path) else {
        return Ok(None);
    };
    let Ok(blob) = repo.find_blob(entry.id()) else {
        return Ok(None);
    };
    Ok(Some(blob.content().to_vec()))
}

/// Lists direct file entries and their contents inside a directory of a Git commit tree.
pub fn list_tree_dir_files(
    repo: &Repository,
    rev: &str,
    repo_rel_dir: &Path,
) -> Result<Vec<(String, Vec<u8>)>> {
    let commit = repo
        .revparse_single(rev)
        .map_err(map_git_err)?
        .peel_to_commit()
        .map_err(map_git_err)?;
    let root_tree = commit.tree().map_err(map_git_err)?;
    let subtree = if repo_rel_dir.as_os_str().is_empty() {
        root_tree
    } else {
        let Ok(entry) = root_tree.get_path(repo_rel_dir) else {
            return Ok(Vec::new());
        };
        let Ok(obj) = entry.to_object(repo) else {
            return Ok(Vec::new());
        };
        let Ok(tree) = obj.peel_to_tree() else {
            return Ok(Vec::new());
        };
        tree
    };

    let mut files = Vec::new();
    for entry in subtree.iter() {
        if entry.kind() != Some(git2::ObjectType::Blob) {
            continue;
        }
        let Some(name) = entry.name() else {
            continue;
        };
        if let Ok(blob) = repo.find_blob(entry.id()) {
            files.push((name.to_owned(), blob.content().to_vec()));
        }
    }
    Ok(files)
}

struct RawChangedFile {
    path: WorkspacePath,
    old_path: Option<WorkspacePath>,
    kind: ChangeKind,
    old_bytes: Option<Vec<u8>>,
    new_bytes: Option<Vec<u8>>,
}

/// Reads all changed files and computes exact line diffs for `range`.
///
/// Strictly filters paths through `Workspace::rules` (falling back to Rove's default
/// `files.exclude` + `rove.files.extraExclude` rules) and never consults `.gitignore`.
pub fn read_changes(
    root: &Path,
    range: &ReviewRange,
    workspace: Option<&dyn Workspace>,
    include_untracked: bool,
    cancel: &Cancellation,
) -> Result<GitChanges> {
    cancel.check()?;
    let (repo, prefix) = workspace_repository(root).map_err(map_git_err)?;
    let fallback_exclude = WorkspaceConfig::default().exclude;

    let base_rev = if range.base.as_str().trim().is_empty()
        || range.base.as_str().trim().eq_ignore_ascii_case("auto")
    {
        detect_base_commit(&repo, None)?
    } else {
        range.base.clone()
    };

    let base_commit = repo
        .revparse_single(base_rev.as_str())
        .map_err(map_git_err)?
        .peel_to_commit()
        .map_err(map_git_err)?;
    let base_tree = base_commit.tree().map_err(map_git_err)?;
    let resolved_base_oid = base_commit.id().to_string();

    let (resolved_target_key, raw_files) = match &range.target {
        ReviewTarget::Commit(target_rev) => {
            let target_commit = repo
                .revparse_single(target_rev)
                .map_err(map_git_err)?
                .peel_to_commit()
                .map_err(map_git_err)?;
            let target_tree = target_commit.tree().map_err(map_git_err)?;
            let target_key = format!("commit:{}", target_commit.id());
            let files = collect_tree_to_tree(
                &repo,
                &prefix,
                &base_tree,
                &target_tree,
                workspace,
                &fallback_exclude,
                cancel,
            )?;
            (target_key, files)
        }
        ReviewTarget::WorkingTree => {
            let files = collect_tree_to_workdir(
                root,
                &repo,
                &prefix,
                &base_tree,
                workspace,
                &fallback_exclude,
                include_untracked,
                cancel,
            )?;
            ("working-tree".to_owned(), files)
        }
    };

    cancel.check()?;
    let mut files: Vec<ChangedFile> = raw_files
        .into_par_iter()
        .map(|raw| build_changed_file(raw, cancel))
        .collect::<Result<Vec<_>>>()?;
    files.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));

    Ok(GitChanges {
        repo_prefix: prefix,
        resolved_base_oid,
        resolved_target_key,
        files,
    })
}

fn collect_tree_to_tree(
    repo: &Repository,
    prefix: &Path,
    base_tree: &Tree<'_>,
    target_tree: &Tree<'_>,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &RuleSet,
    cancel: &Cancellation,
) -> Result<Vec<RawChangedFile>> {
    let mut opts = DiffOptions::new();
    opts.include_ignored(false).include_untracked(false);
    let mut diff = repo
        .diff_tree_to_tree(Some(base_tree), Some(target_tree), Some(&mut opts))
        .map_err(map_git_err)?;
    let mut find_opts = DiffFindOptions::new();
    find_opts.renames(true);
    let _ = diff.find_similar(Some(&mut find_opts));

    let mut out = Vec::new();
    for delta in diff.deltas() {
        cancel.check()?;
        let Some((path, old_path, kind)) = extract_delta_paths(&delta, prefix) else {
            continue;
        };
        if is_path_excluded(&path, workspace, fallback_exclude) {
            continue;
        }
        let old_bytes = read_blob_by_oid(repo, delta.old_file().id());
        let new_bytes = if kind == ChangeKind::Deleted {
            None
        } else {
            read_blob_by_oid(repo, delta.new_file().id())
        };
        out.push(RawChangedFile {
            path,
            old_path,
            kind,
            old_bytes,
            new_bytes,
        });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn collect_tree_to_workdir(
    root: &Path,
    repo: &Repository,
    prefix: &Path,
    base_tree: &Tree<'_>,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &RuleSet,
    include_untracked: bool,
    cancel: &Cancellation,
) -> Result<Vec<RawChangedFile>> {
    // CRITICAL: Keep untracked & ignored disabled in libgit2 so `.gitignore` is NEVER consulted.
    let mut opts = DiffOptions::new();
    opts.include_untracked(false)
        .include_ignored(false)
        .recurse_untracked_dirs(false);
    let mut diff = repo
        .diff_tree_to_workdir_with_index(Some(base_tree), Some(&mut opts))
        .map_err(map_git_err)?;
    let mut find_opts = DiffFindOptions::new();
    find_opts.renames(true);
    let _ = diff.find_similar(Some(&mut find_opts));

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    for delta in diff.deltas() {
        cancel.check()?;
        let Some((path, old_path, kind)) = extract_delta_paths(&delta, prefix) else {
            continue;
        };
        if is_path_excluded(&path, workspace, fallback_exclude) {
            continue;
        }
        seen.insert(path.as_str().to_owned());
        let old_bytes = read_blob_by_oid(repo, delta.old_file().id());
        let new_bytes = if kind == ChangeKind::Deleted {
            None
        } else {
            let disk_path = root.join(path.as_str());
            fs::read(&disk_path)
                .ok()
                .or_else(|| read_blob_by_oid(repo, delta.new_file().id()))
        };
        out.push(RawChangedFile {
            path,
            old_path,
            kind,
            old_bytes,
            new_bytes,
        });
    }

    if include_untracked {
        collect_untracked_without_gitignore(
            root,
            prefix,
            base_tree,
            workspace,
            fallback_exclude,
            &mut seen,
            &mut out,
            cancel,
        )?;
    }

    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn collect_untracked_without_gitignore(
    root: &Path,
    prefix: &Path,
    base_tree: &Tree<'_>,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &RuleSet,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<RawChangedFile>,
    cancel: &Cancellation,
) -> Result<()> {
    // Prefer an already-scanned workspace snapshot if it has files (zero extra disk walk).
    if let Some(ws) = workspace {
        if let Ok(entries) = ws.files(0..usize::MAX) {
            if entries.complete && !entries.items.is_empty() {
                for entry in entries.items.iter() {
                    cancel.check()?;
                    if seen.contains(entry.path.as_str())
                        || is_path_excluded(&entry.path, workspace, fallback_exclude)
                    {
                        continue;
                    }
                    let repo_rel = prefix.join(entry.path.as_str());
                    if base_tree.get_path(&repo_rel).is_ok() {
                        continue;
                    }
                    let disk_path = root.join(entry.path.as_str());
                    if let Ok(bytes) = fs::read(&disk_path) {
                        seen.insert(entry.path.as_str().to_owned());
                        out.push(RawChangedFile {
                            path: entry.path.clone(),
                            old_path: None,
                            kind: ChangeKind::Added,
                            old_bytes: None,
                            new_bytes: Some(bytes),
                        });
                    }
                }
                return Ok(());
            }
        }
    }

    // Fallback walk: strictly prunes via `Workspace::rules` / `files.exclude` + `rove.files.extraExclude`,
    // NEVER consulting `.gitignore`.
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        cancel.check()?;
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            cancel.check()?;
            let entry_path = entry.path();
            let Ok(rel) = entry_path.strip_prefix(root) else {
                continue;
            };
            let Some(rel_str) = rel.to_str() else {
                continue;
            };
            let normalized = rel_str.replace('\\', "/");
            let Ok(ws_path) = WorkspacePath::new(&normalized) else {
                continue;
            };
            if is_path_excluded(&ws_path, workspace, fallback_exclude) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry_path);
            } else if ft.is_file() {
                if seen.contains(ws_path.as_str()) {
                    continue;
                }
                let repo_rel = prefix.join(ws_path.as_str());
                if base_tree.get_path(&repo_rel).is_ok() {
                    continue;
                }
                if let Ok(bytes) = fs::read(&entry_path) {
                    seen.insert(ws_path.as_str().to_owned());
                    out.push(RawChangedFile {
                        path: ws_path,
                        old_path: None,
                        kind: ChangeKind::Added,
                        old_bytes: None,
                        new_bytes: Some(bytes),
                    });
                }
            }
        }
    }
    Ok(())
}

fn extract_delta_paths(
    delta: &git2::DiffDelta<'_>,
    prefix: &Path,
) -> Option<(WorkspacePath, Option<WorkspacePath>, ChangeKind)> {
    match delta.status() {
        Delta::Added => {
            let path = delta
                .new_file()
                .path()
                .and_then(|p| relative_path(p, prefix))?;
            Some((path, None, ChangeKind::Added))
        }
        Delta::Deleted => {
            let path = delta
                .old_file()
                .path()
                .and_then(|p| relative_path(p, prefix))?;
            Some((path, None, ChangeKind::Deleted))
        }
        Delta::Renamed => {
            let new_path = delta
                .new_file()
                .path()
                .and_then(|p| relative_path(p, prefix))?;
            let old_path = delta
                .old_file()
                .path()
                .and_then(|p| relative_path(p, prefix));
            Some((new_path, old_path, ChangeKind::Renamed))
        }
        Delta::Modified | Delta::Typechange | Delta::Copied | Delta::Conflicted => {
            let path = delta
                .new_file()
                .path()
                .and_then(|p| relative_path(p, prefix))?;
            Some((path, None, ChangeKind::Modified))
        }
        _ => None,
    }
}

fn read_blob_by_oid(repo: &Repository, oid: Oid) -> Option<Vec<u8>> {
    if oid.is_zero() {
        return None;
    }
    repo.find_blob(oid).ok().map(|b| b.content().to_vec())
}

pub(crate) fn is_path_excluded(
    path: &WorkspacePath,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &RuleSet,
) -> bool {
    if let Some(ws) = workspace {
        if let Ok(rules) = ws.rules(path) {
            return rules.excluded;
        }
    }
    fallback_exclude.is_excluded(path.as_str())
}

fn build_changed_file(raw: RawChangedFile, cancel: &Cancellation) -> Result<ChangedFile> {
    cancel.check()?;
    let old_slice = raw
        .old_bytes
        .as_deref()
        .map(strip_utf8_bom)
        .unwrap_or_default();
    let new_slice = raw
        .new_bytes
        .as_deref()
        .map(strip_utf8_bom)
        .unwrap_or_default();

    let comparison = compare(old_slice, new_slice, cancel)?;
    match comparison {
        Comparison::Binary => {
            let lang = detect_language(raw.path.as_str(), None);
            Ok(ChangedFile {
                path: raw.path,
                old_path: raw.old_path,
                kind: raw.kind,
                language: Arc::from(lang),
                is_binary: true,
                old_text: None,
                new_text: None,
                hunks: Arc::from([]),
                added_lines: 0,
                deleted_lines: 0,
                coarse_diff: false,
            })
        }
        Comparison::TooLarge => {
            let lang = detect_language(raw.path.as_str(), None);
            Ok(ChangedFile {
                path: raw.path,
                old_path: raw.old_path,
                kind: raw.kind,
                language: Arc::from(lang),
                is_binary: false,
                old_text: None,
                new_text: None,
                hunks: Arc::from([]),
                added_lines: 0,
                deleted_lines: 0,
                coarse_diff: true,
            })
        }
        Comparison::Text(diff) => {
            let old_str = std::str::from_utf8(old_slice).unwrap_or_default();
            let new_str = std::str::from_utf8(new_slice).unwrap_or_default();
            let sample = if !new_str.is_empty() {
                new_str
            } else {
                old_str
            };
            let lang = detect_language(raw.path.as_str(), Some(sample));

            let mut hunks = Vec::with_capacity(diff.changes.len());
            let mut added_lines = 0u32;
            let mut deleted_lines = 0u32;
            for change in &diff.changes {
                let old_lines =
                    LineSpan::new(change.left.lines.start as u32, change.left.lines.end as u32);
                let new_lines = LineSpan::new(
                    change.right.lines.start as u32,
                    change.right.lines.end as u32,
                );
                let del = old_lines.len();
                let add = new_lines.len();
                deleted_lines = deleted_lines.saturating_add(del);
                added_lines = added_lines.saturating_add(add);
                let old_text = old_str
                    .get(change.left.bytes.clone())
                    .unwrap_or_default()
                    .to_owned();
                let new_text = new_str
                    .get(change.right.bytes.clone())
                    .unwrap_or_default()
                    .to_owned();
                hunks.push(DiffHunk {
                    old_lines,
                    new_lines,
                    added_lines: add,
                    deleted_lines: del,
                    old_text,
                    new_text,
                });
            }

            Ok(ChangedFile {
                path: raw.path,
                old_path: raw.old_path,
                kind: raw.kind,
                language: Arc::from(lang),
                is_binary: false,
                old_text: raw.old_bytes.as_ref().map(|_| Arc::from(old_str)),
                new_text: raw.new_bytes.as_ref().map(|_| Arc::from(new_str)),
                hunks: hunks.into(),
                added_lines,
                deleted_lines,
                coarse_diff: diff.coarse,
            })
        }
    }
}

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

fn map_git_err(err: git2::Error) -> Error {
    match err.code() {
        git2::ErrorCode::NotFound => Error::NotFound,
        git2::ErrorCode::InvalidSpec => Error::InvalidInput,
        _ => io_other(err.message().to_owned()),
    }
}
