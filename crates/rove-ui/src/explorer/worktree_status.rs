//! Read-only status for the files the Rove workspace exposes.
use super::branch_history::{relative_path, workspace_repository, Change};
use git2::{AttrCheckFlags, AttrValue, Delta, ErrorCode, IndexEntry, ObjectType, Oid, Repository};
use rove_base::{Version, WorkspacePath};
use rove_workspace::{fold_key, Workspace};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default, PartialEq, Eq)]
pub(super) struct Statuses {
    pub files: BTreeMap<String, (WorkspacePath, Status)>,
}

impl Statuses {
    fn insert(&mut self, path: WorkspacePath, status: Status) {
        self.files.insert(fold_key(path.as_str()), (path, status));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Status {
    pub staged: Option<Change>,
    pub modified: bool,
    pub deleted: bool,
}

impl Status {
    pub fn badge(self) -> &'static str {
        if self.deleted {
            return "D";
        }
        match (self.staged, self.modified) {
            (None, false) => "U",
            (None, true) => "M",
            (Some(change), _) => change.badge(),
        }
    }

    pub fn message_key(self) -> &'static str {
        match (self.staged, self.modified) {
            (None, false) => "explorer.git.untracked",
            (None, true) => "explorer.git.modified",
            (Some(_), false) => "explorer.git.staged",
            (Some(_), true) => "explorer.git.stagedAndModified",
        }
    }

    pub fn color_key(self) -> &'static str {
        if self.deleted {
            return "list.errorForeground";
        }
        match (self.staged, self.modified) {
            (Some(Change::Deleted), _) => "list.errorForeground",
            (Some(Change::Modified), _) | (None, true) => "list.warningForeground",
            _ => "list.highlightForeground",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: SystemTime,
    size: u64,
}

impl FileStamp {
    pub(crate) fn read(path: &Path) -> std::io::Result<Self> {
        let metadata = fs::metadata(path)?;
        Ok(Self {
            modified: metadata.modified()?,
            size: metadata.len(),
        })
    }

    fn matches_index(self, entry: &IndexEntry) -> bool {
        self.size == u64::from(entry.file_size)
            && self.modified.duration_since(UNIX_EPOCH).is_ok_and(|mtime| {
                mtime.as_secs() == u64::from(entry.mtime.seconds() as u32)
                    && mtime.subsec_nanos() == entry.mtime.nanoseconds()
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Input {
    revision: Version,
    head: Option<Oid>,
    index: Option<FileStamp>,
}

pub(super) struct Reader {
    repo: Repository,
    root: PathBuf,
    prefix: PathBuf,
    previous: Option<Input>,
    checked: HashMap<String, (FileStamp, Oid, bool)>,
}

impl Reader {
    pub fn open(root: PathBuf) -> Result<Self, git2::Error> {
        let (repo, prefix) = workspace_repository(&root)?;
        Ok(Self {
            repo,
            root,
            prefix,
            previous: None,
            checked: HashMap::new(),
        })
    }

    pub fn refresh(&mut self, workspace: &dyn Workspace) -> Result<Option<Statuses>, git2::Error> {
        let revision = workspace.revision();
        let head = match self.repo.head() {
            Ok(head) => Some(head.peel_to_commit()?.id()),
            Err(err) if matches!(err.code(), ErrorCode::UnbornBranch | ErrorCode::NotFound) => None,
            Err(err) => return Err(err),
        };
        let mut index = self.repo.index()?;
        let input = Input {
            revision,
            head,
            index: index.path().and_then(|path| FileStamp::read(path).ok()),
        };
        if self.previous == Some(input) {
            return Ok(None);
        }
        index.read(true)?;
        let tree = head
            .map(|id| self.repo.find_commit(id)?.tree())
            .transpose()?;
        let mut staged = BTreeMap::new();
        for delta in self
            .repo
            .diff_tree_to_index(tree.as_ref(), Some(&index), None)?
            .deltas()
        {
            let (file, change) = match delta.status() {
                Delta::Added => (delta.new_file(), Change::Added),
                Delta::Deleted => (delta.old_file(), Change::Deleted),
                Delta::Modified | Delta::Typechange | Delta::Conflicted => {
                    (delta.new_file(), Change::Modified)
                }
                _ => continue,
            };
            if let Some(path) = file
                .path()
                .and_then(|path| relative_path(path, &self.prefix))
            {
                staged.insert(fold_key(&path), (path, change));
            }
        }

        // Use the workspace's file snapshot for untracked entries. libgit2 workdir status
        // would walk the filesystem and consult Git's ignore rules.
        let files = workspace
            .files(0..usize::MAX)
            .map_err(|_| git2::Error::from_str("cannot get workspace files"))?;
        let mut statuses = Statuses::default();
        let mut visible = std::collections::BTreeSet::new();
        let mut checked = HashMap::new();
        let mut retry = false;
        let config = self.repo.config()?;
        let autocrlf = config.get_bool("core.autocrlf").unwrap_or(false)
            || config
                .get_string("core.autocrlf")
                .is_ok_and(|v| v == "input");
        for file in files.items.iter() {
            let name = file.path.as_str();
            let key = fold_key(name);
            let path = self.prefix.join(name);
            visible.insert(key.clone());
            let staged = staged.get(&key).map(|(_, change)| *change);
            let Some(entry) = index.get_path(&path, 0) else {
                statuses.insert(
                    file.path.clone(),
                    Status {
                        staged,
                        modified: false,
                        deleted: false,
                    },
                );
                continue;
            };
            // Gitlinks and symlinks have their own index representation.
            if !matches!(entry.mode, 0o100644 | 0o100755) {
                if staged.is_some() {
                    statuses.insert(
                        file.path.clone(),
                        Status {
                            staged,
                            modified: false,
                            deleted: false,
                        },
                    );
                }
                continue;
            }
            let absolute = self.root.join(name);
            let modified = match FileStamp::read(&absolute) {
                Ok(stamp)
                    if stamp.matches_index(&entry)
                        && input
                            .index
                            .is_none_or(|index| index.modified > stamp.modified) =>
                {
                    false
                }
                Ok(stamp) => {
                    let modified = self
                        .checked
                        .get(&key)
                        .filter(|&&(previous, blob, _)| previous == stamp && blob == entry.id)
                        .map(|&(_, _, modified)| modified)
                        .or_else(|| self.modified(&absolute, &path, &entry, autocrlf).ok());
                    if let Some(modified) = modified {
                        checked.insert(key.clone(), (stamp, entry.id, modified));
                    } else {
                        retry = true;
                    }
                    modified.unwrap_or(false)
                }
                Err(err) => {
                    retry |= err.kind() != std::io::ErrorKind::NotFound;
                    false
                }
            };
            if staged.is_some() || modified {
                statuses.insert(
                    file.path.clone(),
                    Status {
                        staged,
                        modified,
                        deleted: false,
                    },
                );
            }
        }
        for (key, (name, change)) in &staged {
            if !visible.contains(key) && *change == Change::Deleted {
                if let Ok(path) = WorkspacePath::new(name) {
                    statuses.insert(
                        path,
                        Status {
                            staged: Some(*change),
                            modified: false,
                            deleted: true,
                        },
                    );
                }
            }
        }
        if files.complete {
            for entry in index.iter() {
                let Some(name) = std::str::from_utf8(&entry.path)
                    .ok()
                    .and_then(|name| relative_path(Path::new(name), &self.prefix))
                else {
                    continue;
                };
                let key = fold_key(&name);
                if visible.contains(&key) || statuses.files.contains_key(&key) {
                    continue;
                }
                let Ok(path) = WorkspacePath::new(&name) else {
                    continue;
                };
                if workspace.rules(&path).is_ok_and(|rules| rules.excluded) {
                    continue;
                }
                if fs::symlink_metadata(self.root.join(&name))
                    .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
                {
                    statuses.insert(
                        path,
                        Status {
                            staged: staged.get(&key).map(|(_, change)| *change),
                            modified: true,
                            deleted: true,
                        },
                    );
                }
            }
        }
        self.checked = checked;
        // Initial scanning and file changes both advance the snapshot revision.
        if !retry && workspace.revision() == revision {
            self.previous = Some(input);
        }
        Ok(Some(statuses))
    }

    fn modified(
        &self,
        absolute: &Path,
        relative: &Path,
        entry: &IndexEntry,
        autocrlf: bool,
    ) -> Result<bool, git2::Error> {
        if Oid::hash_file(ObjectType::Blob, absolute)? == entry.id {
            return Ok(false);
        }
        let flags = AttrCheckFlags::FILE_THEN_INDEX;
        let text = AttrValue::from_string(self.repo.get_attr(relative, "text", flags)?);
        let eol = self.repo.get_attr(relative, "eol", flags)?;
        let normalize = match text {
            AttrValue::False => false,
            AttrValue::True | AttrValue::String("auto") => true,
            _ => autocrlf || matches!(eol, Some("lf" | "crlf")),
        };
        if !normalize {
            return Ok(true);
        }
        normalized_matches(absolute, entry.id, text == AttrValue::True)
            .map(|matches| !matches)
            .map_err(|err| git2::Error::from_str(&err.to_string()))
    }
}

fn normalized_matches(path: &Path, expected: Oid, force_text: bool) -> io::Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut size = 0u64;
    let mut binary = false;
    visit_normalized(&mut file, |bytes| {
        size += bytes.len() as u64;
        binary |= bytes.contains(&0);
    })?;
    if (binary && !force_text) || size == file.metadata()?.len() {
        return Ok(false);
    }

    // Git includes the blob length in the hash. Count first and hash in a second
    // pass to keep memory bounded regardless of the file or line size.
    file.rewind()?;
    let mut hash = sha1_smol::Sha1::new();
    hash.update(format!("blob {size}\0").as_bytes());
    visit_normalized(&mut file, |bytes| hash.update(bytes))?;
    Ok(expected.as_bytes() == hash.digest().bytes())
}

fn visit_normalized(file: &mut fs::File, mut visit: impl FnMut(&[u8])) -> io::Result<()> {
    const CHUNK: usize = 32 * 1024;
    let mut input = [0; CHUNK];
    let mut output = [0; CHUNK + 1];
    let mut pending_cr = false;
    loop {
        let n = file.read(&mut input)?;
        if n == 0 {
            break;
        }
        let mut end = 0;
        for &byte in &input[..n] {
            if pending_cr && byte != b'\n' {
                output[end] = b'\r';
                end += 1;
            }
            pending_cr = byte == b'\r';
            if !pending_cr {
                output[end] = byte;
                end += 1;
            }
        }
        visit(&output[..end]);
    }
    if pending_cr {
        visit(b"\r");
    }
    Ok(())
}
