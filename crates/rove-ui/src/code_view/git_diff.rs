//! Read-only staged and unstaged line changes, projected onto the visible text snapshot.
use super::{
    minimap::{Marker, MarkerKind},
    CodeView,
};
use crate::explorer::{workspace_repository, FileStamp};
use gpui::{Context, Task};
use rove_base::{ByteOffset, ByteRange, WorkspacePath};
use rove_buffer::{LoadOptions, SizeClass, TextSource};
use rove_theme::Color;
use std::{
    fs::File,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const SOURCE: &str = "git-worktree";
const KINDS: [MarkerKind; 3] = [
    MarkerKind::GitAdded,
    MarkerKind::GitModified,
    MarkerKind::GitDeleted,
];

type Snapshot = Arc<dyn TextSource>;
type Target = (PathBuf, WorkspacePath);
type Ranges = [Vec<Range<u64>>; 3];

#[derive(Default)]
pub(super) struct State {
    path: Option<Target>,
    text: Arc<Mutex<Option<Snapshot>>>,
    marks: Option<Ranges>,
    task: Option<Task<()>>,
}

impl CodeView {
    pub(crate) fn git_diff_path_matches(
        &self,
        root: &Path,
        resource: Option<&rove_base::Resource>,
    ) -> bool {
        match resource {
            Some(rove_base::Resource::Workspace(relative)) => self
                .git_diff
                .path
                .as_ref()
                .is_some_and(|(current_root, current_path)| {
                    current_root == root && current_path == relative
                }),
            _ => self.git_diff.path.is_none(),
        }
    }

    pub(crate) fn set_git_diff_path(&mut self, path: Option<Target>, cx: &mut Context<Self>) {
        if self.git_diff.path == path {
            return;
        }
        self.git_diff.task = None;
        self.git_diff.path = path.clone();
        self.git_diff.text = Arc::default();
        self.update_git_diff_text(cx);
        let Some((root, relative)) = path else { return };
        let text = self.git_diff.text.clone();
        let settings = self.services.settings.clone();
        let executor = cx.background_executor().clone();
        let timer = executor.clone();
        let (send, receive) = async_channel::bounded(1);
        let task = executor.spawn(async move {
            let Ok((repo, prefix)) = workspace_repository(&root) else {
                return;
            };
            let path = prefix.join(relative.as_str());
            let disk = root.join(relative.as_str());
            let language = rove_syntax::highlight::language_for_path(&disk, None);
            let options = LoadOptions::new(&language, &*settings);
            let mut previous_input = None;
            let mut previous_shown = None;
            let mut disk_diff = None;
            loop {
                let shown = text.lock().unwrap().clone();
                if let Some(shown) = shown {
                    let head = repo.head().ok().and_then(|head| head.target());
                    let index = repo.index().ok().and_then(|mut index| {
                        index.read(false).ok()?;
                        index.get_path(&path, 0).map(|entry| entry.id)
                    });
                    let stamp = FileStamp::read(&disk).ok();
                    let input = (head, index, stamp);
                    let changed = previous_input != Some(input);
                    if changed {
                        disk_diff = read_disk_diff(&repo, &path, &disk, head, index, &options);
                        previous_input = Some(input);
                    }
                    if changed
                        || previous_shown
                            .as_ref()
                            .is_none_or(|old| !Arc::ptr_eq(old, &shown))
                    {
                        let marks = disk_diff
                            .as_ref()
                            .and_then(|diff| diff.for_text(&*shown))
                            .unwrap_or_default();
                        previous_shown = Some(shown.clone());
                        if send.send((shown, marks)).await.is_err() {
                            break;
                        }
                    }
                } else {
                    previous_shown = None;
                    previous_input = None;
                    disk_diff = None;
                }
                timer.timer(Duration::from_secs(1)).await;
            }
        });
        self.git_diff.task = Some(cx.spawn(async move |this, cx| {
            let _task = task;
            while let Ok((text, marks)) = receive.recv().await {
                if this
                    .update(cx, |view, cx| {
                        if view
                            .git_diff
                            .text
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &text))
                        {
                            view.apply_git_marks(marks, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn update_git_diff_text(&mut self, cx: &mut Context<Self>) {
        let text = (self.git_diff.path.is_some() && self.effective_level() == SizeClass::Normal)
            .then(|| self.text().cloned())
            .flatten()
            .filter(|text| {
                text.lines().complete && text.byte_len() < rove_buffer::size::LARGE_FILE_BYTES
            });
        let unchanged = {
            let mut displayed = self.git_diff.text.lock().unwrap();
            let unchanged = displayed
                .as_ref()
                .zip(text.as_ref())
                .is_some_and(|(old, current)| Arc::ptr_eq(old, current));
            *displayed = text;
            unchanged
        };
        if unchanged {
            // A reload can clear the minimap while retaining the same text Arc.
            if let Some(marks) = self.git_diff.marks.take() {
                self.apply_git_marks(marks, cx);
            }
        } else {
            self.apply_git_marks(Default::default(), cx);
        }
    }

    fn apply_git_marks(&mut self, marks: Ranges, cx: &mut Context<Self>) {
        let marks = marks.iter().any(|group| !group.is_empty()).then_some(marks);
        if self.git_diff.marks == marks {
            return;
        }
        let markers = marks
            .as_ref()
            .into_iter()
            .flat_map(|marks| {
                KINDS.into_iter().zip(marks).flat_map(|(kind, ranges)| {
                    ranges
                        .iter()
                        .cloned()
                        .map(move |lines| Marker { lines, kind })
                })
            })
            .collect();
        self.git_diff.marks = marks;
        self.set_minimap_markers(SOURCE, markers, cx);
    }

    pub(super) fn git_gutter_colors(&self) -> Option<[(MarkerKind, Option<Color>); 3]> {
        self.git_diff.marks.as_ref()?;
        Some(KINDS.map(|kind| {
            (
                kind,
                kind.git_gutter().and_then(|key| self.minimap_color(key)),
            )
        }))
    }

    pub(super) fn git_line_index(&self, line: u64) -> Option<usize> {
        self.git_diff
            .marks
            .as_ref()?
            .iter()
            .enumerate()
            .rev()
            .find_map(|(kind, ranges)| {
                let index = ranges.partition_point(|range| range.end <= line);
                ranges
                    .get(index)
                    .is_some_and(|range| range.contains(&line))
                    .then_some(kind)
            })
    }

    #[cfg(test)]
    pub(crate) fn git_line_kind(&self, line: u64) -> Option<MarkerKind> {
        self.git_line_index(line).map(|index| KINDS[index])
    }
}

struct DiskDiff {
    working: Vec<u8>,
    marks: Ranges,
}

fn head_blob_id(
    repo: &git2::Repository,
    path: &Path,
    head: Option<git2::Oid>,
) -> Option<git2::Oid> {
    head.and_then(|id| repo.find_commit(id).ok())
        .and_then(|commit| commit.tree().ok())
        .and_then(|tree| tree.get_path(path).ok())
        .filter(|entry| entry.kind() == Some(git2::ObjectType::Blob))
        .map(|entry| entry.id())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HeadError {
    Outside,
    NoHead,
    Untracked,
    Missing,
    Large,
    Binary,
    Read,
}

/// Read one tracked blob directly from HEAD. No status walk, checkout or filters.
pub(crate) fn read_head(root: &Path, disk: &Path, limit: usize) -> Result<Vec<u8>, HeadError> {
    use HeadError::*;
    let relative = disk.strip_prefix(root).map_err(|_| Outside)?;
    let rel = WorkspacePath::new(&relative.to_str().ok_or(Outside)?.replace('\\', "/"))
        .map_err(|_| Outside)?;
    if relative
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(".gitignore"))
    {
        return Err(Outside);
    }
    let (repo, prefix) = workspace_repository(root).map_err(|_| Outside)?;
    let path = prefix.join(rel.as_str());
    let head = repo
        .head()
        .map_err(|e| {
            if e.code() == git2::ErrorCode::UnbornBranch {
                NoHead
            } else {
                Read
            }
        })?
        .target()
        .ok_or(NoHead)?;
    if repo.index().map_err(|_| Read)?.get_path(&path, 0).is_none() {
        return Err(Untracked);
    }
    let id = head_blob_id(&repo, &path, Some(head)).ok_or(Missing)?;
    let (size, kind) = repo
        .odb()
        .and_then(|odb| odb.read_header(id))
        .map_err(|_| Read)?;
    if kind != git2::ObjectType::Blob {
        return Err(Missing);
    }
    if size > limit {
        return Err(Large);
    }
    let blob = repo.find_blob(id).map_err(|_| Read)?;
    if blob.is_binary() {
        return Err(Binary);
    }
    Ok(blob.content().to_vec())
}

fn read_disk_diff(
    repo: &git2::Repository,
    path: &Path,
    disk: &Path,
    head: Option<git2::Oid>,
    index: Option<git2::Oid>,
    options: &LoadOptions<'_>,
) -> Option<DiskDiff> {
    let head = head_blob_id(repo, path, head);
    // The same file size class as the editor bounds the read if the file grows on disk.
    let limit = rove_buffer::size::LARGE_FILE_BYTES;
    let file = File::open(disk).ok()?;
    if file.metadata().ok()?.len() >= limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 >= limit {
        return None;
    }
    let working = decode(&bytes, options)?;
    let odb = repo.odb().ok()?;
    let load = |id: Option<git2::Oid>| {
        if let Some(id) = id {
            let (size, kind) = odb.read_header(id).ok()?;
            if size as u64 >= limit || kind != git2::ObjectType::Blob {
                return None;
            }
            decode(repo.find_blob(id).ok()?.content(), options)
        } else {
            Some(Vec::new())
        }
    };
    let staged_text = load(index)?;
    let unstaged = edits(&staged_text, &working)?;
    let mut marks = ranges(&unstaged);
    if head != index {
        let mut staged = ranges(&edits(&load(head)?, &staged_text)?);
        project(&mut staged, &unstaged);
        for (result, range) in marks.iter_mut().zip(staged) {
            result.extend(range);
        }
    }
    marks
        .iter()
        .any(|group| !group.is_empty())
        .then_some(DiskDiff { working, marks })
}

impl DiskDiff {
    fn for_text(&self, shown: &dyn TextSource) -> Option<Ranges> {
        let mut marks = self.marks.clone();
        if marks.iter().all(Vec::is_empty) {
            return Some(marks);
        }
        let visible = snapshot_bytes(shown)?;
        project(&mut marks, &edits(&self.working, &visible)?);
        let last = shown.lines().known.saturating_sub(1);
        for group in &mut marks {
            for range in group.iter_mut() {
                range.start = range.start.min(last);
                range.end = range.end.min(last + 1);
            }
            group.sort_by_key(|range| range.start);
            let mut merged: Vec<Range<u64>> = Vec::new();
            for range in group.drain(..) {
                if let Some(previous) = merged.last_mut().filter(|r| range.start <= r.end) {
                    previous.end = previous.end.max(range.end);
                } else {
                    merged.push(range);
                }
            }
            *group = merged;
        }
        Some(marks)
    }
}

fn decode(bytes: &[u8], options: &LoadOptions<'_>) -> Option<Vec<u8>> {
    let utf8 = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if !utf8.contains(&0) {
        if let Ok(text) = std::str::from_utf8(utf8) {
            return Some(normalize_newlines(text));
        }
    }
    let text = rove_buffer::open_bytes(bytes, options).ok()?.text;
    snapshot_bytes(&*text)
}

fn snapshot_bytes(text: &dyn TextSource) -> Option<Vec<u8>> {
    let mut bytes = String::new();
    let range = ByteRange::new(ByteOffset(0), ByteOffset(text.byte_len())).ok()?;
    text.visit_chunks(range, &mut |chunk| bytes.push_str(chunk))
        .ok()?;
    Some(normalize_newlines(&bytes))
}

fn normalize_newlines(text: &str) -> Vec<u8> {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into_bytes()
    } else {
        text.as_bytes().to_vec()
    }
}

struct Edit {
    old: Range<u64>,
    new: Range<u64>,
}

fn edits(old: &[u8], new: &[u8]) -> Option<Vec<Edit>> {
    if old == new {
        return Some(Vec::new());
    }
    let mut options = git2::DiffOptions::new();
    options.context_lines(0).interhunk_lines(0);
    let patch = git2::Patch::from_buffers(old, None, new, None, Some(&mut options)).ok()?;
    let to_range = |start: u32, count: u32| {
        let offset = if count == 0 {
            start
        } else {
            start.saturating_sub(1)
        };
        u64::from(offset)..u64::from(offset) + u64::from(count)
    };
    (0..patch.num_hunks())
        .map(|n| {
            let (hunk, _) = patch.hunk(n).ok()?;
            Some(Edit {
                old: to_range(hunk.old_start(), hunk.old_lines()),
                new: to_range(hunk.new_start(), hunk.new_lines()),
            })
        })
        .collect()
}

fn ranges(edits: &[Edit]) -> Ranges {
    let mut result: Ranges = Default::default();
    for edit in edits {
        let old = edit.old.end - edit.old.start;
        let new = edit.new.end - edit.new.start;
        let overlap = old.min(new);
        if overlap != 0 {
            result[1].push(edit.new.start..edit.new.start + overlap);
        }
        if new > overlap {
            result[0].push(edit.new.start + overlap..edit.new.end);
        }
        if old > overlap {
            result[2].push(edit.new.end..edit.new.end + 1);
        }
    }
    result
}

fn project(marks: &mut Ranges, edits: &[Edit]) {
    if edits.is_empty() {
        return;
    }
    let position = |line: u64| {
        let next = edits.partition_point(|edit| edit.old.end <= line);
        if let Some(edit) = edits.get(next).filter(|edit| edit.old.contains(&line)) {
            return (edit.new.start + line - edit.old.start)
                .min(edit.new.end.saturating_sub(1).max(edit.new.start));
        }
        next.checked_sub(1)
            .map_or(line, |i| edits[i].new.end + line - edits[i].old.end)
    };
    for group in marks {
        for range in std::mem::take(group) {
            let mut start = range.start;
            let first_edit = edits.partition_point(|edit| edit.old.end <= start);
            // Project each span between edit boundaries so new lines inserted
            // inside a marked range do not inherit the older mark.
            for boundary in edits[first_edit..]
                .iter()
                .flat_map(|edit| [edit.old.start, edit.old.end])
                .take_while(|&boundary| boundary < range.end)
            {
                if boundary > start {
                    group.push(position(start)..position(boundary - 1) + 1);
                    start = boundary;
                }
            }
            group.push(position(start)..position(range.end - 1) + 1);
        }
    }
}
