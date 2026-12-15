//! #441. Expand one relationship level at a time in the References panel.
use super::*;
use crate::references::registry as reg;
use rove_lang_cs::{query::QueryPoint, router::hierarchy::TypeNode};

#[derive(Default)]
pub(super) struct Hierarchy {
    pub(super) active: bool,
    up: bool,
    calls: bool,
    rows: Vec<(usize, Option<usize>)>,
    epoch: u64,
    pending: Option<Cancellation>,
    path: Vec<TypeNode>,
    children: Vec<TypeNode>,
    selected: Option<usize>,
    unavailable: bool,
}

impl Hierarchy {
    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for (i, child) in self.children.iter().enumerate() {
            self.rows.push((i, None));
            self.rows
                .extend((0..child.calls.len()).map(|k| (i, Some(k))));
        }
    }
    pub(super) fn reset(&mut self) {
        if let Some(token) = self.pending.take() {
            token.cancel()
        }
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            ..Default::default()
        };
    }
}

impl Workbench {
    pub(super) fn type_hierarchy_command(
        &mut self,
        id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(id, reg::REMOVE_TYPE | reg::REMOVE_CALL) {
            let h = &mut self.references.hierarchy;
            if h.calls != (id == reg::REMOVE_CALL) {
                return;
            }
            if let Some(i) = h.selected.take() {
                h.children.remove(i);
                h.rebuild_rows();
            }
            cx.notify();
            return;
        }
        self.select_pin(true, 0, cx);
        self.references.hierarchy.reset();
        self.show_references_panel(cx);
        let group = self.editor.focused;
        let secondary = self
            .group_code(group, true)
            .is_some_and(|c| c.focus_handle(cx).contains_focused(window, cx));
        let point = self
            .shown_document(group, secondary)
            .filter(|doc| crate::nav::model::is_csharp(&doc.metadata.language))
            .and_then(|doc| {
                let code = self.group_code(group, secondary)?;
                Some(QueryPoint {
                    resource: doc.resource.clone(),
                    position: code.read(cx).selection().active,
                    version: doc.text.version(),
                })
            });
        let h = &mut self.references.hierarchy;
        h.active = true;
        h.calls = reg::is_call_command(id);
        h.up = matches!(id, reg::SUPERTYPES | reg::INCOMING);
        self.load_types(point, cx);
    }

    fn load_types(&mut self, point: Option<QueryPoint>, cx: &mut Context<Self>) {
        let router = self.cs_router().clone();
        let h = &mut self.references.hierarchy;
        if let Some(token) = h.pending.take() {
            token.cancel()
        }
        let cancel = Cancellation::default();
        h.pending = Some(cancel.clone());
        h.epoch = h.epoch.wrapping_add(1);
        let epoch = h.epoch;
        let parent = h.path.last().cloned();
        let up = h.up;
        let calls = h.calls;
        h.rows.clear();
        h.children.clear();
        h.selected = None;
        h.unavailable = false;
        let task = cx.background_executor().spawn(async move {
            let node = if let Some(parent) = parent {
                parent
            } else {
                let point = point.ok_or(Error::NotReady)?;
                if calls {
                    router.call_root(&point, &cancel)?
                } else {
                    router.type_root(&point, &cancel)?
                }
            };
            let children = if calls {
                router.call_children(&node, up, &cancel)?
            } else {
                router.type_children(&node, up, &cancel)?
            };
            Ok::<_, Error>((node, children))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                let router = v.cs_router().clone();
                let h = &mut v.references.hierarchy;
                if h.epoch != epoch || h.pending.is_none() {
                    return;
                }
                h.pending = None;
                match result {
                    Ok((node, children)) if router.type_node_current(&node) => {
                        if h.path.is_empty() {
                            h.path.push(node)
                        }
                        h.children = children;
                        h.rebuild_rows();
                    }
                    _ => {
                        h.unavailable = true;
                        h.path.clear();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn check_types(&mut self) {
        let router = self.cs_router().clone();
        let h = &mut self.references.hierarchy;
        if h.path
            .last()
            .is_some_and(|node| !router.type_node_current(node))
        {
            let (calls, up) = (h.calls, h.up);
            h.reset();
            h.calls = calls;
            h.up = up;
            h.active = true;
            h.unavailable = true;
        }
    }

    fn open_type(&mut self, i: usize, k: usize, preview: bool, cx: &mut Context<Self>) {
        self.check_types();
        let h = &mut self.references.hierarchy;
        let Some(node) = h.children.get(i) else {
            return;
        };
        let Some(target) = (if h.calls && k > 0 {
            node.calls.get(k - 1)
        } else {
            node.definitions.get(k)
        })
        .cloned() else {
            return;
        };
        h.selected = Some(i);
        let label = node.label.clone();
        if matches!(target.resource, Resource::Virtual(_)) {
            self.open_metadata_targets(self.editor.focused, &label, &[target], false, cx);
        } else {
            let options = OpenOptions {
                target: crate::documents::OpenTarget::Group(self.editor.focused),
                source: OpenSource::CodeNavigation,
                preview_tab: preview,
                preserve_focus: preview,
                selection: Some(target.selection),
                ..Default::default()
            };
            let _ = self
                .open_documents()
                .open(target.resource, options, Cancellation::default());
        }
        cx.notify();
    }

    fn type_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&(i, site)) = self.references.hierarchy.rows.get(row) else {
            return div().into_any_element();
        };
        let Some(node) = self.references.hierarchy.children.get(i) else {
            return div().into_any_element();
        };
        let hover = self.ui_color("list.hoverBackground");
        if let Some(k) = site {
            let target = &node.calls[k];
            let Resource::Workspace(path) = &target.resource else {
                return div().into_any_element();
            };
            let pos = target.selection.start();
            return div()
                .id(("call-site", row))
                .flex()
                .items_center()
                .h(px(24. * self.shell.zoom()))
                .pl_4()
                .gap_2()
                .hover(|s| s.bg(hover))
                .child(
                    div()
                        .id(("call-preview", row))
                        .debug_selector(move || format!("call-preview-{i}-{k}"))
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!(
                            "{}:{}:{}",
                            path.as_str(),
                            pos.line.0 + 1,
                            pos.column.0 + 1
                        ))
                        .on_click(cx.listener(move |v, _, _, cx| v.open_type(i, k + 1, true, cx))),
                )
                .child(
                    div()
                        .id(("call-jump", row))
                        .debug_selector(move || format!("call-jump-{i}-{k}"))
                        .cursor_pointer()
                        .px_1()
                        .child(self.label("calls.jump", &[]))
                        .on_click(cx.listener(move |v, _, _, cx| v.open_type(i, k + 1, false, cx))),
                )
                .into_any_element();
        }
        let mut row = div()
            .id(("type-node", i))
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap_2()
            .h(px(24. * self.shell.zoom()))
            .px_2()
            .hover(|s| s.bg(hover))
            .when(self.references.hierarchy.selected == Some(i), |d| {
                d.bg(self.ui_color("list.activeSelectionBackground"))
                    .text_color(self.ui_color("list.activeSelectionForeground"))
            })
            .child(
                div()
                    .id(("type-expand", i))
                    .px_2()
                    .flex_shrink_0()
                    .debug_selector(move || format!("type-expand-{i}"))
                    .cursor_pointer()
                    .child(if node.recursive { "↻" } else { "›" })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let h = &mut v.references.hierarchy;
                        if let Some(n) = h.children.get(i).cloned() {
                            if n.recursive {
                                return;
                            }
                            h.path.push(n);
                            v.load_types(None, cx);
                        }
                    })),
            )
            .child(
                div()
                    .id(("type-open", i))
                    .flex_shrink_0()
                    .debug_selector(move || format!("type-open-{i}"))
                    .cursor_pointer()
                    .child(node.label.clone())
                    .on_click(cx.listener(move |v, _, _, cx| v.open_type(i, 0, false, cx))),
            );
        if self.references.hierarchy.calls {
            row = row.child(format!("({})", node.calls.len()));
            if node.recursive {
                row = row.child(self.label("calls.recursive", &[]));
            }
            return row.into_any_element();
        }
        for (k, t) in node.definitions.iter().enumerate() {
            let label = match &t.resource {
                Resource::Workspace(p) => {
                    format!("{}:{}", p.as_str(), t.selection.start().line.0 + 1)
                }
                _ => self.label("view.openEditors.preview", &[]),
            };
            row = row.child(
                div()
                    .id(("type-preview", k))
                    .flex_shrink_0()
                    .debug_selector(move || format!("type-preview-{i}-{k}"))
                    .cursor_pointer()
                    .text_color(self.ui_color("descriptionForeground"))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| v.open_type(i, k, true, cx))),
            );
        }
        row.into_any_element()
    }

    pub(super) fn type_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.check_types();
        let h = &self.references.hierarchy;
        let title = self.label(
            if h.calls {
                if h.up {
                    "references.command.showIncomingCalls"
                } else {
                    "references.command.showOutgoingCalls"
                }
            } else if h.up {
                "references.command.showSupertypes"
            } else {
                "references.command.showSubtypes"
            },
            &[],
        );
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(
                div()
                    .id("type-exit")
                    .cursor_pointer()
                    .child("×")
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.references.hierarchy.reset();
                        cx.notify()
                    })),
            )
            .child(title);
        if h.path.len() > 1 {
            header = header.child(
                div()
                    .id("type-parent")
                    .debug_selector(|| "type-parent".into())
                    .cursor_pointer()
                    .child("←")
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.references.hierarchy.path.pop();
                        v.load_types(None, cx);
                    })),
            );
        }
        if let Some(node) = h.path.last() {
            header = header.child(node.label.clone());
        }
        let panel = div()
            .flex()
            .flex_col()
            .size_full()
            .text_color(self.ui_color("sideBar.foreground"))
            .child(header)
            .when(h.calls, |d| {
                d.child(
                    div()
                        .px_2()
                        .text_color(self.ui_color("descriptionForeground"))
                        .child(self.label("calls.static", &[])),
                )
            });
        if h.unavailable || h.pending.is_some() || h.children.is_empty() {
            let key = if h.pending.is_some() {
                "references.loading"
            } else if h.unavailable {
                if h.calls {
                    "calls.unavailable"
                } else {
                    "types.unavailable"
                }
            } else {
                if h.calls {
                    "calls.empty"
                } else {
                    "types.empty"
                }
            };
            return panel
                .child(div().px_2().child(self.label(key, &[])))
                .into_any_element();
        }
        panel
            .child(
                gpui::uniform_list(
                    "type-children",
                    h.rows.len(),
                    cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
                        range.map(|i| v.type_row(i, cx)).collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
impl Workbench {
    pub(super) fn type_panel_state(&self) -> (usize, usize, bool, bool) {
        let h = &self.references.hierarchy;
        (
            h.path.len(),
            h.children.len(),
            h.pending.is_some(),
            h.unavailable,
        )
    }
}
