//! C# 类型及成员声明的引用数：每份可见文档只发一份后台查询，同一帧的布局只使用缓存。
use super::*;
use crate::{
    code_view::view::ReferenceLens,
    peek::{Marker, PeekKind, PeekRequest},
};
use gpui::{
    AvailableSpace, ContentMask, CursorStyle, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Style, WeakEntity,
};
use rove_base::Cancellation;
use rove_lang_cs::{query::QueryPoint, router::SemanticStatus};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueryKey {
    version: rove_base::Version,
    generation: u64,
    /// 增量覆盖层发布时基础代次可能不变，使用生命周期的状态修订号失效缓存。
    revision: u64,
}

struct Request {
    key: QueryKey,
    cancel: Cancellation,
    lenses: Arc<[ReferenceLens]>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct ReferenceLenses {
    requests: HashMap<DocumentId, Request>,
    debounce: Option<gpui::Task<()>>,
}

impl Workbench {
    pub(super) fn reference_lens_buffer_edited(&mut self, cx: &mut Context<Self>) {
        if self.reference_lenses.requests.is_empty() && self.reference_lenses.debounce.is_none() {
            return;
        }
        self.reference_lenses.requests.clear();
        self.reference_lenses.debounce = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(180))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.reference_lenses.debounce = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn sync_reference_lenses(&mut self, cx: &mut Context<Self>) {
        let mut active = self
            .views
            .keys()
            .flat_map(|&group| [(group, false), (group, true)])
            .filter_map(|(group, secondary)| {
                let document = self.shown_document(group, secondary)?;
                if !crate::nav::model::is_csharp(&document.metadata.language) {
                    return None;
                }
                let code = self.group_code(group, secondary)?.clone();
                Some((document, code))
            })
            .peekable();

        if active.peek().is_none() {
            self.reference_lenses.requests.clear();
            return;
        }
        let active: Vec<_> = active.collect();
        let router = self.cs_router().clone();
        let revision = self.index.status().revision;
        let generation = if self.reference_lenses.debounce.is_none()
            && router.semantic_status() == SemanticStatus::Ready
        {
            router.semantic_generation()
        } else {
            None
        };
        self.reference_lenses.requests.retain(|id, request| {
            Some(request.key.generation) == generation
                && request.key.revision == revision
                && active.iter().any(|(document, _)| {
                    document.id == *id && document.text.version() == request.key.version
                })
        });

        for (document, code) in active {
            let lenses = self
                .reference_lenses
                .requests
                .get(&document.id)
                .map(|request| request.lenses.clone())
                .unwrap_or_default();
            code.update(cx, |code, cx| code.set_reference_lenses(lenses, cx));

            let Some(generation) = generation else {
                continue;
            };
            let key = QueryKey {
                version: document.text.version(),
                generation,
                revision,
            };
            if self.reference_lenses.requests.contains_key(&document.id)
                || code.read(cx).version() != key.version
                || matches!(&document.resource, Resource::Workspace(path)
                    if router.buffers().get(path.as_str())
                        .is_none_or(|buffer| buffer.version != key.version))
            {
                continue;
            }

            let cancel = Cancellation::default();
            self.reference_lenses.requests.insert(
                document.id,
                Request {
                    key,
                    cancel: cancel.clone(),
                    lenses: Arc::from([]),
                },
            );
            let id = document.id;
            let resource = document.resource.clone();
            let router = router.clone();
            let query_cancel = cancel.clone();
            let task = cx.background_executor().spawn(async move {
                router.declaration_reference_counts(&resource, key.version, &query_cancel)
            });
            cx.spawn(async move |view, cx| {
                let counts = task.await;
                if cancel.check().is_err() {
                    return;
                }
                let _ = view.update(cx, |view, cx| {
                    if view.reference_lenses.requests.get(&id).map(|r| r.key) != Some(key)
                        || view.cs_router().semantic_status() != SemanticStatus::Ready
                        || view.cs_router().semantic_generation() != Some(key.generation)
                        || view.index.status().revision != key.revision
                    {
                        return;
                    }
                    let Ok(Some((generation, counts))) = counts else {
                        if matches!(counts, Err(rove_base::Error::Stale)) {
                            view.reference_lenses.requests.remove(&id);
                            cx.notify();
                        }
                        return;
                    };
                    if generation != key.generation {
                        view.reference_lenses.requests.remove(&id);
                        cx.notify();
                        return;
                    }
                    let lenses = counts
                        .into_iter()
                        .map(|count| ReferenceLens {
                            line: count.declaration.line.0,
                            declaration: count.declaration,
                            symbol: count.symbol,
                            label: view
                                .label(
                                    if count.count == 1 && !count.approximate {
                                        "peek.referenceCount.single"
                                    } else {
                                        "peek.referenceCount"
                                    },
                                    &[(
                                        "count",
                                        if count.approximate {
                                            format!("~{}", count.count)
                                        } else {
                                            count.count.to_string()
                                        },
                                    )],
                                )
                                .into(),
                        })
                        .collect();
                    view.reference_lenses.requests.get_mut(&id).unwrap().lenses = lenses;
                    view.sync_reference_lenses(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn reference_lens_overlay(
        &self,
        group: EditorGroupId,
        secondary: bool,
        cx: &Context<Self>,
    ) -> Option<ReferenceLensOverlay> {
        let document = self.shown_document(group, secondary)?;
        let request = self.reference_lenses.requests.get(&document.id)?;
        if request.lenses.is_empty() || document.text.version() != request.key.version {
            return None;
        }
        Some(ReferenceLensOverlay {
            workbench: cx.weak_entity(),
            code: self.group_code(group, secondary)?.clone(),
            slot: (group, secondary),
            document: document.id,
            key: request.key,
            color: self.ui_color("editorCodeLens.foreground"),
        })
    }

    fn open_reference_lens(
        &mut self,
        slot: (EditorGroupId, bool),
        id: DocumentId,
        key: QueryKey,
        lens: &ReferenceLens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.shown_document(slot.0, slot.1) else {
            return;
        };
        if document.id != id
            || document.text.version() != key.version
            || self.cs_router().semantic_status() != SemanticStatus::Ready
            || self.cs_router().semantic_generation() != Some(key.generation)
            || self.index.status().revision != key.revision
            || self.reference_lenses.requests.get(&id).map(|r| r.key) != Some(key)
        {
            return;
        }
        self.show_peek(
            slot.0,
            slot.1,
            &document,
            PeekRequest {
                kind: PeekKind::References,
                point: QueryPoint {
                    resource: document.resource.clone(),
                    position: lens.declaration,
                    version: key.version,
                },
                symbol: lens.symbol.clone(),
                marker: Marker::Auto,
                preset: None,
            },
            window,
            cx,
        );
    }
}

/// 作为代码视图之后的兄弟元素，在同一帧的 prepaint 中读可见声明位置。
pub(super) struct ReferenceLensOverlay {
    workbench: WeakEntity<Workbench>,
    code: Entity<CodeView>,
    slot: (EditorGroupId, bool),
    document: DocumentId,
    key: QueryKey,
    color: Hsla,
}

impl IntoElement for ReferenceLensOverlay {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for ReferenceLensOverlay {
    type RequestLayoutState = ();
    type PrepaintState = Vec<(AnyElement, Bounds<Pixels>)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style {
            position: gpui::Position::Absolute,
            ..Style::default()
        };
        style.size.width = px(0.).into();
        style.size.height = px(0.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (areas, mask) = {
            let code = self.code.read(cx);
            let mask = code.reference_lens_clip();
            let areas: Vec<_> = code
                .visible_reference_lenses()
                .chunk_by(|a, b| a.line == b.line)
                .filter_map(|lenses| {
                    code.reference_lens_bounds(lenses[0].line)
                        .map(|bounds| (lenses.to_vec(), bounds))
                })
                .collect();
            (areas, mask)
        };
        areas
            .into_iter()
            .map(|(lenses, bounds)| {
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .text_size(px(11.0))
                    .text_color(self.color);
                for (index, lens) in lenses.into_iter().enumerate() {
                    let workbench = self.workbench.clone();
                    let slot = self.slot;
                    let id = self.document;
                    let key = self.key;
                    let label = SharedString::from(lens.label.clone());
                    let element_id = format!(
                        "reference-lens-{}-{}-{}-{index}",
                        (slot.0).0,
                        slot.1,
                        lens.line
                    );
                    row = row.child(
                        div()
                            .debug_selector(|| element_id.clone())
                            .id(SharedString::from(element_id))
                            .flex_none()
                            .whitespace_nowrap()
                            .cursor(CursorStyle::PointingHand)
                            .occlude()
                            .on_click(move |_, window, cx| {
                                let _ = workbench.update(cx, |view, cx| {
                                    view.open_reference_lens(slot, id, key, &lens, window, cx);
                                });
                            })
                            .child(label),
                    );
                }
                let mut row = row.into_any_element();
                window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                    row.layout_as_root(
                        size(
                            AvailableSpace::Definite(bounds.size.width),
                            AvailableSpace::Definite(bounds.size.height),
                        ),
                        window,
                        cx,
                    );
                    row.prepaint_at(bounds.origin, window, cx);
                });
                (row, mask)
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        rows: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (row, mask) in rows {
            window.with_content_mask(Some(ContentMask { bounds: *mask }), |window| {
                row.paint(window, cx);
            });
        }
    }
}
