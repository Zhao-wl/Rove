//! Review Canvas Editor Tab (`Resource::Virtual("rove-review://canvas")`).
//!
//! Hosts the single zero-network WebView2 visual stage (mocked cleanly in headless GPUI tests)
//! supporting all 3 visual modes:
//! - F1 Spatial Canvas (`CanvasMode::Canvas`, icon `$(layout)`) + `$(target)` 1–2 hop focus toggle
//! - F5 Blast-Radius Graph (`CanvasMode::Blast`, icon `$(radio-tower)`)
//! - F6 Runtime Sequence Diff (`CanvasMode::Sequence`, icon `$(pulse)`) + `$(folder-opened)`
//!   import `.rove-trace.json` + `$(beaker)` / `$(symbol-event)` trace provenance indicator
//!
//! All EditorTitle controls are pure Codicon buttons with Rove-native hover tooltips.

use super::canvas_assets::{
    CanvasMode, CanvasSnapshotPayload, CanvasThemeKind, CanvasThemePalette, HostToCanvasMessage,
};
#[cfg(test)]
use super::canvas_backend::MockCanvasLog;
use super::canvas_backend::{
    CanvasBackend, CanvasBackendEvent, CanvasEventSender, CanvasLifecycle, IdleRecycleTracker,
};
use super::new_canvas_backend;
use super::style::{codicon, native_tooltip, opt_theme_color, theme_color, tr, with_alpha};
use crate::documents::EditorGroupId;
use crate::editors::TabId;
use gpui::{
    canvas, div, prelude::*, px, AnyElement, Bounds, Context, FocusHandle, MouseButton, Pixels,
    SharedString,
};
use rove_i18n::Strings;
use rove_review::{PrecisionTag, ReviewSnapshot, SequenceSource};
use rove_theme::{Theme, ThemeKind};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Pure-icon actions triggered from the Review Canvas tab's EditorTitle bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasTitleAction {
    SetMode(CanvasMode),
    ToggleFocusMode,
    ImportTrace,
}

/// Window-owned state for the single lazy Review Canvas WebView2 instance.
pub struct ReviewCanvasState {
    pub backend: Rc<RefCell<Box<dyn CanvasBackend>>>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub sender: CanvasEventSender,
    pub receiver: Option<async_channel::Receiver<CanvasBackendEvent>>,
    pub focus: Option<FocusHandle>,
    pub was_focused: bool,
    pub owner: Option<(EditorGroupId, TabId)>,
    pub ready: bool,
    pub pending: Vec<HostToCanvasMessage>,
    pub mode: CanvasMode,
    pub focus_mode: bool,
    pub focus_card_id: Option<String>,
    pub selected_blast_symbol_id: Option<String>,
    pub pushed_generation: Option<u64>,
    pub runtime_missing: bool,
    pub idle: IdleRecycleTracker,
    pub visible: Rc<Cell<bool>>,
    pub viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    #[cfg(test)]
    pub mock_log: Rc<RefCell<MockCanvasLog>>,
}

impl Default for ReviewCanvasState {
    fn default() -> Self {
        let (sender, receiver) = async_channel::unbounded();
        #[cfg(test)]
        let mock_log = Rc::new(RefCell::new(MockCanvasLog::default()));
        let backend = new_canvas_backend(
            sender.clone(),
            #[cfg(test)]
            mock_log.clone(),
        );
        Self {
            backend: Rc::new(RefCell::new(backend)),
            sender,
            receiver: Some(receiver),
            focus: None,
            was_focused: false,
            owner: None,
            ready: false,
            pending: Vec::new(),
            mode: CanvasMode::Canvas,
            focus_mode: false,
            focus_card_id: None,
            selected_blast_symbol_id: None,
            pushed_generation: None,
            runtime_missing: false,
            idle: IdleRecycleTracker::default(),
            visible: Rc::new(Cell::new(false)),
            viewport_bounds: Rc::new(Cell::new(None)),
            #[cfg(test)]
            mock_log,
        }
    }
}

impl ReviewCanvasState {
    /// Posts a typed message immediately when WebView2 is ready, or queues it until `Ready`.
    pub fn post_or_queue(&mut self, msg: HostToCanvasMessage) {
        if self.ready {
            self.backend.borrow_mut().post(&msg);
        } else {
            self.pending.push(msg);
        }
    }

    /// Pushes theme variables into the live WebView2 without recreating the controller.
    pub fn push_theme(
        &mut self,
        theme: &dyn Theme,
        kind: ThemeKind,
        font_family: &str,
        font_size: f64,
    ) {
        let bg = CanvasThemePalette::editor_background_rgba(theme, kind);
        self.backend.borrow_mut().set_background(bg);
        let palette = CanvasThemePalette::from_theme(theme, kind, font_family, font_size);
        let msg = HostToCanvasMessage::set_theme(CanvasThemeKind::from(kind), palette);
        self.post_or_queue(msg);
    }

    /// Switches active mode (`Canvas` / `Blast` / `Sequence`) and notifies the WebView2 stage.
    pub fn set_mode(&mut self, mode: CanvasMode) -> bool {
        let changed = self.mode != mode;
        self.mode = mode;
        if self.backend.borrow().lifecycle() != CanvasLifecycle::Absent {
            self.post_or_queue(HostToCanvasMessage::SetMode { mode });
        }
        changed
    }

    /// Pushes the complete 3-mode snapshot payload to the WebView2 stage.
    pub fn push_snapshot(&mut self, snapshot: &ReviewSnapshot) {
        let focus_id = self
            .focus_mode
            .then(|| {
                self.focus_card_id
                    .as_deref()
                    .or_else(|| snapshot.canvas_graph.cards.first().map(|c| c.id.as_str()))
            })
            .flatten();
        let focus_hops = focus_id.map(|_| 2usize);
        let payload = CanvasSnapshotPayload::from_snapshot(
            snapshot,
            focus_id,
            focus_hops,
            self.selected_blast_symbol_id.as_deref(),
        );
        self.pushed_generation = Some(snapshot.generation);
        self.post_or_queue(HostToCanvasMessage::set_snapshot(payload));
        self.post_or_queue(HostToCanvasMessage::SetMode { mode: self.mode });
    }

    /// Tab title matching the active visual mode (`空间画布` / `影响半径` / `运行时序`).
    pub fn tab_title(&self, strings: &dyn Strings) -> String {
        let key = match self.mode {
            CanvasMode::Canvas => "review.canvas.tab.canvas",
            CanvasMode::Blast => "review.canvas.tab.blast",
            CanvasMode::Sequence => "review.canvas.tab.sequence",
        };
        tr(strings, key, &[])
    }
}

/// Renders the pure-icon EditorTitle controls for the Review Canvas editor tab:
/// - 3-mode switcher (`$(layout)` F1 / `$(radio-tower)` F5 / `$(pulse)` F6)
/// - Separator
/// - Contextual icons (`$(target)` focus 1–2 hops in F1; `$(folder-opened)` import trace +
///   `$(beaker)` / `$(symbol-event)` trace provenance indicator in F6)
#[allow(clippy::too_many_arguments)]
pub fn render_canvas_title_actions<H: 'static>(
    group: EditorGroupId,
    mode: CanvasMode,
    focus_mode: bool,
    sequence_source: Option<&SequenceSource>,
    zoom: f32,
    theme: &dyn Theme,
    strings: &dyn Strings,
    cx: &mut Context<H>,
    on_action: impl Fn(&mut H, CanvasTitleAction, &mut gpui::Window, &mut Context<H>) + Copy + 'static,
) -> Vec<AnyElement> {
    let z = zoom.max(0.5);
    let muted = theme_color(theme, &["descriptionForeground", "tab.inactiveForeground"]);
    let strong = theme_color(
        theme,
        &["tab.activeForeground", "list.activeSelectionForeground"],
    );
    let hover_bg = theme_color(theme, &["toolbar.hoverBackground", "tab.hoverBackground"]);
    let accent = theme_color(theme, &["tab.activeBorderTop", "focusBorder"]);
    let accent_soft = with_alpha(accent, 0.18);
    let border = opt_theme_color(theme, &["sideBar.border", "editorWidget.border"]);
    let ok_fg = theme_color(
        theme,
        &[
            "testing.iconPassed",
            "gitDecoration.addedResourceForeground",
        ],
    );

    let icon_btn = |id: String,
                    selector: &'static str,
                    icon_name: &'static str,
                    tip: String,
                    active: bool,
                    action: CanvasTitleAction,
                    cx: &mut Context<H>| {
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector.to_owned())
            .w(px(24.0 * z))
            .h(px(24.0 * z))
            .my_auto()
            .rounded(px(4.0 * z))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(if active { accent } else { muted })
            .when(active, |d| d.bg(accent_soft))
            .hover(move |s| s.bg(hover_bg).text_color(strong))
            .tooltip(native_tooltip(tip, theme, z))
            .child(codicon(icon_name, px(14.0 * z)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |host, _, window, cx| {
                on_action(host, action, window, cx);
            }))
            .into_any_element()
    };

    let mut out = vec![
        icon_btn(
            format!("review-canvas-mode-canvas-{}", group.0),
            "review-canvas-mode-canvas",
            "layout",
            tr(strings, "review.canvas.mode.canvas", &[]),
            mode == CanvasMode::Canvas,
            CanvasTitleAction::SetMode(CanvasMode::Canvas),
            cx,
        ),
        icon_btn(
            format!("review-canvas-mode-blast-{}", group.0),
            "review-canvas-mode-blast",
            "radio-tower",
            tr(strings, "review.canvas.mode.blast", &[]),
            mode == CanvasMode::Blast,
            CanvasTitleAction::SetMode(CanvasMode::Blast),
            cx,
        ),
        icon_btn(
            format!("review-canvas-mode-sequence-{}", group.0),
            "review-canvas-mode-sequence",
            "pulse",
            tr(strings, "review.canvas.mode.sequence", &[]),
            mode == CanvasMode::Sequence,
            CanvasTitleAction::SetMode(CanvasMode::Sequence),
            cx,
        ),
    ];

    // Slim 1px vertical separator between mode icons and contextual mode actions.
    if matches!(mode, CanvasMode::Canvas | CanvasMode::Sequence) {
        out.push(
            div()
                .w(px(1.0))
                .h(px(14.0 * z))
                .my_auto()
                .mx(px(3.0 * z))
                .when_some(border, |d, b| d.bg(b))
                .into_any_element(),
        );
    }

    match mode {
        CanvasMode::Canvas => {
            let tip = tr(
                strings,
                if focus_mode {
                    "review.canvas.focus.on"
                } else {
                    "review.canvas.focus.off"
                },
                &[],
            );
            out.push(icon_btn(
                format!("review-canvas-focus-{}", group.0),
                "review-canvas-focus",
                "target",
                tip,
                focus_mode,
                CanvasTitleAction::ToggleFocusMode,
                cx,
            ));
        }
        CanvasMode::Sequence => {
            out.push(icon_btn(
                format!("review-canvas-import-trace-{}", group.0),
                "review-canvas-import-trace",
                "folder-opened",
                tr(strings, "review.canvas.importTrace", &[]),
                false,
                CanvasTitleAction::ImportTrace,
                cx,
            ));
            let file_name = |p: &std::path::Path| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string())
            };
            let (src_icon, src_tip, src_color) = match sequence_source {
                Some(SequenceSource::RecordedTrace {
                    before_path,
                    after_path,
                }) => (
                    "symbol-event",
                    tr(
                        strings,
                        "review.canvas.source.recorded",
                        &[
                            ("before", file_name(before_path)),
                            ("after", file_name(after_path)),
                        ],
                    ),
                    ok_fg,
                ),
                other => {
                    let precision = match other {
                        Some(SequenceSource::StaticInferred { precision }) => *precision,
                        _ => PrecisionTag::Syntax,
                    };
                    (
                        "beaker",
                        tr(
                            strings,
                            "review.canvas.source.static",
                            &[("precision", tr(strings, precision_key(precision), &[]))],
                        ),
                        muted,
                    )
                }
            };
            out.push(
                div()
                    .id(SharedString::from(format!(
                        "review-canvas-trace-source-{}",
                        group.0
                    )))
                    .debug_selector(|| "review-canvas-trace-source".to_owned())
                    .w(px(22.0 * z))
                    .h(px(24.0 * z))
                    .my_auto()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(src_color)
                    .tooltip(native_tooltip(src_tip, theme, z))
                    .child(codicon(src_icon, px(13.0 * z)))
                    .into_any_element(),
            );
        }
        CanvasMode::Blast => {}
    }

    out
}

/// Renders the Review Canvas editor body viewport (WebView2 bounds canvas + occlusion + fallback).
#[allow(clippy::too_many_arguments)]
pub fn render_canvas_viewport<H: 'static>(
    state: &ReviewCanvasState,
    group: EditorGroupId,
    tab: TabId,
    zoom: f32,
    theme: &dyn Theme,
    strings: &dyn Strings,
    cx: &mut Context<H>,
    on_focus_click: impl Fn(&mut H, EditorGroupId, &mut gpui::Window, &mut Context<H>) + Copy + 'static,
    on_tab_key: impl Fn(&mut H, bool, &mut Context<H>) + Copy + 'static,
) -> AnyElement {
    let z = zoom.max(0.5);
    let owner = state.owner == Some((group, tab));
    let bg = theme_color(theme, &["editor.background"]);
    let muted = theme_color(theme, &["descriptionForeground", "tab.inactiveForeground"]);

    let mut key_ctx = gpui::KeyContext::default();
    key_ctx.set(super::registry::context::ACTIVE_CANVAS, "true");

    let mut root = div()
        .id(SharedString::from(format!("review-canvas-{}", group.0)))
        .debug_selector(move || format!("review-canvas-{}", group.0))
        .absolute()
        .inset_0()
        .bg(bg)
        .key_context(key_ctx);

    if state.runtime_missing {
        return root
            .flex()
            .items_center()
            .justify_center()
            .px(px(20.0 * z))
            .text_color(muted)
            .text_size(px(12.0 * z))
            .child(tr(strings, "review.canvas.unavailable", &[]))
            .into_any_element();
    }

    if let Some(focus) = state.focus.clone().filter(|_| owner) {
        root = root.track_focus(&focus).on_key_down(cx.listener(
            move |host, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "tab" {
                    on_tab_key(host, event.keystroke.modifiers.shift, cx);
                    cx.stop_propagation();
                }
            },
        ));
    }

    if !owner {
        return root.into_any_element();
    }

    let backend = state.backend.clone();
    let visible = state.visible.clone();
    let prepaint_visible = visible.clone();
    let prepaint_backend = backend.clone();
    let viewport_bounds = state.viewport_bounds.clone();

    let loading_overlay = (!state.ready || !visible.get()).then(|| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .text_color(muted)
            .text_size(px(12.0 * z))
            .child(tr(strings, "review.canvas.loading", &[]))
    });

    root.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |host, _, window, cx| {
            on_focus_click(host, group, window, cx);
        }),
    )
    .children(loading_overlay)
    .child(
        canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                viewport_bounds.set(Some(bounds));
                if prepaint_visible.get() && prepaint_backend.borrow().uses_native_child_window() {
                    window.sync_pointer_over_native_child(bounds);
                }
            },
            move |bounds: Bounds<Pixels>, (), window, _| {
                if visible.get() {
                    let occlusions: Vec<_> = window
                        .native_child_occlusions()
                        .map(|overlay| overlay.intersect(&bounds))
                        .filter(|overlay| {
                            overlay.size.width > px(0.0) && overlay.size.height > px(0.0)
                        })
                        .collect();
                    backend
                        .borrow_mut()
                        .layout(Some(bounds), window.scale_factor(), &occlusions);
                }
            },
        )
        .absolute()
        .inset_0(),
    )
    .into_any_element()
}

/// Registered string key describing a [`PrecisionTag`].
pub fn precision_key(precision: PrecisionTag) -> &'static str {
    match precision {
        PrecisionTag::Exact => "review.precision.exact",
        PrecisionTag::Approximate => "review.precision.approximate",
        PrecisionTag::Syntax => "review.precision.syntax",
    }
}
