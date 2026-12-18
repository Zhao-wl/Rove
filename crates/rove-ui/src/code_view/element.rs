//! 代码视图的 GPUI `Element`：布局可见行、生成绘制指令、登记鼠标处理。
//!
//! 帧内只读缓存（行显示形式、整形结果、装饰）；任何未命中都画占位并在绘制后调度空闲准备切片。

use super::columns::DisplayLine;
use super::guides;
use super::options::{
    CursorStyle, FinalNewline, FoldingControls, LineHighlight, LineNumbers, ScrollbarVisibility,
};
use super::scroll::{self, Metrics, ScrollPosition};
use super::view::{
    hsla, CodeView, CodeViewEvent, Drag, FrameLayout, FrameStats, LineEntry, RevealRows, Shaped,
    Viewport, JUMP_PREPARE_LIMIT, JUMP_PREPARE_MIN_FRAMES,
};
use super::wrap::WordWrap;
use crate::dpi;
use gpui::{
    fill, outline, point, px, quad, size, App, BorderStyle, Bounds, ContentMask,
    CursorStyle as MouseCursor, DispatchPhase, Element, ElementId, Entity, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, ScrollWheelEvent, Style, Window,
};
use rove_base::Line;
use rove_theme::Color;
use std::rc::Rc;
use std::time::Instant;

pub struct CodeElement {
    pub view: Entity<CodeView>,
}

impl IntoElement for CodeElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

/// 一条可见**视觉行**的绘制计划。软换行关闭时视觉行与缓冲行一一对应（`seg` 恒为 0）。
pub(crate) struct PaintLine {
    pub line: u64,
    /// 行顶边相对文本区顶边的 y（像素）。
    pub y: f32,
    pub entry: Option<Rc<LineEntry>>,
    pub shaped: Option<Rc<Shaped>>,
    /// 首行为本行的折叠区间：(是否已折叠)。
    pub fold: Option<bool>,
    /// #58：这是本缓冲行的第几条视觉行（0 为首条，只有首条画行号）。
    pub seg: u32,
    /// #58：本段在自己那条视觉行里的水平偏移（`续行缩进 - 段起点 x`，像素）。
    pub shift: f32,
    /// #58：续行缩进（像素，`wrappingIndent`）。
    pub indent: f32,
    /// #58：本段覆盖的源列区间（不换行时为整行）。
    pub range: std::ops::Range<u32>,
    /// #58：本段覆盖的显示字节区间（装饰、空白标记只画这一段，避免每条视觉行都扫整行）。
    pub disp: std::ops::Range<u32>,
    /// #58：本段右侧是否还有续行（画换行指示标记用）。
    pub continues: bool,
}

pub struct Frame {
    lines: Vec<PaintLine>,
    /// #55：粘性区里的行（`y` 相对粘性区顶边）。
    sticky: Vec<PaintLine>,
    hitbox: Hitbox,
    text_hitbox: Hitbox,
    layout: FrameLayout,
    gutter_widths: (f32, f32, f32),
    focused: bool,
    blame: Option<gpui::AnyElement>,
    review_overlays: Vec<gpui::AnyElement>,
}

impl Element for CodeElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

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
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let view = self.view.clone();
        self.view
            .update(cx, |v, cx| v.layout_frame(bounds, view, window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self.view.clone();
        let code = self.view.read(cx);
        let paint_start = code.recording.is_some().then(Instant::now);
        let focus = code.focus.clone();
        // #47：输入法与键盘字符经 `EntityInputHandler` 进入代码视图（只在聚焦时登记）。
        window.handle_input(
            &focus,
            gpui::ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        self.view.update(cx, |v, cx| {
            let caret = window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let caret = v.paint_frame(frame, window);
                if let Some(auto) = &v.auto_scroll {
                    for (radius, color) in [
                        (8., v.palette.cursor),
                        (6., v.palette.background),
                        (2., v.palette.cursor),
                    ] {
                        let bounds = Bounds::new(
                            auto.origin - point(px(radius), px(radius)),
                            size(px(radius * 2.), px(radius * 2.)),
                        );
                        window.paint_quad(fill(bounds, hsla(color)).corner_radii(px(radius)));
                    }
                }
                caret
            });
            // 插入符区域变了（输入、滚动、缩放、换行）：让候选框按新布局重新定位（ROVE_PATCHES 的要求）。
            if caret != v.last_caret {
                v.last_caret = caret;
                window.invalidate_character_coordinates();
            }
            let measure = v.recording.is_some().then(Instant::now);
            v.paint_minimap(window);
            if let Some(start) = measure {
                v.last_frame.minimap_cpu += start.elapsed();
            }
            register_mouse(&view, frame, window, v.link_cursor);
            if let Some(annotation) = &mut frame.blame {
                annotation.paint(window, cx);
            }
            if !frame.review_overlays.is_empty() {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for overlay in &mut frame.review_overlays {
                        overlay.paint(window, cx);
                    }
                });
            }
            if let Some(start) = paint_start {
                v.last_frame.paint = start.elapsed();
                if let Some(prepaint) = v.frame_started {
                    v.last_frame.paint_gap = start
                        .saturating_duration_since(prepaint)
                        .saturating_sub(v.last_frame.layout);
                }
            }
            v.finish_frame(window, cx);
        });
    }
}

fn digits(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    &buf[i..]
}

fn alpha(c: Color, a: f32) -> Hsla {
    let mut h = hsla(c);
    h.a *= a;
    h
}

struct RevealPreparation<'a> {
    deadline: Instant,
    rows: &'a mut RevealRows,
}

struct ViewportRows {
    lines: Vec<PaintLine>,
    first: u64,
    first_doc: u64,
    first_segment: u32,
    end: u64,
    y0: f32,
    stats: FrameStats,
    wrapped_width: f64,
    overlay_width: f64,
}

impl ViewportRows {
    fn matches_start(&self, first: u64, document_row: (u64, u32), y: f64) -> bool {
        self.first == first
            && (self.first_doc, self.first_segment) == document_row
            && self.y0 == y as f32
    }
}

impl CodeView {
    fn layout_text_rows(
        &mut self,
        pos: ScrollPosition,
        metrics: &Metrics,
        fixed_wrap: bool,
        window: &mut Window,
        mut preparation: Option<RevealPreparation<'_>>,
    ) -> Option<ViewportRows> {
        let (first, y0) = pos.first_visible(metrics, &self.zones);

        // #47：输入法组合行用内嵌了组合串的显示条目。
        let composed = self.composition_line();
        let lh = self.font.line_height;
        let viewport_h = metrics.viewport_height as f32;
        let doc_count = self.doc_line_count();
        let line_count = self.line_count();
        let mut lines = Vec::with_capacity((viewport_h / lh) as usize + 2);
        let mut y = y0 as f32;
        // `view_line` 是视觉行（滚动坐标），`line` 是文档行（缓存与绘制内容），
        // `seg` 是这一文档行的第几条视觉行。按 (行, 段) 递推而不是逐行查映射：
        // 可见行的换行点在这里按最新代次重算，映射会随之变化，递推才不会错位。
        let mut view_line = first;
        let (mut line, mut seg) = self.wrap.map.to_doc(first);
        let first_doc = line;
        let first_segment = seg;
        let mut stats = FrameStats::default();
        let mut wrapped_width = self.wrap.content_width;
        // Keep the measured extent when the terminal segment scrolls offscreen. A horizontal
        // scrollbar also reduces the visible height, so clearing here would make it flicker.
        let mut overlay_width = self.overlay_width;
        let cell = self.font.cell_width;
        let mut prepared_one = false;
        let mut deferred = None;
        let mut budget_miss = None;
        while view_line < line_count && y < viewport_h && line < doc_count {
            let is_composing = composed.as_ref().is_some_and(|(row, _)| *row == line);
            let mut pinned = preparation
                .as_ref()
                .filter(|_| !is_composing)
                .and_then(|prep| prep.rows.get(line));
            if pinned.is_none() && !is_composing {
                if let Some(prep) = preparation
                    .as_mut()
                    .filter(|prep| !prep.rows.is_degraded(line))
                {
                    // Apply the source bound even to a warm cache hit. Large rows retain
                    // the pre-existing progressive rendering and render truncation paths.
                    let within_limit = self
                        .text
                        .as_ref()
                        .and_then(|text| text.line_range(Line(line)).ok())
                        .is_some_and(|range| {
                            range.end().0 - range.start().0
                                <= super::columns::MAX_SELECTION_LINE_BYTES
                        });
                    let cached = if within_limit && !self.decorations.needs(line) {
                        self.cached_reveal_row(line)
                    } else {
                        None
                    };
                    let row = if !within_limit {
                        prep.rows.degrade(line);
                        None
                    } else if cached.is_some() {
                        cached
                    } else if prep.rows.resume_from.is_some_and(|resume| line < resume) {
                        // A previously visited row can be invalidated between slices.
                        // Finish the unvisited suffix before spending the slice on it again.
                        deferred.get_or_insert(line);
                        None
                    } else if budget_miss.is_some()
                        || (prepared_one && Instant::now() >= prep.deadline)
                    {
                        // Finish traversing geometry without doing any more shaping.
                        // This also identifies the exact current viewport to retain.
                        budget_miss.get_or_insert(line);
                        None
                    } else {
                        let row = self.prepare_reveal_row(line, window);
                        prepared_one = true;
                        if row.is_none() {
                            // Only an unavailable source takes the progressive path here.
                            prep.rows.degrade(line);
                        }
                        row
                    };
                    if let Some(row) = row {
                        prep.rows.pin(line, row.clone());
                        pinned = Some(row);
                    }
                }
            }
            let (entry, shaped) = if let Some((entry, shaped)) = pinned {
                (Some(entry), Some(shaped))
            } else {
                let entry = match &composed {
                    Some((l, e)) if *l == line => Some(e.clone()),
                    _ => self.lines.get(&line).cloned(),
                };
                let shaped = entry
                    .as_ref()
                    .and_then(|e| self.shapes.get(&self.shape_key(e)).cloned());
                (entry, shaped)
            };
            match (&entry, &shaped) {
                (None, _) => stats.missing += 1,
                (Some(_), None) => stats.placeholders += 1,
                (Some(_), Some(_)) => stats.shaped += 1,
            }
            // #58：可见行的换行点在布局时算好（并写回映射），绘制与映射因此总是一致的。
            let (indent, shift, range, segments) = match &entry {
                Some(e) if self.wrap.columns > 0 => {
                    let w = self.wrap_of_shaped(line, e, shaped.as_deref());
                    let xs = self.xs_for(e, shaped.as_deref());
                    let r = w.segment_range(seg, e.display.source_len);
                    let x0 = e.display.x_for_source(&xs, r.start);
                    let indent = w.indent_columns(seg) as f32 * cell;
                    if fixed_wrap && shaped.is_some() {
                        let x1 = e.display.x_for_source(&xs, r.end);
                        wrapped_width = wrapped_width.max(f64::from(x1 - x0 + indent));
                    }
                    (indent, indent - x0, r, w.count())
                }
                _ => (0.0, 0.0, 0..u32::MAX, 1),
            };
            if seg + 1 == segments {
                if let Some((entry, overlays)) = entry
                    .as_ref()
                    .and_then(|e| e.merged.as_ref().map(|m| (e, &m.overlays)))
                    .filter(|(_, overlays)| !overlays.is_empty())
                {
                    let xs = self.xs_for(entry, shaped.as_deref());
                    for overlay in overlays {
                        let x = entry.display.x_for_source(&xs, overlay.column) + shift;
                        if let Some(last) = self.overlay_parts(overlay, x).last() {
                            overlay_width = overlay_width.max(f64::from(last.end()));
                        }
                    }
                }
            }
            let disp = match &entry {
                Some(e) if range.end != u32::MAX => {
                    e.display.display_for_source(range.start)
                        ..e.display.display_for_source(range.end)
                }
                _ => 0..u32::MAX,
            };
            let fold = (seg == 0)
                .then(|| {
                    self.review
                        .refactor_header_state(line)
                        .or_else(|| self.folding.header(line).map(|(_, c)| c))
                })
                .flatten();
            lines.push(PaintLine {
                line,
                y,
                entry,
                shaped,
                disp,
                fold,
                seg,
                shift,
                indent,
                range,
                continues: seg + 1 < segments,
            });
            y += lh;
            view_line += 1;
            if seg + 1 < segments {
                seg += 1;
            } else {
                y += self.zones.get(view_line - 1) as f32;
                seg = 0;
                match self.folding.map().next_visible(line + 1, doc_count) {
                    Some(next) => line = next,
                    None => break,
                }
            }
        }
        if let Some(prep) = preparation {
            // Entries are document rows, which are ordered even with wrap and folds.
            // A geometry change can leave pins from the previous attempt outside
            // today's viewport. Drop them before retaining the snapshot for the next draw.
            prep.rows
                .retain_visible(|doc| lines.binary_search_by_key(&doc, |line| line.line).is_ok());
            prep.rows.resume_from = budget_miss.or(deferred);
            if prep.rows.resume_from.is_some() {
                // Revisit all unready rows before publishing the target.
                return None;
            }
        }
        Some(ViewportRows {
            lines,
            first,
            first_doc,
            first_segment,
            end: view_line,
            y0: y0 as f32,
            stats,
            wrapped_width,
            overlay_width,
        })
    }

    fn commit_content_widths(
        &mut self,
        wrapped: f64,
        overlays: f64,
        view: &Entity<CodeView>,
        window: &mut Window,
    ) {
        if wrapped > self.wrap.content_width || overlays > self.overlay_width {
            self.wrap.content_width = self.wrap.content_width.max(wrapped);
            self.overlay_width = self.overlay_width.max(overlays);
            let view = view.clone();
            window.on_next_frame(move |_, cx| view.update(cx, |_, cx| cx.notify()));
        }
    }

    pub(crate) fn layout_frame(
        &mut self,
        bounds: Bounds<Pixels>,
        view: Entity<CodeView>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Frame {
        self.frame_started = Some(Instant::now());
        self.clear_presented_reveal();
        if bounds.size.width != self.layout.bounds.size.width {
            self.overlay_width = 0.0;
        }
        let focused = self.focus.is_focused(window);
        self.focus_changed(focused, window, cx);
        if focused && self.blame.path.is_some() {
            super::blame::LineBlame::update(self, window.is_window_active(), cx);
        }
        // #30：跨显示器拖动 / 系统缩放改变时作废整形结果（首帧登记订阅）。
        self.watch_window_bounds(window, cx);
        self.line_number_ready(window);
        let lh = self.font.line_height;
        let digit_w = self
            .font
            .digits
            .as_ref()
            .map_or(self.font.cell_width, |d| d.advance);
        let doc_count = self.text.as_ref().map_or(1, |t| t.lines().known.max(1));
        // 行数随 #8 的索引增长时，折叠与换行映射跟着更新。
        self.folding.set_doc_lines(doc_count);
        if self.visual_map().doc_lines() != doc_count || self.fold_map_changed() {
            self.sync_fold_map();
        }
        // #132：刚跳到新位置（`F12`、转到行、搜索结果……）：这一帧绘制前先把目标区域整形好，
        // 目标帧不再是等宽占位；没做完的部分照旧交给绘制后的空闲切片。
        if std::mem::take(&mut self.prepare_on_layout) {
            self.prepare_jump(window);
        }
        if let Some((version, line)) = self.selection_line_to_prepare.take() {
            if version == self.version() && line == self.selection().active.line {
                self.ensure_entry(line.0);
                self.ensure_shaped(line.0, window);
            }
        }
        let o = &self.options;

        // 行号栏：字形边距 | 行号 | 行装饰区（含折叠控件）。
        let glyph_w = if o.glyph_margin { 18.0 } else { 0.0 };
        let ln_w = if self.suppress_line_numbers || o.line_numbers == LineNumbers::Off {
            0.0
        } else {
            let n = (doc_count.max(1) as f64).log10().floor() as u32 + 1;
            (n.max(LINE_NUMBERS_MIN_CHARS) as f32 * digit_w).round()
        };
        let controls = (o.folding
            && o.show_folding_controls != FoldingControls::Never
            && self.folding_enabled())
            || self.review.has_active_refactor_folds();
        let deco_w = if controls {
            (self.font.cell_width * 1.8).round().max(10.0)
        } else {
            10.0
        };
        let fold_column = if controls {
            (glyph_w + ln_w)..(glyph_w + ln_w + deco_w)
        } else {
            0.0..0.0
        };
        let gutter_w = glyph_w + ln_w + deco_w;

        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        let vs = o.vertical_scrollbar_size as f32;
        let hs = o.horizontal_scrollbar_size as f32;
        let beyond = o.scroll_beyond_last_column * self.font.cell_width as f64;
        // 先按“不显示垂直滚动条”估算水平条，再确定垂直条（两者相互影响，取保守值）。
        let minimap_w = self.minimap_width(width);
        let minimap_left = self.options.minimap.left;
        let left_w = if minimap_left { minimap_w } else { 0.0 };
        let vertical_hidden = o.vertical_scrollbar == ScrollbarVisibility::Hidden;
        let overview_w = if self.text.is_some() && !vertical_hidden {
            8.0
        } else {
            0.0
        };
        let vertical_w = if vertical_hidden {
            0.0
        } else {
            vs.max(overview_w)
        };
        let text_w_guess = (width - gutter_w - vertical_w - minimap_w).max(0.0) as f64;
        // 软换行固定留出垂直滚动条的位置，避免“换行 → 行数变 → 滚动条出现 → 宽度变”的抖动。
        let wrapping = self.word_wrap_enabled();
        let fixed_wrap = self.word_wrap() == WordWrap::Column;
        self.sync_wrap(text_w_guess);
        let line_count = self.line_count();
        let o = &self.options;
        let horizontal_scroll = self.horizontal_scroll_allowed(text_w_guess);
        let (content_width, beyond) = if !horizontal_scroll {
            (0.0, 0.0)
        } else {
            (self.horizontal_content_width(), beyond)
        };
        let show_h = match o.horizontal_scrollbar {
            _ if !horizontal_scroll => false,
            ScrollbarVisibility::Visible => true,
            ScrollbarVisibility::Hidden => false,
            ScrollbarVisibility::Auto => content_width + beyond > text_w_guess,
        };
        let hbar_h = if show_h { hs } else { 0.0 };
        let viewport_h = if o.ignore_horizontal_scrollbar_in_content_height {
            height
        } else {
            (height - hbar_h).max(0.0)
        };
        let mut metrics = Metrics {
            line_height: lh as f64,
            viewport_height: viewport_h as f64,
            viewport_width: text_w_guess,
            line_count,
            padding_top: o.padding_top + self.top_inset as f64,
            padding_bottom: o.padding_bottom,
            scroll_beyond_last_line: o.scroll_beyond_last_line,
            content_width,
            beyond_last_column: beyond,
            // #55：本帧的粘性区高度在算出粘性行之后填（见下面的 `update_sticky`）。
            sticky_height: 0.0,
        };
        let show_v = match o.vertical_scrollbar {
            ScrollbarVisibility::Visible => true,
            ScrollbarVisibility::Hidden => false,
            ScrollbarVisibility::Auto => metrics.max_top(&self.zones) > 0.0,
        };
        let vbar_w = if show_v { vertical_w } else { overview_w };
        // 软换行时文本区宽度与 `sync_wrap` 用的估算值一致（恒定留出垂直滚动条）。
        let text_w = if wrapping {
            text_w_guess as f32
        } else {
            (width - gutter_w - vbar_w - minimap_w).max(0.0)
        };
        metrics.viewport_width = text_w as f64;

        let gutter_origin = point(bounds.origin.x + px(left_w), bounds.origin.y);
        let gutter = Bounds::new(gutter_origin, size(px(gutter_w), bounds.size.height));
        let text = Bounds::new(
            point(gutter_origin.x + px(gutter_w), bounds.origin.y),
            size(px(text_w), px(viewport_h)),
        );
        let vbar = show_v.then(|| {
            Bounds::new(
                point(bounds.origin.x + px(width - vs), bounds.origin.y),
                size(px(vs), px(viewport_h)),
            )
        });
        let hbar = show_h.then(|| {
            Bounds::new(
                point(text.origin.x, bounds.origin.y + px(height - hbar_h)),
                size(px(text_w), px(hbar_h)),
            )
        });

        // 钳制滚动位置（行数随 #8 的索引增长时也在这里自然更新）。
        self.scroll = self.scroll.clamped(&metrics, &self.zones);
        let mut prepared = None;
        let mut animating = self.animating();
        let mut frame_top = self.current_top();
        if let Some(mut pending) = self.pending_reveal.take() {
            if pending.source_version != self.version() {
                if let Some(last) = pending.last_animated_viewport {
                    self.apply_scroll_target(last.clamped(&metrics, &self.zones), false);
                    frame_top = self.scroll.top;
                    animating = false;
                }
            } else if pending.last_animated_viewport.is_none()
                && pending.attempts >= JUMP_PREPARE_MIN_FRAMES
                && pending.started.elapsed() >= JUMP_PREPARE_LIMIT
            {
                // 准备迟迟完成不了（例如装饰每帧整屏失效）：直接落位，交给普通的渐进绘制。
                self.apply_scroll_target(pending.target.clamped(&metrics, &self.zones), false);
                self.prepare_on_layout = true;
                frame_top = self.scroll.top;
                animating = false;
            } else {
                pending.attempts = pending.attempts.saturating_add(1);
                let visible_top = pending
                    .last_animated_viewport
                    .map_or(frame_top, |last| last.top);
                let visible_anchor =
                    wrapping.then(|| self.reveal_viewport_anchor(visible_top, &metrics));
                // Resolve the document location again after the current window's wrapping/layout
                // decisions. Sticky rows influence the reveal alignment, as in normal scrolling.
                metrics.sticky_height = self.sticky_height as f64;
                self.refresh_pending_reveal(&mut pending, &mut metrics);
                let target = pending.target;
                if pending.last_animated_viewport.is_some()
                    && animating
                    && frame_top != self.scroll.top
                {
                    pending.last_animated_viewport = Some(ScrollPosition {
                        top: frame_top.clamp(0.0, metrics.max_top(&self.zones)),
                        x: self.scroll.x,
                    });
                    self.pending_reveal = Some(pending);
                } else {
                    let last_animation_frame = pending.last_animated_viewport.take();
                    if let Some(last) = last_animation_frame {
                        self.apply_scroll_target(last.clamped(&metrics, &self.zones), false);
                        frame_top = self.scroll.top;
                        animating = false;
                    }
                    let deadline =
                        Instant::now() + self.reveal_prepare_budget(pending.first_attempt);
                    let preparation = RevealPreparation {
                        deadline,
                        rows: &mut pending.rows,
                    };
                    if let Some(rows) = self.layout_text_rows(
                        target,
                        &metrics,
                        fixed_wrap,
                        window,
                        Some(preparation),
                    ) {
                        self.commit_wrap();
                        self.commit_content_widths(
                            rows.wrapped_width,
                            rows.overlay_width,
                            &view,
                            window,
                        );
                        self.refresh_pending_reveal(&mut pending, &mut metrics);
                        let (first, y) = pending.target.first_visible(&metrics, &self.zones);
                        let document_row = self.wrap.map.to_doc(first);
                        // Different wrap distributions can leave the numeric top unchanged
                        // while the viewport now starts on another document row or segment.
                        if pending.target.top != target.top
                            || !rows.matches_start(first, document_row, y)
                        {
                            pending.first_attempt = false;
                            pending.animate &= last_animation_frame.is_none();
                            self.pending_reveal = Some(pending);
                        } else {
                            self.apply_scroll_target(
                                pending.target,
                                pending.animate && last_animation_frame.is_none(),
                            );
                            frame_top = self.current_top();
                            animating = self.is_animating();
                            if animating {
                                pending.first_attempt = false;
                                pending.last_animated_viewport = Some(ScrollPosition {
                                    top: frame_top.clamp(0.0, metrics.max_top(&self.zones)),
                                    x: self.scroll.x,
                                });
                                self.pending_reveal = Some(pending);
                            } else {
                                prepared = Some(rows);
                                // Input before the next frame must use the glyph geometry just painted.
                                self.present_reveal(pending);
                            }
                        }
                    } else {
                        if last_animation_frame.is_some() {
                            pending.animate = false;
                        }
                        pending.first_attempt = false;
                        self.pending_reveal = Some(pending);
                    }
                }
                if !animating && self.pending_reveal.is_some() {
                    if let Some(anchor) = visible_anchor {
                        // Exact shaping can change rows above the viewport in a partial slice.
                        // Remap the still-visible document position before drawing that frame.
                        frame_top = self.reveal_anchor_top(anchor, &metrics);
                        metrics.line_count = self.line_count();
                        self.scroll.top = frame_top.clamp(0.0, metrics.max_top(&self.zones));
                    }
                }
            }
        }
        if animating || self.pending_reveal.is_some() {
            let view = view.clone();
            window.on_next_frame(move |_, cx| view.update(cx, |_, cx| cx.notify()));
        }
        let top = frame_top.clamp(0.0, metrics.max_top(&self.zones));
        // #55：粘性区覆盖视口顶部。使用这一帧的实际高度检查之前请求定位的选区。
        let sticky_height = self.update_sticky(&metrics, top);
        metrics.sticky_height = f64::from(sticky_height);
        if !animating && self.pending_reveal.is_none() {
            self.recheck_sticky_reveal(&metrics, top, cx);
        }
        let pos = ScrollPosition {
            top,
            x: self.scroll.x,
        };
        let ViewportRows {
            lines,
            first,
            first_doc,
            end: view_line,
            y0,
            mut stats,
            wrapped_width,
            overlay_width,
            ..
        } = prepared.unwrap_or_else(|| {
            self.layout_text_rows(pos, &metrics, fixed_wrap, window, None)
                .expect("regular viewport layout does not wait for shaping")
        });
        self.commit_wrap();
        self.commit_content_widths(wrapped_width, overlay_width, &view, window);
        self.wrap.rows = lines.iter().map(|l| (l.line, l.seg)).collect();
        // #55：粘性行复用正文的行缓存与整形缓存（同一行在正文与粘性区颜色一致）。
        let sticky_lines: Vec<u64> = self.sticky.lines().iter().map(|s| s.line).collect();
        let mut sticky: Vec<PaintLine> = Vec::with_capacity(sticky_lines.len());
        for (i, line) in sticky_lines.into_iter().enumerate() {
            let entry = self.lines.get(&line).cloned();
            let shaped = entry
                .as_ref()
                .and_then(|e| self.shapes.get(&self.shape_key(e)).cloned());
            sticky.push(PaintLine {
                line,
                y: i as f32 * lh,
                entry,
                shaped,
                fold: None,
                // #58：粘性行永远只画一条（不换行），整行当作首段。
                seg: 0,
                shift: 0.0,
                indent: 0.0,
                range: 0..u32::MAX,
                disp: 0..u32::MAX,
                continues: false,
            });
        }
        let sticky_bounds = (!sticky.is_empty()).then(|| {
            Bounds::new(
                gutter_origin,
                size(px(gutter_w + text_w), px(sticky_height)),
            )
        });
        stats.visible_lines = lines.len() as u32;
        stats.first_line = first_doc;
        stats.first_line_y = y0;
        // #215：记下这一帧画的是哪个版本的文本，基准与测试才能判定「按键有没有被紧接着的那一帧吸收」。
        stats.text_version = self.text.as_ref().map_or(0, |t| t.version().0);
        let last = lines.last().map_or(first_doc, |l| l.line);
        stats.last_line = last;
        stats.known_lines = doc_count;
        self.last_frame = stats;
        let visible = first..view_line.max(first + 1);
        let link_started = self.recording.is_some().then(Instant::now);
        self.queue_visible_links(visible.clone(), cx);
        self.last_frame.links_cpu =
            link_started.map_or(std::time::Duration::ZERO, |start| start.elapsed());
        self.note_visible(visible, top);

        let vthumb = vbar.and_then(|b| {
            let t = scroll::thumb(
                f64::from(f32::from(b.size.height)),
                metrics.viewport_lines(),
                metrics.total_lines(&self.zones),
                top,
            )?;
            Some(Bounds::new(
                point(b.origin.x, b.origin.y + px(t.start as f32)),
                size(b.size.width, px(t.len as f32)),
            ))
        });
        let hthumb = hbar.and_then(|b| {
            let t = scroll::thumb(
                f64::from(f32::from(b.size.width)),
                metrics.viewport_width,
                metrics.content_width + metrics.beyond_last_column,
                self.scroll.x,
            )?;
            Some(Bounds::new(
                point(b.origin.x + px(t.start as f32), b.origin.y),
                size(px(t.len as f32), b.size.height),
            ))
        });

        let viewport = Viewport {
            first_line: first_doc,
            last_line: last,
            top,
            scroll_x: self.scroll.x,
            width: text_w,
            height: viewport_h,
        };
        if self.last_viewport != Some(viewport) {
            self.last_viewport = Some(viewport);
            cx.emit(CodeViewEvent::ViewportChanged(viewport));
        }
        self.layout = FrameLayout {
            bounds,
            gutter,
            text,
            vbar,
            hbar,
            vthumb,
            hthumb,
            metrics: Some(metrics),
            fold_column,
            sticky: sticky_bounds,
        };
        let minimap = (minimap_w > 0.0 && viewport_h > 0.0).then(|| {
            let x = if minimap_left {
                bounds.origin.x
            } else {
                text.origin.x + text.size.width
            };
            Bounds::new(
                point(x, bounds.origin.y),
                size(px(minimap_w), px(viewport_h)),
            )
        });
        let measure = self.recording.is_some().then(Instant::now);
        self.update_minimap(minimap, cx);
        let overview = (overview_w > 0.0 && viewport_h > 0.0).then(|| {
            Bounds::new(
                point(bounds.origin.x + px(width - overview_w), bounds.origin.y),
                size(px(overview_w), px(viewport_h)),
            )
        });
        self.update_overview(overview, window.scale_factor());
        if let Some(start) = measure {
            self.last_frame.minimap_cpu = start.elapsed();
        }
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let text_hitbox = window.insert_hitbox(text, HitboxBehavior::Normal);
        let blame = if focused {
            self.layout_blame(&lines, window, cx)
        } else {
            None
        };
        let review_overlays =
            self.layout_review_overlays(&lines, (glyph_w, ln_w, deco_w), &view, window, cx);
        if let Some(start) = self.frame_started {
            self.last_frame.layout = start.elapsed();
        }
        Frame {
            lines,
            sticky,
            hitbox,
            text_hitbox,
            layout: self.layout.clone(),
            gutter_widths: (glyph_w, ln_w, deco_w),
            focused,
            blame,
            review_overlays,
        }
    }

    fn layout_blame(
        &self,
        lines: &[PaintLine],
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui::AnyElement> {
        use gpui::{div, prelude::*, AvailableSpace};

        let line = self.cursor.selection.active.line.0;
        if self.review.is_collapsed_refactor_header(line) {
            return None;
        }
        let commit = self.blame.commit(self.text.as_ref()?, line)?;
        let row = lines
            .iter()
            .find(|row| row.line == line && !row.continues)?;
        let entry = row.entry.as_ref()?;
        let xs = self.line_xs(row)?;
        let text = self.layout.text;
        let y = text.origin.y + px(row.y);
        let height = px(self.font.line_height);
        let visible_top = self
            .layout
            .sticky
            .map_or(text.origin.y, |bounds| bounds.bottom());
        if y < visible_top || y + height > text.bottom() {
            return None;
        }

        let mut end = entry.display.x_for_source(&xs, entry.display.source_len) + row.shift;
        if row.fold == Some(true) {
            end = self.placeholder_x(end).1;
        }
        if let Some(merged) = &entry.merged {
            for overlay in &merged.overlays {
                let x = entry.display.x_for_source(&xs, overlay.column) + row.shift;
                if let Some(last) = self.overlay_parts(overlay, x).last() {
                    end = end.max(last.end());
                }
            }
        }
        let x = text.origin.x + px(end - self.scroll.x as f32) + px(16.);
        let available = text.right() - x - px(8.);
        if x < text.origin.x || available < px(40.) {
            return None;
        }

        let theme = &self.services.theme;
        let color = |key, fallback| hsla(theme.color(key).ok().flatten().unwrap_or(fallback));
        let mut label = div()
            .id(("line-blame", line))
            .debug_selector(|| "line-blame".to_owned())
            .h(height)
            .line_height(height)
            .max_w(available)
            .text_color(hsla(self.palette.line_number))
            .text_size(px(self.font.line_height * 0.65))
            .text_ellipsis()
            .hoverable_tooltip(super::blame::tooltip(
                commit.clone(),
                color("editorHoverWidget.background", self.palette.background),
                color("editorHoverWidget.foreground", self.palette.foreground),
                color("editorHoverWidget.border", self.palette.line_number),
            ))
            .child(commit.label.clone())
            .into_any_element();
        label.layout_as_root(
            size(AvailableSpace::MaxContent, AvailableSpace::Definite(height)),
            window,
            cx,
        );
        label.prepaint_at(point(x, y), window, cx);
        Some(label)
    }

    /// 某行字素簇边界的 x：有整形结果时借用缓存，占位行按等宽近似现算。
    /// 某行字素簇边界的 x（按本行自己的 stops 计算，见 [`CodeView::xs_for`]）。
    pub(super) fn line_xs(&self, l: &PaintLine) -> Option<Rc<[f32]>> {
        let entry = l.entry.as_ref()?;
        Some(self.xs_for(entry, l.shaped.as_deref()))
    }

    /// #58：一条视觉行的裁剪区。固定列可以横滚时，使用本段实际的显示范围。
    fn row_mask(
        &self,
        l: &PaintLine,
        text: Bounds<Pixels>,
        y: Pixels,
        entry: &LineEntry,
        xs: &[f32],
    ) -> Option<ContentMask<Pixels>> {
        if self.wrap.columns == 0 {
            return None;
        }
        let text_width = f32::from(text.size.width);
        let (indent, right) = if self.horizontal_scroll_allowed(f64::from(text_width)) {
            // 只画本视觉行的源区间。横滚后，后续段不能从右侧露到当前行。
            let scroll = self.scroll.x as f32;
            let end = entry.display.x_for_source(xs, l.range.end) + l.shift - scroll;
            ((l.indent - scroll).max(0.0), end.min(text_width))
        } else {
            (l.indent, (self.wrap.width as f32).min(text_width))
        };
        let w = (right - indent).max(0.0);
        Some(ContentMask {
            bounds: Bounds::new(
                point(text.origin.x + px(indent), y),
                size(px(w), px(self.font.line_height)),
            ),
        })
    }

    /// 绘制一帧；返回插入符的窗口坐标（输入法候选框定位用）。
    pub(crate) fn paint_frame(
        &mut self,
        frame: &Frame,
        window: &mut Window,
    ) -> Option<Bounds<Pixels>> {
        let p = &self.palette;
        let o = &self.options;
        let lay = &frame.layout;
        let lh = self.font.line_height;
        // #30：细线与插入符按物理像素网格对齐（125% / 150% 下 1 逻辑像素会落在半个物理像素上）。
        let scale = window.scale_factor();
        let text = lay.text;
        let left = text.origin.x - px(self.scroll.x as f32);
        let sel = self.cursor.selection;
        // #52：次光标与主选区一起画（主选区在下标 0）。
        let selections = self.selections();
        // #47：组合中插入符在组合串里（组合行是内嵌了组合串的显示条目）。
        let composing = self.composition_columns();
        let comp_line = self.composition.as_ref().map(|c| c.start.line.0);
        let caret_line = comp_line.unwrap_or(sel.active.line.0);
        let mut caret_bounds = None;
        let mut selection_painted = false;
        let measure = self.recording.is_some();
        let mut glyph_cpu = std::time::Duration::ZERO;
        // #57：参考线按可见区间整帧算一次（跨过视口的括号对每对最多多读两行文本）。
        let visible = match (frame.lines.first(), frame.lines.last()) {
            (Some(a), Some(b)) => a.line..b.line + 1,
            _ => 0..0,
        };
        let guides_start = measure.then(Instant::now);
        let bracket_guides = self.bracket_pair_guides(visible.clone());
        let active_indent = o
            .guides_indentation
            .then(|| self.active_indent_guide(visible))
            .flatten();
        let guides_cpu = guides_start.map_or(std::time::Duration::ZERO, |start| start.elapsed());

        window.paint_quad(fill(lay.bounds, hsla(p.background)));
        window.paint_quad(fill(lay.gutter, hsla(p.gutter_background)));

        // 当前行高亮（选区非空时不画，与 VS Code 一致）。
        let highlight = sel.is_empty()
            && o.render_line_highlight != LineHighlight::None
            && (frame.focused || !o.line_highlight_only_when_focus);
        if highlight {
            // #58：当前行高亮覆盖这条缓冲行的**全部**视觉行。
            for l in frame.lines.iter().filter(|l| l.line == caret_line) {
                let bg = if frame.focused {
                    p.line_highlight_background
                } else {
                    p.inactive_line_highlight_background
                };
                let mut regions = vec![];
                if matches!(
                    o.render_line_highlight,
                    LineHighlight::Line | LineHighlight::All
                ) {
                    regions.push((text.origin.x, text.size.width));
                }
                if matches!(
                    o.render_line_highlight,
                    LineHighlight::Gutter | LineHighlight::All
                ) {
                    regions.push((lay.gutter.origin.x, lay.gutter.size.width));
                }
                for (x, w) in regions {
                    let b = Bounds::new(point(x, text.origin.y + px(l.y)), size(w, px(lh)));
                    if let Some(bg) = bg {
                        window.paint_quad(fill(b, hsla(bg)));
                    } else if let Some(border) = p.line_highlight_border {
                        window.paint_quad(quad(
                            b,
                            px(0.),
                            gpui::transparent_black(),
                            px(2.),
                            hsla(border),
                            BorderStyle::Solid,
                        ));
                    }
                }
            }
        }

        window.with_content_mask(Some(ContentMask { bounds: text }), |window| {
            // 整个文本区放在一个绘制层里：层内图元共用同一个绘制次序，GPUI 不再为每个字形
            // 做 BoundsTree 插入（逐字形开销从约 0.7 µs 降到约 0.1 µs）。同层内四边形先于
            // 字形绘制，所以背景、选区、占位条都在文字下面；插入符在层外，位于文字之上。
            let has_review_heat = self.review.has_heat();
            let has_review_refactors = self.review.has_active_refactor_folds();
            window.paint_layer(text, |window| {
                for l in &frame.lines {
                    let y = text.origin.y + px(l.y);
                    // F2 热力图低饱和度行底色（全行宽，在选区和文字下方）。
                    if has_review_heat {
                        if let Some(bg) = self.review_heat_background(l.line) {
                            let b =
                                Bounds::new(point(text.origin.x, y), size(text.size.width, px(lh)));
                            window.paint_quad(fill(b, hsla(bg)));
                        }
                    }
                    // F3 已折叠的纯重构首行由交互式内联胶囊替代原行文本绘制。
                    if has_review_refactors && self.review.is_collapsed_refactor_header(l.line) {
                        continue;
                    }
                    let Some(entry) = &l.entry else { continue };
                    let Some(xs) = self.line_xs(l) else { continue };
                    // #58：续行整体左移到自己那一段的起点，再按视觉行裁剪，于是同一条缓冲行的
                    // 每一段都用同一份整形结果与同一张 x 表绘制，不另算一套几何。
                    let left = left + px(l.shift);
                    let row = self.row_mask(l, text, y, entry, &xs);
                    let mut draw = |window: &mut Window| {
                        // 整行装饰。
                        if let Some(m) = &entry.merged {
                            let b =
                                Bounds::new(point(text.origin.x, y), size(text.size.width, px(lh)));
                            if let Some(bg) = m.line.background {
                                window.paint_quad(fill(b, hsla(bg)));
                            }
                            if let Some(border) = m.line.border {
                                window.paint_quad(outline(b, hsla(border), BorderStyle::Solid));
                            }
                        }
                        // 已折叠的首行：`editor.foldBackground`（`editor.foldingHighlight`）。
                        if l.fold == Some(true) && o.folding_highlight {
                            if let Some(bg) = p.fold_background {
                                let b = Bounds::new(
                                    point(text.origin.x, y),
                                    size(text.size.width, px(lh)),
                                );
                                window.paint_quad(fill(b, hsla(bg)));
                            }
                        }
                        if o.guides_indentation {
                            self.paint_indent_guides(
                                l,
                                entry,
                                &xs,
                                left,
                                y,
                                active_indent.as_ref(),
                                window,
                            );
                        }
                        // #57：括号对参考线画在缩进参考线之上、选区之下。
                        if !bracket_guides.is_empty() {
                            let start = bracket_guides.partition_point(|g| g.line < l.line);
                            let end = bracket_guides[start..].partition_point(|g| g.line == l.line)
                                + start;
                            if start < end {
                                self.paint_bracket_guides(
                                    entry,
                                    &xs,
                                    left,
                                    y,
                                    &bracket_guides[start..end],
                                    window,
                                );
                            }
                        }
                        // 选区（#52：主选区与每个次选区各画一次）。
                        for sel in &selections {
                            if sel.is_empty()
                                || composing.is_some()
                                || l.line < sel.start().line.0
                                || l.line > sel.end().line.0
                            {
                                continue;
                            }
                            let a = if l.line == sel.start().line.0 {
                                entry.display.x_for_source(&xs, sel.start().column.0 as u32)
                            } else {
                                0.0
                            };
                            let mut b = if l.line == sel.end().line.0 {
                                entry.display.x_for_source(&xs, sel.end().column.0 as u32)
                            } else {
                                *xs.last().unwrap_or(&0.0) + self.font.cell_width * 0.5
                            };
                            if b <= a && l.line != sel.end().line.0 {
                                b = a + self.font.cell_width * 0.5;
                            }
                            if b > a {
                                let color = if frame.focused {
                                    p.selection
                                } else {
                                    p.inactive_selection
                                };
                                let r = if o.rounded_selection { px(3.) } else { px(0.) };
                                let bounds =
                                    Bounds::new(point(left + px(a), y), size(px(b - a), px(lh)));
                                selection_painted |= bounds.intersects(&text);
                                window.paint_quad(quad(
                                    bounds,
                                    r,
                                    hsla(color),
                                    px(0.),
                                    gpui::transparent_black(),
                                    BorderStyle::Solid,
                                ));
                            }
                        }
                        // 装饰区间的背景、外框（#58：只画落在本段里的，续行不重扫整行）。
                        for (range, style) in &entry.paint_runs {
                            if style.background.is_none() && style.border.is_none() {
                                continue;
                            }
                            if range.end < l.disp.start || range.start > l.disp.end {
                                continue;
                            }
                            let a = DisplayLine::x_at(
                                &xs,
                                entry.display.stop_index_for_display(range.start),
                            );
                            let b = DisplayLine::x_at(
                                &xs,
                                entry.display.stop_index_for_display(range.end),
                            );
                            let r = Bounds::new(
                                point(left + px(a), y),
                                size(px((b - a).max(1.0)), px(lh)),
                            );
                            if let Some(bg) = style.background {
                                window.paint_quad(fill(r, hsla(bg)));
                            }
                            if let Some(border) = style.border {
                                window.paint_quad(outline(r, hsla(border), BorderStyle::Solid));
                            }
                        }
                        match &l.shaped {
                            Some(s) => {
                                let start = measure.then(Instant::now);
                                self.paint_glyphs(l, entry, s, left, y, &xs, window);
                                if let Some(start) = start {
                                    glyph_cpu += start.elapsed();
                                }
                            }
                            None => {
                                self.paint_placeholder(l.line, entry, left, y, &xs, text, window)
                            }
                        }
                        self.paint_whitespace(l, entry, &xs, left, y, window);
                        self.paint_unicode(l, entry, &xs, left, y, window);
                        if l.fold == Some(true) {
                            self.paint_fold_placeholder(&xs, left, y, window);
                        }
                        // 下划线、删除线。
                        for (range, style) in &entry.paint_runs {
                            if style.underline.is_none() && style.strikethrough.is_none() {
                                continue;
                            }
                            if range.end < l.disp.start || range.start > l.disp.end {
                                continue;
                            }
                            let a = DisplayLine::x_at(
                                &xs,
                                entry.display.stop_index_for_display(range.start),
                            );
                            let b = DisplayLine::x_at(
                                &xs,
                                entry.display.stop_index_for_display(range.end),
                            );
                            let foreground = style.foreground.unwrap_or(self.palette.foreground);
                            if let Some(super::TextDecoration::Wavy(wave)) = style.underline {
                                if b > a {
                                    window.paint_underline(
                                        point(left + px(a), y + px(lh - 3.0)),
                                        px(b - a),
                                        &gpui::UnderlineStyle {
                                            color: Some(hsla(wave)),
                                            thickness: px(1.0),
                                            wavy: true,
                                        },
                                    );
                                }
                            } else if let Some(u) =
                                style.underline.and_then(|mark| mark.color(foreground))
                            {
                                let r = dpi::hline(
                                    f32::from(left) + a,
                                    f32::from(y) + lh - 2.0,
                                    b - a,
                                    1.0,
                                    scale,
                                );
                                window.paint_quad(fill(r, hsla(u)));
                            }
                            if let Some(s) =
                                style.strikethrough.and_then(|mark| mark.color(foreground))
                            {
                                let r = dpi::hline(
                                    f32::from(left) + a,
                                    f32::from(y) + lh / 2.0,
                                    b - a,
                                    1.0,
                                    scale,
                                );
                                window.paint_quad(fill(r, hsla(s)));
                            }
                        }
                        // #47：组合串下划线（`editor.compositionBorder`）。
                        if let (Some((cols, _)), Some(cl)) = (&composing, comp_line) {
                            if cl == l.line {
                                let a = entry.display.x_for_source(&xs, cols.start);
                                let b = entry.display.x_for_source(&xs, cols.end);
                                let color = p.composition_border.unwrap_or(p.foreground);
                                let r = dpi::hline(
                                    f32::from(left) + a,
                                    f32::from(y) + lh - 2.0,
                                    (b - a).max(1.0),
                                    1.0,
                                    scale,
                                );
                                window.paint_quad(fill(r, hsla(color)));
                            }
                        }
                    };
                    match row {
                        Some(mask) => window.with_content_mask(Some(mask), draw),
                        None => draw(window),
                    }
                    // 行尾标记只画在末段。它位于正文裁剪之外、文本视口以内。
                    if !l.continues {
                        if let Some(m) = &entry.merged {
                            for ov in &m.overlays {
                                let x = entry.display.x_for_source(&xs, ov.column);
                                let color = ov.style.foreground.unwrap_or(p.foreground);
                                for part in self.overlay_parts(ov, x) {
                                    self.paint_layout(
                                        &part.shaped.layout,
                                        left + px(part.x),
                                        y,
                                        hsla(color),
                                        window,
                                    );
                                }
                            }
                        }
                    }
                    // #58：`editor.wordWrapIndicator`——在换行列处画一条细标记。
                    if l.continues && o.wrap.indicator {
                        if let Some(color) = p.whitespace.or(Some(p.foreground)) {
                            let x = text.origin.x + px(self.wrap.width as f32 - 2.0);
                            let r = Bounds::new(
                                point(x, y + px(lh * 0.25)),
                                size(px(1.0), px(lh * 0.5)),
                            );
                            window.paint_quad(fill(r, hsla(color)));
                        }
                    }
                }
            });
            // 插入符（组合期间不闪烁；改写模式用 `editor.overtypeCursorStyle`）。
            // #52：主光标 `editorMultiCursor.primary.foreground`，次光标 `secondary.*`；
            // 一批光标是同一组可缓存的装饰，这里只为**可见行**上的光标画一个矩形。
            if frame.focused && (self.caret_visible || composing.is_some()) {
                for (index, s) in selections.iter().enumerate() {
                    let primary = index == 0;
                    let line = if primary { caret_line } else { s.active.line.0 };
                    if has_review_refactors && self.review.is_collapsed_refactor_header(line) {
                        continue;
                    }
                    let column = match (primary, &composing) {
                        (true, Some((_, c))) => *c,
                        _ => s.active.column.0 as u32,
                    };
                    // #58：插入符画在它所在的那一条视觉行上。
                    let row = frame.lines.iter().find(|l| {
                        l.line == line
                            && (l.range.contains(&column)
                                || (!l.continues && column >= l.range.start))
                    });
                    let Some(l) = row else {
                        continue;
                    };
                    let (Some(entry), Some(xs)) = (&l.entry, self.line_xs(l)) else {
                        continue;
                    };
                    // #58：续行上的插入符跟着这一段一起左移。
                    let left = left + px(l.shift);
                    let x = entry.display.x_for_source(&xs, column);
                    let next = {
                        let i = entry.display.stop_index_for_source(column);
                        xs.get(i + 1).copied().unwrap_or(x + self.font.cell_width)
                    };
                    let cell = (next - x).max(self.font.cell_width * 0.5);
                    let y = text.origin.y + px(l.y);
                    let caret = hsla(if primary {
                        p.multi_cursor_primary
                    } else {
                        p.multi_cursor_secondary
                    });
                    let style = if self.overtype && composing.is_none() {
                        o.overtype_cursor_style
                    } else {
                        o.cursor_style
                    };
                    // #30：插入符的竖线宽度与下划线高度取整数个物理像素，x / y 对齐到物理像素
                    // 网格——否则 125% / 150% 下竖线被抗锯齿摊成两列半透明像素（看起来是虚线）。
                    let r = match style {
                        CursorStyle::Line | CursorStyle::LineThin => {
                            let h = if o.cursor_height > 0.0 {
                                (o.cursor_height as f32).min(lh)
                            } else {
                                lh
                            };
                            Bounds::new(
                                point(
                                    px(dpi::snap(f32::from(left) + x, scale)),
                                    y + px((lh - h) / 2.0),
                                ),
                                size(
                                    px(dpi::device_thickness(o.caret_width() as f32, scale)),
                                    px(h),
                                ),
                            )
                        }
                        CursorStyle::Block | CursorStyle::BlockOutline => {
                            Bounds::new(point(left + px(x), y), size(px(cell), px(lh)))
                        }
                        CursorStyle::Underline => dpi::hline(
                            f32::from(left) + x,
                            f32::from(y) + lh - 2.0,
                            cell,
                            2.0,
                            scale,
                        ),
                        CursorStyle::UnderlineThin => dpi::hline(
                            f32::from(left) + x,
                            f32::from(y) + lh - 1.0,
                            cell,
                            1.0,
                            scale,
                        ),
                    };
                    if style == CursorStyle::BlockOutline {
                        window.paint_quad(outline(r, caret, BorderStyle::Solid));
                    } else {
                        window.paint_quad(fill(r, caret));
                    }
                    if primary {
                        caret_bounds =
                            Some(Bounds::new(point(left + px(x), y), size(px(cell), px(lh))));
                    }
                }
            }
        });

        self.last_frame.selection_painted = selection_painted;
        self.last_frame.glyph_cpu = glyph_cpu;
        self.last_frame.guides_cpu = guides_cpu;
        let gutter = measure.then(Instant::now);
        self.paint_gutter(frame, window);
        if let Some(start) = gutter {
            self.last_frame.gutter_cpu = start.elapsed();
        }
        // 标尺在滑块下绘制，不透明的自定义背景也不会遮住滑块。
        let measure = self.recording.is_some().then(Instant::now);
        self.paint_overview(window);
        if let Some(start) = measure {
            self.last_frame.minimap_cpu += start.elapsed();
        }
        self.paint_scrollbars(frame, window);
        // #55：粘性区盖在最上面（它遮住正文顶部的若干行，滚动条与滑块不在它的范围里）。
        self.paint_sticky(frame, window);
        caret_bounds
    }

    /// #55：粘性滚动区。复用正文的整形与着色结果，只是画在另一个 y 上。
    fn paint_sticky(&self, frame: &Frame, window: &mut Window) {
        let (Some(band), false) = (frame.layout.sticky, frame.sticky.is_empty()) else {
            return;
        };
        let p = &self.palette;
        let lay = &frame.layout;
        let lh = self.font.line_height;
        // `editor.stickyScroll.scrollWithEditor`：关闭时粘性行不跟着水平滚动。
        let left = lay.text.origin.x - px(self.sticky_content_offset());
        let gutter_band = Bounds::new(band.origin, size(lay.gutter.size.width, band.size.height));
        let text_band = Bounds::new(
            point(lay.text.origin.x, band.origin.y),
            size(lay.text.size.width, band.size.height),
        );
        window.paint_quad(fill(text_band, hsla(p.sticky_background)));
        window.paint_quad(fill(gutter_band, hsla(p.sticky_gutter_background)));
        // 悬停行（聚焦时同样高亮，让键盘与鼠标看到的是同一行）。
        if let (Some(index), Some(color)) = (
            self.sticky.hover().or(self.sticky.focus()),
            p.sticky_hover_background,
        ) {
            let r = Bounds::new(
                point(band.origin.x, band.origin.y + px(index as f32 * lh)),
                size(band.size.width, px(lh)),
            );
            window.paint_quad(fill(r, hsla(color)));
        }
        window.with_content_mask(Some(ContentMask { bounds: text_band }), |window| {
            window.paint_layer(text_band, |window| {
                for l in &frame.sticky {
                    let y = band.origin.y + px(l.y);
                    let Some(entry) = &l.entry else { continue };
                    let Some(xs) = self.line_xs(l) else { continue };
                    match &l.shaped {
                        Some(s) => self.paint_glyphs(l, entry, s, left, y, &xs, window),
                        None => {
                            self.paint_placeholder(l.line, entry, left, y, &xs, text_band, window)
                        }
                    }
                }
            });
        });
        // 行号栏与正文对齐（字形边距留空，折叠控件不画在粘性区里）。
        if let Some(d) = self.font.digits.clone() {
            let (glyph_w, ln_w, _) = frame.gutter_widths;
            if ln_w > 0.0 {
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: gutter_band,
                    }),
                    |window| {
                        let mut buf = [0u8; 20];
                        for l in &frame.sticky {
                            let y = band.origin.y + px(l.y);
                            let ds = digits(l.line + 1, &mut buf);
                            let right = lay.gutter.origin.x + px(glyph_w + ln_w);
                            let baseline = self.baseline(y);
                            for (k, digit) in ds.iter().enumerate() {
                                let Some(glyph) = d.glyphs[*digit as usize] else {
                                    continue;
                                };
                                let x = right - px((ds.len() - k) as f32 * d.advance);
                                let _ = window.paint_glyph(
                                    point(x, baseline),
                                    d.font_id,
                                    glyph,
                                    self.font.size,
                                    hsla(p.line_number),
                                );
                            }
                        }
                    },
                );
            }
        }
        // 下边框与阴影（`editorStickyScroll.border` / `.shadow`）。
        let bottom = band.origin.y + band.size.height;
        if let Some(border) = p.sticky_border {
            let r = Bounds::new(
                point(band.origin.x, bottom - px(1.0)),
                size(band.size.width, px(1.0)),
            );
            window.paint_quad(fill(r, hsla(border)));
        }
        if let Some(shadow) = p.sticky_shadow {
            let r = Bounds::new(point(band.origin.x, bottom), size(band.size.width, px(3.0)));
            window.paint_quad(fill(r, alpha(shadow, 0.6)));
        }
    }

    /// 某个可见列在本行的 x（像素，相对行首）。整形结果里没有这一列时按等宽近似。
    fn guide_x(&self, entry: &LineEntry, xs: &[f32], column: u32) -> f32 {
        entry
            .display
            .stops()
            .iter()
            .position(|s| s.col == column)
            .filter(|&i| i < xs.len())
            .map_or(column as f32 * self.font.cell_width, |i| xs[i])
    }

    /// 缩进参考线：每个缩进单位一条 1 px 竖线，颜色按层级取 `editorIndentGuide.background1`–`6`；
    /// #57：光标所在层级那一条改用 `editorIndentGuide.activeBackground1`–`6`。
    #[allow(clippy::too_many_arguments)]
    fn paint_indent_guides(
        &self,
        l: &PaintLine,
        entry: &LineEntry,
        xs: &[f32],
        left: Pixels,
        y: Pixels,
        active: Option<&guides::ActiveIndent>,
        window: &mut Window,
    ) {
        let tab = self.options.tab_size;
        let levels = match guides::indent_columns(&entry.source, tab) {
            Some(cols) => guides::levels(cols, tab),
            None => {
                // 空行：看上下最近的有内容行（只看已缓存的行，不在帧内读文本）。
                let doc_count = self.doc_line_count();
                guides::effective_levels(l.line, doc_count, guides::GUIDE_SEARCH, false, &|line| {
                    self.lines
                        .peek(&line)
                        .and_then(|e| guides::indent_columns(&e.source, tab))
                        .map(|c| guides::levels(c, tab))
                })
            }
        };
        let scale = window.scale_factor();
        for level in 0..levels {
            let is_active = active.is_some_and(|a| a.level == level && a.lines.contains(&l.line));
            let palette = if is_active {
                &self.palette.indent_guides_active
            } else {
                &self.palette.indent_guides
            };
            let Some(color) = palette[level as usize % 6] else {
                continue;
            };
            let x = self.guide_x(entry, xs, level * tab);
            // #30：宽度恰好 1 个物理像素，x 对齐到物理像素网格（不消失、不发虚、不变成 2 px）。
            let r = dpi::vline(
                f32::from(left) + x,
                f32::from(y),
                self.font.line_height,
                scale,
            );
            window.paint_quad(fill(r, hsla(color)));
        }
    }

    /// 括号对参考线（#57）：竖线画在左右括号里靠左的那一列上，首尾行再按设置画一条水平连接线。
    #[allow(clippy::too_many_arguments)]
    fn paint_bracket_guides(
        &self,
        entry: &LineEntry,
        xs: &[f32],
        left: Pixels,
        y: Pixels,
        line_guides: &[guides::BracketGuide],
        window: &mut Window,
    ) {
        let lh = self.font.line_height;
        let scale = window.scale_factor();
        let independent = self.options.independent_color_pool_per_bracket_type;
        for guide in line_guides {
            let Some(color) = self.palette.bracket_pairs.guide_color(
                guide.level,
                guide.level_of_kind,
                independent,
                guide.active,
            ) else {
                continue;
            };
            let x = f32::from(left) + self.guide_x(entry, xs, guide.column);
            let top = f32::from(y);
            let (y0, height) = match guide.vertical {
                guides::VerticalPart::None => (top, 0.0),
                guides::VerticalPart::Full => (top, lh),
                guides::VerticalPart::Lower => (top + lh * 0.5, lh * 0.5),
                guides::VerticalPart::Upper => (top, lh * 0.5),
            };
            if height > 0.0 {
                window.paint_quad(fill(dpi::vline(x, y0, height, scale), hsla(color)));
            }
            let Some(h) = guide.horizontal else { continue };
            let to = f32::from(left) + self.guide_x(entry, xs, h.to_column);
            if to <= x {
                continue;
            }
            // 贴行底的那条画在行内最后一个物理像素上，不越到下一行去。
            let hy = if h.at_bottom {
                top + lh - 1.0
            } else {
                top + lh * 0.5
            };
            window.paint_quad(fill(dpi::hline(x, hy, to - x, 1.0, scale), hsla(color)));
        }
    }

    fn paint_unicode(
        &self,
        l: &PaintLine,
        entry: &LineEntry,
        xs: &[f32],
        left: Pixels,
        y: Pixels,
        window: &mut Window,
    ) {
        let opts = self.options.unicode_highlight;
        if !opts.enabled() {
            return;
        }
        let Some(border) = self.palette.unicode_border else {
            return;
        };
        let text = self.layout.text;
        let min = f32::from(text.origin.x - left);
        let max = min + f32::from(text.size.width);
        let scale = window.scale_factor();
        let top = f32::from(y);
        let height = self.font.line_height;
        let stops = entry.display.stops();
        for i in unicode_range(&entry.display, xs, &l.disp, min, max) {
            let Some(cluster) = entry
                .source
                .get(stops[i].src as usize..stops[i + 1].src as usize)
            else {
                continue;
            };
            if opts.first(cluster).is_none() {
                continue;
            }
            let x = f32::from(left) + xs[i];
            let width = (xs[i + 1] - xs[i]).max(self.font.cell_width * 0.5);
            for edge in [
                dpi::hline(x, top, width, 1., scale),
                dpi::hline(x, top + height - dpi::hairline(scale), width, 1., scale),
                dpi::vline(x, top, height, scale),
                dpi::vline(x + width, top, height, scale),
            ] {
                window.paint_quad(fill(edge, hsla(border)));
            }
        }
    }

    /// `editor.renderWhitespace`：空格画居中的点，Tab 画一条横线。
    fn paint_whitespace(
        &self,
        l: &PaintLine,
        entry: &LineEntry,
        xs: &[f32],
        left: Pixels,
        y: Pixels,
        window: &mut Window,
    ) {
        let mode = self.options.render_whitespace;
        if mode == guides::RenderWhitespace::None {
            return;
        }
        let Some(color) = self.palette.whitespace else {
            return;
        };
        let sel = self.cursor.selection;
        let selection = (!sel.is_empty()
            && l.line >= sel.start().line.0
            && l.line <= sel.end().line.0)
            .then(|| {
                let a = if l.line == sel.start().line.0 {
                    sel.start().column.0 as u32
                } else {
                    0
                };
                let b = if l.line == sel.end().line.0 {
                    sel.end().column.0 as u32
                } else {
                    u32::MAX
                };
                a..b
            });
        let lh = self.font.line_height;
        let c = hsla(color);
        let scale = window.scale_factor();
        // #58：只画落在本段里的空白标记（续行不重扫整行）。
        let stops = entry.display.stops();
        for (i, tab) in guides::whitespace_marks(&entry.source, &entry.display, mode, selection) {
            if stops
                .get(i)
                .is_some_and(|s| s.disp < l.disp.start || s.disp >= l.disp.end)
            {
                continue;
            }
            let (a, b) = (DisplayLine::x_at(xs, i), DisplayLine::x_at(xs, i + 1));
            let r = if tab {
                // #30：Tab 的横线是 1 物理像素的细线。
                dpi::hline(
                    f32::from(left) + a + 2.0,
                    f32::from(y) + (lh / 2.0).round(),
                    (b - a - 4.0).max(1.0),
                    1.0,
                    scale,
                )
            } else {
                let d = 2.0;
                Bounds::new(
                    point(
                        left + px(((a + b) / 2.0 - d / 2.0).round()),
                        y + px((lh - d) / 2.0),
                    ),
                    size(px(d), px(d)),
                )
            };
            window.paint_quad(fill(r, c));
        }
    }

    /// 已折叠首行行尾的“⋯”占位标记（`editor.foldPlaceholderForeground`）。
    fn paint_fold_placeholder(&self, xs: &[f32], left: Pixels, y: Pixels, window: &mut Window) {
        let p = &self.palette;
        let color = hsla(p.fold_placeholder_foreground.unwrap_or(p.foreground));
        let end = *xs.last().unwrap_or(&0.0);
        let (a, b) = self.placeholder_x(end);
        let lh = self.font.line_height;
        let d = (self.font.cell_width * 0.22).max(2.0);
        let step = (b - a) / 3.0;
        for k in 0..3 {
            let cx = a + step * (k as f32 + 0.5);
            let r = Bounds::new(
                point(left + px(cx - d / 2.0), y + px((lh - d) / 2.0)),
                size(px(d), px(d)),
            );
            window.paint_quad(fill(r, color));
        }
    }

    /// 行号栏的折叠控件：折叠的显示 ›，展开的显示 ⌄（`mouseover` 时只在鼠标悬停行号栏时显示）。
    fn paint_fold_control(
        &self,
        lay: &FrameLayout,
        y: Pixels,
        collapsed: bool,
        window: &mut Window,
    ) {
        if lay.fold_column.is_empty() {
            return;
        }
        let show = collapsed
            || match self.options.show_folding_controls {
                FoldingControls::Always => true,
                FoldingControls::Mouseover => self.hover_gutter,
                FoldingControls::Never => false,
            };
        if !show {
            return;
        }
        let lh = self.font.line_height;
        let cx = lay.gutter.origin.x + px((lay.fold_column.start + lay.fold_column.end) / 2.0);
        let cy = y + px(lh / 2.0);
        let r = (lh * 0.18).max(2.5);
        let mut path = PathBuilder::stroke(px(1.2));
        if collapsed {
            path.move_to(point(cx - px(r * 0.5), cy - px(r)));
            path.line_to(point(cx + px(r * 0.5), cy));
            path.line_to(point(cx - px(r * 0.5), cy + px(r)));
        } else {
            path.move_to(point(cx - px(r), cy - px(r * 0.5)));
            path.line_to(point(cx, cy + px(r * 0.5)));
            path.line_to(point(cx + px(r), cy - px(r * 0.5)));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, hsla(self.palette.folding_control_foreground));
        }
    }

    fn baseline(&self, y: Pixels) -> Pixels {
        let lh = self.font.line_height;
        let (ascent, descent) = self.font.digits.as_ref().map_or(
            (self.font.cell_width * 1.6, self.font.cell_width * 0.4),
            |d| (d.ascent, d.descent),
        );
        y + px((lh - ascent - descent) / 2.0 + ascent)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_glyphs(
        &self,
        l: &PaintLine,
        entry: &LineEntry,
        s: &Shaped,
        left: Pixels,
        y: Pixels,
        xs: &[f32],
        window: &mut Window,
    ) {
        let p = &self.palette;
        let baseline = self.baseline(y);
        let text = self.layout.text;
        let min_x = f32::from(text.origin.x - left) - self.font.cell_width * 4.0;
        // #58：软换行时这一行只画到换行列为止，后面的字形属于下一条视觉行。
        let width =
            if self.wrap.columns > 0 && !self.horizontal_scroll_allowed(text.size.width.to_f64()) {
                px((self.wrap.width as f32).min(f32::from(text.size.width)))
            } else {
                text.size.width
            };
        let max_x = f32::from(text.origin.x + width - left);
        let spacing = self.font.letter_spacing;
        let (raw_min_x, raw_max_x) = if spacing == 0.0 {
            (min_x, max_x)
        } else {
            // 先按原始字形位置缩小区间，再逐个用加过字距的坐标裁剪。
            // 两个坐标系的排序可能不同，不能按调整后的坐标二分。
            let extent = spacing * entry.display.stops().len().saturating_sub(1) as f32;
            (min_x - extent.max(0.0), max_x - extent.min(0.0))
        };
        let sel = self.cursor.selection;
        let sel_disp = (p.selection_foreground.is_some()
            && !sel.is_empty()
            && l.line >= sel.start().line.0
            && l.line <= sel.end().line.0)
            .then(|| {
                let a = if l.line == sel.start().line.0 {
                    entry
                        .display
                        .display_for_source(sel.start().column.0 as u32)
                } else {
                    0
                };
                let b = if l.line == sel.end().line.0 {
                    entry.display.display_for_source(sel.end().column.0 as u32)
                } else {
                    u32::MAX
                };
                a..b
            });
        let _ = xs;
        let size = self.font.size;
        let runs = &entry.paint_runs;
        let bytes = entry.display.text.as_bytes();
        // #59（D9）：不生效的 `#if` 区域整行变淡（`editorUnnecessaryCode.opacity` 的 alpha）；
        // F2 热力过滤下低于阈值的行以非破坏性 alpha 淡化，与 `#if` 淡化乘法叠加。
        let dim = entry
            .merged
            .as_ref()
            .and_then(|m| m.line.opacity)
            .filter(|a| *a < u8::MAX);
        let dim = match (dim, self.review_line_opacity(l.line)) {
            (Some(a), Some(b)) => Some(((u16::from(a) * u16::from(b)) / 255) as u8),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let fade = |c: Color| match dim {
            Some(a) => Color(c.0, c.1, c.2, ((c.3 as u16 * a as u16) / 255) as u8),
            None => c,
        };
        // 相邻字形几乎总是同色：记住上一次的颜色换算结果。
        let mut memo = (p.foreground, hsla(p.foreground));
        for run in &s.layout.runs {
            let start = run
                .glyphs
                .partition_point(|g| f32::from(g.position.x) < raw_min_x);
            let mut ri = 0usize;
            for g in &run.glyphs[start..] {
                let raw_x = f32::from(g.position.x);
                if raw_x > raw_max_x {
                    break;
                }
                let idx = g.index as u32;
                let gx = if spacing == 0.0 {
                    raw_x
                } else {
                    let stop = entry.display.stop_index_for_display(idx);
                    let adjusted = raw_x + spacing * stop as f32;
                    if !(min_x..=max_x).contains(&adjusted) {
                        continue;
                    }
                    adjusted
                };
                // 空格（含 Tab 展开出的空格）没有可见字形，跳过以省下 GPUI 的逐字形开销。
                if bytes.get(g.index) == Some(&b' ') {
                    continue;
                }
                while ri < runs.len() && runs[ri].0.end <= idx {
                    ri += 1;
                }
                let mut color = match runs.get(ri) {
                    Some((r, st)) if r.start <= idx => st.foreground.unwrap_or(p.foreground),
                    _ => p.foreground,
                };
                if let Some(r) = &sel_disp {
                    if r.contains(&idx) {
                        color = p.selection_foreground.unwrap_or(color);
                    }
                }
                color = fade(color);
                self.glyphs_painted.set(self.glyphs_painted.get() + 1);
                let origin = point(left + px(gx), baseline + g.position.y);
                if memo.0 != color {
                    memo = (color, hsla(color));
                }
                let _ = if g.is_emoji {
                    window.paint_emoji(origin, run.font_id, g.id, size)
                } else {
                    window.paint_glyph(origin, run.font_id, g.id, size, memo.1)
                };
            }
        }
    }

    fn paint_layout(
        &self,
        layout: &gpui::LineLayout,
        x: Pixels,
        y: Pixels,
        color: Hsla,
        window: &mut Window,
    ) {
        let baseline = self.baseline(y);
        for run in &layout.runs {
            for g in &run.glyphs {
                let origin = point(x + g.position.x, baseline + g.position.y);
                let _ = if g.is_emoji {
                    window.paint_emoji(origin, run.font_id, g.id, self.font.size)
                } else {
                    window.paint_glyph(origin, run.font_id, g.id, self.font.size, color)
                };
            }
        }
    }

    /// 等宽近似占位：每段连续的非空白字素画一条淡色条，宽度按可见列估算。
    #[allow(clippy::too_many_arguments)]
    fn paint_placeholder(
        &self,
        line: u64,
        entry: &LineEntry,
        left: Pixels,
        y: Pixels,
        xs: &[f32],
        text: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let lh = self.font.line_height;
        let opacity = self
            .review_line_opacity(line)
            .map_or(0.25, |a| 0.25 * (f32::from(a) / 255.0));
        let color = alpha(self.palette.foreground, opacity);
        let stops = entry.display.stops();
        let bytes = entry.display.text.as_bytes();
        let max_x = f32::from(text.origin.x + text.size.width - left);
        let mut run_start: Option<usize> = None;
        for i in 0..stops.len() {
            let blank = i + 1 >= stops.len() || bytes[stops[i].disp as usize] == b' ';
            match (run_start, blank) {
                (None, false) => run_start = Some(i),
                (Some(s), true) => {
                    let (a, b) = (DisplayLine::x_at(xs, s), DisplayLine::x_at(xs, i));
                    if a > max_x {
                        break;
                    }
                    let r = Bounds::new(
                        point(left + px(a), y + px(lh * 0.3)),
                        size(px((b - a).max(1.0)), px(lh * 0.4)),
                    );
                    window.paint_quad(fill(r, color));
                    run_start = None;
                }
                _ => {}
            }
        }
    }

    fn paint_gutter(&self, frame: &Frame, window: &mut Window) {
        let o = &self.options;
        let p = &self.palette;
        let lay = &frame.layout;
        let Some(d) = self.font.digits.clone() else {
            return;
        };
        let (glyph_w, ln_w, _) = frame.gutter_widths;
        let caret_line = self.cursor.selection.active.line.0;
        let line_count = self.text.as_ref().map_or(1, |t| t.lines().known.max(1));
        let git_colors = self.git_gutter_colors();
        let has_review_heat = self.review.has_heat();
        let review_filtering = self.review.is_filtering_heat();
        let complete = self.text.as_ref().is_none_or(|t| t.lines().complete);
        window.with_content_mask(Some(ContentMask { bounds: lay.gutter }), |window| {
            window.paint_layer(lay.gutter, |window| {
                let mut buf = [0u8; 20];
                for l in &frame.lines {
                    // F2 热力图：行号左侧 3px 热力色带（软换行续行一并连贯绘制）。
                    if has_review_heat {
                        if let Some(color) = self.review_heat_gutter_color(l.line) {
                            let y = lay.text.origin.y + px(l.y);
                            let bounds = Bounds::new(
                                point(lay.gutter.origin.x, y),
                                size(
                                    px(super::review_overlay::HEAT_GUTTER_WIDTH),
                                    px(self.font.line_height),
                                ),
                            );
                            window.paint_quad(fill(bounds, hsla(color)));
                        }
                    }
                    // #58：续行的行号栏留空（照搬 VS Code），只有首条视觉行画行号与控件。
                    if l.seg > 0 {
                        continue;
                    }
                    let y = lay.text.origin.y + px(l.y);
                    // 字形边距图标：以首字母画一个徽记（图标资源由提供方 #40 等接入后替换）。
                    if glyph_w > 0.0 {
                        if let Some(icon) = l
                            .entry
                            .as_ref()
                            .and_then(|e| e.merged.as_ref())
                            .and_then(|m| m.line.glyph.clone())
                        {
                            let c = icon.color.unwrap_or(p.foreground);
                            let r = Bounds::new(
                                point(
                                    lay.gutter.origin.x + px(4.0),
                                    y + px(self.font.line_height / 2.0 - 5.0),
                                ),
                                size(px(10.0), px(10.0)),
                            );
                            window.paint_quad(quad(
                                r,
                                px(5.0),
                                hsla(c),
                                px(0.),
                                gpui::transparent_black(),
                                BorderStyle::Solid,
                            ));
                        }
                    }
                    if let Some((kind, color)) = git_colors.as_ref().and_then(|colors| {
                        let (kind, color) = colors[self.git_line_index(l.line)?];
                        Some((kind, color?))
                    }) {
                        let x = lay.gutter.origin.x + px(glyph_w + ln_w);
                        let bounds = if kind == super::minimap::MarkerKind::GitDeleted {
                            Bounds::new(point(x, y), size(px(4.), px(3.)))
                        } else {
                            Bounds::new(point(x, y), size(px(2.), px(self.font.line_height)))
                        };
                        window.paint_quad(quad(
                            bounds,
                            px(0.),
                            hsla(color),
                            px(0.),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }
                    if let Some(collapsed) = l.fold {
                        self.paint_fold_control(lay, y, collapsed, window);
                    }
                    if ln_w <= 0.0 {
                        continue;
                    }
                    let final_newline = complete
                        && line_count > 1
                        && l.line + 1 == line_count
                        && l.entry.as_ref().is_some_and(|e| e.source.is_empty());
                    if final_newline && o.render_final_newline == FinalNewline::Off {
                        continue;
                    }
                    let number = match o.line_numbers {
                        LineNumbers::Relative if l.line != caret_line => {
                            l.line.abs_diff(caret_line)
                        }
                        LineNumbers::Interval if l.line != caret_line && (l.line + 1) % 10 != 0 => {
                            continue
                        }
                        _ => l.line + 1,
                    };
                    let mut color =
                        if final_newline && o.render_final_newline == FinalNewline::Dimmed {
                            p.line_number_dimmed
                        } else if l.line == caret_line {
                            p.line_number_active
                        } else {
                            p.line_number
                        };
                    if review_filtering
                        && l.line != caret_line
                        && self.review.is_line_dimmed(l.line)
                    {
                        color = Color(
                            color.0,
                            color.1,
                            color.2,
                            ((u16::from(color.3)
                                * u16::from(super::review_overlay::HEAT_DIM_OPACITY))
                                / 255) as u8,
                        );
                    }
                    let ds = digits(number, &mut buf);
                    let right = lay.gutter.origin.x + px(glyph_w + ln_w);
                    let baseline = self.baseline(y);
                    for (k, digit) in ds.iter().enumerate() {
                        let Some(glyph) = d.glyphs[*digit as usize] else {
                            continue;
                        };
                        let x = right - px((ds.len() - k) as f32 * d.advance);
                        let _ = window.paint_glyph(
                            point(x, baseline),
                            d.font_id,
                            glyph,
                            self.font.size,
                            hsla(color),
                        );
                    }
                }
            });
        });
    }

    fn paint_scrollbars(&self, frame: &Frame, window: &mut Window) {
        let p = &self.palette;
        let lay = &frame.layout;
        if let (Some(shadow), true) = (p.scrollbar_shadow, self.current_top() > 0.0) {
            let r = Bounds::new(lay.text.origin, size(lay.text.size.width, px(3.0)));
            window.paint_quad(fill(r, alpha(shadow, 0.6)));
        }
        let slider = |active: bool, hover: bool| {
            if active {
                p.slider_active
            } else if hover {
                p.slider_hover
            } else {
                p.slider
            }
        };
        if let Some(t) = lay.vthumb {
            let c = slider(
                matches!(self.drag, Some(Drag::VThumb { .. })),
                self.hover_vthumb,
            );
            window.paint_quad(fill(t, hsla(c)));
        }
        if let Some(t) = lay.hthumb {
            let c = slider(
                matches!(self.drag, Some(Drag::HThumb { .. })),
                self.hover_hthumb,
            );
            window.paint_quad(fill(t, hsla(c)));
        }
    }

    pub(crate) fn finish_frame(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if let Some(start) = self.frame_started.take() {
            let end = Instant::now();
            self.last_frame.cpu = end - start;
            // #215：按键到上屏的终点是这里（paint 结束），不是下一次帧回调。
            self.last_frame.end = Some(end);
            self.last_frame.glyphs = self.glyphs_painted.replace(0);
            if let Some(rec) = self.recording.as_mut() {
                rec.push(self.last_frame);
            }
        }
        if self.needs_prepare() {
            self.schedule_prepare(window, cx);
        }
    }
}

fn register_mouse(view: &Entity<CodeView>, frame: &Frame, window: &mut Window, link: bool) {
    let lay = frame.layout.clone();
    // #40：`Ctrl+悬停` 在可跳转的标识符上时显示手形光标。
    let cursor = if link {
        MouseCursor::PointingHand
    } else {
        MouseCursor::IBeam
    };
    window.set_cursor_style(cursor, &frame.text_hitbox);
    let text = frame.text_hitbox.clone();
    let code = view.clone();
    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        if code.read(cx).auto_scroll.is_some() {
            code.update(cx, |v, cx| v.stop_auto_scroll(cx));
            if text.is_hovered(window) {
                cx.stop_propagation();
            }
        } else if e.button == MouseButton::Middle
            && text.is_hovered(window)
            && code.read(cx).sticky_index_at(e.position).is_none()
        {
            code.update(cx, |v, cx| v.start_auto_scroll(e.position, window, cx));
            cx.stop_propagation();
        }
    });
    let hitbox = frame.hitbox.clone();
    let v = view.clone();
    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || e.button != MouseButton::Left
            || !hitbox.is_hovered(window)
        {
            return;
        }
        v.update(cx, |v, cx| {
            window.focus(&v.focus);
            let p = e.position;
            // #55：粘性区盖在正文之上，先判定它（点击跳转到该行，`Ctrl+点击` 与正文一致）。
            if v.minimap_down(p, cx)
                || v.mouse_down_sticky(p, e.modifiers.control, e.modifiers.alt, cx)
            {
            } else if lay.vbar.is_some_and(|b| b.contains(&p)) {
                v.scrollbar_down(p, true, cx);
            } else if lay.hbar.is_some_and(|b| b.contains(&p)) {
                v.scrollbar_down(p, false, cx);
            } else if v.overview_contains(p) {
                // 标尺留出的独立区域不参与正文命中。
            } else if lay.gutter.contains(&p) {
                v.mouse_down_gutter(p, e.modifiers.shift, cx);
            } else if e.modifiers.shift && e.modifiers.alt && e.click_count == 1 {
                // #52：Shift+Alt+拖动是列选择（与多光标修饰键无关）。
                v.mouse_down_column(p, cx);
            } else if e.click_count == 1
                && !e.modifiers.shift
                && v.multi_cursor_modifier()
                    .adds_cursor(e.modifiers.control, e.modifiers.alt)
            {
                // #52：加光标（修饰键取 `editor.multiCursorModifier`）。
                v.mouse_down_add_cursor(p, cx);
            } else if e.click_count == 1
                && !e.modifiers.shift
                && v.multi_cursor_modifier()
                    .goes_to_definition(e.modifiers.control, e.modifiers.alt)
            {
                // #40：转到定义（与加光标互换的那个修饰键；再加 Alt / Ctrl 在旁边打开）。
                v.mouse_down_link(p, e.modifiers.alt && e.modifiers.control, cx);
            } else if e.click_count == 1
                && !e.modifiers.shift
                && lay.text.contains(&p)
                && v.overlay_clicked(p, cx)
            {
                // #22：点击行内覆盖物（超长行的截断标记）；已由宿主处理，不移动插入符。
            } else {
                v.mouse_down_text(p, e.click_count, e.modifiers.shift, cx);
            }
        });
        cx.stop_propagation();
    });
    let v = view.clone();
    let text_hitbox = frame.text_hitbox.clone();
    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble
            && e.button == MouseButton::Right
            && text_hitbox.is_hovered(window)
            && v.update(cx, |v, cx| v.mouse_down_link_menu(e.position, cx))
        {
            cx.stop_propagation();
        }
    });
    let v = view.clone();
    let lay = frame.layout.clone();
    let text_hitbox = frame.text_hitbox.clone();
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        if v.read(cx).auto_scroll.is_some() {
            v.update(cx, |v, cx| v.move_auto_scroll(e.position, cx));
            return;
        }
        // #40：悬停与 `Ctrl+悬停` 的指针位置（拖动时不报）。
        if e.pressed_button.is_none() {
            let inside = text_hitbox.is_hovered(window).then_some(e.position);
            // #55：指针在粘性区里时不报正文悬停（粘性区自己高亮）。
            let sticky = v.read(cx).sticky_index_at(e.position).is_some();
            v.update(cx, |v, cx| {
                // #52：跳转的修饰键与加光标互换，取 `editor.multiCursorModifier`。
                let link = v
                    .multi_cursor_modifier()
                    .goes_to_definition(e.modifiers.control, e.modifiers.alt);
                v.minimap_hover(e.position, cx);
                v.sticky_hover(inside.filter(|_| sticky), cx);
                v.pointer_moved(inside.filter(|_| !sticky), link, cx)
            });
        }
        v.update(cx, |v, cx| match v.drag {
            // #52：Drag::Column 是 `Shift+Alt+拖动`的列选择，Drag::AddedText 是按住多光标
            // 修饰键拖出来的那一段选区；两者都由 `mouse_drag_text` 分流。
            Some(Drag::Text { .. } | Drag::Column { .. } | Drag::AddedText { .. })
                if e.pressed_button == Some(MouseButton::Left) =>
            {
                v.mouse_drag_text(e.position, cx)
            }
            Some(Drag::MinimapThumb { .. }) if e.pressed_button == Some(MouseButton::Left) => {
                v.minimap_drag(e.position, cx);
            }
            Some(Drag::VThumb { .. } | Drag::HThumb { .. })
                if e.pressed_button == Some(MouseButton::Left) =>
            {
                v.scrollbar_drag(e.position, cx)
            }
            _ => {
                let hv = lay.vthumb.is_some_and(|b| b.contains(&e.position));
                let hh = lay.hthumb.is_some_and(|b| b.contains(&e.position));
                let hg = lay.gutter.contains(&e.position);
                if hv != v.hover_vthumb || hh != v.hover_hthumb || hg != v.hover_gutter {
                    v.hover_vthumb = hv;
                    v.hover_hthumb = hh;
                    v.hover_gutter = hg;
                    cx.notify();
                }
            }
        });
    });
    let v = view.clone();
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
            v.update(cx, |v, cx| v.mouse_up(cx));
        }
    });
    let v = view.clone();
    let hitbox = frame.hitbox.clone();
    window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
            return;
        }
        v.update(cx, |v, cx| v.wheel(e.delta, e.modifiers, cx));
        cx.stop_propagation();
    });
}

const LINE_NUMBERS_MIN_CHARS: u32 = 5;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_view::{folding::FoldMap, scroll::ViewZones, wrap::VisualMap};

    #[test]
    fn a_matching_scroll_top_can_resolve_to_a_different_wrapped_start() {
        let mut map = VisualMap::new(FoldMap::new([(1, 3)], 12), 12);
        map.enable_wrap(12);
        map.set_count(0, 3);
        map.commit();

        let target = ScrollPosition { top: 2.25, x: 0.0 };
        let metrics = Metrics {
            line_height: 20.0,
            viewport_height: 80.0,
            viewport_width: 800.0,
            line_count: map.visual_count(),
            padding_top: 0.0,
            padding_bottom: 0.0,
            scroll_beyond_last_line: true,
            content_width: 0.0,
            beyond_last_column: 0.0,
            sticky_height: 0.0,
        };
        let zones = ViewZones::default();
        let (first, y) = target.first_visible(&metrics, &zones);
        let (first_doc, first_segment) = map.to_doc(first);
        assert_eq!((first, first_doc, first_segment), (2, 0, 2));
        let mut recorded = ViewportRows {
            lines: Vec::new(),
            first,
            first_doc,
            first_segment,
            end: first + 1,
            y0: y as f32,
            stats: FrameStats::default(),
            wrapped_width: 0.0,
            overlay_width: 0.0,
        };
        assert!(recorded.matches_start(first, map.to_doc(first), y));

        // Row zero loses two wraps while row one gains two. The same top now
        // points into row one. The active fold still hides row two.
        map.set_count(0, 1);
        map.set_count(1, 3);
        map.commit();
        assert_eq!(map.visual_count(), metrics.line_count);
        assert_eq!(target.first_visible(&metrics, &zones), (first, y));
        assert_eq!(map.to_doc(first), (1, 1));
        assert!(!recorded.matches_start(first, map.to_doc(first), y));

        // A later redistribution keeps the document row but changes its segment.
        (recorded.first_doc, recorded.first_segment) = map.to_doc(first);
        map.set_count(0, 2);
        map.set_count(1, 2);
        map.commit();
        assert_eq!(map.visual_count(), metrics.line_count);
        assert_eq!(map.to_doc(first), (1, 0));
        assert!(!recorded.matches_start(first, map.to_doc(first), y));

        // Changing which row the fold hides can move the beginning again.
        (recorded.first_doc, recorded.first_segment) = map.to_doc(first);
        map.set_folds(FoldMap::new([(0, 2)], 12));
        assert_eq!(map.to_doc(first), (2, 0));
        assert!(!recorded.matches_start(first, map.to_doc(first), y));
    }
}

/// 先按屏幕范围二分，再取软换行分段的交集。左侧保留一个跨界字素。
fn unicode_range(
    display: &DisplayLine,
    xs: &[f32],
    disp: &std::ops::Range<u32>,
    min: f32,
    max: f32,
) -> std::ops::Range<usize> {
    let stops = display.stops();
    let start = xs
        .partition_point(|x| *x < min)
        .saturating_sub(1)
        .max(stops.partition_point(|s| s.disp < disp.start));
    let end = xs
        .partition_point(|x| *x < max)
        .min(stops.partition_point(|s| s.disp < disp.end))
        .min(stops.len().min(xs.len()).saturating_sub(1));
    start.min(end)..end
}

#[cfg(test)]
mod unicode_tests {
    use super::*;
    #[test]
    fn unicode_long_line_is_clipped_to_visible_wrap_segment() {
        let text = "a".repeat(500_000);
        let display = DisplayLine::build(&text, 4, None);
        let xs = display.monospace_xs(8., 0.);
        let range = unicode_range(&display, &xs, &(0..u32::MAX), 3_200_000., 3_200_800.);
        assert_eq!(range, 399999..400100);
        // 对照同一行逐簇分类与按屏幕裁剪后分类，不用计时结果作断言。
        let opts = rove_syntax::unicode_highlight::Options {
            invisible: true,
            ambiguous: true,
            terminators: true,
        };
        let stops = display.stops();
        let count = |indices: std::ops::Range<usize>| {
            indices
                .filter(|&i| {
                    let cluster = &text[stops[i].src as usize..stops[i + 1].src as usize];
                    opts.first(std::hint::black_box(cluster)).is_some()
                })
                .count()
        };
        let start = Instant::now();
        let full = count(0..stops.len() - 1);
        let elapsed = start.elapsed();
        let start = Instant::now();
        let visible = count(unicode_range(
            &display,
            &xs,
            &(0..u32::MAX),
            3_200_000.,
            3_200_800.,
        ));
        let clipped = start.elapsed();
        assert_eq!((full, visible), (0, 0));
        eprintln!(
            "unicode viewport: full={} {elapsed:?}, clipped={} {clipped:?}",
            stops.len() - 1,
            range.len()
        );
        assert_eq!(
            unicode_range(&display, &xs, &(400050..400070), 3_200_000., 3_200_800.),
            400050..400070
        );
        assert!(unicode_range(&display, &xs, &(10..30), 3_200_000., 3_200_800.).is_empty());
    }
}
