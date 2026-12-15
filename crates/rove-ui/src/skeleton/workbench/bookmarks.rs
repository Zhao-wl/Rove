//! 工作区行书签。一个工作台一份，存储位置和编辑器组、标签生命周期无关。
use super::*;
use crate::context_basket::{
    model::{at_or_below, same_path, LineRange},
    source,
};
use crate::list_widget::text_input::{TextInput, TextInputColors};
use crate::shell::layout::{write_json, SaveGate};
use serde_json::{json, Value as Json};

#[derive(Clone, Debug, PartialEq)]
struct Mark {
    path: WorkspacePath,
    line: u64, // 1-based
    group: String,
    missing: bool,
    detached: bool,
    moved: bool,
}

impl Mark {
    fn decode(v: &Json) -> Option<Self> {
        let path = WorkspacePath::new(v["path"].as_str()?).ok()?;
        Some(Self {
            path,
            line: v["line"].as_u64().filter(|n| *n > 0)?,
            group: v["group"].as_str()?.to_owned(),
            missing: v["missing"].as_bool().unwrap_or(false),
            detached: v["detached"].as_bool().unwrap_or(false),
            moved: v["moved"].as_bool().unwrap_or(false),
        })
    }

    fn event(&mut self, event: &FileEvent) {
        match event {
            FileEvent::Renamed { from, to } if at_or_below(&self.path, from) => {
                let suffix = self
                    .path
                    .as_str()
                    .split('/')
                    .skip(from.as_str().split('/').count());
                let name = std::iter::once(to.as_str())
                    .chain(suffix)
                    .collect::<Vec<_>>()
                    .join("/");
                if let Ok(path) = WorkspacePath::new(&name) {
                    self.path = path;
                    self.moved = true;
                    self.missing = false;
                }
            }
            FileEvent::Removed(path) if at_or_below(&self.path, path) => self.missing = true,
            FileEvent::Created(path) if same_path(&self.path, path) => self.missing = false,
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Bookmarks {
    items: Vec<Mark>,
    file: Option<PathBuf>,
    generation: u64,
    gate: SaveGate,
    input: Option<Entity<TextInput>>,
    loading: bool,
    failed: bool,
    secondary: bool,
}

impl Bookmarks {
    pub(super) fn new(
        store: &LayoutStore,
        root: &std::path::Path,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let Some(file) = store
            .layout_path()
            .filter(|_| !root.as_os_str().is_empty())
            .map(|path| path.with_file_name("bookmarks.json"))
        else {
            return Self::default();
        };
        let source = file.clone();
        let root = root.to_path_buf();
        let task = cx.background_executor().spawn(async move {
            let data = match std::fs::read(source) {
                Ok(bytes) => serde_json::from_slice::<Json>(&bytes).ok()?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
                Err(_) => return None,
            };
            let mut items = data
                .as_array()?
                .iter()
                .map(Mark::decode)
                .collect::<Option<Vec<_>>>()?;
            for mark in &mut items {
                mark.missing = !root.join(mark.path.as_str()).is_file();
            }
            Some(items)
        });
        cx.spawn(async move |this, cx| {
            let items = task.await;
            let _ = this.update(cx, |v, cx| {
                v.bookmarks.loading = false;
                v.bookmarks.failed = items.is_none();
                v.bookmarks.items = items.unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
        Self {
            file: Some(file),
            loading: true,
            items: Vec::new(),
            generation: 0,
            gate: SaveGate::default(),
            input: None,
            failed: false,
            secondary: false,
        }
    }

    fn snapshot(&self) -> Json {
        Json::Array(
            self.items
                .iter()
                .map(|m| {
                    json!({
                        "path":m.path.as_str(), "line":m.line,"group":m.group,
                        "missing":m.missing,"detached":m.detached,"moved":m.moved,
                    })
                })
                .collect(),
        )
    }

    fn changed(&mut self, cx: &mut Context<Workbench>) {
        self.items
            .sort_by(|a, b| (&a.group, &a.path, a.line).cmp(&(&b.group, &b.path, b.line)));
        cx.notify();
        let Some(path) = self.file.clone() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let gate = self.gate.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let Ok(Some(snapshot)) = this.update(cx, |v, _| {
                (v.bookmarks.generation == generation).then(|| v.bookmarks.snapshot())
            }) else {
                return;
            };
            let failed = cx
                .background_executor()
                .spawn(async move {
                    let mut failed = false;
                    gate.write(generation, || {
                        failed = write_json(&path, &snapshot).is_err()
                    });
                    failed
                })
                .await;
            if failed {
                let _ = this.update(cx, |v, cx| {
                    v.bookmarks.failed = true;
                    v.bookmark_notice("bookmarks.failed", cx);
                });
            }
        })
        .detach();
    }
}

impl Drop for Bookmarks {
    fn drop(&mut self) {
        if let Some(path) = &self.file {
            if self.generation > self.gate.written() || (self.failed && self.generation > 0) {
                self.gate.write(self.generation + 1, || {
                    if let Err(err) = write_json(path, &self.snapshot()) {
                        eprintln!("bookmarks: {err}");
                    }
                });
            }
        }
    }
}

impl Workbench {
    pub(super) fn bookmark_events(&mut self, events: &[FileEvent], cx: &mut Context<Self>) {
        if self.bookmarks.items.is_empty() {
            return;
        }
        let mut changed = false;
        for mark in &mut self.bookmarks.items {
            let old = (mark.path.clone(), mark.missing, mark.moved);
            for event in events {
                mark.event(event);
            }
            changed |= old != (mark.path.clone(), mark.missing, mark.moved);
        }
        if changed {
            self.bookmarks.changed(cx);
        }
    }

    pub(super) fn bookmark_edit(
        &mut self,
        path: &WorkspacePath,
        edit: &code_view::TextEdited,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for m in &mut self.bookmarks.items {
            if m.detached || !same_path(&m.path, path) {
                continue;
            }
            let line = LineRange::new(m.line, m.line).unwrap();
            let mapped = source::map_edited_range(&*edit.before, &*edit.after, &edit.edits, line);
            match mapped {
                Some(range) if range.first() == m.line => continue,
                Some(range) => m.line = range.first(),
                None => m.detached = true,
            }
            changed = true;
        }
        if changed {
            self.bookmarks.changed(cx);
        }
    }

    pub(super) fn track_bookmark_focus(&mut self, window: &Window, cx: &App) {
        for secondary in [false, true] {
            if self
                .group_code(self.editor.focused, secondary)
                .is_some_and(|code| code.read(cx).focus_handle(cx).contains_focused(window, cx))
            {
                self.bookmarks.secondary = secondary;
                break;
            }
        }
    }

    fn bookmark_location(&self, cx: &App) -> Option<(WorkspacePath, u64)> {
        let group = self.editor.focused;
        let secondary = self.bookmarks.secondary && self.group_code(group, true).is_some();
        let doc = self.shown_document(group, secondary)?;
        let Resource::Workspace(path) = &doc.resource else {
            return None;
        };
        let cursor = self
            .group_code(group, secondary)?
            .read(cx)
            .selection()
            .active;
        Some((path.clone(), cursor.line.0 + 1))
    }

    fn bookmark_notice(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let _ = shell::view::report(
            self,
            "bookmarks.status",
            Reason::Receipt,
            Message::key(key),
            Arc::from([]),
            cx,
        );
        cx.notify();
    }

    fn bookmark_group(&self, cx: &App) -> String {
        self.bookmarks
            .input
            .as_ref()
            .map(|i| i.read(cx).text().trim().to_owned())
            .unwrap_or_default()
    }

    pub(super) fn bookmark_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if !matches!(
            id,
            "rove.bookmarks.toggle"
                | "rove.bookmarks.next"
                | "rove.bookmarks.previous"
                | "rove.bookmarks.show"
        ) {
            return false;
        }
        if id == "rove.bookmarks.show" {
            self.shell.layout.panel_visible = true;
            self.shell.layout.active_panel_view = Some(shell::catalog::BOOKMARKS.to_owned());
            self.shell.schedule_save(cx);
            cx.notify();
            return true;
        }
        if self.bookmarks.loading || self.bookmarks.failed {
            self.bookmark_notice(
                if self.bookmarks.loading {
                    "bookmarks.loading"
                } else {
                    "bookmarks.failed"
                },
                cx,
            );
            return true;
        }
        let here = self.bookmark_location(cx);
        let at = here.as_ref().and_then(|(path, line)| {
            self.bookmarks
                .items
                .iter()
                .position(|m| same_path(&m.path, path) && m.line == *line && !m.detached)
        });
        if id == "rove.bookmarks.toggle" {
            if let Some(index) = at {
                self.bookmarks.items.remove(index);
                self.bookmark_notice("bookmarks.removed", cx);
            } else if let Some((path, line)) = here {
                let group = self.bookmark_group(cx);
                self.bookmarks.items.push(Mark {
                    path,
                    line,
                    group,
                    missing: false,
                    detached: false,
                    moved: false,
                });
                self.bookmark_notice("bookmarks.added", cx);
            } else {
                self.bookmark_notice("bookmarks.noFile", cx);
                return true;
            }
            self.bookmarks.changed(cx);
        } else {
            let len = self.bookmarks.items.len();
            let forward = id == "rove.bookmarks.next";
            let index = (0..len)
                .map(|step| {
                    if forward {
                        (at.map_or(0, |i| i + 1) + step) % len
                    } else {
                        (at.unwrap_or(len) + len - step - 1) % len
                    }
                })
                .find(|&i| {
                    let mark = &self.bookmarks.items[i];
                    !mark.missing && !mark.detached
                });
            if let Some(i) = index {
                self.goto_bookmark(i, cx);
            } else {
                self.bookmark_notice("bookmarks.noTarget", cx);
            }
        }
        true
    }

    fn goto_bookmark(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(mark) = self.bookmarks.items.get(index) else {
            return;
        };
        if mark.missing || mark.detached {
            self.bookmark_notice(
                if mark.missing {
                    "bookmarks.missing"
                } else {
                    "bookmarks.detached"
                },
                cx,
            );
            return;
        }
        let target = Resource::Workspace(mark.path.clone());
        let options = OpenOptions {
            location: Some(Position {
                line: rove_base::Line(mark.line - 1),
                column: rove_base::Utf8Column(0),
            }),
            source: OpenSource::GoToLine,
            preview_tab: false,
            ..Default::default()
        };
        if self
            .open_documents()
            .open(target, options, Cancellation::default())
            .is_err()
        {
            self.bookmark_notice("bookmarks.noTarget", cx);
        }
        cx.notify();
    }

    pub(super) fn render_bookmarks(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.bookmarks.input.is_none() {
            let colors = TextInputColors {
                text: self.ui_color("input.foreground"),
                placeholder: self.ui_color("input.placeholderForeground"),
                caret: self.ui_color("editorCursor.foreground"),
                selection: self.ui_color("list.activeSelectionBackground"),
            };
            let placeholder = self.label("bookmarks.group", &[]);
            self.bookmarks.input = Some(cx.new(|cx| {
                let mut input = TextInput::new(cx, colors);
                input.set_placeholder(placeholder);
                input
            }));
        }
        let hover = self.ui_color("list.hoverBackground");
        let button = |key: &'static str| {
            div()
                .id(key)
                .px_1()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(self.label(key, &[]))
        };
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .px_2()
            .py_1()
            .child(
                div()
                    .bg(self.ui_color("input.background"))
                    .h(px(24.))
                    .w(px(150.))
                    .px_1()
                    .child(self.bookmarks.input.clone().unwrap()),
            );
        for (key, command) in [
            ("bookmarks.toggle", "rove.bookmarks.toggle"),
            ("bookmarks.previous", "rove.bookmarks.previous"),
            ("bookmarks.next", "rove.bookmarks.next"),
        ] {
            bar = bar.child(button(key).on_click(cx.listener(move |v, _, _, cx| {
                v.bookmark_command(command, cx);
            })));
        }
        let mut rows = div()
            .id("bookmarks-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_2();
        if self.bookmarks.loading || self.bookmarks.failed || self.bookmarks.items.is_empty() {
            rows = rows.child(self.label(
                if self.bookmarks.loading {
                    "bookmarks.loading"
                } else if self.bookmarks.failed {
                    "bookmarks.failed"
                } else {
                    "bookmarks.empty"
                },
                &[],
            ));
        }
        let mut previous = None;
        for (i, m) in self.bookmarks.items.iter().enumerate() {
            if previous != Some(&m.group) {
                previous = Some(&m.group);
                rows = rows.child(div().font_weight(gpui::FontWeight::BOLD).py_1().child(
                    if m.group.is_empty() {
                        self.label("bookmarks.default", &[])
                    } else {
                        m.group.clone()
                    },
                ));
            }
            let caption = self.label(
                "bookmarks.location",
                &[
                    ("path", m.path.as_str().to_string()),
                    ("line", m.line.to_string()),
                ],
            );
            let state = if m.missing {
                Some("bookmarks.missing")
            } else if m.detached {
                Some("bookmarks.detached")
            } else if m.moved {
                Some("bookmarks.moved")
            } else {
                None
            };
            let location = div()
                .id(("bookmark-location", i))
                .debug_selector(move || format!("bookmark-location-{i}"))
                .cursor_pointer()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(caption)
                .on_click(cx.listener(move |v, _, _, cx| v.goto_bookmark(i, cx)));
            let assign = button("bookmarks.assign")
                .debug_selector(move || format!("bookmark-assign-{i}"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    let group = v.bookmark_group(cx);
                    if let Some(mark) = v.bookmarks.items.get_mut(i) {
                        mark.group = group;
                        v.bookmarks.changed(cx);
                    }
                }));
            let remove = button("bookmarks.remove")
                .debug_selector(move || format!("bookmark-remove-{i}"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if i < v.bookmarks.items.len() {
                        v.bookmarks.items.remove(i);
                        v.bookmarks.changed(cx);
                    }
                }));
            rows = rows.child(
                div()
                    .id(("bookmark-row", i))
                    .flex()
                    .items_center()
                    .h(px(25.))
                    .gap_2()
                    .hover(move |s| s.bg(hover))
                    .child(location)
                    .when_some(state, |d, key| d.child(self.label(key, &[])))
                    .child(assign)
                    .child(remove),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13. * self.shell.zoom()))
            .text_color(self.ui_color("sideBar.foreground"))
            .child(bar)
            .child(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn path(name: &str) -> WorkspacePath {
        WorkspacePath::new(name).unwrap()
    }

    fn open(view: &Entity<Workbench>, name: &str, line: u64, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| {
            v.open_documents()
                .open(
                    Resource::Workspace(path(name)),
                    OpenOptions {
                        location: Some(Position {
                            line: Line(line - 1),
                            column: rove_base::Utf8Column(0),
                        }),
                        preview_tab: false,
                        ..Default::default()
                    },
                    Cancellation::default(),
                )
                .unwrap();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&view.read(cx).code_view().focus_handle(cx)));
        cx.run_until_parked();
    }

    fn command(view: &Entity<Workbench>, id: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.command_registry().get(id).is_some());
                shell::view::run_command(v, id, window, cx);
            })
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn bookmarks_track_dirty_edits_across_groups_and_jump_from_panel(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        for name in ["A.txt", "B.txt"] {
            std::fs::write(folder.path().join(name), "first\nsecond\nthird\n").unwrap();
        }
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(folder.path().into(), Instant::now(), cx));
        cx.run_until_parked();
        open(&view, "A.txt", 2, cx);
        command(&view, "rove.bookmarks.toggle", cx);
        cx.simulate_keystrokes("ctrl-home");
        cx.simulate_input("inserted\n");
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.editor.active().current().unwrap().dirty);
            assert_eq!(v.bookmarks.items[0].line, 3);
        });
        open(&view, "B.txt", 1, cx);
        command(&view, "rove.bookmarks.toggle", cx);
        cx.simulate_keystrokes("ctrl-\\");
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert_eq!(v.editor.groups.len(), 2);
            v.editor.close_group(v.editor.focused);
            cx.notify();
        });
        cx.run_until_parked();
        command(&view, "rove.bookmarks.previous", cx);
        assert_eq!(
            view.read_with(cx, |v, cx| v.bookmark_location(cx)),
            Some((path("A.txt"), 3))
        );
        command(&view, "rove.bookmarks.next", cx);
        assert_eq!(
            view.read_with(cx, |v, cx| v.bookmark_location(cx)),
            Some((path("B.txt"), 1))
        );
        command(&view, "rove.bookmarks.show", cx);
        let click = |key, cx: &mut VisualTestContext| {
            let point = cx.debug_bounds(key).unwrap().center();
            cx.simulate_click(point, Modifiers::default());
            cx.run_until_parked();
        };
        view.update(cx, |v, cx| {
            v.bookmarks
                .input
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_text("阅读", cx))
        });
        click("bookmark-assign-0", cx);
        view.read_with(cx, |v, _| assert_eq!(v.bookmarks.items[1].group, "阅读"));
        click("bookmark-location-1", cx);
        assert_eq!(
            view.read_with(cx, |v, cx| v.bookmark_location(cx)),
            Some((path("A.txt"), 3))
        );
        click("bookmark-remove-0", cx);
        assert_eq!(view.read_with(cx, |v, _| v.bookmarks.items.len()), 1);
        command(&view, "rove.bookmarks.toggle", cx);
        assert!(view.read_with(cx, |v, _| v.bookmarks.items.is_empty()));
        assert_eq!(
            std::fs::read_to_string(folder.path().join("A.txt")).unwrap(),
            "first\nsecond\nthird\n"
        );
    }

    #[gpui::test]
    fn bookmarks_restore_per_workspace_and_flag_renamed_or_deleted_paths(cx: &mut TestAppContext) {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("A.cs"), "a\nb\n").unwrap();
        let build = |root: &std::path::Path, cx: &mut Context<Workbench>| {
            Workbench::with_store(
                root.to_owned(),
                Instant::now(),
                LayoutStore::with_base(Some(data.path().into()), root),
                cx,
            )
        };
        {
            let (view, cx) = cx.add_window_view(|_, cx| build(folder.path(), cx));
            cx.run_until_parked();
            open(&view, "A.cs", 2, cx);
            command(&view, "rove.bookmarks.toggle", cx);
            view.update(cx, |v, cx| {
                drop(v.workspace_events.take());
                std::fs::rename(folder.path().join("A.cs"), folder.path().join("B.cs")).unwrap();
                v.bookmark_events(
                    &[FileEvent::Renamed {
                        from: path("A.cs"),
                        to: path("B.cs"),
                    }],
                    cx,
                );
                assert!(v.bookmarks.items[0].moved);
                assert_eq!(v.bookmarks.items[0].path, path("B.cs"));
            });
            cx.update(|window, _| window.remove_window());
            drop(view);
            cx.run_until_parked();
        }
        {
            let (view, cx) = cx.add_window_view(|_, cx| build(folder.path(), cx));
            cx.run_until_parked();
            view.update(cx, |v, cx| {
                assert_eq!(v.bookmarks.items.len(), 1);
                assert_eq!(v.bookmarks.items[0].line, 2);
                assert_eq!(v.bookmarks.items[0].path, path("B.cs"));
                v.bookmark_events(&[FileEvent::Removed(path("B.cs"))], cx);
                assert!(v.bookmarks.items[0].missing);
            });
        }
        let (view, cx) = cx.add_window_view(|_, cx| build(other.path(), cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.bookmarks.items.is_empty()));
    }
}
