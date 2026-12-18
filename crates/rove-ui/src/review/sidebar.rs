//! Review Workbench Sidebar (F4 Virtual Layer Peeling + Heat-Sorted Changed Files).
//!
//! Strictly minimalist, icon-first layout matching Rove `2026 Dark` / Light / HC themes:
//! - 35px sidebar header actions (mounted via `ShellHost::sidebar_title_action`):
//!   branch range ref chip + pure 22x22 Codicon icon buttons (`$(layers)`, `$(flame)`,
//!   `$(sparkle)` with 5px live AI status dot, `$(layout)` open canvas, `$(refresh)`).
//! - Section 1 (Virtual Layers): ultra-compact 24px rows with peel checkbox, layer Codicon,
//!   short 2–4 char label, alert icon (`.meta` baseline / zero-test), count, heat dot, and
//!   full breakdown hover tooltip.
//! - Section 2 (Changed Files): collapsible 22px header with pure-icon sort toggle (`$(flame)`
//!   heat vs `$(symbol-structure)` entity order) + 22px file rows filtered by unpeeled layers.

use super::style::{codicon, native_tooltip, opt_theme_color, theme_color, tr, with_alpha};
use crate::code_view::colors::{REVIEW_HEAT_HIGH_GUTTER, REVIEW_HEAT_MID_GUTTER};
use crate::code_view::HeatFilterLevel;
use crate::file_icons::FileIcons;
use gpui::{
    div, prelude::*, px, AnyElement, Context, EventEmitter, FocusHandle, Focusable, Hsla,
    MouseButton, SharedString, UniformListScrollHandle, Window,
};
use rove_i18n::Strings;
use rove_review::{
    ChangeKind, ChangedFile, HeatLevel, LayerId, RangeReviewProgress, ReviewSnapshot, VirtualLayer,
};
use rove_theme::{Theme, ThemeKind};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// Sort mode for the Review Sidebar's Changed Files list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReviewSidebarSort {
    /// Highest risk heat score first (ties broken by path).
    #[default]
    Heat,
    /// Deterministic layer/entity review order (Contracts -> CoreLogic -> Tests -> Refactor -> Assets).
    EntityOrder,
}

impl ReviewSidebarSort {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Heat => Self::EntityOrder,
            Self::EntityOrder => Self::Heat,
        }
    }
}

/// Live AI status indicator shown as a 5px dot on the sidebar `$(sparkle)` icon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AiStatusDot {
    #[default]
    Offline,
    Ready,
    Connected(u64),
    Error(String),
}

/// Pure-icon actions triggered from the 35px Review Sidebar header bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarHeaderAction {
    SelectBase,
    ToggleLayered,
    CycleHeatFilter,
    OpenAiConfig,
    OpenCanvas,
    Refresh,
}

/// Snapshot of state needed to render the 35px Review Sidebar header actions.
pub struct SidebarHeaderProps<'a> {
    pub range_label: &'a str,
    pub range_tooltip: &'a str,
    pub layered_mode: bool,
    pub heat_filter: HeatFilterLevel,
    pub ai_status: &'a AiStatusDot,
    pub ai_tooltip: &'a str,
    pub canvas_open: bool,
    pub zoom: f32,
    pub theme: &'a dyn Theme,
    pub strings: &'a dyn Strings,
}

/// Renders the compact 35px Review Sidebar title bar actions (ref chip + 5 pure Codicon buttons).
pub fn render_sidebar_title_actions<H: 'static>(
    props: SidebarHeaderProps<'_>,
    cx: &mut Context<H>,
    on_action: impl Fn(&mut H, SidebarHeaderAction, &mut Window, &mut Context<H>) + Copy + 'static,
) -> AnyElement {
    let z = props.zoom.max(0.5);
    let fg = theme_color(props.theme, &["sideBar.foreground", "foreground"]);
    let muted = theme_color(
        props.theme,
        &["descriptionForeground", "tab.inactiveForeground"],
    );
    let strong = theme_color(
        props.theme,
        &["tab.activeForeground", "list.activeSelectionForeground"],
    );
    let hover_bg = theme_color(
        props.theme,
        &["toolbar.hoverBackground", "list.hoverBackground"],
    );
    let active_bg = theme_color(
        props.theme,
        &["toolbar.activeBackground", "list.activeSelectionBackground"],
    );
    let accent = theme_color(props.theme, &["tab.activeBorderTop", "focusBorder"]);
    let accent_soft = with_alpha(accent, 0.18);
    let border = opt_theme_color(props.theme, &["sideBar.border", "editorWidget.border"]);
    let surface_bg = theme_color(props.theme, &["sideBar.background", "editor.background"]);
    let chip_bg = theme_color(
        props.theme,
        &["editorWidget.background", "sideBar.background"],
    );
    let heat_mid = theme_color(
        props.theme,
        &[REVIEW_HEAT_MID_GUTTER, "editorWarning.foreground"],
    );
    let heat_high = theme_color(
        props.theme,
        &[REVIEW_HEAT_HIGH_GUTTER, "editorError.foreground"],
    );

    let ai_dot_color = match props.ai_status {
        AiStatusDot::Connected(_) | AiStatusDot::Ready => theme_color(
            props.theme,
            &[
                "testing.iconPassed",
                "gitDecoration.addedResourceForeground",
            ],
        ),
        AiStatusDot::Offline => theme_color(
            props.theme,
            &["disabledForeground", "descriptionForeground"],
        ),
        AiStatusDot::Error(_) => {
            theme_color(props.theme, &["editorError.foreground", "errorForeground"])
        }
    };

    let ref_chip = div()
        .id("review-ref-chip")
        .debug_selector(|| "review-ref-chip".to_owned())
        .h(px(20.0 * z))
        .max_w(px(96.0 * z))
        .px(px(5.0 * z))
        .mr(px(2.0 * z))
        .rounded(px(3.0 * z))
        .bg(chip_bg)
        .when_some(border, |d, b| d.border_1().border_color(b))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0 * z))
        .text_size(px(11.0 * z))
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.text_color(fg).bg(hover_bg))
        .tooltip(native_tooltip(
            props.range_tooltip.to_owned(),
            props.theme,
            z,
        ))
        .child(codicon("git-branch", px(11.0 * z)))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .child(props.range_label.to_owned()),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |host, _, window, cx| {
            on_action(host, SidebarHeaderAction::SelectBase, window, cx);
        }));

    let icon_btn = |id: &'static str,
                    icon_name: &'static str,
                    tip: String,
                    active: bool,
                    tint: Option<gpui::Hsla>,
                    action: SidebarHeaderAction,
                    cx: &mut Context<H>| {
        let icon_color = match (active, tint) {
            (true, Some(c)) => c,
            (true, None) => strong,
            (false, _) => muted,
        };
        let bg = if active {
            if tint.is_some() {
                Some(accent_soft)
            } else {
                Some(active_bg)
            }
        } else {
            None
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .relative()
            .w(px(22.0 * z))
            .h(px(22.0 * z))
            .rounded(px(4.0 * z))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(icon_color)
            .when_some(bg, |d, c| d.bg(c))
            .hover(move |s| s.bg(hover_bg).text_color(strong))
            .tooltip(native_tooltip(tip, props.theme, z))
            .child(codicon(icon_name, px(14.0 * z)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |host, _, window, cx| {
                on_action(host, action, window, cx);
            }))
    };

    let layers_tip = tr(
        props.strings,
        if props.layered_mode {
            "review.toolbar.layers.on"
        } else {
            "review.toolbar.layers.off"
        },
        &[],
    );
    let heat_tip = heat_filter_tooltip(props.strings, props.heat_filter, cx);
    let heat_tint = match props.heat_filter {
        HeatFilterLevel::All => None,
        HeatFilterLevel::MidAndHigh => Some(heat_mid),
        HeatFilterLevel::HighOnly => Some(heat_high),
    };
    let canvas_tip = tr(props.strings, "review.toolbar.canvas", &[]);
    let refresh_tip = tr(props.strings, "review.toolbar.refresh", &[]);

    let ai_btn = icon_btn(
        "review-tb-ai",
        "sparkle",
        props.ai_tooltip.to_owned(),
        !matches!(props.ai_status, AiStatusDot::Offline),
        None,
        SidebarHeaderAction::OpenAiConfig,
        cx,
    )
    .child(
        div()
            .id("review-ai-status-dot")
            .debug_selector(|| "review-ai-status-dot".to_owned())
            .absolute()
            .right(px(2.0 * z))
            .bottom(px(2.0 * z))
            .w(px(6.0 * z))
            .h(px(6.0 * z))
            .rounded_full()
            .bg(ai_dot_color)
            .border_1()
            .border_color(surface_bg),
    );

    div()
        .id("review-sidebar-actions")
        .debug_selector(|| "review-sidebar-actions".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0 * z))
        .flex_shrink_0()
        .child(ref_chip)
        .child(icon_btn(
            "review-tb-layers",
            "layers",
            layers_tip,
            props.layered_mode,
            Some(accent),
            SidebarHeaderAction::ToggleLayered,
            cx,
        ))
        .child(icon_btn(
            "review-tb-heat",
            "flame",
            heat_tip,
            props.heat_filter != HeatFilterLevel::All,
            heat_tint,
            SidebarHeaderAction::CycleHeatFilter,
            cx,
        ))
        .child(ai_btn)
        .child(icon_btn(
            "review-tb-canvas",
            "layout",
            canvas_tip,
            props.canvas_open,
            Some(accent),
            SidebarHeaderAction::OpenCanvas,
            cx,
        ))
        .child(icon_btn(
            "review-tb-refresh",
            "refresh",
            refresh_tip,
            false,
            None,
            SidebarHeaderAction::Refresh,
            cx,
        ))
        .into_any_element()
}

/// Events emitted by [`ReviewSidebar`] back to `ReviewHost` / `Workbench`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewSidebarEvent {
    ToggleLayerPeeled(LayerId),
    OpenFile { path: String },
    ToggleFileReviewed(String),
}

/// Review Sidebar view rendering F4 Virtual Layers and the heat-sorted Changed Files tree.
pub struct ReviewSidebar {
    theme: Arc<dyn Theme>,
    theme_kind: ThemeKind,
    file_icons: Option<FileIcons>,
    strings: Arc<dyn Strings>,
    zoom: f32,
    snapshot: Option<Arc<ReviewSnapshot>>,
    progress: RangeReviewProgress,
    layered_mode: bool,
    sort: ReviewSidebarSort,
    files_collapsed: bool,
    active_path: Option<String>,
    analyzing: bool,
    no_repo: bool,
    error: Option<String>,
    /// Review range label (`base..target`) used by the empty-state message.
    base_label: String,
    focus: FocusHandle,
    files_scroll: UniformListScrollHandle,
    /// Visible-file list cached across frames; recomputed only when its inputs change.
    visible_cache: RefCell<Option<(VisibleKey, Rc<[VisibleEntry]>)>>,
}

/// One visible changed-file row: index into `ReviewSnapshot::files`, its layer and peak heat.
#[derive(Clone, Copy)]
struct VisibleEntry {
    file: usize,
    layer: LayerId,
    heat: u8,
}

#[derive(Clone, PartialEq, Eq)]
struct VisibleKey {
    generation: u64,
    snapshot: usize,
    file_count: usize,
    layered_mode: bool,
    sort: ReviewSidebarSort,
    peeled: BTreeSet<LayerId>,
}

/// Theme colors used by a changed-file row.
#[derive(Clone, Copy)]
struct FileRowColors {
    muted: Hsla,
    strong: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
    border: Option<Hsla>,
    heat_high: Hsla,
    heat_mid: Hsla,
    git_added: Hsla,
    git_modified: Hsla,
    git_deleted: Hsla,
}

impl EventEmitter<ReviewSidebarEvent> for ReviewSidebar {}

impl Focusable for ReviewSidebar {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReviewSidebar {
    pub fn new(
        theme: Arc<dyn Theme>,
        theme_kind: ThemeKind,
        strings: Arc<dyn Strings>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            theme,
            theme_kind,
            file_icons: None,
            strings,
            zoom: 1.0,
            snapshot: None,
            progress: RangeReviewProgress::default(),
            layered_mode: true,
            sort: ReviewSidebarSort::Heat,
            files_collapsed: false,
            active_path: None,
            analyzing: false,
            no_repo: false,
            error: None,
            base_label: "HEAD".to_owned(),
            focus: cx.focus_handle(),
            files_scroll: UniformListScrollHandle::new(),
            visible_cache: RefCell::new(None),
        }
    }

    pub fn set_theme(&mut self, theme: Arc<dyn Theme>, kind: ThemeKind, cx: &mut Context<Self>) {
        self.theme = theme;
        self.theme_kind = kind;
        cx.notify();
    }

    pub(crate) fn set_file_icons(&mut self, icons: Option<FileIcons>, cx: &mut Context<Self>) {
        self.file_icons = icons;
        cx.notify();
    }

    pub fn set_strings(&mut self, strings: Arc<dyn Strings>, cx: &mut Context<Self>) {
        self.strings = strings;
        cx.notify();
    }

    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if (self.zoom - zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            cx.notify();
        }
    }

    pub fn set_base_label(&mut self, label: &str, cx: &mut Context<Self>) {
        if self.base_label != label {
            label.clone_into(&mut self.base_label);
            cx.notify();
        }
    }

    pub fn set_analyzing(&mut self, analyzing: bool, cx: &mut Context<Self>) {
        if self.analyzing != analyzing {
            self.analyzing = analyzing;
            cx.notify();
        }
    }

    pub fn set_no_repo(&mut self, cx: &mut Context<Self>) {
        self.snapshot = None;
        *self.visible_cache.borrow_mut() = None;
        self.no_repo = true;
        self.error = None;
        self.analyzing = false;
        cx.notify();
    }

    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        self.no_repo = false;
        self.analyzing = false;
        cx.notify();
    }

    pub fn set_snapshot(
        &mut self,
        snapshot: Option<Arc<ReviewSnapshot>>,
        progress: RangeReviewProgress,
        cx: &mut Context<Self>,
    ) {
        self.snapshot = snapshot;
        *self.visible_cache.borrow_mut() = None;
        self.progress = progress;
        self.no_repo = false;
        self.error = None;
        self.analyzing = false;
        cx.notify();
    }

    pub fn set_progress(&mut self, progress: RangeReviewProgress, cx: &mut Context<Self>) {
        if self.progress != progress {
            self.progress = progress;
            cx.notify();
        }
    }

    pub fn set_active_path(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.active_path != path {
            self.active_path = path;
            cx.notify();
        }
    }

    pub fn layered_mode(&self) -> bool {
        self.layered_mode
    }

    pub fn set_layered_mode(&mut self, layered: bool, cx: &mut Context<Self>) {
        if self.layered_mode != layered {
            self.layered_mode = layered;
            cx.notify();
        }
    }

    pub fn toggle_layered_mode(&mut self, cx: &mut Context<Self>) -> bool {
        self.layered_mode = !self.layered_mode;
        cx.notify();
        self.layered_mode
    }

    pub fn sort(&self) -> ReviewSidebarSort {
        self.sort
    }

    pub fn toggle_sort(&mut self, cx: &mut Context<Self>) {
        self.sort = self.sort.toggle();
        cx.notify();
    }

    /// Visible virtual layers in canonical order (hides empty layers with zero alerts).
    pub fn visible_layers(&self) -> Vec<LayerId> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        snap.layers
            .iter()
            .filter(|l| l.is_visible())
            .map(|l| l.id)
            .collect()
    }

    /// Currently visible changed files after applying layer peeling & active sort order.
    pub fn visible_files(&self) -> Vec<String> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        self.visible_entries(snap)
            .iter()
            .map(|e| snap.files[e.file].path.as_str().to_owned())
            .collect()
    }

    /// Remaining unreviewed files across unpeeled layers (matches ActivityBar badge count).
    pub fn remaining_unpeeled_count(&self) -> usize {
        let Some(snap) = &self.snapshot else {
            return 0;
        };
        snap.layers
            .iter()
            .filter(|l| !self.progress.peeled_layers.contains(&l.id))
            .flat_map(|l| l.files.iter())
            .filter(|p| !self.progress.reviewed_files.contains(*p))
            .count()
    }

    /// Visible files after peeling and sorting, cached until the snapshot, peeled layers,
    /// layered mode or sort order change (render runs every frame).
    fn visible_entries(&self, snap: &ReviewSnapshot) -> Rc<[VisibleEntry]> {
        let key = VisibleKey {
            generation: snap.generation,
            snapshot: std::ptr::from_ref(snap) as usize,
            file_count: snap.files.len(),
            layered_mode: self.layered_mode,
            sort: self.sort,
            peeled: self.progress.peeled_layers.iter().copied().collect(),
        };
        if let Some((cached_key, entries)) = self.visible_cache.borrow().as_ref() {
            if *cached_key == key {
                return entries.clone();
            }
        }
        let entries: Rc<[VisibleEntry]> = self.compute_visible_files(snap).into();
        *self.visible_cache.borrow_mut() = Some((key, entries.clone()));
        entries
    }

    fn compute_visible_files(&self, snap: &ReviewSnapshot) -> Vec<VisibleEntry> {
        let mut layer_of: HashMap<&str, LayerId> = HashMap::new();
        let mut allowed: HashMap<&str, bool> = HashMap::new();
        for layer in snap.layers.iter() {
            let unpeeled = !self.layered_mode || !self.progress.peeled_layers.contains(&layer.id);
            for path in &layer.files {
                layer_of.insert(path.as_str(), layer.id);
                allowed.insert(path.as_str(), unpeeled);
            }
        }

        let mut items: Vec<VisibleEntry> = snap
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| allowed.get(f.path.as_str()).copied().unwrap_or(true))
            .map(|(i, f)| {
                let layer = layer_of
                    .get(f.path.as_str())
                    .copied()
                    .unwrap_or(LayerId::CoreLogic);
                let heat = snap
                    .heat_index
                    .file(f.path.as_str())
                    .map_or(0, |fm| fm.peak_score);
                VisibleEntry {
                    file: i,
                    layer,
                    heat,
                }
            })
            .collect();

        let path = |e: &VisibleEntry| snap.files[e.file].path.as_str();
        match self.sort {
            ReviewSidebarSort::Heat => {
                items.sort_by(|a, b| b.heat.cmp(&a.heat).then_with(|| path(a).cmp(path(b))));
            }
            ReviewSidebarSort::EntityOrder => {
                items.sort_by(|a, b| {
                    entity_layer_rank(a.layer)
                        .cmp(&entity_layer_rank(b.layer))
                        .then_with(|| b.heat.cmp(&a.heat))
                        .then_with(|| path(a).cmp(path(b)))
                });
            }
        }
        items
    }

    fn layer_peak_heat(&self, snap: &ReviewSnapshot, layer: &VirtualLayer) -> (u8, HeatLevel) {
        let peak = layer
            .files
            .iter()
            .filter_map(|p| snap.heat_index.file(p).map(|fm| fm.peak_score))
            .max()
            .unwrap_or(0);
        (peak, HeatLevel::from_score(peak))
    }

    fn layer_tooltip(&self, snap: &ReviewSnapshot, layer: &VirtualLayer, peak: u8) -> String {
        let title = tr(self.strings.as_ref(), layer_full_key(layer.id), &[]);
        let (added, deleted) = layer
            .files
            .iter()
            .filter_map(|p| snap.changed_file(p))
            .fold((0u64, 0u64), |(a, d), f| {
                (a + u64::from(f.added_lines), d + u64::from(f.deleted_lines))
            });
        if layer.alerts.is_empty() {
            tr(
                self.strings.as_ref(),
                "review.layer.tooltipNoExtra",
                &[
                    ("title", title),
                    ("count", layer.files.len().to_string()),
                    ("heat", peak.to_string()),
                    ("added", added.to_string()),
                    ("deleted", deleted.to_string()),
                ],
            )
        } else {
            let extra = layer
                .alerts
                .iter()
                .map(|a| {
                    if a.detail_text.is_empty() {
                        a.detail_tooltip.clone()
                    } else {
                        let args: Vec<(&str, String)> = a
                            .detail_text
                            .args
                            .iter()
                            .map(|(k, v)| (k.as_str(), v.clone()))
                            .collect();
                        tr(self.strings.as_ref(), &a.detail_text.key, &args)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            tr(
                self.strings.as_ref(),
                "review.layer.tooltip",
                &[
                    ("title", title),
                    ("count", layer.files.len().to_string()),
                    ("heat", peak.to_string()),
                    ("added", added.to_string()),
                    ("deleted", deleted.to_string()),
                    ("extra", extra),
                ],
            )
        }
    }

    fn file_tooltip(
        &self,
        snap: &ReviewSnapshot,
        file: &ChangedFile,
        layer: LayerId,
        heat: u8,
    ) -> String {
        let layer_name = tr(self.strings.as_ref(), layer_short_key(layer), &[]);
        let refactor_folds = snap
            .entity_diff(file.path.as_str())
            .map_or(0, |d| d.folds.len());
        // `review.file.refactorCount` starts with its own " · " separator.
        let extra = if refactor_folds > 0 {
            tr(
                self.strings.as_ref(),
                "review.file.refactorCount",
                &[("count", refactor_folds.to_string())],
            )
        } else {
            String::new()
        };
        tr(
            self.strings.as_ref(),
            "review.file.tooltip",
            &[
                ("path", file.path.as_str().to_owned()),
                ("layer", layer_name),
                ("score", heat.to_string()),
                ("added", file.added_lines.to_string()),
                ("deleted", file.deleted_lines.to_string()),
                ("extra", extra),
            ],
        )
    }

    fn file_row(
        &self,
        snap: &ReviewSnapshot,
        idx: usize,
        entry: VisibleEntry,
        colors: FileRowColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let z = self.zoom.max(0.5);
        let file_icons = self.file_icons.as_ref();
        let FileRowColors {
            muted,
            strong,
            hover_bg,
            active_bg,
            border,
            heat_high,
            heat_mid,
            git_added,
            git_modified,
            git_deleted,
        } = colors;
        let file = &snap.files[entry.file];
        let (layer, heat) = (entry.layer, entry.heat);
        let path_str = file.path.as_str().to_owned();
        let basename = Path::new(&path_str)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&path_str)
            .to_owned();
        let is_active = self.active_path.as_deref() == Some(path_str.as_str());
        let is_reviewed = self.progress.reviewed_files.contains(&path_str);
        let heat_level = HeatLevel::from_score(heat);
        let tip = self.file_tooltip(snap, file, layer, heat);

        let badge_color = match file.kind {
            ChangeKind::Added => git_added,
            ChangeKind::Modified | ChangeKind::Renamed => git_modified,
            ChangeKind::Deleted => git_deleted,
        };
        let pip_color = match heat_level {
            HeatLevel::High => heat_high,
            HeatLevel::Mid => heat_mid,
            HeatLevel::Low => border.unwrap_or(muted),
        };

        let icon_el: AnyElement = if let Some(icons) = file_icons {
            icons
                .element(
                    rove_theme::file_icons::IconTarget::File {
                        name: &basename,
                        language: Some(file.language.as_ref()),
                    },
                    self.theme_kind,
                    14.0 * z,
                    || codicon("file", px(14.0 * z)),
                )
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| {
                    div()
                        .text_color(muted)
                        .child(codicon("file", px(14.0 * z)))
                        .into_any_element()
                })
        } else {
            div()
                .text_color(muted)
                .child(codicon("file", px(14.0 * z)))
                .into_any_element()
        };

        let open_path = path_str.clone();
        let mark_path = path_str;
        let row = div()
            .id(SharedString::from(format!("review-file-{idx}")))
            .debug_selector(move || format!("review-file-{idx}"))
            .h(px(22.0 * z))
            .pl(px(14.0 * z))
            .pr(px(10.0 * z))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0 * z))
            .cursor_pointer()
            .when(is_active, |d| d.bg(active_bg).text_color(strong))
            .when(!is_active, |d| d.hover(move |s| s.bg(hover_bg)))
            .when(is_reviewed && !is_active, |d| d.opacity(0.5))
            .tooltip(native_tooltip(tip, self.theme.as_ref(), z))
            .child(icon_el)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .truncate()
                    .when(is_reviewed, |d| d.line_through())
                    .child(basename),
            )
            .child(
                div()
                    .w(px(12.0 * z))
                    .flex_shrink_0()
                    .text_center()
                    .text_size(px(11.0 * z))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(badge_color)
                    .child(file.kind.badge()),
            )
            .child(
                div()
                    .w(px(3.0 * z))
                    .h(px(12.0 * z))
                    .rounded(px(1.5 * z))
                    .flex_shrink_0()
                    .bg(pip_color),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(ReviewSidebarEvent::OpenFile {
                    path: open_path.clone(),
                });
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, _, _, cx| {
                    cx.emit(ReviewSidebarEvent::ToggleFileReviewed(mark_path.clone()));
                    cx.stop_propagation();
                }),
            );

        row.into_any_element()
    }
}

impl Render for ReviewSidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z = self.zoom.max(0.5);
        let fg = theme_color(self.theme.as_ref(), &["sideBar.foreground", "foreground"]);
        let muted = theme_color(
            self.theme.as_ref(),
            &["descriptionForeground", "tab.inactiveForeground"],
        );
        let strong = theme_color(
            self.theme.as_ref(),
            &["list.activeSelectionForeground", "tab.activeForeground"],
        );
        let hover_bg = theme_color(self.theme.as_ref(), &["list.hoverBackground"]);
        let active_bg = theme_color(self.theme.as_ref(), &["list.activeSelectionBackground"]);
        let border = opt_theme_color(self.theme.as_ref(), &["sideBar.border"]);
        let sec_bg = theme_color(
            self.theme.as_ref(),
            &["sideBarSectionHeader.background", "sideBar.background"],
        );
        let sec_fg = theme_color(
            self.theme.as_ref(),
            &["sideBarSectionHeader.foreground", "sideBar.foreground"],
        );
        let sec_border = opt_theme_color(
            self.theme.as_ref(),
            &["sideBarSectionHeader.border", "sideBar.border"],
        );
        let accent = theme_color(self.theme.as_ref(), &["tab.activeBorderTop", "focusBorder"]);
        let accent_soft = with_alpha(accent, 0.18);
        let chk_bg = theme_color(
            self.theme.as_ref(),
            &["checkbox.background", "input.background"],
        );
        let chk_border = theme_color(
            self.theme.as_ref(),
            &["checkbox.border", "input.border", "descriptionForeground"],
        );
        let warn_fg = theme_color(self.theme.as_ref(), &["editorWarning.foreground"]);
        let err_fg = theme_color(
            self.theme.as_ref(),
            &["errorForeground", "editorError.foreground"],
        );
        let progress_bg = theme_color(self.theme.as_ref(), &["progressBar.background"]);
        let heat_high = theme_color(
            self.theme.as_ref(),
            &[REVIEW_HEAT_HIGH_GUTTER, "editorError.foreground"],
        );
        let heat_mid = theme_color(
            self.theme.as_ref(),
            &[REVIEW_HEAT_MID_GUTTER, "editorWarning.foreground"],
        );
        let git_added = theme_color(
            self.theme.as_ref(),
            &["gitDecoration.addedResourceForeground"],
        );
        let git_modified = theme_color(
            self.theme.as_ref(),
            &["gitDecoration.modifiedResourceForeground"],
        );
        let git_deleted = theme_color(
            self.theme.as_ref(),
            &["gitDecoration.deletedResourceForeground"],
        );

        let mut root = div()
            .id("review-sidebar")
            .debug_selector(|| "review-sidebar".to_owned())
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .text_color(fg)
            .text_size(px(12.0 * z));

        // Slim 2px progress bar at top while background analysis runs.
        if self.analyzing {
            root = root.child(
                div()
                    .id("review-progress-bar")
                    .w_full()
                    .h(px(2.0))
                    .flex_shrink_0()
                    .bg(progress_bg),
            );
        }

        let Some(snap) = self.snapshot.clone() else {
            let (msg, is_error) = if self.analyzing {
                (tr(self.strings.as_ref(), "review.loading", &[]), false)
            } else if self.no_repo {
                (tr(self.strings.as_ref(), "review.empty.noRepo", &[]), false)
            } else if let Some(err) = &self.error {
                (
                    tr(
                        self.strings.as_ref(),
                        "review.error",
                        &[("reason", err.clone())],
                    ),
                    true,
                )
            } else {
                (
                    tr(
                        self.strings.as_ref(),
                        "review.empty.noChanges",
                        &[("base", self.base_label.clone())],
                    ),
                    false,
                )
            };
            return root.child(
                div()
                    .id("review-empty-state")
                    .debug_selector(|| "review-empty-state".to_owned())
                    .px(px(12.0 * z))
                    .py(px(10.0 * z))
                    .text_color(if is_error { err_fg } else { muted })
                    .whitespace_normal()
                    .child(msg),
            );
        };

        let visible_layers: Vec<&VirtualLayer> =
            snap.layers.iter().filter(|l| l.is_visible()).collect();
        if snap.files.is_empty() && visible_layers.is_empty() {
            return root.child(
                div()
                    .id("review-empty-state")
                    .debug_selector(|| "review-empty-state".to_owned())
                    .px(px(12.0 * z))
                    .py(px(10.0 * z))
                    .text_color(muted)
                    .whitespace_normal()
                    .child(tr(
                        self.strings.as_ref(),
                        "review.empty.noChanges",
                        &[("base", self.base_label.clone())],
                    )),
            );
        }

        // ---------------------------------------------------------------- Section 1: Virtual Layers
        if self.layered_mode && !visible_layers.is_empty() {
            let mut layer_list = div()
                .id("review-layer-list")
                .debug_selector(|| "review-layer-list".to_owned())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .py(px(2.0 * z));

            for layer in &visible_layers {
                let layer_id = layer.id;
                let slug = layer_slug(layer_id);
                let peeled = self.progress.peeled_layers.contains(&layer_id);
                let (peak, peak_level) = self.layer_peak_heat(&snap, layer);
                let tip = self.layer_tooltip(&snap, layer, peak);
                let name = tr(self.strings.as_ref(), layer_short_key(layer_id), &[]);

                let checkbox = div()
                    .w(px(13.0 * z))
                    .h(px(13.0 * z))
                    .rounded(px(2.0 * z))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if peeled { accent } else { chk_border })
                    .bg(if peeled { accent_soft } else { chk_bg })
                    .text_color(accent)
                    .when(peeled, |d| d.child(codicon("check", px(10.0 * z))));

                let heat_dot = match peak_level {
                    HeatLevel::High => div()
                        .w(px(6.0 * z))
                        .h(px(6.0 * z))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(heat_high),
                    HeatLevel::Mid => div()
                        .w(px(6.0 * z))
                        .h(px(6.0 * z))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(heat_mid),
                    HeatLevel::Low => div()
                        .w(px(6.0 * z))
                        .h(px(6.0 * z))
                        .rounded_full()
                        .flex_shrink_0()
                        .when_some(border, |d, b| d.border_1().border_color(b)),
                };

                let row = div()
                    .id(SharedString::from(format!("review-layer-{slug}")))
                    .debug_selector(move || format!("review-layer-{slug}"))
                    .h(px(24.0 * z))
                    .px(px(10.0 * z))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0 * z))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .when(peeled, |d| d.opacity(0.45))
                    .tooltip(native_tooltip(tip, self.theme.as_ref(), z))
                    .child(checkbox)
                    .child(
                        div()
                            .text_color(muted)
                            .child(codicon(layer_id.codicon(), px(14.0 * z))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .when(peeled, |d| d.line_through())
                            .child(name),
                    )
                    .when(!layer.alerts.is_empty(), |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("review-layer-alert-{slug}")))
                                .debug_selector(move || format!("review-layer-alert-{slug}"))
                                .text_color(warn_fg)
                                .child(codicon("warning", px(13.0 * z))),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.0 * z))
                            .text_color(muted)
                            .min_w(px(16.0 * z))
                            .text_right()
                            .child(layer.files.len().to_string()),
                    )
                    .child(heat_dot)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ReviewSidebarEvent::ToggleLayerPeeled(layer_id));
                    }));

                layer_list = layer_list.child(row);

                // Optional AI-curated business sublayers under CoreLogic (> 10 files).
                if layer_id == LayerId::CoreLogic && !layer.sublayers.is_empty() && !peeled {
                    for sub in &layer.sublayers {
                        layer_list = layer_list.child(
                            div()
                                .id(SharedString::from(format!("review-sublayer-{}", sub.id)))
                                .h(px(20.0 * z))
                                .pl(px(28.0 * z))
                                .pr(px(10.0 * z))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0 * z))
                                .text_size(px(11.0 * z))
                                .text_color(muted)
                                .child(codicon("list-tree", px(12.0 * z)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(sub.title.clone()),
                                )
                                .child(sub.files.len().to_string()),
                        );
                    }
                }
            }

            root = root.child(layer_list);
        }

        // ---------------------------------------------------------------- Section 2: Changed Files
        let visible_files = self.visible_entries(&snap);
        let total_files = snap.files.len();
        let sort_icon = match self.sort {
            ReviewSidebarSort::Heat => "flame",
            ReviewSidebarSort::EntityOrder => "symbol-structure",
        };
        let sort_tip = tr(
            self.strings.as_ref(),
            match self.sort {
                ReviewSidebarSort::Heat => "review.toolbar.sort.heat",
                ReviewSidebarSort::EntityOrder => "review.toolbar.sort.entity",
            },
            &[],
        );
        let chevron = if self.files_collapsed {
            "chevron-right"
        } else {
            "chevron-down"
        };

        let files_header = div()
            .id("review-files-section-header")
            .debug_selector(|| "review-files-section-header".to_owned())
            .h(px(22.0 * z))
            .flex_shrink_0()
            .px(px(6.0 * z))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(sec_bg)
            .text_color(sec_fg)
            .text_size(px(11.0 * z))
            .font_weight(gpui::FontWeight::BOLD)
            .cursor_pointer()
            .when_some(sec_border, |d, b| d.border_t_1().border_color(b))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0 * z))
                    .child(codicon(chevron, px(14.0 * z)))
                    .child(tr(self.strings.as_ref(), "review.section.files", &[]))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(muted)
                            .child(format!("{}/{total_files}", visible_files.len())),
                    ),
            )
            .child(
                div()
                    .id("review-sort-toggle")
                    .debug_selector(|| "review-sort-toggle".to_owned())
                    .w(px(20.0 * z))
                    .h(px(18.0 * z))
                    .rounded(px(3.0 * z))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(muted)
                    .hover(move |s| s.bg(hover_bg).text_color(strong))
                    .tooltip(native_tooltip(sort_tip, self.theme.as_ref(), z))
                    .child(codicon(sort_icon, px(13.0 * z)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_sort(cx);
                        cx.stop_propagation();
                    })),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.files_collapsed = !this.files_collapsed;
                cx.notify();
            }));

        root = root.child(files_header);

        if !self.files_collapsed {
            if visible_files.is_empty() {
                root = root.child(
                    div()
                        .id("review-file-list")
                        .debug_selector(|| "review-file-list".to_owned())
                        .flex_1()
                        .min_h_0()
                        .py(px(2.0 * z))
                        .child(
                            div()
                                .id("review-files-all-peeled")
                                .debug_selector(|| "review-files-all-peeled".to_owned())
                                .px(px(12.0 * z))
                                .py(px(8.0 * z))
                                .text_color(muted)
                                .whitespace_normal()
                                .child(tr(self.strings.as_ref(), "review.empty.allPeeled", &[])),
                        ),
                );
            } else {
                let colors = FileRowColors {
                    muted,
                    strong,
                    hover_bg,
                    active_bg,
                    border,
                    heat_high,
                    heat_mid,
                    git_added,
                    git_modified,
                    git_deleted,
                };
                let entries = visible_files.clone();
                let list_snap = snap.clone();
                // Virtualized: only rows in the viewport are built (and their tooltips formatted).
                let list = gpui::uniform_list(
                    "review-file-rows",
                    entries.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|idx| {
                                let entry = entries[idx];
                                this.file_row(&list_snap, idx, entry, colors, cx)
                            })
                            .collect()
                    }),
                )
                .track_scroll(self.files_scroll.clone())
                .flex_1()
                .min_h_0();
                root = root.child(
                    div()
                        .id("review-file-list")
                        .debug_selector(|| "review-file-list".to_owned())
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .py(px(2.0 * z))
                        .child(list),
                );
            }
        }

        root
    }
}

/// Heat-filter button tooltip, including the user's current keybinding for
/// `rove.review.cycleHeatFilter` (default `Alt+H`).
pub fn heat_filter_tooltip(
    strings: &dyn Strings,
    filter: HeatFilterLevel,
    cx: &gpui::App,
) -> String {
    let key = crate::keys::key_label(super::registry::CYCLE_HEAT_FILTER, cx)
        .unwrap_or_else(|| "Alt+H".to_owned());
    tr(
        strings,
        match filter {
            HeatFilterLevel::All => "review.toolbar.heat.all",
            HeatFilterLevel::MidAndHigh => "review.toolbar.heat.mid",
            HeatFilterLevel::HighOnly => "review.toolbar.heat.high",
        },
        &[("key", key)],
    )
}

pub fn layer_slug(id: LayerId) -> &'static str {
    match id {
        LayerId::AssetsAndMeta => "assets",
        LayerId::GeneratedAndRefactor => "refactor",
        LayerId::Contracts => "contracts",
        LayerId::CoreLogic => "core",
        LayerId::Tests => "tests",
    }
}

pub fn layer_short_key(id: LayerId) -> &'static str {
    match id {
        LayerId::AssetsAndMeta => "review.layer.assets",
        LayerId::GeneratedAndRefactor => "review.layer.refactor",
        LayerId::Contracts => "review.layer.contracts",
        LayerId::CoreLogic => "review.layer.core",
        LayerId::Tests => "review.layer.tests",
    }
}

pub fn layer_full_key(id: LayerId) -> &'static str {
    match id {
        LayerId::AssetsAndMeta => "review.layer.assets.full",
        LayerId::GeneratedAndRefactor => "review.layer.refactor.full",
        LayerId::Contracts => "review.layer.contracts.full",
        LayerId::CoreLogic => "review.layer.core.full",
        LayerId::Tests => "review.layer.tests.full",
    }
}

fn entity_layer_rank(id: LayerId) -> u8 {
    match id {
        LayerId::Contracts => 0,
        LayerId::CoreLogic => 1,
        LayerId::Tests => 2,
        LayerId::GeneratedAndRefactor => 3,
        LayerId::AssetsAndMeta => 4,
    }
}
