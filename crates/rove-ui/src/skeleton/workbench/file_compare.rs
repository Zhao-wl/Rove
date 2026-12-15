//! Read-only snapshots. A shared virtual row range prevents the panes drifting.
use super::*;
use crate::explorer::registry as reg;
use gpui::{ScrollStrategy, UniformListScrollHandle};
use rove_buffer::diff::{self, Comparison};

#[derive(Default)]
pub(super) struct Panel {
    first: Option<PathBuf>,
    open: Option<Session>,
    seq: u64,
}
#[derive(Clone)]
struct Request {
    paths: [PathBuf; 2],
    head: bool,
    buffer: Option<DocumentId>,
}
#[cfg(test)]
impl Panel {
    pub(super) fn has_changes(&self) -> bool {
        self.open
            .as_ref()
            .and_then(|s| s.data.as_ref().ok())
            .is_some_and(|r| !r.hunks.is_empty())
    }
}

struct Session {
    request: Request,
    titles: [String; 2],
    cancel: Cancellation,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    prev: Option<FocusHandle>,
    active: usize,
    stale: bool,
    data: std::result::Result<Arc<Rows>, &'static str>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Side {
    text: String,
    offsets: Vec<u32>,
}
impl Side {
    fn new(text: String) -> Self {
        let bytes = text.as_bytes();
        let mut offsets = vec![0];
        for (i, b) in bytes.iter().enumerate() {
            if *b == b'\n' || (*b == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
                offsets.push((i + 1) as u32);
            }
        }
        if offsets.last() != Some(&(text.len() as u32)) {
            offsets.push(text.len() as u32);
        }
        Self { text, offsets }
    }
    fn line(&self, i: usize) -> &str {
        &self.text[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}

struct Block {
    start: usize,
    lines: [std::ops::Range<usize>; 2],
    change: bool,
}
struct Rows {
    sides: [Side; 2],
    blocks: Vec<Block>,
    hunks: Vec<usize>,
    len: usize,
    coarse: bool,
}
type Outcome<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "compare.failed";
const LARGE: &str = "compare.large";

impl Rows {
    fn build(left: String, right: String, cancel: &Cancellation) -> Outcome<Self> {
        let d =
            match diff::compare(left.as_bytes(), right.as_bytes(), cancel).map_err(|_| FAILED)? {
                Comparison::Text(x) => x,
                Comparison::Binary => return Err(FAILED),
                Comparison::TooLarge => return Err(LARGE),
            };
        let mut rows = Self {
            sides: [Side::new(left), Side::new(right)],
            blocks: vec![],
            hunks: vec![],
            len: 0,
            coarse: d.coarse,
        };
        let (mut l, mut r) = (0, 0);
        for c in d.changes {
            rows.add(l..c.left.lines.start, r..c.right.lines.start, false);
            (l, r) = (c.left.lines.end, c.right.lines.end);
            rows.add(c.left.lines, c.right.lines, true);
        }
        rows.add(l..d.left_lines, r..d.right_lines, false);
        Ok(rows)
    }
    fn add(&mut self, l: std::ops::Range<usize>, r: std::ops::Range<usize>, change: bool) {
        let count = l.len().max(r.len());
        if count == 0 {
            return;
        }
        if change {
            self.hunks.push(self.len);
        }
        self.blocks.push(Block {
            start: self.len,
            lines: [l, r],
            change,
        });
        self.len += count;
    }
    fn row(&self, index: usize) -> ([Option<usize>; 2], bool) {
        let block = &self.blocks[self.blocks.partition_point(|b| b.start <= index) - 1];
        let lines = std::array::from_fn(|i| {
            let range = &block.lines[i];
            let line = range.start + (index - block.start);
            (line < range.end).then_some(line)
        });
        (lines, block.change)
    }
}

fn read_side(
    path: &std::path::Path,
    settings: &dyn Settings,
    cancel: &Cancellation,
) -> Outcome<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|_| FAILED)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    file.take(diff::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() > diff::MAX_BYTES {
        return Err(LARGE);
    }
    cancel.check().map_err(|_| FAILED)?;
    decode_side(&bytes, settings, cancel)
}

fn decode_side(bytes: &[u8], settings: &dyn Settings, cancel: &Cancellation) -> Outcome<String> {
    let loaded = rove_buffer::open_bytes(bytes, &rove_buffer::LoadOptions::new("", settings))
        .map_err(|_| FAILED)?;
    structured_host::document_text(&*loaded.text, None, cancel).map_err(|_| FAILED)
}

impl Workbench {
    pub(super) fn compare_command(
        &mut self,
        id: &str,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> bool {
        let pair = match id {
            reg::SELECT_COMPARE => {
                self.comparison.first = paths.first().cloned();
                None
            }
            reg::COMPARE_PAIR if paths.len() == 2 => Some(Request {
                head: false,
                paths: [paths[0].clone(), paths[1].clone()],
                buffer: None,
            }),
            reg::COMPARE_WITH => self
                .comparison
                .first
                .clone()
                .zip(paths.first().cloned())
                .map(|(a, b)| Request {
                    head: false,
                    paths: [a, b],
                    buffer: None,
                }),
            reg::COMPARE_SAVED | reg::COMPARE_HEAD => self
                .editor
                .active()
                .current()
                .and_then(Tab::opened)
                .and_then(|o| {
                    let path = self.disk_path(&o.document.resource)?;
                    Some(Request {
                        paths: [path.clone(), path],
                        head: id == reg::COMPARE_HEAD,
                        buffer: Some(o.document.id),
                    })
                }),
            reg::COMPARE_PAIR => None,
            _ => return false,
        };
        if let Some(req) = pair {
            self.start_compare(req, cx);
        } else {
            let msg = if let Some(first) = self
                .comparison
                .first
                .as_ref()
                .filter(|_| id == reg::SELECT_COMPARE)
            {
                Message {
                    key: "compare.chosen".into(),
                    args: Arc::from([("file".into(), first.display().to_string().into())]),
                }
            } else {
                Message::key(if id == reg::COMPARE_HEAD {
                    "compare.outside"
                } else {
                    "compare.pick"
                })
            };
            let _ = self.shell.feedback.report(
                "compare.selection",
                Reason::Receipt,
                msg,
                Arc::from([]),
            );
            cx.notify();
        }
        true
    }

    fn start_compare(&mut self, request: Request, cx: &mut Context<Self>) {
        let doc = request.buffer.and_then(|id| self.open_document(id));
        let mut titles = request.paths.clone().map(|p| {
            p.strip_prefix(&self.root)
                .unwrap_or(&p)
                .display()
                .to_string()
        });
        if let Some(id) = request.buffer {
            let dirty = self
                .editor
                .groups
                .values()
                .flat_map(|g| &g.tabs)
                .any(|t| t.dirty && t.opened().is_some_and(|o| o.document.id == id));
            titles[0] = format!(
                "{} · {}",
                self.label(
                    if request.head {
                        "compare.head"
                    } else {
                        "compare.saved"
                    },
                    &[]
                ),
                titles[0]
            );
            titles[1] = format!(
                "{} · {}",
                self.label(
                    if dirty {
                        "compare.dirty"
                    } else {
                        "compare.current"
                    },
                    &[]
                ),
                titles[1]
            );
        }
        if request.buffer.is_none() {
            for (title, path) in titles.iter_mut().zip(&request.paths) {
                let dirty = self
                    .editor
                    .groups
                    .values()
                    .flat_map(|g| &g.tabs)
                    .any(|t| t.dirty && self.disk_path(&t.resource).as_ref() == Some(path));
                let suffix = if dirty {
                    format!(" · {}", self.label("compare.dirty", &[]))
                } else {
                    String::new()
                };
                *title = format!("{} · {}{}", self.label("compare.saved", &[]), title, suffix);
            }
        }
        let cancel = Cancellation::default();
        let settings = self.settings.clone();
        let session = Session {
            request: request.clone(),
            titles,
            cancel: cancel.clone(),
            scroll: UniformListScrollHandle::new(),
            active: 0,
            stale: false,
            data: Err("compare.loading"),
            focus: cx.focus_handle(),
            prev: self.comparison.open.as_ref().and_then(|s| s.prev.clone()),
        };
        self.comparison.seq += 1;
        let seq = self.comparison.seq;
        self.comparison.open = Some(session);
        cx.notify();
        let root = self.root.clone();
        let task = cx.background_executor().spawn(async move {
            let left = if request.head {
                use crate::code_view::git_diff::{read_head, HeadError};
                cancel.check().map_err(|_| FAILED)?;
                let bytes =
                    read_head(&root, &request.paths[0], diff::MAX_BYTES).map_err(|e| match e {
                        HeadError::Outside => "compare.outside",
                        HeadError::NoHead => "compare.noHead",
                        HeadError::Untracked => "compare.untracked",
                        HeadError::Missing => "compare.missingHead",
                        HeadError::Large => LARGE,
                        HeadError::Binary => "compare.binaryHead",
                        HeadError::Read => FAILED,
                    })?;
                decode_side(&bytes, &*settings, &cancel)?
            } else {
                read_side(&request.paths[0], &*settings, &cancel)?
            };
            let right = if request.buffer.is_some() {
                let doc = doc.ok_or(FAILED)?;
                if doc.text.byte_len() > diff::MAX_BYTES as u64 {
                    return Err(LARGE);
                }
                structured_host::document_text(&*doc.text, None, &cancel).map_err(|_| FAILED)?
            } else {
                read_side(&request.paths[1], &*settings, &cancel)?
            };
            Rows::build(left, right, &cancel).map(Arc::new)
        });
        cx.spawn(async move |this, cx| {
            let data = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.comparison.seq != seq {
                    return;
                }
                if let Some(s) = v.comparison.open.as_mut() {
                    if let Ok(rows) = &data {
                        if let Some(&first) = rows.hunks.first() {
                            s.scroll.scroll_to_item(first, ScrollStrategy::Center);
                        }
                    }
                    s.data = data;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn note_compare_changes(&mut self, events: &[FileEvent], cx: &mut Context<Self>) {
        let Some(s) = self.comparison.open.as_mut() else {
            return;
        };
        let matches = |p: &WorkspacePath| {
            s.request
                .paths
                .iter()
                .any(|file| file.starts_with(self.root.join(p.as_str())))
        };
        if events.iter().any(|event| match event {
            FileEvent::Created(p) | FileEvent::Removed(p) | FileEvent::Changed(p) => matches(p),
            FileEvent::Renamed { from, to } => matches(from) || matches(to),
            FileEvent::RescanRequired => true,
        }) {
            s.stale = true;
            cx.notify();
        }
    }

    fn compare_action(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.comparison.open.as_mut() else {
            return;
        };
        match key {
            "compare.close" => {
                if let Some(prev) = s.prev.take() {
                    window.focus(&prev);
                }
                self.comparison.open = None;
            }
            "compare.refresh" => {
                let req = s.request.clone();
                self.start_compare(req, cx);
            }
            "compare.next" | "compare.previous" => {
                let Ok(rows) = &s.data else {
                    return;
                };
                let n = rows.hunks.len();
                if n == 0 {
                    return;
                }
                s.active = (s.active + if key == "compare.next" { 1 } else { n - 1 }) % n;
                s.scroll
                    .scroll_to_item(rows.hunks[s.active], ScrollStrategy::Center);
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn compare_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let s = self.comparison.open.as_mut()?;
        if s.prev.is_none() {
            s.prev = window.focused(cx);
        }
        if !s.focus.is_focused(window) {
            window.focus(&s.focus);
        }
        let s = self.comparison.open.as_ref()?;
        let zoom = self.shell.zoom();
        let fg = self.ui_color("editor.foreground");
        let border = self.ui_color("editorWidget.border");
        let muted = self.ui_color("descriptionForeground");
        let hover = self.ui_color("list.hoverBackground");
        let mut bar = div()
            .flex()
            .items_center()
            .flex_none()
            .gap_2()
            .px_2()
            .py_1()
            .bg(self.ui_color("editorWidget.background"))
            .child(self.label("compare.readonly", &[]));
        if let Ok(rows) = &s.data {
            let count = rows.hunks.len();
            bar = bar.child(if count == 0 {
                self.label("compare.same", &[])
            } else {
                format!("{} / {}", s.active + 1, count)
            });
            if rows.coarse {
                bar = bar.child(self.label("compare.coarse", &[]));
            }
        }
        if s.stale {
            bar = bar.child(
                div()
                    .text_color(self.ui_color("editorWarning.foreground"))
                    .child(self.label("compare.changed", &[])),
            );
        }
        bar = bar.child(div().flex_1());
        for key in [
            "compare.previous",
            "compare.next",
            "compare.refresh",
            "compare.close",
        ] {
            bar = bar.child(
                div()
                    .id(key)
                    .debug_selector(move || key.into())
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .hover(move |d| d.bg(hover))
                    .on_click(
                        cx.listener(move |v, _, window, cx| v.compare_action(key, window, cx)),
                    )
                    .child(self.label(key, &[])),
            );
        }
        let mut titles = div()
            .flex()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(border);
        for title in &s.titles {
            titles = titles.child(
                div()
                    .w(relative(0.5))
                    .px_2()
                    .py_1()
                    .truncate()
                    .child(title.clone()),
            );
        }
        let mut body = div()
            .id("file-comparison")
            .absolute()
            .inset_0()
            .size_full()
            .occlude()
            .track_focus(&s.focus)
            .flex()
            .flex_col()
            .text_size(px(13. * zoom))
            .text_color(fg)
            .bg(self.ui_color("editor.background"))
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    v.compare_action("compare.close", window, cx);
                }
                cx.stop_propagation();
            }))
            .child(bar)
            .child(titles);
        match &s.data {
            Err(key) => body = body.child(div().p_4().child(self.label(key, &[]))),
            Ok(rows) => {
                let rows = rows.clone();
                let colors = [
                    self.ui_color("diffEditor.removedTextBackground"),
                    self.ui_color("diffEditor.insertedTextBackground"),
                ];
                let selected = rows.hunks.get(s.active).copied();
                let list = gpui::uniform_list(
                    "compare-rows",
                    rows.len,
                    cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                        range
                            .map(|index| {
                                let (pair, changed) = rows.row(index);
                                let mut row = div()
                                    .w_full()
                                    .flex()
                                    .h(px(22. * zoom))
                                    .overflow_hidden()
                                    .when(selected == Some(index), |d| {
                                        d.border_t_1().border_color(fg)
                                    });
                                for (side, source) in pair.into_iter().enumerate() {
                                    let mut cell = div()
                                        .flex()
                                        .items_center()
                                        .w(relative(0.5))
                                        .h_full()
                                        .overflow_hidden()
                                        .when(side == 0, |d| d.border_r_1().border_color(border));
                                    if let Some(line) = source {
                                        let raw = rows.sides[side].line(line);
                                        let content = raw.trim_end_matches(['\r', '\n']);
                                        let suffix = if raw.ends_with("\r\n") {
                                            "↵"
                                        } else if raw.ends_with('\n') {
                                            "↓"
                                        } else if raw.ends_with('\r') {
                                            "←"
                                        } else {
                                            ""
                                        };
                                        let mut excerpt =
                                            content.chars().take(4096).collect::<String>();
                                        if excerpt.len() < content.len() {
                                            excerpt.push('…');
                                        }
                                        cell = cell
                                            .when(changed, |d| d.bg(colors[side]))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(74. * zoom))
                                                    .pr_2()
                                                    .text_right()
                                                    .text_color(muted)
                                                    .child(format!(
                                                        "{} {}",
                                                        if !changed {
                                                            ""
                                                        } else if side == 0 {
                                                            "−"
                                                        } else {
                                                            "+"
                                                        },
                                                        line + 1
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(excerpt.replace('\t', "    ")),
                                            )
                                            .child(div().pr_1().text_color(muted).child(suffix));
                                    }
                                    row = row.child(cell);
                                }
                                row.into_any_element()
                            })
                            .collect()
                    }),
                )
                .track_scroll(s.scroll.clone())
                .size_full();
                body = body.child(div().min_h_0().flex_1().child(list));
            }
        }
        Some(body.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    #[test]
    fn compare_rows_preserve_eol_and_align_empty_start_and_end() {
        let build =
            |a: &str, b: &str| Rows::build(a.into(), b.into(), &Cancellation::default()).unwrap();
        let rows = build("A\nB\n", "start\nA\nB\nend\n");
        assert_eq!(rows.hunks, [0, 3]);
        assert_eq!(rows.row(0), ([None, Some(0)], true));
        assert_eq!(rows.row(1), ([Some(0), Some(1)], false));
        assert_eq!(rows.row(3), ([None, Some(3)], true));
        let empty = build("one\r\ntwo\r", "");
        assert_eq!(empty.row(1), ([Some(1), None], true));
        assert_eq!(empty.sides[0].line(1), "two\r");
        assert_eq!(build("", "").len, 0);
        assert!(build("one\n", "one\r\n").row(0).1);
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.update(|window, cx| {
                window.refresh();
                cx.refresh_windows();
            });
            cx.run_until_parked();
        }
    }

    fn stage(repo: &git2::Repository, path: &str, data: &[u8]) {
        let mut index = repo.index().unwrap();
        std::fs::write(repo.workdir().unwrap().join(path), data).unwrap();
        index.add_path(std::path::Path::new(path)).unwrap();
        index.write().unwrap();
    }
    fn initial_commit(repo: &git2::Repository) {
        let mut index = repo.index().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let who = git2::Signature::now("Rove", "test@example.test").unwrap();
        repo.commit(Some("HEAD"), &who, &who, "fixture", &tree, &[])
            .unwrap();
    }

    #[test]
    fn compare_head_requires_a_tracked_local_text_blob() {
        use crate::code_view::git_diff::{read_head, HeadError::*};
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let root = base.join("nested");
        let repo = git2::Repository::init(base).unwrap();
        std::fs::create_dir(&root).unwrap();
        let get = |name: &str| read_head(&root, &root.join(name), 128);
        assert_eq!(get("A.txt"), Err(NoHead));
        stage(&repo, "nested/raw.bin", b"A\0B");
        stage(&repo, "nested/A.txt", b"abc");
        initial_commit(&repo);
        stage(&repo, "nested/new.txt", b"new");
        assert_eq!(get("new.txt"), Err(Missing));
        assert_eq!(get("raw.bin"), Err(Binary));
        assert_eq!(get("A.txt").unwrap(), b"abc");
        assert_eq!(read_head(&root, &root.join("A.txt"), 2), Err(Large));
        std::fs::write(root.join("other"), "other").unwrap();
        assert_eq!(get("other"), Err(Untracked));
        assert_eq!(get("../A.txt"), Err(Outside));
        assert_eq!(get(".gitignore"), Err(Outside));
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            read_head(&root, &other.path().join("A.txt"), 128),
            Err(Outside)
        );
    }

    #[gpui::test]
    fn compare_head_reads_commit_and_dirty_buffer_without_writing_index_or_disk(
        cx: &mut TestAppContext,
    ) {
        let folder = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(folder.path()).unwrap();
        let path = folder.path().join("A.txt");
        stage(&repo, "A.txt", b"committed");
        initial_commit(&repo);
        stage(&repo, "A.txt", b"staged");
        std::fs::write(&path, b"disk").unwrap();
        let index = repo.path().join("index");
        let before = std::fs::read(&index).unwrap();
        let commit = repo.head().unwrap().target();
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            v.open_documents()
                .open(
                    Resource::Workspace(WorkspacePath::new("A.txt").unwrap()),
                    OpenOptions::default(),
                    Cancellation::default(),
                )
                .unwrap();
        });
        settle(cx);
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        cx.update(|w, cx| w.focus(&code.focus_handle(cx)));
        cx.simulate_input("edited ");
        settle(cx);
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.command_registry().get(reg::COMPARE_HEAD).is_some());
                shell::view::run_command(v, reg::COMPARE_HEAD, window, cx);
            })
        });
        settle(cx);
        view.read_with(cx, |v, _| {
            let session = v.comparison.open.as_ref().unwrap();
            let rows = session.data.as_ref().unwrap();
            assert_eq!(rows.sides[0].text, "committed");
            assert_eq!(rows.sides[1].text, "edited disk");
            assert!(session.titles[0].contains("HEAD"));
            assert!(session.titles[1].contains(&v.label("compare.dirty", &[])));
            assert!(v.editor.active().current().unwrap().dirty);
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"disk");
        assert_eq!(std::fs::read(index).unwrap(), before);
        assert_eq!(repo.head().unwrap().target(), commit);
    }

    #[gpui::test]
    fn compare_saved_retains_dirty_editor_selection_and_undo(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("A.txt");
        std::fs::write(&path, "A\nB\n").unwrap();
        let other = folder.path().join("B.txt");
        std::fs::write(&other, "start\nA\nB\nend\n").unwrap();
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            v.open_documents()
                .open(
                    Resource::Workspace(WorkspacePath::new("A.txt").unwrap()),
                    OpenOptions::default(),
                    Cancellation::default(),
                )
                .unwrap();
        });
        settle(cx);
        let code = view.read_with(cx, |v, _| v.code_view().clone());
        cx.update(|w, cx| w.focus(&code.focus_handle(cx)));
        cx.simulate_input("edited ");
        settle(cx);
        let before = code.read_with(cx, |c, _| c.selection());
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.command_registry().get(reg::COMPARE_SAVED).is_some());
                shell::view::run_command(v, reg::COMPARE_SAVED, window, cx);
            })
        });
        settle(cx);
        view.read_with(cx, |v, _| {
            let s = v.comparison.open.as_ref().unwrap();
            let rows = s.data.as_ref().unwrap();
            assert_eq!(rows.sides[1].text, "edited A\nB\n");
            assert_eq!(rows.sides[0].text, "A\nB\n");
            assert!(v.editor.active().current().unwrap().dirty);
        });
        let click = |key: &'static str, cx: &mut VisualTestContext| {
            let pt = cx.debug_bounds(key).unwrap().center();
            cx.simulate_click(pt, Modifiers::default());
            settle(cx);
        };
        click("compare.close", cx);
        assert_eq!(before, code.read_with(cx, |c, _| c.selection()));
        // TypingFirstSpace begins a separate undo group after TypingOther.
        let contents = |cx: &mut VisualTestContext| {
            code.read_with(cx, |c, _| {
                structured_host::document_text(&**c.text().unwrap(), None, &Cancellation::default())
                    .unwrap()
            })
        };
        cx.simulate_keystrokes("ctrl-z");
        settle(cx);
        assert_eq!(contents(cx), "editedA\nB\n");
        cx.simulate_keystrokes("ctrl-z");
        settle(cx);
        assert_eq!(contents(cx), "A\nB\n");
        view.read_with(cx, |v, _| {
            assert!(v.comparison.open.is_none());
            assert!(!v.editor.active().current().unwrap().dirty);
        });
        view.update(cx, |v, cx| {
            v.compare_command(reg::SELECT_COMPARE, std::slice::from_ref(&path), cx);
            v.compare_command(reg::COMPARE_WITH, std::slice::from_ref(&other), cx);
        });
        settle(cx);
        click("compare.next", cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.comparison.open.as_ref().unwrap().active, 1)
        });
        click("compare.previous", cx);
        std::fs::write(&other, "A\nB\n").unwrap();
        view.update(cx, |v, cx| {
            v.note_compare_changes(
                &[FileEvent::Changed(WorkspacePath::new("B.txt").unwrap())],
                cx,
            );
            let s = v.comparison.open.as_ref().unwrap();
            assert_eq!(s.active, 0);
            assert!(s.stale);
        });
        click("compare.refresh", cx);
        view.read_with(cx, |v, _| {
            assert!(v
                .comparison
                .open
                .as_ref()
                .unwrap()
                .data
                .as_ref()
                .unwrap()
                .hunks
                .is_empty())
        });
        cx.simulate_keystrokes("escape");
        settle(cx);
        view.read_with(cx, |v, _| assert!(v.comparison.open.is_none()));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "A\nB\n");
    }
}
