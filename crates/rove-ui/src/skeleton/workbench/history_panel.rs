//! Navigation history stays in the window's EditorService. The panel owns only presentation.
use super::*;
use crate::{
    list_widget::{
        matcher::FindMode, options::ListOptions, plain_row, view::ListView, widget::ListEvent,
        StaticList,
    },
    lists::{ItemId, Row},
    navigation_history::VIEW,
};
#[derive(Default)]
pub(super) struct Panel {
    list: Option<Entity<ListView>>,
    subscription: Option<gpui::Subscription>,
    requested: Option<(u64, usize)>,
    focus_filter: bool,
    generation: u64,
    empty: bool,
}

fn symbol(document: &Document, position: Position) -> Option<String> {
    let text = &document.text;
    let range = text.line_range(position.line).ok()?;
    if range.end().0 - range.start().0 > 16384 {
        return None;
    }
    let mut line = String::new();
    text.visit_chunks(range, &mut |s| line.push_str(s)).ok()?;
    let column = usize::try_from(position.column.0).ok()?;
    let ident = |c: char| c == '_' || c.is_alphanumeric();
    let start = line
        .get(..column)?
        .rfind(|c| !ident(c))
        .map_or(0, |i| i + line[i..].chars().next().unwrap().len_utf8());
    let end = column
        + line
            .get(column..)?
            .find(|c| !ident(c))
            .unwrap_or(line.len() - column);
    (start < end).then(|| line[start..end].chars().take(128).collect())
}

impl Workbench {
    pub(super) fn show_history_panel(&mut self, cx: &mut Context<Self>) {
        self.shell.layout.panel_visible = true;
        self.shell.layout.active_panel_view = Some(VIEW.into());
        self.shell.schedule_save(cx);
        self.history_panel.requested = None;
        self.history_panel.focus_filter = true;
        cx.notify();
    }

    fn prepare_history_list(&mut self, cx: &mut Context<Self>) -> Entity<ListView> {
        if let Some(list) = &self.history_panel.list {
            return list.clone();
        }
        let mut options = ListOptions::read(&*self.settings);
        options.find_mode = FindMode::Filter;
        let theme = self.theme.clone();
        let strings = self.find_strings.clone();
        let list = cx.new(|cx| {
            ListView::new(
                ListWidget::new(
                    Arc::new(StaticList::new(Vec::<Row>::new(), Version(0))),
                    RowHeight::Fixed(22.),
                    options,
                ),
                theme,
                strings,
                cx,
            )
        });
        self.history_panel.subscription =
            Some(cx.subscribe(&list, |v, _, event: &ListEvent, cx| {
                if let ListEvent::Open { ids, .. } = event {
                    if let Some(id) = ids.first() {
                        v.replay_history_item(id, cx);
                    }
                }
            }));
        self.history_panel.list = Some(list.clone());
        list
    }

    fn replay_history_item(&mut self, id: &ItemId, cx: &mut Context<Self>) {
        let Some((rev, index)) = id.0.split_once(':') else {
            return;
        };
        let (Ok(rev), Ok(index)) = (rev.parse::<u64>(), index.parse::<usize>()) else {
            return;
        };
        let stamp = self.editor.navigation_stamp();
        if rev != stamp.0 {
            return;
        }
        let Some((_, resource, _)) = self.editor.navigation_entries().nth(index) else {
            return;
        };
        let path = self.disk_path(resource);
        let generation = self.history_panel.generation.wrapping_add(1);
        self.history_panel.generation = generation;
        let check = cx
            .background_executor()
            .spawn(async move { path.is_none_or(|p| p.is_file()) });
        cx.spawn(async move |this, cx| {
            let valid = check.await;
            let _ = this.update(cx, |v, cx| {
                if generation != v.history_panel.generation || v.editor.navigation_stamp() != stamp
                {
                    return;
                }
                if valid {
                    v.editor.replay_navigation(rev, index);
                    v.quick.focus_editor = true;
                } else {
                    v.history_panel.requested = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_history_list(&mut self, list: Entity<ListView>, cx: &mut Context<Self>) {
        let stamp = self.editor.navigation_stamp();
        if self.history_panel.requested == Some(stamp) {
            return;
        }
        self.history_panel.requested = Some(stamp);
        let entries = self
            .editor
            .navigation_entries()
            .rev()
            .map(|(i, resource, pos)| (i, resource.clone(), pos, self.disk_path(resource)))
            .collect::<Vec<_>>();
        let documents = self.editor.loader();
        let job = cx.background_executor().spawn(async move {
            let mut rows = Vec::new();
            for (index, resource, pos, path) in entries {
                if path.is_some_and(|p| !p.is_file()) {
                    continue;
                }
                let doc = documents.find(&resource);
                let name = match &resource {
                    Resource::Workspace(p) => p.as_str().to_owned(),
                    Resource::File(p) => p.display().to_string(),
                    Resource::Virtual(id) if doc.is_some() => id.to_string(),
                    Resource::Virtual(_) => continue,
                };
                let word = doc
                    .as_deref()
                    .and_then(|d| symbol(d, pos))
                    .map(|w| format!("{w}  "))
                    .unwrap_or_default();
                let label = format!("{word}{name}:{}:{}", pos.line.0 + 1, pos.column.0 + 1);
                rows.push(plain_row(&format!("{}:{index}", stamp.0), &label));
            }
            rows
        });
        cx.spawn(async move |this, cx| {
            let rows = job.await;
            let _ = this.update(cx, |v, cx| {
                if v.editor.navigation_stamp() != stamp || v.history_panel.requested != Some(stamp)
                {
                    return;
                }
                v.history_panel.empty = rows.is_empty();
                list.update(cx, |view, cx| {
                    view.widget
                        .set_model(Arc::new(StaticList::new(rows, Version(stamp.0))));
                    let _ = view
                        .widget
                        .focus_id(&ItemId(format!("{}:{}", stamp.0, stamp.1).into()));
                    view.widget.take_events();
                    cx.notify();
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_history_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = self.prepare_history_list(cx);
        self.refresh_history_list(list.clone(), cx);
        if std::mem::take(&mut self.history_panel.focus_filter) {
            list.update(cx, |v, cx| v.run_command("list.find", window, cx));
        }
        let key = if self.history_panel.empty {
            "navigationHistory.empty"
        } else {
            "navigationHistory.hint"
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .py_1()
                    .text_color(self.ui_color("descriptionForeground"))
                    .child(SharedString::from(self.label(key, &[]))),
            )
            .child(div().flex_1().min_h_0().child(list))
            .into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::OpenTarget;
    use gpui::{TestAppContext, VisualTestContext};
    use rove_base::Utf8Column;

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.refresh();
                cx.refresh_windows();
            });
            cx.run_until_parked();
        }
    }
    fn open(view: &Entity<Workbench>, name: &str, target: OpenTarget, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| {
            v.open_documents()
                .open(
                    Resource::Workspace(WorkspacePath::new(name).unwrap()),
                    OpenOptions {
                        target,
                        preview_tab: false,
                        location: Some(Position {
                            line: Line(1),
                            column: Utf8Column(5),
                        }),
                        ..Default::default()
                    },
                    Cancellation::default(),
                )
                .unwrap();
            cx.notify();
        });
        settle(cx);
    }
    fn panel(view: &Entity<Workbench>, cx: &mut VisualTestContext) -> Entity<ListView> {
        assert!(crate::keys::action_for(VIEW).is_some());
        view.update(cx, |v, cx| {
            assert!(v.commands.is_registered(VIEW));
            v.show_history_panel(cx)
        });
        settle(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.shell.layout.active_panel_view.as_deref(), Some(VIEW));
            v.history_panel.list.clone().unwrap()
        })
    }
    fn rows(list: &Entity<ListView>, cx: &VisualTestContext) -> Arc<[Row]> {
        list.read_with(cx, |v, _| v.widget.rows(0..v.widget.count()).unwrap())
    }

    #[gpui::test]
    fn navigation_history_replays_group_filters_and_skips_removed_files(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for (file, word) in [("First.cs", "Alpha"), ("Second.cs", "Beta")] {
            std::fs::write(
                dir.path().join(file),
                format!("// source\nvoid {word}() {{}}\n"),
            )
            .unwrap();
        }
        let (view, cx) =
            cx.add_window_view(|_, cx| Workbench::new(dir.path().into(), Instant::now(), cx));
        settle(cx);
        open(&view, "First.cs", OpenTarget::Active, cx);
        let first = view.read_with(cx, |v, _| v.editor.focused);
        open(&view, "Second.cs", OpenTarget::Beside, cx);
        let second = view.read_with(cx, |v, _| v.editor.focused);
        assert_ne!(first, second);
        let list = panel(&view, cx);
        let all = rows(&list, cx);
        assert!(
            all.iter()
                .any(|r| r.label.contains("Beta") && r.label.contains("Second.cs:2:6")),
            "{all:?}"
        );
        list.update(cx, |v, cx| {
            v.widget.set_find_query("Alpha");
            cx.notify()
        });
        settle(cx);
        let filtered = rows(&list, cx);
        assert!(
            !filtered.is_empty() && filtered.iter().all(|r| r.label.contains("First.cs:2:6")),
            "{filtered:?}"
        );
        cx.update(|window, cx| {
            list.update(cx, |v, cx| {
                v.widget.focus_id(&filtered[0].id).unwrap();
                v.run_command("list.select", window, cx);
            })
        });
        settle(cx);
        view.update(cx, |v, cx| {
            assert_eq!(v.editor.focused, first);
            assert_eq!(v.editor.active().current().unwrap().view.cursor.column.0, 5);
            assert!(v.editor.can_forward());
            assert_eq!(v.editor.navigation_entries().count(), all.len());
            assert!(editor_actions::execute(
                &mut v.editor,
                "workbench.action.navigateForward"
            ));
            cx.notify();
        });
        settle(cx);
        view.read_with(cx, |v, _| assert_eq!(v.editor.focused, second));
        std::fs::remove_file(dir.path().join("First.cs")).unwrap();
        view.update(cx, |v, cx| v.replay_history_item(&filtered[0].id, cx));
        settle(cx);
        view.read_with(cx, |v, _| assert_eq!(v.editor.focused, second));
        list.update(cx, |v, cx| {
            v.widget.set_find_query("");
            cx.notify()
        });
        assert!(rows(&list, cx)
            .iter()
            .all(|r| !r.label.contains("First.cs")));
    }

    #[gpui::test]
    fn navigation_history_is_window_local(cx: &mut TestAppContext) {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("First.cs"), "// source\nvoid Alpha() {}\n").unwrap();
        let (first, ca) =
            cx.add_window_view(|_, cx| Workbench::new(a.path().into(), Instant::now(), cx));
        open(&first, "First.cs", OpenTarget::Active, ca);
        assert!(!rows(&panel(&first, ca), ca).is_empty());
        let (other, cb) =
            cx.add_window_view(|_, cx| Workbench::new(b.path().into(), Instant::now(), cx));
        assert!(rows(&panel(&other, cb), cb).is_empty());
    }
}
