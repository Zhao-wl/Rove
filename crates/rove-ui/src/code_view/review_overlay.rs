//! Review Workbench native `CodeView` overlay:
//! - **F2 Heatmap Diff**: 3px left thermal gutter bar, low-saturation line background tint,
//!   non-destructive alpha dimming under [`HeatFilterLevel`], minimap/overview markers, and
//!   native Rove hover tooltips.
//! - **F3 Entity / Refactoring Fold**: integrates pure `Moved` / `Renamed` / `FormatOnly`
//!   ranges into `CodeView`'s `Folding` / `VisualMap` pipeline, collapsing them into crisp
//!   single-line clickable inline chips with Codicon icons and hover verification tooltips.
//!
//! Zero-overhead guarantee: when no heatmap is attached and refactor folding is empty/disabled,
//! layout and paint take a single early return with zero heap allocations and zero visual diff.

use super::element::PaintLine;
use super::minimap::{Marker, MarkerKind};
use super::selection::{pos, Selection};
use super::view::{hsla, CodeView, SelectionSource};
use crate::shell::icons;
use gpui::{
    div, point, prelude::*, px, size, AnyElement, AnyView, App, AvailableSpace, Bounds, Context,
    Entity, Hsla, MouseButton, Pixels, SharedString, Window,
};
use rove_review::{FileHeatMap, HeatFilter, HeatLevel, LineHeatSpan, RefactorFold, RefactorKind};
use rove_theme::Color;
use std::cmp::Reverse;
use std::sync::Arc;

/// Minimap external marker source key for review heatmap indicators.
pub(crate) const REVIEW_HEAT_MINIMAP_SOURCE: &str = "review-heat";

/// Width in logical pixels of the left-edge thermal gutter strip (PRD §3.3).
pub const HEAT_GUTTER_WIDTH: f32 = 3.0;

/// Non-destructive text opacity (~0.30) applied to lines below the active [`HeatFilterLevel`].
pub const HEAT_DIM_OPACITY: u8 = 77;

/// Three-step thermal focus filter for `CodeView` (`All` -> `MidAndHigh` -> `HighOnly`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HeatFilterLevel {
    #[default]
    All,
    MidAndHigh,
    HighOnly,
}

impl HeatFilterLevel {
    /// Cycles through `All` -> `MidAndHigh` -> `HighOnly` -> `All`.
    pub const fn cycle(self) -> Self {
        match self {
            Self::All => Self::MidAndHigh,
            Self::MidAndHigh => Self::HighOnly,
            Self::HighOnly => Self::All,
        }
    }

    /// Returns `true` when `level` passes the active focus threshold.
    pub const fn matches(self, level: HeatLevel) -> bool {
        match self {
            Self::All => true,
            Self::MidAndHigh => matches!(level, HeatLevel::Mid | HeatLevel::High),
            Self::HighOnly => matches!(level, HeatLevel::High),
        }
    }

    /// Returns `true` when lines below the threshold should be dimmed.
    pub const fn is_filtering(self) -> bool {
        !matches!(self, Self::All)
    }
}

impl From<HeatFilter> for HeatFilterLevel {
    fn from(value: HeatFilter) -> Self {
        match value {
            HeatFilter::All => Self::All,
            HeatFilter::MidAndHigh => Self::MidAndHigh,
            HeatFilter::HighOnly => Self::HighOnly,
        }
    }
}

impl From<HeatFilterLevel> for HeatFilter {
    fn from(value: HeatFilterLevel) -> Self {
        match value {
            HeatFilterLevel::All => Self::All,
            HeatFilterLevel::MidAndHigh => Self::MidAndHigh,
            HeatFilterLevel::HighOnly => Self::HighOnly,
        }
    }
}

/// Codicon icon name for a pure-refactor fold chip (verified present in `mapping.json`).
pub const fn refactor_icon_name(kind: RefactorKind) -> &'static str {
    match kind {
        RefactorKind::Moved => "move",
        RefactorKind::Renamed => "replace-all",
        RefactorKind::FormatOnly => "whitespace",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RefactorFoldEntry {
    fold: RefactorFold,
    collapsed: bool,
}

/// Per-`CodeView` review overlay state (F2 heatmap + F3 refactor folding).
#[derive(Default)]
pub(crate) struct ReviewOverlay {
    heat: Option<Arc<FileHeatMap>>,
    heat_filter: HeatFilterLevel,
    refactor_folds: Vec<RefactorFoldEntry>,
    refactor_enabled: bool,
    /// Last-frame bounds of visible collapsed inline refactor chips (hit-testing & tests).
    chip_bounds: Vec<(u64, Bounds<Pixels>)>,
    /// Last-frame bounds of visible heat gutter hover targets (tests).
    heat_gutter_bounds: Vec<(u64, Bounds<Pixels>)>,
}

impl ReviewOverlay {
    pub(crate) fn has_heat(&self) -> bool {
        self.heat.is_some()
    }

    pub(crate) fn has_active_refactor_folds(&self) -> bool {
        self.refactor_enabled && !self.refactor_folds.is_empty()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.has_heat() || self.has_active_refactor_folds()
    }

    pub(crate) fn is_filtering_heat(&self) -> bool {
        self.heat.is_some() && self.heat_filter.is_filtering()
    }

    /// O(log k) zero-allocation heat span lookup for a 0-based document line.
    pub(crate) fn heat_span_at(&self, line: u64) -> Option<&LineHeatSpan> {
        let heat = self.heat.as_deref()?;
        let line = u32::try_from(line).ok()?;
        heat.heat_at_line(line)
    }

    pub(crate) fn heat_level_at(&self, line: u64) -> Option<HeatLevel> {
        self.heat_span_at(line).map(|span| span.level)
    }

    /// Returns `true` when `line` falls below the active [`HeatFilterLevel`] threshold.
    pub(crate) fn is_line_dimmed(&self, line: u64) -> bool {
        if !self.is_filtering_heat() {
            return false;
        }
        let level = self.heat_level_at(line).unwrap_or(HeatLevel::Low);
        !self.heat_filter.matches(level)
    }

    /// Non-destructive opacity multiplier for `paint_glyphs` / `paint_placeholder`.
    pub(crate) fn line_opacity(&self, line: u64) -> Option<u8> {
        self.is_line_dimmed(line).then_some(HEAT_DIM_OPACITY)
    }

    pub(crate) fn heat_tooltip_at(&self, line: u64) -> Option<String> {
        let span = self.heat_span_at(line)?;
        if span.tooltip.is_empty() {
            Some(format!("Heat {}", span.score))
        } else {
            Some(span.tooltip.clone())
        }
    }

    /// Builds minimap/overview markers for all thermal spans passing the active filter.
    pub(crate) fn minimap_markers(&self) -> Vec<Marker> {
        let Some(heat) = &self.heat else {
            return Vec::new();
        };
        let mut markers = Vec::new();
        for span in &heat.spans {
            if span.lines.is_empty() {
                continue;
            }
            let kind = match span.level {
                HeatLevel::High => MarkerKind::ReviewHeatHigh,
                HeatLevel::Mid if self.heat_filter.matches(HeatLevel::Mid) => {
                    MarkerKind::ReviewHeatMid
                }
                _ => continue,
            };
            markers.push(Marker {
                lines: u64::from(span.lines.start)..u64::from(span.lines.end),
                kind,
            });
        }
        markers
    }

    fn set_refactor_folds(&mut self, folds: Vec<RefactorFold>, enabled: bool) {
        let normalized = normalize_refactor_folds(folds);
        self.refactor_enabled = enabled;
        self.refactor_folds = normalized
            .into_iter()
            .map(|fold| RefactorFoldEntry {
                fold,
                collapsed: enabled,
            })
            .collect();
        if !enabled || self.refactor_folds.is_empty() {
            self.chip_bounds.clear();
        }
    }

    fn set_refactor_enabled(&mut self, enabled: bool) -> bool {
        if self.refactor_enabled == enabled {
            return false;
        }
        self.refactor_enabled = enabled;
        for entry in &mut self.refactor_folds {
            entry.collapsed = enabled;
        }
        if !enabled {
            self.chip_bounds.clear();
        }
        true
    }

    fn toggle_refactor_at(&mut self, line: u64) -> bool {
        if !self.refactor_enabled || self.refactor_folds.is_empty() {
            return false;
        }
        let Ok(line_u32) = u32::try_from(line) else {
            return false;
        };
        // Prefer exact start-line match; fall back to any refactor range containing `line`.
        let pos = self
            .refactor_folds
            .partition_point(|e| e.fold.new_lines.start < line_u32);
        if let Some(entry) = self
            .refactor_folds
            .get_mut(pos)
            .filter(|e| e.fold.new_lines.start == line_u32)
        {
            entry.collapsed = !entry.collapsed;
            return true;
        }
        if let Some(prev) = pos.checked_sub(1) {
            if let Some(entry) = self
                .refactor_folds
                .get_mut(prev)
                .filter(|e| e.fold.new_lines.contains(line_u32))
            {
                entry.collapsed = !entry.collapsed;
                return true;
            }
        }
        false
    }

    /// Expands any collapsed refactor fold that hides `line` (used by `unfold_to_reveal`).
    pub(crate) fn expand_containing(&mut self, line: u64) -> bool {
        if !self.refactor_enabled || self.refactor_folds.is_empty() {
            return false;
        }
        let Ok(line_u32) = u32::try_from(line) else {
            return false;
        };
        let pos = self
            .refactor_folds
            .partition_point(|e| e.fold.new_lines.start <= line_u32);
        let Some(prev) = pos.checked_sub(1) else {
            return false;
        };
        let entry = &mut self.refactor_folds[prev];
        if entry.collapsed
            && entry.fold.new_lines.start < line_u32
            && line_u32 < entry.fold.new_lines.end
        {
            entry.collapsed = false;
            return true;
        }
        false
    }

    /// Multi-line collapsed refactor ranges `(start, end)` fed into `Folding` / `VisualMap`.
    fn collapsed_multiline_ranges(&self) -> Vec<(u64, u64)> {
        if !self.refactor_enabled {
            return Vec::new();
        }
        self.refactor_folds
            .iter()
            .filter(|e| e.collapsed && e.fold.new_lines.len() >= 2)
            .map(|e| {
                (
                    u64::from(e.fold.new_lines.start),
                    u64::from(e.fold.new_lines.end),
                )
            })
            .collect()
    }

    fn entry_at_start(&self, line: u64) -> Option<&RefactorFoldEntry> {
        if !self.refactor_enabled || self.refactor_folds.is_empty() {
            return None;
        }
        let line_u32 = u32::try_from(line).ok()?;
        let pos = self
            .refactor_folds
            .partition_point(|e| e.fold.new_lines.start < line_u32);
        self.refactor_folds
            .get(pos)
            .filter(|e| e.fold.new_lines.start == line_u32)
    }

    fn entry_containing(&self, line: u64) -> Option<&RefactorFoldEntry> {
        if !self.refactor_enabled || self.refactor_folds.is_empty() {
            return None;
        }
        let line_u32 = u32::try_from(line).ok()?;
        let pos = self
            .refactor_folds
            .partition_point(|e| e.fold.new_lines.start <= line_u32);
        let prev = pos.checked_sub(1)?;
        self.refactor_folds
            .get(prev)
            .filter(|e| e.fold.new_lines.contains(line_u32))
    }

    pub(crate) fn is_refactor_header(&self, line: u64) -> bool {
        self.entry_at_start(line).is_some()
    }

    pub(crate) fn refactor_header_state(&self, line: u64) -> Option<bool> {
        self.entry_at_start(line).map(|e| e.collapsed)
    }

    pub(crate) fn is_collapsed_refactor_header(&self, line: u64) -> bool {
        self.entry_at_start(line).is_some_and(|e| e.collapsed)
    }

    pub(crate) fn collapsed_refactor_at(&self, line: u64) -> Option<&RefactorFold> {
        self.entry_at_start(line)
            .filter(|e| e.collapsed)
            .map(|e| &e.fold)
    }

    /// Clears per-document review data when `CodeView` switches to another document.
    /// Keeps user filter/toggle preferences intact while leaving the overlay completely inactive.
    pub(crate) fn clear_document(&mut self) {
        self.heat = None;
        self.refactor_folds.clear();
        self.chip_bounds.clear();
        self.heat_gutter_bounds.clear();
    }

    /// Resets the entire overlay back to its clean default state.
    pub(crate) fn reset_all(&mut self) {
        self.clear_document();
        self.heat_filter = HeatFilterLevel::All;
        self.refactor_enabled = false;
    }
}

/// Sorts refactor folds by `(start asc, end desc)` and drops empty or overlapping nested ranges
/// so every collapsed row owns at most one crisp inline chip and binary search stays exact.
fn normalize_refactor_folds(mut folds: Vec<RefactorFold>) -> Vec<RefactorFold> {
    folds.retain(|f| !f.new_lines.is_empty());
    folds.sort_by_key(|f| (f.new_lines.start, Reverse(f.new_lines.end)));
    let mut out: Vec<RefactorFold> = Vec::with_capacity(folds.len());
    for fold in folds {
        if let Some(prev) = out.last() {
            if fold.new_lines.start < prev.new_lines.end {
                continue;
            }
        }
        out.push(fold);
    }
    out
}

fn scale_alpha(color: Color, factor: u8) -> Color {
    Color(
        color.0,
        color.1,
        color.2,
        ((u16::from(color.3) * u16::from(factor)) / 255) as u8,
    )
}

fn review_tooltip(
    text: String,
    background: Hsla,
    foreground: Hsla,
    border: Hsla,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| {
        cx.new(|_| ReviewTooltip {
            text: text.clone(),
            background,
            foreground,
            border,
        })
        .into()
    }
}

struct ReviewTooltip {
    text: SharedString,
    background: Hsla,
    foreground: Hsla,
    border: Hsla,
}

impl Render for ReviewTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("review-overlay-tooltip")
            .debug_selector(|| "review-overlay-tooltip".to_owned())
            .max_w(px(440.0))
            .px_2()
            .py_1()
            .rounded(px(3.0))
            .border_1()
            .border_color(self.border)
            .bg(self.background)
            .text_color(self.foreground)
            .text_size(px(12.0))
            .whitespace_normal()
            .child(self.text.clone())
    }
}

impl CodeView {
    // ------------------------------------------------------------------ F2 Heatmap API

    /// Attaches or clears the per-file risk heatmap overlay for this `CodeView`.
    pub fn set_review_heat(&mut self, heat: Option<Arc<FileHeatMap>>, cx: &mut Context<Self>) {
        let same = match (&self.review.heat, &heat) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.review.heat = heat;
        if self.review.heat.is_none() {
            self.review.heat_gutter_bounds.clear();
        }
        self.sync_review_minimap_markers(cx);
        cx.notify();
    }

    /// Returns the active per-file review heatmap, if any.
    pub fn review_heat(&self) -> Option<&Arc<FileHeatMap>> {
        self.review.heat.as_ref()
    }

    /// Sets the active thermal focus filter (`All` / `MidAndHigh` / `HighOnly`).
    ///
    /// Non-destructive and O(1) on the text pipeline (no decoration invalidation or re-shaping).
    pub fn set_heat_filter(&mut self, filter: HeatFilterLevel, cx: &mut Context<Self>) {
        if self.review.heat_filter == filter {
            return;
        }
        self.review.heat_filter = filter;
        self.sync_review_minimap_markers(cx);
        cx.notify();
    }

    /// Returns the active thermal focus filter level.
    pub fn heat_filter(&self) -> HeatFilterLevel {
        self.review.heat_filter
    }

    /// Returns the structured hover tooltip text for `line` (0-based) when review heat covers it.
    pub fn heat_tooltip_at_line(&self, line: u64) -> Option<String> {
        self.review.heat_tooltip_at(line)
    }

    /// Returns the heat level at `line` (0-based), if covered by a changed heat span.
    pub fn review_heat_level_at_line(&self, line: u64) -> Option<HeatLevel> {
        self.review.heat_level_at(line)
    }

    /// Returns `true` when `line` (0-based) is dimmed by the active [`HeatFilterLevel`].
    pub fn is_line_dimmed_by_heat_filter(&self, line: u64) -> bool {
        self.review.is_line_dimmed(line)
    }

    // ------------------------------------------------------------------ F3 Refactor Fold API

    /// Replaces the file's pure-refactor fold list and sets whether refactor folding is enabled.
    pub fn set_review_refactor_folds(
        &mut self,
        folds: Vec<RefactorFold>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.review.set_refactor_folds(folds, enabled);
        self.apply_review_fold_changes(cx);
    }

    /// Toggles collapse/expand for the refactor fold starting at (or containing) `line` (0-based).
    /// Returns `true` when a matching active refactor fold was toggled.
    pub fn toggle_review_refactor_fold(&mut self, line: u64, cx: &mut Context<Self>) -> bool {
        if !self.review.toggle_refactor_at(line) {
            return false;
        }
        self.apply_review_fold_changes(cx);
        true
    }

    /// Enables or disables pure-refactor folding without discarding the loaded fold metadata.
    /// When disabled, all refactor folds are immediately cleared from `VisualMap` and chips vanish.
    pub fn set_refactor_fold_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !self.review.set_refactor_enabled(enabled) {
            return;
        }
        self.apply_review_fold_changes(cx);
    }

    /// Returns whether review refactor folding is currently enabled.
    pub fn refactor_fold_enabled(&self) -> bool {
        self.review.refactor_enabled
    }

    /// Returns whether a refactor fold at `line` (0-based) is currently collapsed into an inline chip.
    pub fn is_review_refactor_fold_collapsed(&self, line: u64) -> bool {
        self.review
            .entry_containing(line)
            .is_some_and(|entry| entry.collapsed)
    }

    /// Returns the active refactor fold covering `line` (0-based), if refactor folding is enabled.
    pub fn review_refactor_fold_at_line(&self, line: u64) -> Option<&RefactorFold> {
        self.review.entry_containing(line).map(|entry| &entry.fold)
    }

    /// Clears all review heatmap & refactor fold state cleanly, restoring default `CodeView`.
    pub fn clear_review_overlay(&mut self, cx: &mut Context<Self>) {
        let was_active = self.review.is_active()
            || self.review.heat_filter != HeatFilterLevel::All
            || !self.review.refactor_folds.is_empty()
            || self.review.refactor_enabled;
        self.review.reset_all();
        self.set_minimap_markers(REVIEW_HEAT_MINIMAP_SOURCE, Vec::new(), cx);
        let fold_changed = self.folding.clear_review();
        if fold_changed {
            self.sync_fold_map();
        }
        if was_active || fold_changed {
            cx.notify();
        }
    }

    /// Last-frame screen bounds of a collapsed refactor fold chip (used by tests/hit-testing).
    pub fn review_refactor_chip_bounds(&self, line: u64) -> Option<Bounds<Pixels>> {
        self.review
            .chip_bounds
            .iter()
            .find(|(l, _)| *l == line)
            .map(|(_, bounds)| *bounds)
    }

    /// Last-frame screen bounds of a visible heat gutter hover target (used by tests).
    pub fn review_heat_gutter_bounds(&self, line: u64) -> Option<Bounds<Pixels>> {
        self.review
            .heat_gutter_bounds
            .iter()
            .find(|(l, _)| *l == line)
            .map(|(_, bounds)| *bounds)
    }

    // ------------------------------------------------------------------ Internal CodeView hooks

    pub(super) fn sync_review_minimap_markers(&mut self, cx: &mut Context<Self>) {
        let markers = self.review.minimap_markers();
        self.set_minimap_markers(REVIEW_HEAT_MINIMAP_SOURCE, markers, cx);
    }

    pub(super) fn sync_review_folds_to_folding(&mut self) -> bool {
        let ranges = self.review.collapsed_multiline_ranges();
        self.folding.set_review_collapsed(ranges)
    }

    fn apply_review_fold_changes(&mut self, cx: &mut Context<Self>) {
        self.sync_review_folds_to_folding();
        self.sync_fold_map();
        let s = self.cursor.selection;
        let map = self.folding.map();
        if map.is_hidden(s.active.line.0) || map.is_hidden(s.anchor.line.0) {
            let line = map.prev_visible(s.active.line.0);
            let p = self.clamp_position(pos(line, s.active.column.0));
            self.cursor.set(Selection::caret(p));
            self.selection_changed(SelectionSource::Api, cx);
        }
        cx.notify();
    }

    /// Called by `replace_text` when switching documents (`keep_view_state == false`).
    pub(super) fn clear_review_document(&mut self) {
        self.review.clear_document();
        self.folding.clear_review();
    }

    /// Returns the 3px left thermal gutter strip color for `line`, if any.
    pub(super) fn review_heat_gutter_color(&self, line: u64) -> Option<Color> {
        let span = self.review.heat_span_at(line)?;
        let color = match span.level {
            HeatLevel::High => self.palette.review_heat_high_gutter?,
            HeatLevel::Mid => self.palette.review_heat_mid_gutter?,
            HeatLevel::Low => return None,
        };
        if self.review.heat_filter.matches(span.level) {
            Some(color)
        } else {
            Some(scale_alpha(color, HEAT_DIM_OPACITY))
        }
    }

    /// Returns the low-saturation full-row background tint for `line`, if any.
    pub(super) fn review_heat_background(&self, line: u64) -> Option<Color> {
        let span = self.review.heat_span_at(line)?;
        if !self.review.heat_filter.matches(span.level) {
            return None;
        }
        match span.level {
            HeatLevel::High => self.palette.review_heat_high_background,
            HeatLevel::Mid => self.palette.review_heat_mid_background,
            HeatLevel::Low => None,
        }
    }

    /// Returns the non-destructive opacity multiplier for `line` under the active heat filter.
    pub(super) fn review_line_opacity(&self, line: u64) -> Option<u8> {
        self.review.line_opacity(line)
    }

    /// Lays out interactive review overlay elements for visible rows:
    /// 1. Native hover tooltip hit-targets over visible thermal gutter indicators.
    /// 2. Crisp clickable inline fold chips for visible collapsed refactor ranges.
    ///
    /// Fast-exits immediately with zero allocations when review overlay is inactive.
    pub(super) fn layout_review_overlays(
        &mut self,
        lines: &[PaintLine],
        gutter_widths: (f32, f32, f32),
        view: &Entity<CodeView>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        if !self.review.is_active() {
            if !self.review.chip_bounds.is_empty() {
                self.review.chip_bounds.clear();
            }
            if !self.review.heat_gutter_bounds.is_empty() {
                self.review.heat_gutter_bounds.clear();
            }
            return Vec::new();
        }

        self.review.chip_bounds.clear();
        self.review.heat_gutter_bounds.clear();

        let mut elements = Vec::new();
        let text = self.layout.text;
        let gutter = self.layout.gutter;
        let lh = self.font.line_height;
        let visible_top = self
            .layout
            .sticky
            .map_or(text.origin.y, |bounds| bounds.bottom());
        let visible_bottom = text.bottom();

        let tip_bg = hsla(self.palette.review_tooltip_background);
        let tip_fg = hsla(self.palette.review_tooltip_foreground);
        let tip_border = hsla(self.palette.review_tooltip_border);

        // 1. Thermal gutter hover tooltips (merge wrapped segments of the same document line).
        if self.review.has_heat() && gutter.size.width > px(0.0) {
            let (glyph_w, ln_w, _) = gutter_widths;
            let tip_w = (glyph_w + ln_w).max(10.0).min(f32::from(gutter.size.width));
            let mut idx = 0;
            while idx < lines.len() {
                let line = lines[idx].line;
                let y_start = text.origin.y + px(lines[idx].y);
                let mut end = idx + 1;
                while end < lines.len() && lines[end].line == line {
                    end += 1;
                }
                let y_end = text.origin.y + px(lines[end - 1].y + lh);
                idx = end;

                let Some(span) = self.review.heat_span_at(line) else {
                    continue;
                };
                if span.level == HeatLevel::Low {
                    continue;
                }
                let top = y_start.max(visible_top);
                let bottom = y_end.min(visible_bottom);
                if bottom <= top {
                    continue;
                }
                let height = bottom - top;
                // The workbench localizes `tooltip` before handing spans to CodeView; the bare
                // score is a language-neutral fallback.
                let tooltip_text = if span.tooltip.is_empty() {
                    span.score.to_string()
                } else {
                    span.tooltip.clone()
                };
                let mut target = div()
                    .id(("review-heat-gutter", line))
                    .debug_selector(move || format!("review-heat-gutter-{line}"))
                    .w(px(tip_w))
                    .h(height)
                    .tooltip(review_tooltip(tooltip_text, tip_bg, tip_fg, tip_border))
                    .into_any_element();
                target.layout_as_root(
                    size(
                        AvailableSpace::Definite(px(tip_w)),
                        AvailableSpace::Definite(height),
                    ),
                    window,
                    cx,
                );
                target.prepaint_at(point(gutter.origin.x, top), window, cx);
                self.review.heat_gutter_bounds.push((
                    line,
                    Bounds::new(point(gutter.origin.x, top), size(px(tip_w), height)),
                ));
                elements.push(target);
            }
        }

        // 2. Inline collapsed refactor fold chips.
        if self.review.has_active_refactor_folds() {
            let chip_h = (lh - 2.0).max(14.0);
            let font_size = (self.font_size() * 0.88).clamp(10.0, 14.0);
            let icon_size = (font_size + 1.0).clamp(11.0, 15.0);
            let base_bg = self.palette.review_refactor_fold_background;
            let base_fg = self.palette.review_refactor_fold_foreground;
            let base_border = self.palette.review_refactor_fold_border;
            let hover_bg = self
                .palette
                .review_refactor_fold_hover_background
                .map(hsla)
                .unwrap_or_else(|| hsla(base_bg));

            for row in lines {
                if row.seg != 0 {
                    continue;
                }
                let Some(fold) = self.review.collapsed_refactor_at(row.line).cloned() else {
                    continue;
                };
                let row_y = text.origin.y + px(row.y);
                if row_y < visible_top || row_y + px(lh) > visible_bottom {
                    continue;
                }
                let indent_x = row
                    .entry
                    .as_ref()
                    .and_then(|entry| {
                        let xs = self.line_xs(row)?;
                        let leading =
                            entry.source.len() - entry.source.trim_start_matches([' ', '\t']).len();
                        Some(entry.display.x_for_source(&xs, leading as u32))
                    })
                    .unwrap_or(0.0);
                let chip_x = text.origin.x + px((indent_x - self.scroll.x as f32).max(0.0));
                let available = text.right() - chip_x - px(8.0);
                if available < px(24.0) {
                    continue;
                }
                let chip_y = row_y + px(((lh - chip_h) / 2.0).max(0.0));

                let dimmed = self.review.is_line_dimmed(row.line);
                let fg = if dimmed {
                    scale_alpha(base_fg, 150)
                } else {
                    base_fg
                };
                let count_fg = scale_alpha(fg, 180);
                let icon_glyph = icons::codepoint(refactor_icon_name(fold.kind));
                let hidden_count = fold.new_lines.len().saturating_sub(1);
                let line = row.line;
                let view_handle = view.clone();
                let tooltip_text = if fold.hover_tooltip.is_empty() {
                    fold.summary.clone()
                } else {
                    fold.hover_tooltip.clone()
                };

                let mut chip = div()
                    .id(("review-refactor-chip", line))
                    .debug_selector(move || format!("review-refactor-chip-{line}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .h(px(chip_h))
                    .max_w(available)
                    .px(px(7.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(hsla(base_border))
                    .bg(hsla(base_bg))
                    .text_color(hsla(fg))
                    .hover(move |style| style.bg(hover_bg))
                    .cursor_pointer()
                    .text_size(px(font_size))
                    .line_height(px(chip_h))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        view_handle.update(cx, |code, cx| {
                            code.toggle_review_refactor_fold(line, cx);
                        });
                    })
                    .tooltip(review_tooltip(tooltip_text, tip_bg, tip_fg, tip_border));

                if let Some(glyph) = icon_glyph {
                    chip = chip.child(
                        div()
                            .font_family(icons::FONT_FAMILY)
                            .text_size(px(icon_size))
                            .line_height(px(icon_size))
                            .flex_shrink_0()
                            .child(glyph.to_string()),
                    );
                }

                chip = chip.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(fold.summary.clone())),
                );

                if hidden_count > 0 {
                    chip = chip.child(
                        div()
                            .flex_shrink_0()
                            .text_color(hsla(count_fg))
                            .child(format!("+{hidden_count}")),
                    );
                }

                let mut chip = chip.into_any_element();
                let measured = chip.layout_as_root(
                    size(
                        AvailableSpace::MaxContent,
                        AvailableSpace::Definite(px(chip_h)),
                    ),
                    window,
                    cx,
                );
                chip.prepaint_at(point(chip_x, chip_y), window, cx);
                self.review
                    .chip_bounds
                    .push((line, Bounds::new(point(chip_x, chip_y), measured)));
                elements.push(chip);
            }
        }

        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_view::{colors, folding::Folding, CodeViewServices, Reveal};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use rove_buffer::RopeText;
    use rove_config::{DefaultSettings, SettingRegistry};
    use rove_review::{HeatFactor, HeatFactorKind, LineSpan, TextKey};
    use rove_theme::{DefaultTheme, ThemeKind};

    fn make_heat_span(
        start: u32,
        end: u32,
        score: u8,
        tooltip: &str,
        is_capped_refactor: bool,
    ) -> LineHeatSpan {
        LineHeatSpan {
            lines: LineSpan::new(start, end),
            score,
            level: HeatLevel::from_score(score),
            is_capped_refactor,
            factors: vec![HeatFactor {
                kind: if is_capped_refactor {
                    HeatFactorKind::PureRefactorCapped
                } else {
                    HeatFactorKind::AddedControlFlowBranch
                },
                weight: i16::from(score),
                label: tooltip.to_owned(),
                text: TextKey::default(),
            }],
            tooltip: tooltip.to_owned(),
        }
    }

    fn make_refactor_fold(
        kind: RefactorKind,
        start: u32,
        end: u32,
        summary: &str,
        hover_tooltip: &str,
    ) -> RefactorFold {
        RefactorFold {
            path: "Scripts/TechTree.cs".to_owned(),
            kind,
            new_lines: LineSpan::new(start, end),
            old_lines: Some(LineSpan::new(start + 10, end + 10)),
            summary: summary.to_owned(),
            hover_tooltip: hover_tooltip.to_owned(),
            summary_text: None,
            tooltip_text: TextKey::default(),
            old_ident: None,
            new_ident: None,
            rename_occurrences: 0,
        }
    }

    fn sample_heat_map() -> Arc<FileHeatMap> {
        Arc::new(FileHeatMap {
            path: "Scripts/TechTree.cs".to_owned(),
            peak_score: 94,
            peak_level: HeatLevel::High,
            spans: vec![
                make_heat_span(1, 2, 12, "Heat 12 · pure refactor (capped ≤15)", true),
                make_heat_span(3, 5, 55, "Heat 55 · +1 control-flow branch", false),
                make_heat_span(
                    7,
                    10,
                    94,
                    "Heat 94 · public base / 3 derived · +1 control-flow branch",
                    false,
                ),
            ],
        })
    }

    fn test_services(kind: ThemeKind) -> CodeViewServices {
        let mut settings = SettingRegistry::default();
        crate::code_view::options::register(&mut settings).unwrap();
        let theme = Arc::new(DefaultTheme {
            colors: colors::theme_registry(),
            kind,
        });
        CodeViewServices {
            settings: Arc::new(DefaultSettings(settings)),
            theme,
            theme_kind: kind,
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..8 {
            cx.run_until_parked();
            cx.update(|window, app| {
                window.refresh();
                app.refresh_windows();
            });
        }
        cx.run_until_parked();
    }

    #[test]
    fn heat_filter_level_cycles_matches_and_converts() {
        assert_eq!(HeatFilterLevel::All.cycle(), HeatFilterLevel::MidAndHigh);
        assert_eq!(
            HeatFilterLevel::MidAndHigh.cycle(),
            HeatFilterLevel::HighOnly
        );
        assert_eq!(HeatFilterLevel::HighOnly.cycle(), HeatFilterLevel::All);

        assert!(!HeatFilterLevel::All.is_filtering());
        assert!(HeatFilterLevel::MidAndHigh.is_filtering());
        assert!(HeatFilterLevel::HighOnly.is_filtering());

        assert!(HeatFilterLevel::All.matches(HeatLevel::Low));
        assert!(!HeatFilterLevel::MidAndHigh.matches(HeatLevel::Low));
        assert!(HeatFilterLevel::MidAndHigh.matches(HeatLevel::Mid));
        assert!(HeatFilterLevel::MidAndHigh.matches(HeatLevel::High));
        assert!(!HeatFilterLevel::HighOnly.matches(HeatLevel::Mid));
        assert!(HeatFilterLevel::HighOnly.matches(HeatLevel::High));

        for filter in [
            HeatFilter::All,
            HeatFilter::MidAndHigh,
            HeatFilter::HighOnly,
        ] {
            let level = HeatFilterLevel::from(filter);
            assert_eq!(HeatFilter::from(level), filter);
        }
    }

    #[test]
    fn refactor_kind_codicons_resolve_in_embedded_mapping() {
        for kind in [
            RefactorKind::Moved,
            RefactorKind::Renamed,
            RefactorKind::FormatOnly,
        ] {
            assert!(
                icons::codepoint(refactor_icon_name(kind)).is_some(),
                "missing codicon for {kind:?}"
            );
        }
    }

    #[test]
    fn review_overlay_lookup_dimming_and_minimap_markers_follow_filter() {
        let mut overlay = ReviewOverlay::default();
        assert!(!overlay.is_active());
        assert_eq!(overlay.heat_tooltip_at(7), None);
        assert!(!overlay.is_line_dimmed(0));
        assert!(overlay.minimap_markers().is_empty());

        overlay.heat = Some(sample_heat_map());
        assert!(overlay.is_active());
        assert_eq!(overlay.heat_level_at(0), None);
        assert_eq!(overlay.heat_level_at(1), Some(HeatLevel::Low));
        assert_eq!(overlay.heat_level_at(4), Some(HeatLevel::Mid));
        assert_eq!(overlay.heat_level_at(8), Some(HeatLevel::High));
        assert_eq!(
            overlay.heat_tooltip_at(8).as_deref(),
            Some("Heat 94 · public base / 3 derived · +1 control-flow branch")
        );
        assert_eq!(overlay.heat_tooltip_at(0), None);

        // HeatFilterLevel::All dims nothing and emits Mid + High minimap markers.
        assert!(!overlay.is_line_dimmed(0));
        assert!(!overlay.is_line_dimmed(1));
        assert!(!overlay.is_line_dimmed(4));
        assert!(!overlay.is_line_dimmed(8));
        assert_eq!(
            overlay.minimap_markers(),
            vec![
                Marker {
                    lines: 3..5,
                    kind: MarkerKind::ReviewHeatMid,
                },
                Marker {
                    lines: 7..10,
                    kind: MarkerKind::ReviewHeatHigh,
                },
            ]
        );

        // MidAndHigh dims unchanged & Low lines only.
        overlay.heat_filter = HeatFilterLevel::MidAndHigh;
        assert!(overlay.is_line_dimmed(0));
        assert!(overlay.is_line_dimmed(1));
        assert_eq!(overlay.line_opacity(1), Some(HEAT_DIM_OPACITY));
        assert!(!overlay.is_line_dimmed(4));
        assert!(!overlay.is_line_dimmed(8));
        assert_eq!(overlay.minimap_markers().len(), 2);

        // HighOnly dims unchanged, Low, AND Mid lines, and keeps only High on minimap.
        overlay.heat_filter = HeatFilterLevel::HighOnly;
        assert!(overlay.is_line_dimmed(0));
        assert!(overlay.is_line_dimmed(1));
        assert!(overlay.is_line_dimmed(4));
        assert!(!overlay.is_line_dimmed(8));
        assert_eq!(
            overlay.minimap_markers(),
            vec![Marker {
                lines: 7..10,
                kind: MarkerKind::ReviewHeatHigh,
            }]
        );

        overlay.reset_all();
        assert!(!overlay.is_active());
        assert!(!overlay.is_line_dimmed(0));
        assert!(overlay.minimap_markers().is_empty());
    }

    #[test]
    fn review_overlay_refactor_folds_normalize_toggle_and_disable() {
        let mut overlay = ReviewOverlay::default();
        // Deliberately unsorted with an overlapping inner fold and an empty fold.
        let folds = vec![
            make_refactor_fold(
                RefactorKind::Renamed,
                14,
                15,
                "m_Tree → m_ResearchTree ×12",
                "Verified bijective rename",
            ),
            make_refactor_fold(
                RefactorKind::Moved,
                4,
                12,
                "BuildTreeNodes() 88→210",
                "Moved",
            ),
            make_refactor_fold(RefactorKind::FormatOnly, 6, 9, "Nested overlap", "Overlap"),
            make_refactor_fold(RefactorKind::FormatOnly, 20, 20, "Empty", "Empty"),
        ];
        overlay.set_refactor_folds(folds, true);
        assert!(overlay.has_active_refactor_folds());
        assert_eq!(overlay.collapsed_multiline_ranges(), vec![(4, 12)]);
        assert!(overlay.is_collapsed_refactor_header(4));
        assert!(overlay.is_collapsed_refactor_header(14));
        assert!(!overlay.is_collapsed_refactor_header(6));

        // Toggle multi-line fold open & back closed.
        assert!(overlay.toggle_refactor_at(4));
        assert!(!overlay.is_collapsed_refactor_header(4));
        assert!(overlay.collapsed_multiline_ranges().is_empty());
        assert!(overlay.toggle_refactor_at(8)); // inside 4..12 re-collapses it
        assert!(overlay.is_collapsed_refactor_header(4));
        assert_eq!(overlay.collapsed_multiline_ranges(), vec![(4, 12)]);

        // Disabling clears all active collapsed ranges completely.
        assert!(overlay.set_refactor_enabled(false));
        assert!(!overlay.has_active_refactor_folds());
        assert!(overlay.collapsed_multiline_ranges().is_empty());
        assert!(!overlay.is_collapsed_refactor_header(4));
        assert!(!overlay.is_collapsed_refactor_header(14));

        // Re-enabling restores all refactor folds cleanly.
        assert!(overlay.set_refactor_enabled(true));
        assert!(overlay.is_collapsed_refactor_header(4));
        assert!(overlay.is_collapsed_refactor_header(14));
        assert_eq!(overlay.collapsed_multiline_ranges(), vec![(4, 12)]);
    }

    #[test]
    fn folding_review_channel_stays_isolated_from_user_folds() {
        let mut folding = Folding::default();
        folding.set_doc_lines(30);
        folding.set_computed(
            vec![super::super::folding::FoldRange::new(
                0,
                5,
                super::super::folding::FoldSource::Syntax,
            )
            .unwrap()],
            100,
        );
        assert!(folding.toggle_header(0));
        assert_eq!(folding.collapsed().len(), 1);

        assert!(folding.set_review_collapsed(vec![(10, 18)]));
        assert!(folding.map().is_hidden(2));
        assert!(folding.map().is_hidden(14));
        // Persisted user folds must not include transient review refactor folds.
        assert_eq!(folding.collapsed().len(), 1);

        // Recomputing syntax folds does not wipe review folds.
        folding.set_computed(
            vec![super::super::folding::FoldRange::new(
                0,
                5,
                super::super::folding::FoldSource::Syntax,
            )
            .unwrap()],
            100,
        );
        assert!(folding.map().is_hidden(14));

        // Revealing a line inside a review fold unfolds it without disturbing user fold 0..5.
        assert!(folding.reveal(14));
        assert!(!folding.map().is_hidden(14));
        assert!(folding.map().is_hidden(2));
        assert_eq!(folding.collapsed().len(), 1);
    }

    #[gpui::test]
    fn code_view_heatmap_updates_minimap_tooltips_dimming_and_resets_cleanly(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut code = CodeView::new(test_services(ThemeKind::Dark), cx);
            let source: String = (0..20)
                .map(|i| format!("    int value_{i} = {i};\n"))
                .collect();
            code.set_text(Some(Arc::new(RopeText::from_text(&source))), false, cx);
            code
        });
        settle(cx);

        // Inactive baseline: zero overlay state, zero dimming, no review minimap markers.
        view.read_with(cx, |code, _| {
            assert!(!code.review.is_active());
            assert_eq!(code.heat_tooltip_at_line(7), None);
            assert!(!code.is_line_dimmed_by_heat_filter(0));
            assert!(code.review_heat_gutter_bounds(7).is_none());
            assert!(!code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatHigh));
        });

        // Attach heatmap and verify lookup, colors, tooltips, and minimap/overview markers.
        view.update(cx, |code, cx| {
            code.set_review_heat(Some(sample_heat_map()), cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert_eq!(code.review_heat_level_at_line(1), Some(HeatLevel::Low));
            assert_eq!(code.review_heat_level_at_line(4), Some(HeatLevel::Mid));
            assert_eq!(code.review_heat_level_at_line(8), Some(HeatLevel::High));
            assert_eq!(
                code.heat_tooltip_at_line(8).as_deref(),
                Some("Heat 94 · public base / 3 derived · +1 control-flow branch")
            );
            assert_eq!(
                code.review_heat_gutter_color(8),
                code.palette().review_heat_high_gutter
            );
            assert_eq!(
                code.review_heat_background(8),
                code.palette().review_heat_high_background
            );
            assert_eq!(
                code.review_heat_gutter_color(4),
                code.palette().review_heat_mid_gutter
            );
            assert_eq!(code.review_heat_gutter_color(1), None);
            assert!(code.review_heat_gutter_bounds(8).is_some());
            assert!(code.review_heat_gutter_bounds(4).is_some());
            assert!(code.review_heat_gutter_bounds(0).is_none());
            assert_eq!(
                code.minimap.visual_marks[&MarkerKind::ReviewHeatMid],
                vec![3..5]
            );
            assert_eq!(
                code.minimap.visual_marks[&MarkerKind::ReviewHeatHigh],
                vec![7..10]
            );
            let bands = code
                .minimap
                .overview_bands()
                .expect("overview ruler bands should be built");
            let high_color = code.palette().review_heat_high_gutter.unwrap();
            let mid_color = code.palette().review_heat_mid_gutter.unwrap();
            assert!(bands
                .iter()
                .any(|(lane, _, color)| *lane == 0 && *color == high_color));
            assert!(bands
                .iter()
                .any(|(lane, _, color)| *lane == 0 && *color == mid_color));
            assert!(!code.is_line_dimmed_by_heat_filter(0));
        });

        // Cycle filter to MidAndHigh: low/unchanged dimmed, Mid+High active.
        view.update(cx, |code, cx| {
            code.set_heat_filter(HeatFilterLevel::MidAndHigh, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert_eq!(code.heat_filter(), HeatFilterLevel::MidAndHigh);
            assert!(code.is_line_dimmed_by_heat_filter(0));
            assert!(code.is_line_dimmed_by_heat_filter(1));
            assert!(!code.is_line_dimmed_by_heat_filter(4));
            assert!(!code.is_line_dimmed_by_heat_filter(8));
            assert!(code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatMid));
            assert!(code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatHigh));
        });

        // Cycle filter to HighOnly: Mid also dimmed, Mid dropped from minimap.
        view.update(cx, |code, cx| {
            code.set_heat_filter(HeatFilterLevel::HighOnly, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(code.is_line_dimmed_by_heat_filter(4));
            assert_eq!(code.review_heat_background(4), None);
            assert!(!code.is_line_dimmed_by_heat_filter(8));
            assert!(code.review_heat_background(8).is_some());
            assert!(!code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatMid));
            assert!(code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatHigh));
        });

        // Clear heatmap: everything resets cleanly.
        view.update(cx, |code, cx| {
            code.set_review_heat(None, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(!code.review.is_active());
            assert_eq!(code.heat_tooltip_at_line(8), None);
            assert!(!code.is_line_dimmed_by_heat_filter(0));
            assert!(code.review_heat_gutter_bounds(8).is_none());
            assert!(!code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatHigh));
        });
    }

    #[gpui::test]
    fn code_view_refactor_folds_collapse_expand_on_click_and_reset_when_disabled(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut code = CodeView::new(test_services(ThemeKind::Dark), cx);
            let source: String = (0..26)
                .map(|i| format!("    void Line_{i}() {{ DoWork({i}); }}\n"))
                .collect();
            code.set_text(Some(Arc::new(RopeText::from_text(&source))), false, cx);
            code
        });
        settle(cx);

        let initial_visual = view.read_with(cx, |code, _| {
            assert!(!code.refactor_fold_enabled());
            code.visual_map().visual_count()
        });

        let folds = vec![
            make_refactor_fold(
                RefactorKind::Moved,
                4,
                12,
                "BuildTreeNodes() 88→210",
                "Moved method with identical normalized AST",
            ),
            make_refactor_fold(
                RefactorKind::Renamed,
                14,
                15,
                "m_Tree → m_ResearchTree ×12",
                "Bijective field rename across 12 occurrences",
            ),
            make_refactor_fold(
                RefactorKind::FormatOnly,
                18,
                22,
                "Format / using order only",
                "Whitespace and comment-only formatting change",
            ),
        ];

        view.update(cx, |code, cx| {
            code.set_review_refactor_folds(folds, true, cx);
        });
        settle(cx);

        // Multi-line folds (4..12 hides 7 lines; 18..22 hides 3 lines) collapse in VisualMap,
        // and chips paint with real screen bounds.
        let chip_center = view.read_with(cx, |code, _| {
            assert!(code.refactor_fold_enabled());
            assert_eq!(code.visual_map().visual_count(), initial_visual - 10);
            assert!(code.fold_map().is_hidden(5));
            assert!(!code.fold_map().is_hidden(4));
            assert!(code.fold_map().is_hidden(20));
            assert!(code.is_review_refactor_fold_collapsed(4));
            assert!(code.is_review_refactor_fold_collapsed(14));
            assert!(code.is_review_refactor_fold_collapsed(18));
            // User persisted folds remain untouched.
            assert!(code.folds().is_empty());

            let chip4 = code
                .review_refactor_chip_bounds(4)
                .expect("moved fold chip must be laid out");
            let chip14 = code
                .review_refactor_chip_bounds(14)
                .expect("single-line rename chip must be laid out");
            assert!(chip4.size.width > px(20.0));
            assert!(chip14.size.width > px(20.0));
            point(
                chip4.origin.x + chip4.size.width / 2.0,
                chip4.origin.y + chip4.size.height / 2.0,
            )
        });

        // Clicking the collapsed inline fold chip expands it without double-toggling.
        cx.simulate_mouse_down(chip_center, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(chip_center, MouseButton::Left, Modifiers::none());
        settle(cx);

        view.read_with(cx, |code, _| {
            assert!(!code.is_review_refactor_fold_collapsed(4));
            assert!(!code.fold_map().is_hidden(5));
            assert_eq!(code.visual_map().visual_count(), initial_visual - 3);
            assert!(code.review_refactor_chip_bounds(4).is_none());
            // Other refactor folds remain collapsed.
            assert!(code.is_review_refactor_fold_collapsed(14));
            assert!(code.is_review_refactor_fold_collapsed(18));
        });

        // Single-line rename fold toggles cleanly via API.
        view.update(cx, |code, cx| {
            assert!(code.toggle_review_refactor_fold(14, cx));
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(!code.is_review_refactor_fold_collapsed(14));
            assert!(code.review_refactor_chip_bounds(14).is_none());
        });

        // Jumping to a hidden line inside 18..22 automatically unfolds that refactor fold.
        view.update(cx, |code, cx| {
            code.reveal_line(20, Reveal::Center, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(!code.is_review_refactor_fold_collapsed(18));
            assert!(!code.fold_map().is_hidden(20));
            assert_eq!(code.visual_map().visual_count(), initial_visual);
        });

        // Re-collapsing via disable -> enable restores all refactor folds, and disabling clears them.
        view.update(cx, |code, cx| {
            code.set_refactor_fold_enabled(false, cx);
            code.set_refactor_fold_enabled(true, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert_eq!(code.visual_map().visual_count(), initial_visual - 10);
            assert!(code.review_refactor_chip_bounds(4).is_some());
        });

        view.update(cx, |code, cx| {
            code.set_refactor_fold_enabled(false, cx);
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(!code.refactor_fold_enabled());
            assert_eq!(code.visual_map().visual_count(), initial_visual);
            assert!(code.fold_map().is_empty());
            assert!(code.review_refactor_chip_bounds(4).is_none());
            assert!(code.review_refactor_chip_bounds(14).is_none());
        });

        // Document switch cleanly drops stale review state.
        view.update(cx, |code, cx| {
            code.set_review_heat(Some(sample_heat_map()), cx);
            code.set_refactor_fold_enabled(true, cx);
        });
        settle(cx);
        view.update(cx, |code, cx| {
            code.set_text(
                Some(Arc::new(RopeText::from_text("other file\nline 2\n"))),
                false,
                cx,
            );
        });
        settle(cx);
        view.read_with(cx, |code, _| {
            assert!(!code.review.is_active());
            assert_eq!(code.heat_tooltip_at_line(8), None);
            assert!(code.fold_map().is_empty());
            assert!(!code
                .minimap
                .visual_marks
                .contains_key(&MarkerKind::ReviewHeatHigh));
        });
    }
}
