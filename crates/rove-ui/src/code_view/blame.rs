//! Read-only line attribution against the editor snapshot.
use git2::{BlameOptions, Oid, Repository, Time};
use gpui::{div, prelude::*, px, AnyView, App, Context, Hsla, SharedString, Task, Window};
use rove_base::{ByteOffset, Span};
use rove_buffer::TextSource;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MAX_BYTES: u64 = 512 * 1024;
const MAX_LINES: u64 = 10_000;

#[derive(Debug)]
pub(crate) struct LineCommit {
    id: Oid,
    author: SharedString,
    email: SharedString,
    date: SharedString,
    message: SharedString,
    pub(super) label: SharedString,
}

type Attributions = Vec<Option<Arc<LineCommit>>>;

#[derive(Default)]
pub(super) struct LineBlame {
    pub(super) path: Option<PathBuf>,
    request: Option<Request>,
    window_active: bool,
}

struct Request {
    text: Arc<dyn TextSource>,
    result: Option<Attributions>,
    _task: Task<()>,
}

impl LineBlame {
    pub(super) fn reset(&mut self) {
        self.request = None;
    }

    pub(super) fn update(
        code: &mut super::CodeView,
        window_active: bool,
        cx: &mut Context<super::CodeView>,
    ) {
        // Refresh HEAD when the user returns after working in another application.
        if window_active && !code.blame.window_active {
            code.blame.reset();
        }
        code.blame.window_active = window_active;
        let Some(text) = code.text.as_ref() else {
            return;
        };
        if code
            .blame
            .request
            .as_ref()
            .is_some_and(|request| Arc::ptr_eq(&request.text, text))
        {
            return;
        }
        code.blame.reset();
        let Some(path) = code.blame.path.as_ref() else {
            return;
        };
        let lines = text.lines();
        if !lines.complete || lines.known > MAX_LINES || text.byte_len() > MAX_BYTES {
            return;
        }
        let text = Arc::clone(text);
        let path = path.clone();
        let snapshot = text.clone();
        let request_text = text.clone();
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            // Give bursts of typing time to finish before doing Git or filesystem work.
            executor.timer(Duration::from_millis(250)).await;
            let result = executor.spawn(async move { load(&path, &*snapshot) }).await;
            let _ = this.update(cx, |code, cx| {
                if let Some(request) = code
                    .blame
                    .request
                    .as_mut()
                    .filter(|request| Arc::ptr_eq(&request.text, &request_text))
                {
                    request.result = result;
                    cx.notify();
                }
            });
        });
        code.blame.request = Some(Request {
            text,
            result: None,
            _task: task,
        });
    }

    pub(super) fn commit(&self, text: &Arc<dyn TextSource>, line: u64) -> Option<&Arc<LineCommit>> {
        let request = self.request.as_ref()?;
        if !Arc::ptr_eq(&request.text, text) {
            return None;
        }
        request
            .result
            .as_ref()?
            .get(usize::try_from(line).ok()?)?
            .as_ref()
    }
}

fn load(path: &Path, text: &dyn TextSource) -> Option<Attributions> {
    let repo = Repository::discover(path.parent()?).ok()?;
    let path = path.canonicalize().ok()?;
    let root = repo.workdir()?.canonicalize().ok()?;
    let relative = path.strip_prefix(root).ok()?;
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let entry = head.tree().ok()?.get_path(relative).ok()?;
    let blob = repo.find_blob(entry.id()).ok()?;
    if blob.size() as u64 > MAX_BYTES || blob.is_binary() {
        return None;
    }
    let committed = std::str::from_utf8(blob.content()).ok()?;
    let mut edited = String::with_capacity(text.byte_len().try_into().ok()?);
    let range = Span::new(ByteOffset(0), ByteOffset(text.byte_len())).ok()?;
    text.visit_chunks(range, &mut |chunk| edited.push_str(chunk))
        .ok()?;
    if committed.is_empty() || edited.is_empty() || edited.contains('\0') {
        return None;
    }

    // Keep Git's line numbers aligned with the editor. CRLF checkout conversion
    // is common on Windows, even when the committed blob uses LF.
    let normalized = edited.replace("\r\n", "\n");
    if normalized.contains('\r') || committed.replace("\r\n", "\n").contains('\r') {
        return None;
    }
    let lf_count = committed.bytes().filter(|&byte| byte == b'\n').count();
    if lf_count as u64 >= MAX_LINES {
        return None;
    }
    let crlf_count = committed.matches("\r\n").count();
    if crlf_count == 0 {
        edited = normalized;
    } else if lf_count == crlf_count {
        edited = normalized.replace('\n', "\r\n");
    }
    if committed.starts_with('\u{feff}') && !edited.starts_with('\u{feff}') {
        edited.insert(0, '\u{feff}');
    }
    let mut options = BlameOptions::new();
    options.newest_commit(head.id());
    let blame = repo.blame_file(relative, Some(&mut options)).ok()?;
    let blame = blame.blame_buffer(edited.as_bytes()).ok()?;
    let mut commits = HashMap::new();
    let mut lines = vec![None; usize::try_from(text.lines().known).ok()?];
    for hunk in blame.iter() {
        let id = hunk.final_commit_id();
        if id.is_zero() {
            continue;
        }
        let Some(start) = hunk.final_start_line().checked_sub(1) else {
            continue;
        };
        let end = start.saturating_add(hunk.lines_in_hunk()).min(lines.len());
        let Some(destination) = lines.get_mut(start..end) else {
            continue;
        };
        let commit = commits.entry(id).or_insert_with(|| read_commit(&repo, id));
        destination.fill(commit.clone());
    }
    Some(lines)
}

fn read_commit(repo: &Repository, id: Oid) -> Option<Arc<LineCommit>> {
    let commit = repo.find_commit(id).ok()?;
    let author = commit.author();
    let name = String::from_utf8_lossy(author.name_bytes());
    let subject = commit
        .summary_bytes()
        .map(String::from_utf8_lossy)
        .unwrap_or_default();
    let label = if subject.is_empty() {
        name.to_string()
    } else {
        format!("{name} · {subject}")
    };
    Some(Arc::new(LineCommit {
        id,
        author: name.into_owned().into(),
        email: String::from_utf8_lossy(author.email_bytes())
            .into_owned()
            .into(),
        date: format_time(author.when()).into(),
        label: label.into(),
        message: String::from_utf8_lossy(commit.message_bytes())
            .trim_end()
            .to_owned()
            .into(),
    }))
}

fn format_time(time: Time) -> String {
    let offset = i64::from(time.offset_minutes());
    let local = time.seconds().saturating_add(offset * 60);
    // Gregorian calendar conversion, as in rove-config's backup timestamps.
    let days = local.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let seconds = local.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} {}{:02}:{:02}",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        time.sign(),
        offset.abs() / 60,
        offset.abs() % 60,
    )
}

pub(super) fn tooltip(
    commit: Arc<LineCommit>,
    background: Hsla,
    foreground: Hsla,
    border: Hsla,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        cx.new(|_| CommitTooltip {
            commit: commit.clone(),
            background,
            foreground,
            border,
        })
        .into()
    }
}

struct CommitTooltip {
    commit: Arc<LineCommit>,
    background: Hsla,
    foreground: Hsla,
    border: Hsla,
}

impl Render for CommitTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let commit = &self.commit;
        div()
            .id("line-blame-details")
            .debug_selector(|| "line-blame-details".to_owned())
            .flex()
            .flex_col()
            .gap_1()
            .max_w(px(460.0))
            .max_h(px(320.0))
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(self.border)
            .bg(self.background)
            .text_color(self.foreground)
            .text_size(px(12.0))
            .child(format!("{} <{}>", commit.author, commit.email))
            .child(commit.date.clone())
            .child(commit.id.to_string())
            .child(div().whitespace_normal().child(commit.message.clone()))
    }
}
