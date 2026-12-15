//! #435：按当前布局投影已打开的标签，不保留第二份会话或重新打开文档。
use super::*;

const ROW_HEIGHT: f32 = 23.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Row {
    Group(usize),
    Tab(EditorGroupId, usize, TabId),
}

impl Workbench {
    pub(super) fn open_editor_rows(&self) -> Vec<Row> {
        let groups = self.editor.layout.order();
        let mut rows = Vec::new();
        for (index, &group) in groups.iter().enumerate() {
            if groups.len() > 1 {
                rows.push(Row::Group(index + 1));
            }
            rows.extend(
                self.editor.groups[&group]
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, tab)| Row::Tab(group, i, tab.id)),
            );
        }
        rows
    }

    pub(super) fn render_open_editors(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.open_editor_rows();
        if rows.is_empty() {
            return div().h_0().into_any_element();
        }
        let height = ROW_HEIGHT * self.shell.zoom() * rows.len().min(6) as f32;
        gpui::uniform_list(
            "open-editors",
            rows.len(),
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| view.open_editor_row(rows[i], i, cx))
                    .collect()
            }),
        )
        .w_full()
        .h(px(height))
        .into_any_element()
    }

    fn open_editor_row(&self, row: Row, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let zoom = self.shell.zoom();
        let line = div()
            .flex()
            .items_center()
            .gap(px(5. * zoom))
            .px(px(6. * zoom))
            .h(px(ROW_HEIGHT * zoom))
            .w_full()
            .overflow_hidden()
            .text_size(px(12. * zoom));
        let (group, slot, id) = match row {
            Row::Group(n) => {
                return line
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(self.label("view.openEditors.group", &[("index", n.to_string())]))
                    .into_any_element()
            }
            Row::Tab(group, slot, id) => (group, slot, id),
        };
        let Some(tab) = self
            .editor
            .groups
            .get(&group)
            .and_then(|g| g.tabs.get(slot))
            .filter(|t| t.id == id)
        else {
            return line.into_any_element();
        };
        let active = group == self.editor.focused && self.editor.groups[&group].active == Some(id);
        let hover = self.ui_color("list.hoverBackground");
        let close = div()
            .id(("open-editor-close", index))
            .debug_selector(move || format!("open-editor-close-{index}"))
            .flex_shrink_0()
            .px_1()
            .hover(|s| s.bg(hover))
            .child(self.label("editors.closeTab", &[]))
            .on_click(cx.listener(move |v, _, _, cx| {
                cx.stop_propagation();
                v.close_tab_checked(group, id, cx);
            }));
        let mut item = line
            .id(("open-editor", index))
            .debug_selector(move || format!("open-editor-{index}"))
            .cursor_pointer()
            .when(active, |d| {
                d.bg(self.ui_color("list.activeSelectionBackground"))
                    .text_color(self.ui_color("list.activeSelectionForeground"))
            })
            .when(!active, |d| d.hover(|s| s.bg(hover)))
            .child(close)
            .when(tab.dirty, |d| d.child(self.label("editors.dirty", &[])))
            .when(tab.pinned, |d| d.child(self.label("editors.pinned", &[])))
            .when(tab.preview, |d| {
                d.italic()
                    .child(self.label("view.openEditors.preview", &[]))
            })
            .child(div().min_w_0().truncate().child(self.editor_tab_title(tab)))
            .on_click(cx.listener(move |v, _, window, cx| {
                if v.editor
                    .groups
                    .get(&group)
                    .and_then(|g| g.tab(id))
                    .is_some()
                {
                    v.switch_tab(group, id);
                    v.focus_group_code(group, window, cx);
                    v.focus_group = Some(group);
                    cx.notify();
                }
            }));
        if let Some(path) = self.disk_path(&tab.resource) {
            if let Some(parent) = path.parent() {
                let folder = parent.strip_prefix(&self.root).unwrap_or(parent);
                if !folder.as_os_str().is_empty() {
                    item = item.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .opacity(0.76)
                            .child(folder.display().to_string()),
                    );
                }
            }
            item = item.tooltip(crate::metadata::tooltip::tab_tooltip(
                path.display().to_string(),
                self.ui_color("editorHoverWidget.background"),
                self.ui_color("editorHoverWidget.foreground"),
                self.ui_color("editorHoverWidget.border"),
            ));
        }
        item.into_any_element()
    }
}
