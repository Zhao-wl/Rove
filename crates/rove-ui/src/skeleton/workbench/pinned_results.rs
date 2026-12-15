//! 固定的是查询完成时的结果。重查写入当前组，保留原快照供比较。
use super::references_host::References;
use super::*;
use crate::search::view::SearchView;

struct Pin<T> {
    name: String,
    stale: bool,
    value: T,
}

pub(super) struct Groups<T> {
    // 0 是可写的当前组，固定组从 1 开始。
    selected: usize,
    entries: Vec<Pin<T>>,
}

impl<T> Default for Groups<T> {
    fn default() -> Self {
        Self {
            selected: 0,
            entries: Vec::new(),
        }
    }
}

impl<T> Groups<T> {
    pub(super) fn active(&self) -> Option<&T> {
        self.entries
            .get(self.selected.checked_sub(1)?)
            .map(|p| &p.value)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().map(|p| &p.value)
    }

    fn push(&mut self, name: String, value: T) {
        self.entries.push(Pin {
            name,
            stale: false,
            value,
        });
    }

    fn labels(&self) -> Vec<(String, bool)> {
        self.entries
            .iter()
            .map(|p| (p.name.clone(), p.stale))
            .collect()
    }
}

#[derive(Default)]
pub(super) struct PinnedResults {
    pub(super) search: Groups<Entity<SearchView>>,
    // 活动树保留在 Workbench.references。切换时把其他树连同事件订阅和滚动状态换出。
    references: Groups<References>,
}

impl PinnedResults {
    pub(super) fn mark_stale(&mut self) {
        for p in &mut self.search.entries {
            p.stale = true;
        }
        for p in &mut self.references.entries {
            p.stale = true;
        }
    }
}

impl Workbench {
    pub(super) fn pin_search(&mut self, cx: &mut Context<Self>) {
        if self.pins.search.selected != 0 {
            return;
        }
        let Some(query) = self.search.read(cx).completed_query() else {
            return;
        };
        let name = query.pattern.clone();
        let copy = Self::new_search(
            self.root.clone(),
            self.settings.clone(),
            self.theme.clone(),
            cx,
        );
        copy.update(cx, |s, cx| s.snapshot_from(&self.search, cx));
        self.pins.search.push(name, copy);
        self.select_pin(false, self.pins.search.entries.len(), cx);
    }

    pub(super) fn pin_references(&mut self, cx: &mut Context<Self>) {
        if self.pins.references.selected != 0 || !self.references.can_pin() {
            return;
        }
        let name = self.references.state.entry().unwrap().symbol.to_string();
        let live = self.references.live_after_pin();
        // 历史只归当前组所有，快照仅保留自己的查询点与结果。
        let entry = self.references.state.entry().unwrap().clone();
        self.references.state.history = vec![entry];
        self.references.state.current = Some(0);
        self.pins.references.push(name, live);
        self.pins.references.selected = self.pins.references.entries.len();
        cx.notify();
    }

    pub(super) fn reference_selection(&self) -> usize {
        self.pins.references.selected
    }

    pub(super) fn swap_reference_group(&mut self, target: usize) {
        let groups = &mut self.pins.references;
        if target > groups.entries.len() || groups.selected == target {
            return;
        }
        for index in [groups.selected, target] {
            if index > 0 {
                std::mem::swap(&mut self.references, &mut groups.entries[index - 1].value);
            }
        }
        groups.selected = target;
        self.references.published = None;
    }

    pub(super) fn reference_groups(&self) -> impl Iterator<Item = &References> {
        std::iter::once(&self.references).chain(self.pins.references.values())
    }

    pub(super) fn select_pin(&mut self, refs: bool, index: usize, cx: &mut Context<Self>) {
        if refs {
            if self.reference_selection() == index {
                return;
            }
            self.swap_reference_group(index);
        } else {
            if self.pins.search.selected == index || index > self.pins.search.entries.len() {
                return;
            }
            self.pins.search.selected = index;
        }
        cx.notify();
    }

    pub(super) fn close_pin(&mut self, refs: bool, cx: &mut Context<Self>) {
        let index = if refs {
            self.reference_selection()
        } else {
            self.pins.search.selected
        };
        if index == 0 {
            return;
        }
        self.select_pin(refs, 0, cx);
        if refs {
            self.pins.references.entries.remove(index - 1);
        } else {
            self.pins.search.entries.remove(index - 1);
        }
    }

    pub(super) fn refresh_pin(&mut self, refs: bool, cx: &mut Context<Self>) {
        if refs {
            if let Some(index) = self.references.state.current {
                self.rerun_reference(index, cx);
            }
        } else if let Some(query) = self
            .pins
            .search
            .active()
            .and_then(|s| s.read(cx).completed_query())
            .cloned()
        {
            self.select_pin(false, 0, cx);
            self.search.update(cx, |s, cx| s.rerun_snapshot(query, cx));
        }
    }

    pub(super) fn focus_result_group(
        &mut self,
        refs: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if refs {
            self.focus_references(window, cx);
        } else if let Some(pin) = self.pins.search.active() {
            window.focus(&pin.read(cx).list.focus_handle(cx));
        } else {
            self.search.update(cx, |s, cx| s.focus_query(window, cx));
        }
    }

    pub(super) fn with_result_groups(
        &self,
        refs: bool,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (selected, labels) = if refs {
            (self.reference_selection(), self.pins.references.labels())
        } else {
            (self.pins.search.selected, self.pins.search.labels())
        };
        let scope = if refs { "reference" } else { "search" };
        let hover = self.ui_color("list.hoverBackground");
        let active = self.ui_color("list.activeSelectionBackground");
        let fg = self.ui_color("list.activeSelectionForeground");
        let button = |key: &str, name: String| {
            let id = format!("{scope}-group-{key}");
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .cursor_pointer()
                // 避免按下时侧栏先获焦，把固定组切回当前组，导致抬起时按钮消失。
                .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                    window.prevent_default()
                })
                .flex_shrink_0()
                .px_1()
                .py_0p5()
                .hover(move |s| s.bg(hover))
                .child(name)
        };
        let mut tabs = div()
            .id(SharedString::from(format!("{scope}-groups")))
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll();
        let mut stale = false;
        for (index, (name, expired)) in
            std::iter::once((self.label("resultGroups.current", &[]), false))
                .chain(labels)
                .enumerate()
        {
            let caption = if index == 0 {
                name
            } else {
                self.label(
                    "resultGroups.group",
                    &[("number", index.to_string()), ("name", name)],
                )
            };
            if selected == index {
                stale = expired;
            }
            tabs = tabs.child(
                button(&index.to_string(), caption)
                    .max_w(px(130.))
                    .truncate()
                    .when(index == selected, |d| d.bg(active).text_color(fg))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.select_pin(refs, index, cx);
                        v.focus_result_group(refs, window, cx);
                    })),
            );
        }
        let mut bar = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .flex_shrink_0()
            .text_size(px(12. * self.shell.zoom()))
            .text_color(self.ui_color("sideBar.foreground"))
            .child(tabs);
        if selected == 0 {
            bar = bar.child(button("pin", self.label("resultGroups.pin", &[])).on_click(
                cx.listener(move |v, _, window, cx| {
                    if refs {
                        v.pin_references(cx);
                    } else {
                        v.pin_search(cx);
                    }
                    v.focus_result_group(refs, window, cx);
                }),
            ));
        } else {
            bar = bar
                .child(
                    button("refresh", self.label("resultGroups.refresh", &[])).on_click(
                        cx.listener(move |v, _, window, cx| {
                            v.refresh_pin(refs, cx);
                            v.focus_result_group(refs, window, cx);
                        }),
                    ),
                )
                .child(
                    button("close", self.label("resultGroups.close", &[])).on_click(cx.listener(
                        move |v, _, window, cx| {
                            v.close_pin(refs, cx);
                            v.focus_result_group(refs, window, cx);
                        },
                    )),
                );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(bar)
            .when(stale, |d| {
                d.child(
                    div()
                        .px_1()
                        .text_size(px(11. * self.shell.zoom()))
                        .text_color(self.ui_color("descriptionForeground"))
                        .child(self.label("resultGroups.stale", &[])),
                )
            })
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}
