//! Read-only Git helpers shared by Explorer worktree status and CodeView diff gutter.
use git2::Repository;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Added,
    Modified,
    Deleted,
}

impl Change {
    pub(super) fn badge(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
        }
    }
}

pub(crate) fn workspace_repository(root: &Path) -> Result<(Repository, PathBuf), git2::Error> {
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

pub(super) fn relative_path(path: &Path, prefix: &Path) -> Option<String> {
    let path = path.strip_prefix(prefix).ok()?.to_str()?;
    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
    rove_base::WorkspacePath::new(&path).ok().map(|_| path)
}
