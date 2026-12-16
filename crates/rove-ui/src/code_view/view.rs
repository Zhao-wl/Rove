//! `CodeView`：代码视图实体（状态 + 对外接口）。绘制由 [`super::element::CodeElement`] 完成。
//!
//! 帧内只做三件事：按 f64 滚动位置算出可见行；从缓存取“行显示形式 + 整形结果 + 装饰”；
//! 生成绘制指令。读文本、调用装饰提供方、整形都放在帧之间的空闲切片里（[`CodeView::prepare_slice`]），
//! 每个切片有时间预算，沿滚动方向预取；缓存未命中的行先按等宽近似画占位，下一帧换成正式结果，
//! 行高与 y 坐标只由行号和 f64 滚动位置决定，所以替换时不会跳动。

use super::bracket_pairs::{BracketKind, BracketPairs, BracketSource};
use super::brackets::{self, BracketMatch};
use super::cache::{CacheStats, Lru};
use super::colors::Palette;
use super::columns::{
    read_line, read_line_with_byte_limit, DisplayLine, LineSource, TextLines,
    MAX_SELECTION_LINE_BYTES,
};
use super::decorations::{
    priority, DecorationProvider, DecorationStore, InlineDecoration, LayerId, LineDecorations,
    MergedLine, Overlay, TextStyle,
};
use super::folding::{FoldMap, FoldRange, Folding};
use super::guides::GUIDE_SEARCH;
use super::highlight::{SyntaxLayer, SyntaxProvider};
use super::occurrences::{OccurrenceProvider, Occurrences, Target, WordRule};
use super::options::{EditorOptions, Ligatures, MAX_ZOOM, MIN_ZOOM};
use super::scroll::{self, Metrics, Reveal, ScrollPosition, ViewZones, WheelOptions};
use super::selection::{
    self, extend_by_unit, line_unit, pos, Cursor, Granularity, Move, Selection,
};
use super::semantic::{SemanticLayer, SemanticProvider, SemanticStyles};
use super::sticky::{StickyLine, StickyModel, StickyScroll, StickySources};
use super::wrap::{
    self, LineWrap, VisualMap, WordWrap, WrapOptions, WrapPending, WrappingStrategy,
};
use gpui::{
    px, App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font,
    FontFallbacks, FontFeatures, FontId, FontStyle, FontWeight, GlyphId, Hsla, IntoElement,
    LineLayout, Pixels, Point, Render, TextRun, Window,
};
use rove_base::{Line, LineRange, Position, Value, Version};
use rove_buffer::{ReadOnlyReason, SizeClass, TextSource};
use rove_config::Settings;
use rove_syntax::SyntaxSnapshot;
use rove_theme::{Color, Theme, ThemeKind};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "auto_scroll.rs"]
mod auto_scroll;
pub(crate) use auto_scroll::CONTEXT as AUTO_SCROLL_CONTEXT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReferenceLens {
    pub line: u64,
    pub declaration: Position,
    pub symbol: Arc<str>,
    pub label: Arc<str>,
}

const REFERENCE_LENS_HEIGHT: f64 = 16.0;

/// 默认缓存容量（字节估算）。整形缓存约 600 字节/行（80 字符），16 MB ≈ 2.7 万行。
pub const DEFAULT_SHAPE_CACHE_BYTES: usize = 16 << 20;
pub const DEFAULT_LINE_CACHE_BYTES: usize = 8 << 20;
#[derive(Clone, Copy)]
enum RevealDestination {
    Line { doc: u64, segment: u32 },
    Position(Position),
}

#[derive(Clone, Copy)]
struct RevealRequest {
    destination: RevealDestination,
    reveal: Reveal,
    surrounding: u64,
    from: ScrollPosition,
}

pub(crate) type RevealRow = (Rc<LineEntry>, Rc<Shaped>);

#[derive(Default)]
pub(crate) struct RevealRows {
    // Hold only the actual viewport's prepared ordinary rows. The regular LRU
    // can evict them before the first target frame, especially for dense rows.
    entries: HashMap<u64, Option<RevealRow>>,
    // Continue past the already visited prefix when its decoration is invalidated again.
    pub(crate) resume_from: Option<u64>,
}

impl RevealRows {
    pub(crate) fn get(&self, line: u64) -> Option<RevealRow> {
        self.entries.get(&line)?.clone()
    }

    pub(crate) fn is_degraded(&self, line: u64) -> bool {
        self.entries.get(&line).is_some_and(Option::is_none)
    }

    pub(crate) fn degrade(&mut self, line: u64) {
        self.entries.insert(line, None);
    }

    pub(crate) fn pin(&mut self, line: u64, row: RevealRow) {
        self.entries.insert(line, Some(row));
    }

    pub(crate) fn retain_visible(&mut self, visible: impl Fn(u64) -> bool) {
        self.entries.retain(|line, _| visible(*line));
    }

    fn retain_current_decorations(&mut self, decorations: &DecorationStore) {
        self.entries.retain(|line, row| {
            // Degraded rows have no cached styling to validate.
            row.as_ref()
                .is_none_or(|(entry, _)| decorations.is_current(*line, entry.merged.as_ref()))
        });
    }

    fn contains_prepared(&self, line: u64) -> bool {
        self.entries.get(&line).is_some_and(Option::is_some)
    }
}

#[derive(Clone, Copy)]
struct RevealRowGeneration {
    geometry: (u64, u32, Option<usize>),
    decorations: u64,
}

pub(crate) struct PendingReveal {
    request: RevealRequest,
    /// Document anchor of the viewport that initiated the reveal.
    origin: Option<(Position, f64)>,
    pub(crate) target: ScrollPosition,
    pub(crate) first_attempt: bool,
    pub(crate) animate: bool,
    pub(crate) last_animated_viewport: Option<ScrollPosition>,
    pub(crate) source_version: Version,
    pub(crate) rows: RevealRows,
    row_generation: RevealRowGeneration,
    /// 跳转发起的时刻与已经尝试准备的帧数；两者都超过上限仍未完成就退回渐进绘制。
    pub(crate) started: Instant,
    pub(crate) attempts: u32,
}

struct PresentedReveal {
    source_version: Version,
    row_generation: RevealRowGeneration,
    rows: RevealRows,
}

/// 每个空闲准备切片的时间预算。帧 CPU（< 1 ms）+ 切片 ≤ 半个 120 Hz 刷新间隔。
pub const PREPARE_SLICE: Duration = Duration::from_millis(3);
/// #132：跳转落位后那一帧同步准备目标区域的时间预算（空闲切片的 5 倍）。跳转只发生一次，
/// 多花几毫秒把目标帧画成正式字形，比分几帧先画等宽占位更接近「画面完成」。
const JUMP_PREPARE_SLICES: u32 = 5;
/// #369：跳转准备的兜底上限。装饰每帧整屏失效等情况下准备可能永远完成不了；同时超过这个时长
/// 与帧数就直接落到目标位置，按普通滚动渐进补全，避免视口停在原处并持续重绘。每帧至少准备
/// 一行，正常收敛的准备所需帧数不超过可见行数，所以帧数下限保证慢机器上不会误触发。
pub(crate) const JUMP_PREPARE_LIMIT: Duration = Duration::from_millis(250);
pub(crate) const JUMP_PREPARE_MIN_FRAMES: u32 = 240;
/// 插入符闪烁间隔（VS Code `BLINK_INTERVAL`）。
pub const BLINK_INTERVAL: Duration = Duration::from_millis(500);
pub(crate) fn hsla(c: Color) -> Hsla {
    gpui::rgba(((c.0 as u32) << 24) | ((c.1 as u32) << 16) | ((c.2 as u32) << 8) | c.3 as u32)
        .into()
}

/// 视图依赖的服务。
#[derive(Clone)]
pub struct CodeViewServices {
    pub settings: Arc<dyn Settings>,
    pub theme: Arc<dyn Theme>,
    pub theme_kind: ThemeKind,
}

/// 选区变化的来源（VS Code `CursorChangeReason` 的子集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionSource {
    Api,
    Keyboard,
    Mouse,
}

/// 视口：首末可见行、f64 滚动位置与文本区尺寸。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub first_line: u64,
    /// 最后一个（部分）可见的行，含。
    pub last_line: u64,
    /// 视口顶边的虚拟行坐标（f64）。
    pub top: f64,
    pub scroll_x: f64,
    pub width: f32,
    pub height: f32,
}

/// 视图事件（GPUI `cx.subscribe` 订阅）。
#[derive(Clone, Debug, PartialEq)]
pub enum CodeViewEvent {
    SelectionChanged {
        selection: Selection,
        source: SelectionSource,
    },
    ViewportChanged(Viewport),
    /// A gesture or navigation key moved (or tried to move) the viewport vertically.
    UserScrolled {
        old_top: f64,
        new_top: f64,
        at_end: bool,
    },
    /// 文本源被替换（新文档或新快照）。
    TextChanged,
    /// 折叠状态变了（#20）；宿主把它写回标签的 `ViewState::folds`。
    FoldsChanged(Arc<[LineRange]>),
    /// 只读编辑器里尝试输入（#20）；宿主在光标处提示原因（UX_SPEC §6.1 第 2 级反馈）。
    EditBlocked {
        position: Position,
        reasons: Arc<[ReadOnlyReason]>,
    },
    /// “在会话中切换只读模式”（#20）：只读状态按文档保存，由宿主决定并回填 [`CodeView::set_read_only`]。
    ToggleReadonlyRequested,
    /// #40：鼠标在文本区上移动（没有按下按键）或按住 / 松开修饰键。`position` 是指针下的文档位置
    /// （按最近位置钳制，宿主自行判断是否真的落在单词上），`point` 是窗口坐标。
    PointerMoved {
        position: Position,
        point: Point<Pixels>,
        ctrl: bool,
    },
    /// #40：鼠标离开文本区。
    PointerLeft,
    /// #40：`Ctrl+点击`（`side`：同时按住 Alt，VS Code 在旁边打开）。插入符已移到点击处。
    LinkClicked {
        position: Position,
        side: bool,
    },
    LinkMenuRequested {
        position: Position,
        point: Point<Pixels>,
    },
    /// #47：本视图里的一次编辑（或撤销 / 重做）已经写进会话；宿主据此同步同一文档的其他视图、
    /// 语法增量解析、`BufferStates` 与标签脏标记。
    Edited(super::edit::EditNotice),
    /// #22：点击了原标记或它右侧的可选动作。命令 ID 与显示语言无关。
    OverlayClicked {
        line: u64,
        text: Arc<str>,
        command: Option<Arc<str>>,
    },
}

/// 按文档级别（UX_SPEC §3.1）关闭的功能（#20 提供查询，#22 组装状态栏悬停文案）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    Minimap,
    /// 粘性滚动（#55；UX_SPEC §3.1：大文件与超大文件都关闭）。
    StickyScroll,
    OccurrencesHighlight,
    SyntaxFolding,
    /// 语法高亮仍然有，但改为后台完成（完成前显示纯文本）。
    BackgroundHighlighting,
    SyntaxHighlighting,
    Folding,
    /// 软换行（仅超大文件，#58）。
    WordWrap,
    Links,
    /// 括号对着色（#57；大文件与超大文件关闭，括号太多时也关闭）。
    BracketPairColorization,
    /// C# 语义高亮（#59；UX_SPEC §3.1：大文件与超大文件都关闭）。
    SemanticHighlighting,
}

impl Feature {
    /// 界面字符串 key。
    pub fn label_key(self) -> &'static str {
        match self {
            Feature::Minimap => "codeView.feature.minimap",
            Feature::StickyScroll => "codeView.feature.stickyScroll",
            Feature::OccurrencesHighlight => "codeView.feature.occurrencesHighlight",
            Feature::SyntaxFolding => "codeView.feature.syntaxFolding",
            Feature::BackgroundHighlighting => "codeView.feature.backgroundHighlighting",
            Feature::SyntaxHighlighting => "codeView.feature.syntaxHighlighting",
            Feature::Folding => "codeView.feature.folding",
            Feature::WordWrap => "codeView.feature.wordWrap",
            Feature::Links => "codeView.feature.links",
            Feature::BracketPairColorization => "codeView.feature.bracketPairColorization",
            Feature::SemanticHighlighting => "codeView.feature.semanticHighlighting",
        }
    }
}

/// #57：括号对树的文档适配器。行文本来自文本源，忽略区间（注释 / 字符串）来自 #9 的 token。
struct BracketDoc<'a> {
    text: &'a dyn TextSource,
    syntax: &'a SyntaxLayer,
}

impl BracketSource for BracketDoc<'_> {
    fn line_count(&self) -> u64 {
        self.text.lines().known.max(1)
    }
    fn line_text(&self, line: u64) -> Option<Arc<str>> {
        read_line(self.text, line).map(Arc::from)
    }
    fn ignored_ranges(&self, line: u64, out: &mut Vec<Range<u32>>) {
        self.syntax.ignored_ranges(line, out);
    }
}

/// 只读原因的提示文字 key（`Session` 只在用户用命令设为只读时出现）。
pub fn read_only_reason_key(reason: &ReadOnlyReason) -> &'static str {
    match reason {
        ReadOnlyReason::HugeFile => "codeView.readonly.reason.hugeFile",
        ReadOnlyReason::Metadata => "codeView.readonly.reason.metadata",
        ReadOnlyReason::Permissions => "codeView.readonly.reason.permissions",
        ReadOnlyReason::Rule(r) if &**r == rove_workspace::REASON_READONLY_INCLUDE => {
            "codeView.readonly.reason.readonlyInclude"
        }
        ReadOnlyReason::Rule(_) => "codeView.readonly.reason.extraReadonlyInclude",
        ReadOnlyReason::Session => "codeView.readonly.reason.session",
    }
}

/// 文档元数据里需要在界面上表现为只读的原因：超大文件、元数据视图、磁盘只读属性、只读规则。
/// `Session` 是加载器的默认值（M1 尚无编辑），不显示锁。
pub fn presented_read_only(reasons: &[ReadOnlyReason]) -> Vec<ReadOnlyReason> {
    reasons
        .iter()
        .filter(|r| !matches!(r, ReadOnlyReason::Session))
        .cloned()
        .collect()
}

impl EventEmitter<CodeViewEvent> for CodeView {}

/// 正文双击完成鼠标选词后的选区，供嵌入代码视图的宿主订阅。
pub(crate) struct TextDoubleClicked(pub Selection);

impl EventEmitter<TextDoubleClicked> for CodeView {}

/// 一帧的统计（基准与测试使用）。`cpu` 口径同 M0：prepaint 开始到 paint 结束。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub cpu: Duration,
    /// 其中布局（prepaint）部分。
    pub layout: Duration,
    /// Time between this view's prepaint and paint callbacks.
    pub paint_gap: Duration,
    /// This view's paint callback, including editor input and hit testing.
    pub paint: Duration,
    pub guides_cpu: Duration,
    /// Cache lookup and dispatch time for viewport link detection.
    pub links_cpu: Duration,
    /// Time spent emitting shaped text glyphs and painting the line-number gutter.
    pub glyph_cpu: Duration,
    pub gutter_cpu: Duration,
    /// 缩略图与概览标尺在本帧 UI 线程上的布局和绘制耗时。
    pub minimap_cpu: Duration,
    pub minimap_cache_hit: bool,
    /// 本帧绘制的字形数（已按水平可见范围裁剪）。
    pub glyphs: u32,
    pub visible_lines: u32,
    /// 用正式整形结果绘制的行数。
    pub shaped: u32,
    /// 用等宽近似占位的行数。
    pub placeholders: u32,
    /// 文本尚未读到（空白）的行数。
    pub missing: u32,
    /// 首个可见行相对文本区顶边的 y（像素）。占位与正式结果替换前后必须相同。
    pub first_line_y: f32,
    pub first_line: u64,
    /// 最后一个绘制的文档行以及预绘制时该快照的已知行数。
    pub last_line: u64,
    pub known_lines: u64,
    /// 本帧是否绘制了与正文相交的选区背景，用于扩选按键的帧吸收测量。
    pub selection_painted: bool,
    /// #215：本帧**实际绘制所用**文本快照的版本（`TextSource::version()`，prepaint 时取）。
    /// 用来判定「这一帧有没有包含刚才那次按键」，不必靠字形数之类的间接信号。
    pub text_version: u64,
    /// #215：本帧 paint 结束的时刻（`finish_frame` 里取）。按键到上屏的测量用它当终点，
    /// 而不是「下一次帧回调」——后者要再等一个垂直同步间隔，会把显示器的等待算进 Rove 头上。
    pub end: Option<Instant>,
}

/// 一行的显示与装饰（行缓存条目，随文本版本失效）。
pub(crate) struct LineEntry {
    pub display: DisplayLine,
    pub source: Arc<str>,
    pub hash: u64,
    pub merged: Option<Rc<MergedLine>>,
    /// 显示偏移上的样式段（由装饰的源列换算而来），绘制时直接用。
    pub paint_runs: Vec<(Range<u32>, TextStyle)>,
    /// 整形用的字体段：(显示字节长度, 样式位：1 粗体 / 2 斜体)。
    pub font_runs: Arc<[(u32, u8)]>,
    /// 本行字素簇边界 x 的备忘（只缓存正式整形的结果）：(字体代次, x 表)。x 表必须按本行自己的
    /// stops 计算——整形缓存按显示文本共享，Tab 开头的 `foo` 与四个空格开头的 `foo` 显示相同但边界不同。
    pub xs: RefCell<Option<(u64, Rc<[f32]>)>>,
    /// #58：本行的换行点备忘（换行代次 + 是否用上了真实字形宽度）。与 `xs` 同一个时机失效：
    /// 字体代次、视口宽度与换行设置都进 `CodeView::wrap_key`，不存在两套各自失效的缓存。
    pub wrap: RefCell<Option<(u64, Rc<LineWrap>)>>,
}

impl LineEntry {
    fn cache_cost(&self) -> usize {
        self.source.len() + self.display.text.len() + self.display.stops().len() * 12 + 128
    }
}

#[derive(Clone)]
pub(crate) struct ShapeKey {
    hash: u64,
    text: Arc<str>,
    runs: Arc<[(u32, u8)]>,
    font_generation: u64,
}
impl PartialEq for ShapeKey {
    fn eq(&self, o: &Self) -> bool {
        self.hash == o.hash
            && self.font_generation == o.font_generation
            && (Arc::ptr_eq(&self.text, &o.text) || self.text == o.text)
            && self.runs == o.runs
    }
}
impl Eq for ShapeKey {}
impl Hash for ShapeKey {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.hash.hash(h);
        self.font_generation.hash(h);
    }
}

/// 整形结果：只含与显示文本对应的纯几何（GPUI 行布局 + 按显示字节偏移排序的字形 x）。
/// 不含任何依赖源行的信息，因此可以在显示文本相同的不同源行之间共享。
pub(crate) struct Shaped {
    pub layout: Arc<LineLayout>,
    pub glyphs: Vec<(u32, f32)>,
}

const OVERLAY_ACTION_GAP: f32 = 8.0;

pub(crate) struct OverlayPart<'a> {
    pub(crate) x: f32,
    pub(crate) shaped: &'a Shaped,
    text: &'a Arc<str>,
    command: Option<&'a Arc<str>>,
}

impl OverlayPart<'_> {
    pub(crate) fn end(&self) -> f32 {
        self.x + f32::from(self.shaped.layout.width)
    }
}

struct OverlayHit {
    line: u64,
    text: Arc<str>,
    command: Option<Arc<str>>,
}

/// 行号用的数字字形（每次字体变化整形一次 "0123456789"）。
pub(crate) struct Digits {
    pub font_id: FontId,
    pub glyphs: [Option<GlyphId>; 10],
    pub advance: f32,
    pub ascent: f32,
    pub descent: f32,
}

impl Shaped {
    fn cache_cost(&self, entry: &LineEntry) -> usize {
        self.layout
            .runs
            .iter()
            .map(|run| run.glyphs.len())
            .sum::<usize>()
            * 40
            + self.glyphs.len() * 8
            + entry.display.text.len()
            + 96
    }
}

/// 字体状态；`generation` 进入整形缓存键，字体/字号/缩放/DPI 变化时递增并清空缓存。
pub(crate) struct FontState {
    pub fonts: [Font; 4],
    pub size: Pixels,
    pub line_height: f32,
    pub cell_width: f32,
    pub letter_spacing: f32,
    pub generation: u64,
    pub digits: Option<Rc<Digits>>,
    pub scale_factor: f32,
}

/// 上一帧的布局（事件处理用）。
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameLayout {
    pub bounds: Bounds<Pixels>,
    pub gutter: Bounds<Pixels>,
    pub text: Bounds<Pixels>,
    pub vbar: Option<Bounds<Pixels>>,
    pub hbar: Option<Bounds<Pixels>>,
    pub vthumb: Option<Bounds<Pixels>>,
    pub hthumb: Option<Bounds<Pixels>>,
    pub metrics: Option<Metrics>,
    /// 行号栏里折叠控件所在的 x 范围（相对行号栏左边，像素）；没有控件时为空区间。
    pub fold_column: Range<f32>,
    /// #55：粘性区（行号栏 + 文本区的顶部覆盖区域）；没有粘性行时为 `None`。
    pub sticky: Option<Bounds<Pixels>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Drag {
    Text {
        granularity: Granularity,
        origin: (Position, Position),
    },
    /// #52：只延展本次按下追加的选区。
    AddedText {
        origin: Position,
        index: usize,
    },
    /// #52：`Shift+Alt+拖动`的列选择。
    Column {
        origin: Position,
    },
    VThumb {
        grab: f64,
    },
    HThumb {
        grab: f64,
    },
    MinimapThumb {
        grab: f64,
    },
}

struct Animation {
    from: f64,
    to: f64,
    start: Instant,
}

/// #58：软换行状态。映射本身在 [`VisualMap`] 里（折叠 + 换行合在一处），这里只放视图侧的
/// 代次、分帧队列与会话开关。
pub(crate) struct WrapState {
    /// 权威映射：缓冲行 ↔ 视觉行。
    pub map: VisualMap,
    /// 当前的换行列上限（0 表示没开）。
    pub columns: u32,
    /// 当前的换行宽度（像素，`advanced` 用）。
    pub width: f64,
    /// 固定换行列下，已经整形并显示过的最长视觉行宽度。
    pub content_width: f64,
    /// 换行缓存代次：视口宽度 / 字体 / 字号 / DPI / 换行设置任一变化就 +1。
    pub generation: u64,
    /// 生效中的换行参数（列上限 + 设置 + 字体代次）；与新值不同就整体重算。
    applied: Option<(u32, WrapOptions, u64)>,
    /// `editor.action.toggleWordWrap` 的会话覆盖（**不写回设置**）。
    pub session: Option<bool>,
    /// 还没重算的行（分帧消化）。
    pub pending: WrapPending,
    /// 视觉行数变了的行；超过上限就退化为“全部变了”（`None`）。
    changed: Option<Vec<u64>>,
    /// 映射改过、还没 `commit`。
    dirty: bool,
    /// 上一次整体重算的开始时间与行数（诊断 / 基准用）。
    pass: Option<(Instant, u64)>,
    /// 上一次整体重算的耗时与行数。
    pub last_pass: Option<(Duration, u64)>,
    /// 上一帧画出来的视觉行：(缓冲行, 段号)。续行（段号 > 0）的行号栏留空。
    pub rows: Vec<(u64, u32)>,
    /// 重算期间把视口钉在这条缓冲行上：(缓冲行, 行内像素偏移, 我们设过的 `scroll.top`)。
    /// 用户自己滚动（`top` 与记录的不同）就放弃。
    anchor: Option<(u64, f64, f64)>,
}

/// `changed` 里最多记多少行，超过就只说“全部变了”。
const WRAP_CHANGED_MAX: usize = 4096;

/// 分帧重算换行点时，两次查表之间处理多少行（时间预算在外层判断）。
const WRAP_SLICE_LINES: u64 = 512;

/// 光标移动用的分段快照（见 [`CodeView::wrap_segments`]）。
pub(crate) struct WrapSegments {
    first: u64,
    lines: Vec<Rc<LineWrap>>,
}

impl WrapSegments {
    fn get(&self, line: u64) -> Option<&LineWrap> {
        self.lines
            .get(line.checked_sub(self.first)? as usize)
            .map(|w| &**w)
    }
}

impl super::selection::LineSegments for WrapSegments {
    fn breaks(&self, line: u64) -> Vec<u32> {
        self.get(line).map_or(Vec::new(), |w| w.breaks().to_vec())
    }
    fn indent_columns(&self, line: u64) -> u32 {
        self.get(line).map_or(0, |w| w.indent_columns(1))
    }
}

impl Default for WrapState {
    fn default() -> Self {
        Self {
            map: VisualMap::default(),
            columns: 0,
            width: 0.0,
            content_width: 0.0,
            generation: 1,
            applied: None,
            session: None,
            pending: WrapPending::default(),
            changed: Some(Vec::new()),
            dirty: false,
            pass: None,
            last_pass: None,
            rows: Vec::new(),
            anchor: None,
        }
    }
}

impl WrapState {
    fn note_changed(&mut self, line: u64) {
        match &mut self.changed {
            Some(v) if v.len() < WRAP_CHANGED_MAX => v.push(line),
            Some(_) => self.changed = None,
            None => {}
        }
        self.dirty = true;
    }
}

/// 代码视图。只读：选区、复制、滚动、缩放；编辑交互由 R46 在此基础上扩展。
pub struct CodeView {
    pub(crate) focus: FocusHandle,
    pub(super) blame: super::blame::LineBlame,
    pub(super) git_diff: super::git_diff::State,
    pub(crate) review: super::review_overlay::ReviewOverlay,
    pub(crate) text: Option<Arc<dyn TextSource>>,
    pub(crate) services: CodeViewServices,
    pub(crate) language: Option<Arc<str>>,
    pub(crate) options: EditorOptions,
    pub(crate) smart_selection: Option<super::smart_selection::SmartSelection>,
    pub(crate) selection_syntax: Option<(
        rove_base::DocumentId,
        Arc<dyn rove_syntax::highlight::DocumentHighlighter>,
    )>,
    pub(crate) suppress_line_numbers: bool,
    pub(crate) palette: Palette,
    pub(crate) minimap: super::minimap_view::MinimapView,
    pub(crate) zoom: i32,
    pub(crate) scroll: ScrollPosition,
    animation: Option<Animation>,
    /// 嵌入区域（按屏幕行，滚动计算用）；由 `doc_zones` 经折叠映射得到。
    pub(crate) zones: ViewZones,
    /// 嵌入区域（按文档行，对外接口的数据）。
    pub(crate) doc_zones: ViewZones,
    reference_lenses: Arc<[ReferenceLens]>,
    pub(crate) folding: Folding,
    fold_task: u64,
    /// #55：粘性滚动的状态（缓存的作用域链、焦点与悬停）。
    pub(crate) sticky: StickyScroll,
    /// #55：缩进模型用的纯缩进区间（与折叠区间一起在后台算出）。
    pub(crate) sticky_indent: Vec<FoldRange>,
    /// #55：上一帧粘性区的高度（像素）；滚动定位按它避开粘性区。
    pub(crate) sticky_height: f32,
    /// #26 的符号树（大纲模型；宿主通过 [`CodeView::set_symbols`] 给出）。
    pub(crate) symbols: Option<Arc<rove_syntax::symbols::DocumentSymbols>>,
    pub(crate) syntax: Rc<RefCell<SyntaxLayer>>,
    syntax_layer: LayerId,
    /// #59：C# 语义着色与不生效预处理区域置灰。
    pub(crate) semantic: Rc<RefCell<SemanticLayer>>,
    semantic_layer: LayerId,
    last_syntax_invalidation: Option<Option<Vec<Range<u64>>>>,
    brackets: Rc<RefCell<(Option<BracketMatch>, TextStyle)>>,
    bracket_layer: LayerId,
    /// #57：括号对树（着色与活动括号对共用）。
    pub(crate) bracket_pairs: Rc<RefCell<BracketPairs>>,
    bracket_color_layer: LayerId,
    pub(crate) occurrences: Rc<RefCell<Occurrences>>,
    occurrence_layer: LayerId,
    occurrence_epoch: Rc<Cell<u64>>,
    pub(crate) level: SizeClass,
    /// 当前滚动坐标所基于的映射（折叠变化时据此保持视口首行稳定）。
    applied_map: FoldMap,
    /// #58：软换行。
    pub(crate) wrap: WrapState,
    pub(crate) read_only: Arc<[ReadOnlyReason]>,
    pub(crate) hover_gutter: bool,
    pub(crate) cursor: Cursor,
    pub(crate) drag: Option<Drag>,
    pub(crate) auto_scroll: Option<auto_scroll::AutoScroll>,
    pub(crate) decorations: DecorationStore,
    pub(crate) lines: Lru<u64, Rc<LineEntry>>,
    pub(super) links: super::links::LinkCache,
    pub(crate) shapes: Lru<ShapeKey, Rc<Shaped>>,
    pub(crate) font: FontState,
    pub(crate) layout: FrameLayout,
    pub(crate) render_limit_override: Option<Option<usize>>,
    /// #22：行索引未建完时滚动条使用的总行数估计（未索引部分按平均行长外推）。
    scroll_line_estimate: Option<u64>,
    pub(crate) content_width: f64,
    /// 已测量标记的最右边界，换行时使用最后视觉段的坐标。
    pub(crate) overlay_width: f64,
    pub(crate) visible: Range<u64>,
    last_top: f64,
    pub(crate) direction: i8,
    prepare_scheduled: bool,
    /// #132：视口刚跳到新位置，下一次布局要在绘制前同步准备目标区域（一次性）。
    pub(crate) prepare_on_layout: bool,
    pub(crate) pending_reveal: Option<PendingReveal>,
    // Keep an explicit location visible when a later layout gains sticky rows.
    sticky_reveal: Option<(Position, f32)>,
    presented_reveal: Option<PresentedReveal>,
    pub(crate) selection_line_to_prepare: Option<(Version, Line)>,
    pub(crate) last_viewport: Option<Viewport>,
    pub(crate) caret_visible: bool,
    blink_epoch: Rc<Cell<u64>>,
    blinking: bool,
    pub(crate) focused: bool,
    pub(crate) hover_vthumb: bool,
    pub(crate) hover_hthumb: bool,
    pub(crate) frame_started: Option<Instant>,
    pub(crate) last_frame: FrameStats,
    pub(crate) recording: Option<Vec<FrameStats>>,
    pub(crate) slice_budget: Duration,
    pub(crate) glyphs_painted: Cell<u32>,
    /// 第一行之上的额外空间（像素）：#21 的 `editor.find.addExtraSpaceOnTop`。
    pub(crate) top_inset: f32,
    /// #40：语义同名高亮接管时为 `Some(有没有高亮)`，文本单词高亮停用；`None` 为文本模式。
    semantic_words: Option<bool>,
    /// #40：上一次在文本区上的指针位置（窗口坐标），修饰键变化时据此重发 `PointerMoved`。
    pointer: Option<Point<Pixels>>,
    link_pointer_modifier: bool,
    /// #40：指针下是可跳转的链接（`Ctrl+悬停`），文本区显示手形光标。
    pub(crate) link_cursor: bool,
    /// #47：编辑入口（宿主借出会话）；`None` 时视图只读阅读。
    pub(crate) edit_host: Option<Rc<dyn super::edit::EditHost>>,
    /// #47：输入法组合串（不在缓冲区里）。
    pub(crate) composition: Option<super::edit::Composition>,
    pub(crate) paste_format: Option<rove_base::Cancellation>,
    /// #47：组合行的显示条目缓存（按组合串内容）。
    pub(crate) composition_entry: Option<(super::edit::Composition, Rc<LineEntry>)>,
    /// #47：改写模式。
    pub(crate) overtype: bool,
    /// #47：选择定位点。
    pub(crate) selection_anchor: Option<Position>,
    /// #47：上一帧插入符的窗口坐标；变化时让输入法候选框重新定位。
    pub(crate) last_caret: Option<Bounds<Pixels>>,
    /// #30：窗口几何变化（跨显示器拖动、系统缩放改变）的订阅，首帧登记。
    bounds_observer: Option<gpui::Subscription>,
    /// #52：次光标（主选区仍然是 `cursor`）。
    pub(crate) secondary: Vec<Cursor>,
    /// #52：列选择状态（`Shift+Alt+拖动`与 `cursorColumnSelect*`）。
    pub(crate) column_select: Option<super::multicursor::ColumnSelect>,
    /// #52：`Ctrl+D` 会话（在找什么、是否整词）。
    pub(crate) match_session: Option<super::multicursor::MatchSession>,
    /// #52：查找条可见时它的当前选项（`Ctrl+D` 是否区分大小写取这里）。
    pub(crate) find_match_options: Option<crate::find::engine::FindOptions>,
    /// #53：编辑器自己补上的闭合符（只有它们参与 overtype 与成对删除）。
    pub(crate) auto_closed: super::autoedit::autoclose::AutoClosedTracker,
    /// #53：`editor.trimAutoWhitespace` 记下的“只剩自动缩进空白”的行，光标离开时清掉。
    pub(crate) auto_whitespace_line: Option<u64>,
}

impl Focusable for CodeView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement, ParentElement, Styled};
        // 焦点在同一帧内先获得又清空时，GPUI 没有上一帧焦点路径可供 on_blur 比对。
        if self.auto_scroll.is_some() && !self.focus.is_focused(window) {
            self.auto_scroll = None;
        }
        let mut context = gpui::KeyContext::default();
        context.add(super::commands::KEY_CONTEXT);
        if self.auto_scroll.is_some() {
            context.add(auto_scroll::CONTEXT);
        }
        for key in super::commands::FOCUS_CONTEXT_KEYS {
            context.add(*key);
        }
        if !self.cursor.selection.is_empty() {
            context.add("editorHasSelection");
        }
        // #52：次光标存在时 `escape` / `shift+escape` 才解析成 `removeSecondaryCursors`。
        if self.has_multiple_selections() {
            context.add(super::multicursor::HAS_MULTIPLE_SELECTIONS_KEY);
        }
        // #52：`editor.columnSelection` 为真时 `shift+方向键` 直接进入列选择。
        if self.options.column_selection {
            context.add(super::multicursor::COLUMN_SELECTION_KEY);
        }
        if self.is_read_only() {
            context.add(super::commands::READONLY_CONTEXT_KEY);
        }
        if self.folding_enabled() {
            context.add(super::commands::FOLDING_CONTEXT_KEY);
        }
        if self.has_word_highlights() {
            context.add(super::commands::WORD_HIGHLIGHTS_CONTEXT_KEY);
        }
        if self.selection_anchor.is_some() {
            context.add(super::commands::SELECTION_ANCHOR_CONTEXT_KEY);
        }
        // #55：焦点在粘性区（`↑` / `↓` / `Enter` / `Esc` 改走粘性滚动的命令）。
        if self.sticky_focused() {
            context.add(super::commands::STICKY_SCROLL_FOCUSED_CONTEXT_KEY);
        }
        let el = gpui::div()
            .key_context(context)
            .track_focus(&self.focus)
            .size_full()
            // #40：按下 / 松开 Ctrl 时在指针处重新判定 `Ctrl+悬停`（不动鼠标也出现 / 收起下划线）。
            .on_modifiers_changed(cx.listener(|v, e: &gpui::ModifiersChangedEvent, _, cx| {
                // #52：#40 的跳转修饰键取 `editor.multiCursorModifier`（与加光标互换）。
                let link = v
                    .multi_cursor_modifier()
                    .goes_to_definition(e.modifiers.control, e.modifiers.alt);
                v.modifiers_changed(link, cx)
            }))
            // #47：可打印字符经输入法接口（`EntityInputHandler`）到达；回车没有键位，在这里换行。
            // 只读时回车同样在光标处提示原因。
            .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, window, cx| {
                let m = &e.keystroke.modifiers;
                if e.keystroke.key == "escape" && v.auto_scroll.is_some() {
                    v.stop_auto_scroll(cx);
                    cx.stop_propagation();
                    return;
                }
                if e.keystroke.key == "enter" && !m.control && !m.alt && !m.platform {
                    if v.is_read_only() {
                        v.edit_blocked(cx);
                    } else {
                        v.enter(Some(window), cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .child(super::element::CodeElement { view: cx.entity() });
        super::commands::on_actions(el, cx)
    }
}

fn content_hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn make_fonts(o: &EditorOptions) -> [Font; 4] {
    let features = match &o.ligatures {
        Ligatures::Off => FontFeatures(Arc::new(vec![("liga".into(), 0), ("calt".into(), 0)])),
        Ligatures::On => FontFeatures(Arc::new(vec![("liga".into(), 1), ("calt".into(), 1)])),
        Ligatures::Features(f) => FontFeatures(Arc::new(f.clone())),
    };
    let fallbacks =
        (!o.font_fallbacks.is_empty()).then(|| FontFallbacks::from_fonts(o.font_fallbacks.clone()));
    let base = Font {
        family: o.font_family.to_string().into(),
        features,
        fallbacks,
        weight: FontWeight(o.font_weight),
        style: FontStyle::Normal,
    };
    let bold = Font {
        weight: FontWeight::BOLD,
        ..base.clone()
    };
    let italic = Font {
        style: FontStyle::Italic,
        ..base.clone()
    };
    let bold_italic = Font {
        style: FontStyle::Italic,
        ..bold.clone()
    };
    [base, bold, italic, bold_italic]
}

impl CodeView {
    pub fn new(services: CodeViewServices, cx: &mut Context<Self>) -> Self {
        let options = EditorOptions::read(&*services.settings, None);
        let palette = Palette::resolve(&*services.theme, services.theme_kind);
        let font = FontState {
            fonts: make_fonts(&options),
            size: px(options.zoomed_font_size(0) as f32),
            line_height: options.zoomed_line_height(0) as f32,
            cell_width: options.zoomed_font_size(0) as f32 * 0.55,
            letter_spacing: options.letter_spacing as f32,
            generation: 1,
            digits: None,
            scale_factor: 0.0,
        };
        let focus = cx.focus_handle();
        let mut decorations = DecorationStore::default();
        let syntax = Rc::new(RefCell::new(SyntaxLayer::new(services.theme.clone())));
        let syntax_layer = decorations
            .add(
                "rove.syntax",
                priority::SYNTAX,
                Rc::new(SyntaxProvider(syntax.clone())),
            )
            .expect("built-in layer");
        let semantic = Rc::new(RefCell::new(SemanticLayer::default()));
        let semantic_layer = decorations
            .add(
                "rove.semantic",
                priority::SEMANTIC,
                Rc::new(SemanticProvider(semantic.clone())),
            )
            .expect("built-in layer");
        let occurrences = Rc::new(RefCell::new(Occurrences::default()));
        let occurrence_layer = decorations
            .add(
                "rove.occurrences",
                priority::WORD_HIGHLIGHT,
                Rc::new(OccurrenceProvider(occurrences.clone())),
            )
            .expect("built-in layer");
        let brackets: Rc<RefCell<(Option<BracketMatch>, TextStyle)>> = Rc::default();
        let state = brackets.clone();
        let bracket_layer = decorations
            .add(
                "rove.bracketMatch",
                priority::BRACKET_MATCH,
                Rc::new(move |line: u64, _: &str, out: &mut LineDecorations| {
                    let (m, style) = &*state.borrow();
                    if let Some(m) = m {
                        for (l, r) in [&m.open, &m.close] {
                            if *l == line {
                                out.inline.push(InlineDecoration {
                                    range: r.clone(),
                                    style: *style,
                                });
                            }
                        }
                    }
                }),
            )
            .expect("built-in layer");
        // #57：括号对着色。优先级高于 token 与语义 token 的前景色，低于括号匹配的高亮框。
        let bracket_pairs: Rc<RefCell<BracketPairs>> = Rc::default();
        let state = bracket_pairs.clone();
        let bracket_color_layer = decorations
            .add(
                "rove.bracketPairColorization",
                priority::BRACKET_PAIR,
                Rc::new(move |line: u64, _: &str, out: &mut LineDecorations| {
                    state.borrow().colorize(line, &mut out.inline);
                }),
            )
            .expect("built-in layer");
        cx.on_release(|view, cx| view.minimap.clear(cx)).detach();
        let mut view = Self {
            focus,
            text: None,
            services,
            language: None,
            options,
            smart_selection: None,
            selection_syntax: None,
            suppress_line_numbers: false,
            palette,
            minimap: Default::default(),
            zoom: 0,
            scroll: ScrollPosition::default(),
            animation: None,
            zones: ViewZones::default(),
            doc_zones: ViewZones::default(),
            reference_lenses: Arc::from([]),
            folding: Folding::default(),
            fold_task: 0,
            sticky: StickyScroll::default(),
            sticky_indent: Vec::new(),
            sticky_height: 0.0,
            symbols: None,
            syntax,
            syntax_layer,
            semantic,
            semantic_layer,
            last_syntax_invalidation: None,
            brackets,
            bracket_layer,
            bracket_pairs,
            bracket_color_layer,
            occurrences,
            occurrence_layer,
            occurrence_epoch: Rc::new(Cell::new(0)),
            level: SizeClass::Normal,
            applied_map: FoldMap::default(),
            wrap: WrapState::default(),
            read_only: Arc::from([]),
            hover_gutter: false,
            blame: super::blame::LineBlame::default(),
            git_diff: super::git_diff::State::default(),
            review: super::review_overlay::ReviewOverlay::default(),
            cursor: Cursor::default(),
            drag: None,
            auto_scroll: None,
            decorations,
            lines: Lru::new(DEFAULT_LINE_CACHE_BYTES),
            links: super::links::LinkCache::default(),
            shapes: Lru::new(DEFAULT_SHAPE_CACHE_BYTES),
            font,
            layout: FrameLayout::default(),
            render_limit_override: None,
            scroll_line_estimate: None,
            content_width: 0.0,
            overlay_width: 0.0,
            visible: 0..0,
            last_top: 0.0,
            direction: 1,
            prepare_scheduled: false,
            prepare_on_layout: false,
            pending_reveal: None,
            sticky_reveal: None,
            presented_reveal: None,
            selection_line_to_prepare: None,
            last_viewport: None,
            caret_visible: true,
            blink_epoch: Rc::new(Cell::new(0)),
            blinking: false,
            focused: false,
            hover_vthumb: false,
            hover_hthumb: false,
            frame_started: None,
            last_frame: FrameStats::default(),
            recording: None,
            slice_budget: PREPARE_SLICE,
            glyphs_painted: Cell::new(0),
            top_inset: 0.0,
            semantic_words: None,
            pointer: None,
            link_pointer_modifier: false,
            link_cursor: false,
            edit_host: None,
            composition: None,
            paste_format: None,
            composition_entry: None,
            overtype: false,
            selection_anchor: None,
            last_caret: None,
            bounds_observer: None,
            secondary: Vec::new(),
            column_select: None,
            match_session: None,
            find_match_options: None,
            auto_closed: super::autoedit::autoclose::AutoClosedTracker::default(),
            auto_whitespace_line: None,
        };
        view.apply_feature_options();
        view
    }

    // ------------------------------------------------------------------ 文本源

    /// 设置或更换文本源。`keep_view_state` 为真时（同一文档的新快照）保留滚动与选区并钳制到新范围；
    /// 否则回到文首。整形缓存按内容键控，跨文档复用；行缓存与装饰缓存清空。
    pub fn set_text(
        &mut self,
        text: Option<Arc<dyn TextSource>>,
        keep_view_state: bool,
        cx: &mut Context<Self>,
    ) {
        self.replace_text(text, keep_view_state, false, cx);
    }

    /// Publish verified tail growth while the workbench is preparing this frame.
    /// Preserve unaffected rows and let that frame draw the new snapshot.
    pub(crate) fn set_appended_text(&mut self, text: Arc<dyn TextSource>, cx: &mut Context<Self>) {
        self.replace_text(Some(text), true, true, cx);
    }

    fn replace_text(
        &mut self,
        text: Option<Arc<dyn TextSource>>,
        keep_view_state: bool,
        appended: bool,
        cx: &mut Context<Self>,
    ) {
        if !keep_view_state {
            self.stop_auto_scroll(cx);
        }
        self.sticky_reveal = None;
        let old_lines = self.doc_line_count();
        let changed = self.text.as_ref().map(|text| text.version())
            != text.as_ref().map(|text| text.version());
        let discard_semantics = changed && !self.semantic.borrow().is_empty();
        if discard_semantics {
            self.semantic.borrow_mut().discard();
        }
        if let Some(last) = self
            .pending_reveal
            .take()
            .and_then(|reveal| reveal.last_animated_viewport)
        {
            self.apply_scroll_target(last, false);
        }
        self.smart_selection = None;
        if !keep_view_state {
            self.selection_syntax = None;
        }
        self.text = text;
        self.minimap.clear(cx);
        self.clear_minimap_document_marks();
        self.update_git_diff_text(cx);
        if !keep_view_state {
            self.clear_review_document();
        } else if self.review.has_heat() {
            self.sync_review_minimap_markers(cx);
        }
        self.links.reset();
        if appended {
            // The previous final line, and its trailing CR/empty/partial neighbor,
            // can be completed by the newly appended bytes.
            for line in old_lines.saturating_sub(2)..old_lines {
                self.lines.remove(&line);
            }
        } else {
            self.lines.clear();
            self.content_width = 0.0;
            self.overlay_width = 0.0;
            self.wrap.content_width = 0.0;
        }
        // #52：文本换了，`Ctrl+D` 会话与列选择状态都作废。
        self.match_session = None;
        self.column_select = None;
        // #55：符号树与区间都属于旧版本，粘性行等新结果到达前先按旧数据画，不清空。
        self.sticky.invalidate();
        if keep_view_state {
            // 同一文档的新快照：装饰重算前沿用旧结果，折叠保留（区间在后台按新文本重算）。
            if discard_semantics {
                // A full replacement has no mapping for the old decorations.
                self.decorations.reset();
            } else {
                self.decorations.mark_all_stale();
            }
            let s = self.clamp_selection(self.cursor.selection);
            self.cursor.set(s);
            let secondary: Vec<Selection> = self
                .secondary
                .iter()
                .map(|c| self.clamp_selection(c.selection))
                .collect();
            self.secondary = secondary.into_iter().map(Cursor::new).collect();
        } else {
            self.decorations.reset();
            self.scroll = ScrollPosition::default();
            self.animation = None;
            self.cursor.set(Selection::default());
            self.secondary.clear();
            self.doc_zones = ViewZones::default();
            self.syntax.borrow_mut().current = None;
            self.folding.clear();
            self.sticky.clear();
            self.sticky_indent.clear();
            self.symbols = None;
            // 换文档：`alt+z` 的会话覆盖跟着这个视图的文档走，重置回设置。
            self.wrap.session = None;
        }
        self.reference_lenses = Arc::from([]);
        // #57：换文本就重置活动括号树。切回同一快照时可复用其完整解析结果。
        self.bracket_pairs.borrow_mut().reset();
        // #58：换了文本就得重算全部换行点（分帧进行）。
        self.wrap.applied = None;
        self.wrap.map.disable_wrap();
        self.sync_fold_map();
        self.recompute_folds(cx);
        self.update_highlights(cx);
        cx.emit(CodeViewEvent::TextChanged);
        if !appended {
            cx.notify();
        }
    }

    pub(crate) fn blame_path_matches(
        &self,
        root: &std::path::Path,
        resource: Option<&rove_base::Resource>,
    ) -> bool {
        let path = self.blame.path.as_deref();
        match resource {
            Some(rove_base::Resource::Workspace(relative)) => {
                path.and_then(|path| path.strip_prefix(root).ok())
                    == Some(std::path::Path::new(relative.as_str()))
            }
            Some(rove_base::Resource::File(file)) => path == Some(file.as_path()),
            _ => path.is_none(),
        }
    }

    pub(crate) fn set_blame_path(&mut self, path: Option<std::path::PathBuf>) {
        self.blame.path = path;
        self.blame.reset();
    }

    #[cfg(test)]
    pub(crate) fn blame_label(&self) -> Option<&gpui::SharedString> {
        Some(
            &self
                .blame
                .commit(self.text.as_ref()?, self.selection().active.line.0)?
                .label,
        )
    }

    pub fn text(&self) -> Option<&Arc<dyn TextSource>> {
        self.text.as_ref()
    }

    /// 文本快照版本（无文本时为 0）。
    pub fn version(&self) -> Version {
        self.text.as_ref().map_or(Version(0), |t| t.version())
    }

    /// 语言 ID（语言级设置覆盖，如 `"[csharp]"`）；变化时重读设置。
    pub fn set_language(&mut self, language: Option<Arc<str>>, cx: &mut Context<Self>) {
        if self.language != language {
            self.language = language;
            self.smart_selection = None;
            self.links.reset();
            self.reload_options(cx);
            self.recompute_folds(cx);
            self.update_highlights(cx);
        }
    }

    /// 文档行数（已知部分，至少 1）。
    pub(crate) fn doc_line_count(&self) -> u64 {
        self.text.as_ref().map_or(1, |t| t.lines().known.max(1))
    }

    /// 视觉行数（折叠隐藏的行不算；软换行开启时续行各算一行）。
    pub(crate) fn line_count(&self) -> u64 {
        self.wrap.map.visual_count().max(1)
    }

    /// 文档行 → 它的首条视觉行（隐藏行映射到折叠首行）。
    pub(crate) fn view_line(&self, doc: u64) -> u64 {
        self.wrap.map.first_visual(doc)
    }

    /// 视觉行 → 文档行。
    pub(crate) fn doc_line(&self, view: u64) -> u64 {
        self.wrap.map.doc_line(view)
    }

    // ------------------------------------------------------------------ 软换行（#58）

    /// 缓冲行 ↔ 视觉行的权威映射（折叠 + 软换行合在一处）。缩略图（#56）、粘性滚动（#55）、
    /// 速览（#41）与参考线（#57）都用它换算，不要另算一套。
    pub fn visual_map(&self) -> &VisualMap {
        &self.wrap.map
    }

    /// 某个位置落在第几条视觉行（文档坐标，含折叠与换行）。
    pub fn visual_line_of(&mut self, p: Position) -> u64 {
        let first = self.view_line(p.line.0);
        if self.wrap.columns == 0 {
            return first;
        }
        let Some((entry, _)) = self.line_geometry(p.line.0) else {
            return first;
        };
        let seg = self.segment_of(p.line.0, &entry, p.column.0 as u32);
        first + seg.min(self.wrap.map.span(p.line.0).saturating_sub(1)) as u64
    }

    /// 生效中的软换行模式：超大文件强制关闭（`UX_SPEC` §3.1），其次是 `alt+z` 的会话覆盖，
    /// 最后才是 `editor.wordWrap`。
    pub fn word_wrap(&self) -> WordWrap {
        if self.effective_level() == SizeClass::Huge {
            return WordWrap::Off;
        }
        match self.wrap.session {
            Some(true) => WordWrap::On,
            Some(false) => WordWrap::Off,
            None => self.options.wrap.mode,
        }
    }

    pub fn word_wrap_enabled(&self) -> bool {
        self.word_wrap() != WordWrap::Off
    }

    /// `editor.action.toggleWordWrap` 的会话覆盖；`None` 表示跟随设置。
    pub fn word_wrap_override(&self) -> Option<bool> {
        self.wrap.session
    }

    /// 生效中的换行设置（模式已按 [`word_wrap`](Self::word_wrap) 调整）。
    pub(crate) fn wrap_options(&self) -> WrapOptions {
        WrapOptions {
            mode: self.word_wrap(),
            ..self.options.wrap.clone()
        }
    }

    /// `editor.action.toggleWordWrap`：只切换当前编辑器会话，**不写回 `settings.json`**
    /// （照搬 VS Code；与“切换主题要写回”正好相反）。切换后视口停在同一条缓冲行上。
    pub fn toggle_word_wrap(&mut self, cx: &mut Context<Self>) {
        if self.effective_level() == SizeClass::Huge {
            return;
        }
        let on = !self.word_wrap_enabled();
        // 与设置本身一致时清掉覆盖，这样之后改设置还能生效。
        self.wrap.session = (on != (self.options.wrap.mode != WordWrap::Off)).then_some(on);
        self.overlay_width = 0.0;
        self.wrap.applied = None;
        // `sync_wrap` 自己会记下锚点，重算期间视口一直停在同一条缓冲行上。
        self.sync_wrap(self.wrap_width_hint());
        cx.notify();
    }

    /// 固定换行列超出文本区时，该列内的内容仍需要水平滚动。
    pub(crate) fn horizontal_scroll_allowed(&self, viewport_width: f64) -> bool {
        match self.word_wrap() {
            WordWrap::Off => true,
            WordWrap::Column => {
                let cell = (self.font.cell_width as f64).max(1.0);
                let column_width = self.options.wrap.column.max(1) as f64 * cell;
                column_width
                    .max(self.wrap.content_width)
                    .max(self.overlay_width)
                    > viewport_width
            }
            WordWrap::On | WordWrap::Bounded => self.overlay_width > viewport_width,
        }
    }

    pub(crate) fn horizontal_content_width(&self) -> f64 {
        let width = if self.word_wrap_enabled() {
            self.wrap.content_width
        } else {
            self.content_width
        };
        width.max(self.overlay_width)
    }

    /// 上一帧的文本区宽度（切换换行时还没有新布局，先用它）。
    fn wrap_width_hint(&self) -> f64 {
        self.layout
            .metrics
            .as_ref()
            .map_or(0.0, |m| m.viewport_width)
    }

    /// 视口顶边当前对着哪条缓冲行、偏多少像素（换行重排前后据此把视口钉在同一行上）。
    fn anchor_line(&self) -> Option<(u64, f64)> {
        let m = self.metrics()?;
        let (first, y) = self.scroll.first_visible(&m, &self.zones);
        Some((self.doc_line(first), y))
    }

    fn restore_anchor(&mut self, anchor: Option<(u64, f64)>) {
        let Some((doc, y)) = anchor else { return };
        let Some(mut m) = self.metrics() else { return };
        m.line_count = self.line_count();
        let top = m.line_top(self.view_line(doc), &self.zones) - y / m.line_height;
        self.animation = None;
        self.scroll = ScrollPosition {
            top,
            x: if self.horizontal_scroll_allowed(m.viewport_width) {
                self.scroll.x
            } else {
                0.0
            },
        }
        .clamped(&m, &self.zones);
    }

    /// 布局时调用：按文本区宽度与当前设置确定换行参数，必要时把全部行排进重算队列。
    /// **宽度变化时保留旧的视觉行数**，这一帧照旧绘制，新的换行点分帧算出来
    /// （见 [`wrap_slice`](Self::wrap_slice)）。
    pub(crate) fn sync_wrap(&mut self, text_width: f64) {
        let doc_lines = self.doc_line_count();
        self.wrap.map.set_doc_lines(doc_lines);
        let o = self.wrap_options();
        let cell = (self.font.cell_width as f64).max(1.0);
        match o.columns(text_width, cell) {
            None => {
                if self.wrap.map.is_wrapping() {
                    // 关掉软换行：视口回到原来那条缓冲行上。
                    let anchor = self.anchor_line();
                    self.wrap.map.disable_wrap();
                    self.wrap.pending.clear();
                    self.wrap.generation += 1;
                    self.wrap.changed = None;
                    self.wrap.anchor = None;
                    self.restore_anchor(anchor);
                }
                self.wrap.applied = None;
                self.wrap.columns = 0;
                self.wrap.width = 0.0;
            }
            Some(columns) => {
                let key = (columns, o, self.font.generation);
                if self.wrap.applied.as_ref() != Some(&key) {
                    // 旧映射下视口对着哪条缓冲行：重算期间一直钉在它上面。
                    let anchor = self.anchor_line();
                    self.wrap.applied = Some(key);
                    self.wrap.generation += 1;
                    self.wrap.columns = columns;
                    self.wrap.width = columns as f64 * cell;
                    self.wrap.content_width = 0.0;
                    self.wrap.map.enable_wrap(doc_lines);
                    self.wrap.pending.clear();
                    self.wrap.pending.mark(0..doc_lines);
                    self.wrap.pass = Some((Instant::now(), doc_lines));
                    self.wrap.changed = None;
                    if !self.horizontal_scroll_allowed(text_width) {
                        self.scroll.x = 0.0;
                    }
                    self.restore_anchor(anchor);
                    self.wrap.anchor = anchor.map(|(d, y)| (d, y, self.scroll.top));
                }
            }
        }
    }

    /// 分帧重算过程中每算完一片就把视口重新钉回原来那条缓冲行（上方的行越算越多，
    /// 视觉行号会一直变）。用户自己滚过就不再干预。
    fn reanchor(&mut self) {
        let Some((doc, y, top)) = self.wrap.anchor else {
            return;
        };
        if (self.scroll.top - top).abs() > 1e-9 {
            self.wrap.anchor = None;
            return;
        }
        self.restore_anchor(Some((doc, y)));
        self.wrap.anchor = (!self.wrap.pending.is_empty()).then_some((doc, y, self.scroll.top));
    }

    /// 换行点缓存的键：换行代次 + 这一行有没有正式整形结果（`advanced` 按真实字形宽度切分，
    /// 整形结果到达后要重算）。
    fn wrap_key(&self, shaped: bool) -> u64 {
        let advanced = self.options.wrap.strategy == WrappingStrategy::Advanced;
        self.wrap.generation * 2 + u64::from(shaped && advanced)
    }

    /// 某缓冲行的换行点（续行起点，源行 UTF-8 字节列）。软换行关闭时为空。
    pub fn line_breaks(&mut self, line: u64) -> Vec<u32> {
        self.line_wrap(line).breaks().to_vec()
    }

    /// 某缓冲行的换行点；行还没读进来时按“不换行”处理（文本到位后自然重算）。
    pub(crate) fn line_wrap(&mut self, line: u64) -> Rc<LineWrap> {
        if self.wrap.columns == 0 {
            return Rc::new(LineWrap::default());
        }
        match self.lines.peek(&line).cloned() {
            Some(entry) => self.wrap_of(line, &entry),
            None => Rc::new(LineWrap::default()),
        }
    }

    pub(super) fn cached_minimap_wrap(&self, line: u64) -> Option<LineWrap> {
        if self.wrap.columns == 0 {
            return None;
        }
        let entry = self.lines.peek(&line)?;
        let shaped = self.shapes.peek(&self.shape_key(entry)).is_some();
        let saved = entry.wrap.borrow();
        saved
            .as_ref()
            .filter(|(key, _)| *key == self.wrap_key(shaped))
            .map(|(_, wrap)| wrap.as_ref().clone())
    }

    /// 算（或取缓存的）某行换行点，并把视觉行数写回映射。
    pub(crate) fn wrap_of(&mut self, line: u64, entry: &Rc<LineEntry>) -> Rc<LineWrap> {
        if self.wrap.columns == 0 {
            return Rc::new(LineWrap::default());
        }
        let shaped = self
            .presented_reveal_row(line)
            .filter(|(presented, _)| Rc::ptr_eq(presented, entry))
            .map(|(_, shaped)| shaped)
            .or_else(|| self.shapes.peek(&self.shape_key(entry)).cloned());
        self.wrap_of_shaped(line, entry, shaped.as_deref())
    }

    pub(crate) fn wrap_of_shaped(
        &mut self,
        line: u64,
        entry: &Rc<LineEntry>,
        shaped: Option<&Shaped>,
    ) -> Rc<LineWrap> {
        if self.wrap.columns == 0 {
            return Rc::new(LineWrap::default());
        }
        let key = self.wrap_key(shaped.is_some());
        if let Some((k, w)) = &*entry.wrap.borrow() {
            if *k == key {
                return w.clone();
            }
        }
        let o = self.wrap_options();
        let w = Rc::new(match (o.strategy, shaped) {
            (WrappingStrategy::Advanced, Some(s)) => {
                let xs = self.xs_for(entry, Some(s));
                wrap::wrap_line(
                    &entry.source,
                    &entry.display,
                    wrap::Metric::Pixels {
                        xs: &xs,
                        limit: self.wrap.width as f32,
                        cell: self.font.cell_width,
                    },
                    &o,
                )
            }
            _ => wrap::wrap_line(
                &entry.source,
                &entry.display,
                wrap::Metric::Columns {
                    limit: self.wrap.columns,
                },
                &o,
            ),
        });
        let changed_boundaries = entry
            .wrap
            .borrow()
            .as_ref()
            .is_some_and(|(_, previous)| **previous != *w);
        if changed_boundaries {
            self.invalidate_minimap_mapping();
        }
        *entry.wrap.borrow_mut() = Some((key, w.clone()));
        if self.wrap.map.set_count(line, w.count()) {
            self.wrap.note_changed(line);
        }
        self.wrap.pending.done(line);
        w
    }

    /// 分帧重算换行点：在预算内处理排队的行（离屏行按等宽近似，显示出来时再按真实字形修正）。
    /// 返回是否还有剩余。
    pub(crate) fn wrap_slice(&mut self, deadline: Instant) -> bool {
        if self.wrap.columns == 0 || self.wrap.pending.is_empty() {
            self.finish_wrap_pass();
            return false;
        }
        let Some(text) = self.text.clone() else {
            return false;
        };
        let o = self.wrap_options();
        let limit = self.render_limit();
        let known = text.lines().known;
        let metric = wrap::Metric::Columns {
            limit: self.wrap.columns,
        };
        while !self.wrap.pending.is_empty() {
            for line in self.wrap.pending.take(WRAP_SLICE_LINES) {
                if line >= known {
                    continue;
                }
                let Some(src) = read_line(&*text, line) else {
                    continue;
                };
                // 短行的快速路径：没有 Tab 时可见列数不会超过字节数，整行放得下就不换行，
                // 连显示形式都不必构建（绝大多数代码行走这一条）。
                let count = if src.len() <= self.wrap.columns as usize && !src.contains('\t') {
                    1
                } else {
                    let d = DisplayLine::build(&src, o.tab_size, limit);
                    wrap::wrap_line(&src, &d, metric, &o).count()
                };
                if self.wrap.map.set_count(line, count) {
                    self.wrap.note_changed(line);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        self.commit_wrap();
        self.reanchor();
        let rest = !self.wrap.pending.is_empty();
        if !rest {
            self.finish_wrap_pass();
        }
        rest
    }

    fn finish_wrap_pass(&mut self) {
        if let Some((started, lines)) = self.wrap.pass.take() {
            self.wrap.last_pass = Some((started.elapsed(), lines));
        }
    }

    /// 一批 [`set_count`](VisualMap::set_count) 之后重建隐藏行的前缀和。
    pub(crate) fn commit_wrap(&mut self) {
        if !self.wrap.dirty {
            return;
        }
        self.wrap.dirty = false;
        self.wrap.map.commit();
        self.invalidate_minimap_mapping();
    }

    /// 取走“哪些行的视觉行数变了”；`None` 表示变化太多，按全部变了处理。
    /// 下游（缩略图 #56、粘性滚动 #55、速览 #41）据此只重算受影响的部分。
    pub fn take_wrap_changes(&mut self) -> Option<Vec<u64>> {
        let out = self.wrap.changed.replace(Vec::new());
        self.wrap.changed = Some(Vec::new());
        out
    }

    /// 上一次整体重算换行点的耗时与行数（视口宽度变化的最坏情况，基准用）。
    pub fn wrap_recompute_stats(&self) -> Option<(Duration, u64)> {
        self.wrap.last_pass
    }

    /// 上一帧画出来的视觉行：(缓冲行, 段号)。段号 > 0 的是续行（行号栏留空）。
    /// 粘性滚动（#55）、缩略图（#56）等需要知道“屏幕上第 N 行是文档里的什么”的地方用它。
    pub fn visual_rows(&self) -> &[(u64, u32)] {
        &self.wrap.rows
    }

    /// 还有多少行的换行点没算（分帧进行中）。
    pub fn wrap_pending_lines(&self) -> u64 {
        self.wrap.pending.remaining()
    }

    /// #58：编辑后按行号平移视觉行数（没被改写的行不必重算）。
    pub(crate) fn remap_wrap(&mut self, changes: &rove_buffer::edit::LineChanges) {
        if !self.wrap.map.is_wrapping() {
            return;
        }
        let lines = self.doc_line_count();
        self.wrap
            .map
            .remap(lines, |old| super::edit::old_to_new(changes, old));
    }

    /// #58：把被改写的行排进重算队列。
    pub(crate) fn mark_wrap_dirty(&mut self, ranges: &[Range<u64>]) {
        if self.wrap.columns == 0 {
            return;
        }
        let lines = self.doc_line_count();
        for r in ranges {
            self.wrap.pending.mark(r.start.min(lines)..r.end.min(lines));
        }
    }

    /// 光标移动用的分段快照：预取 `center` 附近 `radius` 行的换行点。
    /// 已经在行缓存里的行用绘制时那一份结果（`advanced` 也一致），其余行按等宽近似现算。
    pub(crate) fn wrap_segments(&mut self, center: u64, radius: u64) -> WrapSegments {
        let first = center.saturating_sub(radius);
        let last = (center + radius).min(self.doc_line_count().saturating_sub(1));
        let mut lines = Vec::new();
        if self.wrap.columns > 0 {
            for line in first..=last {
                lines.push(self.wrap_for_movement(line));
            }
        }
        WrapSegments { first, lines }
    }

    fn wrap_for_movement(&mut self, line: u64) -> Rc<LineWrap> {
        if let Some(entry) = self.lines.peek(&line).cloned() {
            return self.wrap_of(line, &entry);
        }
        let none = || Rc::new(LineWrap::default());
        let Some(text) = self.text.clone() else {
            return none();
        };
        if line >= text.lines().known {
            return none();
        }
        let Some(src) = read_line(&*text, line) else {
            return none();
        };
        let o = self.wrap_options();
        let d = DisplayLine::build(&src, o.tab_size, self.render_limit());
        let w = Rc::new(wrap::wrap_line(
            &src,
            &d,
            wrap::Metric::Columns {
                limit: self.wrap.columns,
            },
            &o,
        ));
        if self.wrap.map.set_count(line, w.count()) {
            self.wrap.note_changed(line);
        }
        w
    }

    // ------------------------------------------------------------------ 设置、主题、字体

    /// 重新读取设置（#13 发出设置变更事件后调用）。字体相关项变化会让整形缓存整体失效。
    pub fn reload_options(&mut self, cx: &mut Context<Self>) {
        let options = EditorOptions::read(&*self.services.settings, self.language.as_deref());
        self.set_options(options, cx);
    }

    /// 直接设置选项快照（测试与嵌入方使用）。
    pub fn set_options(&mut self, options: EditorOptions, cx: &mut Context<Self>) {
        if self.options.minimap != options.minimap
            || self.options.tab_size != options.tab_size
            || self.options.stop_rendering_line_after != options.stop_rendering_line_after
            || self.options.max_tokenization_line_length != options.max_tokenization_line_length
        {
            self.minimap.clear(cx);
            self.invalidate_minimap_marks();
        }
        if self.options.smart_select_subwords != options.smart_select_subwords
            || self.options.smart_select_whitespace != options.smart_select_whitespace
            || self.options.word_separators != options.word_separators
            || self.options.language_brackets != options.language_brackets
        {
            self.smart_selection = None;
        }
        let layout_changed = options.tab_size != self.options.tab_size
            || options.stop_rendering_line_after != self.options.stop_rendering_line_after;
        let folds_changed = options.tab_size != self.options.tab_size
            || options.folding != self.options.folding
            || options.folding_strategy != self.options.folding_strategy
            || options.folding_maximum_regions != self.options.folding_maximum_regions
            || options.json_max_items_computed != self.options.json_max_items_computed
            || options.large_file_optimizations != self.options.large_file_optimizations
            // #55：缩进模型的区间与折叠区间一起在后台算。
            || (options.sticky_scroll && !self.options.sticky_scroll);
        let sticky_changed = options.sticky_scroll != self.options.sticky_scroll
            || options.sticky_scroll_model != self.options.sticky_scroll_model
            || options.sticky_scroll_max_line_count != self.options.sticky_scroll_max_line_count;
        let tokens_changed =
            options.max_tokenization_line_length != self.options.max_tokenization_line_length;
        // #57：括号对着色的设置变了，着色层整体失效（括号定义变了还要重建树）。
        let colorization_changed = options.bracket_pair_colorization
            != self.options.bracket_pair_colorization
            || options.independent_color_pool_per_bracket_type
                != self.options.independent_color_pool_per_bracket_type
            || options.language_brackets != self.options.language_brackets
            || options.language_colorized_brackets != self.options.language_colorized_brackets
            || options.bracket_maximum != self.options.bracket_maximum;
        let highlights_changed = options.match_brackets != self.options.match_brackets
            || options.highlight_active_bracket_pair != self.options.highlight_active_bracket_pair
            || colorization_changed
            || options.occurrences_highlight != self.options.occurrences_highlight
            || options.selection_highlight != self.options.selection_highlight
            || options.selection_highlight_max_length
                != self.options.selection_highlight_max_length
            || options.selection_highlight_multiline != self.options.selection_highlight_multiline
            || options.selected_text_case_sensitive != self.options.selected_text_case_sensitive
            || options.word_separators != self.options.word_separators;
        let links_changed = options.links != self.options.links
            || options.stop_rendering_line_after != self.options.stop_rendering_line_after;
        if options.wrap != self.options.wrap {
            self.overlay_width = 0.0;
        }
        self.options = options;
        if links_changed {
            self.links.reset();
            self.refresh_link_pointer(cx);
        }
        if layout_changed {
            self.lines.clear();
            self.content_width = 0.0;
            // #58：Tab 宽度 / 渲染上限变了，换行点也要整体重算。
            self.wrap.applied = None;
        }
        self.apply_feature_options();
        if sticky_changed {
            self.sticky.invalidate();
            if !self.options.sticky_scroll {
                self.sticky.clear();
                self.sticky_height = 0.0;
            }
        }
        if tokens_changed {
            self.decorations.invalidate(&self.syntax_layer, None);
        }
        if folds_changed {
            self.recompute_folds(cx);
        }
        if colorization_changed {
            self.decorations.invalidate(&self.bracket_color_layer, None);
        }
        if highlights_changed {
            self.update_highlights(cx);
        }
        self.refresh_font();
        cx.notify();
    }

    pub fn options(&self) -> &EditorOptions {
        &self.options
    }

    /// 更换主题（#10 主题切换）。颜色在绘制时上色，不影响整形缓存。
    pub fn set_theme(&mut self, theme: Arc<dyn Theme>, kind: ThemeKind, cx: &mut Context<Self>) {
        self.minimap.clear(cx);
        self.invalidate_minimap_marks();
        self.services.theme = theme;
        self.services.theme_kind = kind;
        self.palette = Palette::resolve(&*self.services.theme, kind);
        // 主题切换按 issue 要求视为字体/度量变化：整形结果整体失效（字体可能随主题变化）。
        self.invalidate_shapes();
        // token 颜色与 fontStyle 整体重算（旧结果在重算前继续绘制）；同名高亮与括号换新配色。
        self.syntax.borrow_mut().theme = self.services.theme.clone();
        self.apply_feature_options();
        for layer in [
            &self.syntax_layer,
            &self.occurrence_layer,
            &self.bracket_layer,
            &self.bracket_color_layer,
        ] {
            self.decorations.invalidate(layer, None);
        }
        cx.notify();
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// 字体或度量变化：整形缓存整体失效。DPI 变化在绘制时检测（#30 协调清空时机）。
    fn refresh_font(&mut self) {
        let o = &self.options;
        let fonts = make_fonts(o);
        let size = px(o.zoomed_font_size(self.zoom) as f32);
        let line_height = o.zoomed_line_height(self.zoom) as f32;
        let letter_spacing = o.letter_spacing as f32;
        if fonts != self.font.fonts
            || size != self.font.size
            || line_height != self.font.line_height
            || letter_spacing != self.font.letter_spacing
        {
            self.font.fonts = fonts;
            self.font.size = size;
            self.font.line_height = line_height;
            self.font.letter_spacing = letter_spacing;
            self.font.cell_width = f32::from(size) * 0.55;
            self.invalidate_shapes();
        }
    }

    pub(crate) fn invalidate_shapes(&mut self) {
        self.font.generation += 1;
        self.font.digits = None;
        self.shapes.clear();
        self.content_width = 0.0;
        self.overlay_width = 0.0;
    }

    /// 当前缩放级别（VS Code `EditorZoom`，-5..=20，每级 10%）。
    pub fn zoom_level(&self) -> i32 {
        self.zoom
    }

    pub fn set_zoom_level(&mut self, level: i32, cx: &mut Context<Self>) {
        let level = level.clamp(MIN_ZOOM, MAX_ZOOM);
        if level != self.zoom {
            // 缩放前记住顶部行，缩放后保持同一行在顶部。
            let (first, _) = self.first_visible();
            self.zoom = level;
            self.refresh_font();
            if let Some(m) = self.metrics() {
                self.scroll.top = m.line_top(first, &self.zones);
            }
            cx.notify();
        }
    }

    /// 实际字号（像素，含缩放）。
    pub fn font_size(&self) -> f32 {
        self.font.size.into()
    }

    /// 实际行高（像素，含缩放）。
    pub fn line_height(&self) -> f32 {
        self.font.line_height
    }

    // ------------------------------------------------------------------ 装饰

    /// 登记一层装饰（多个提供方叠加；数值大的优先级覆盖小的）。重复 ID 返回 `Duplicate`。
    pub fn add_decorations(
        &mut self,
        id: &str,
        priority: i32,
        provider: Rc<dyn DecorationProvider>,
        cx: &mut Context<Self>,
    ) -> rove_base::Result<LayerId> {
        let id = self.decorations.add(id, priority, provider)?;
        cx.notify();
        Ok(id)
    }

    pub fn remove_decorations(&mut self, id: &LayerId, cx: &mut Context<Self>) -> bool {
        let removed = self.decorations.remove(id);
        if removed {
            cx.notify();
        }
        removed
    }

    /// 让某层的若干行（`None` 为全部）失效；下一个空闲切片重新调用提供方。
    pub fn invalidate_decorations(
        &mut self,
        id: &LayerId,
        lines: Option<Range<u64>>,
        cx: &mut Context<Self>,
    ) {
        self.decorations.invalidate(id, lines);
        cx.notify();
    }

    /// 已合并的装饰（只读缓存；行尚未准备时为 `None`）。
    pub fn merged_decorations(&self, line: u64) -> Option<Rc<MergedLine>> {
        self.lines.peek(&line).and_then(|e| e.merged.clone())
    }

    // ------------------------------------------------------------------ 行下方嵌入区域、渲染上限

    /// 在 `after` 行下方保留 `height` 像素（0 删除）。供 #41 速览窗口、#22 截断提示等使用。
    pub fn set_view_zone(&mut self, after: u64, height: f32, cx: &mut Context<Self>) {
        self.doc_zones.set(after, height as f64);
        self.sync_fold_map();
        cx.notify();
    }

    /// 嵌入区域在窗口中的位置（行已滚出视口时为 `None`）。消费方据此摆放自己的元素。
    pub fn view_zone_bounds(&self, after: u64) -> Option<Bounds<Pixels>> {
        let h = self.doc_zones.get(after);
        let m = self.metrics()?;
        let m = &m;
        if h <= 0.0 || self.folding.map().is_hidden(after) {
            return None;
        }
        // 嵌入区域紧接在 `after` 行的最后一条视觉行之后（软换行时续行也算）。
        let after = self.wrap.map.visual_range(after).end.saturating_sub(1);
        let y =
            ((m.line_top(after, &self.zones) + 1.0 - self.current_top()) * m.line_height) as f32;
        let text = self.layout.text;
        let top = text.origin.y + px(y);
        if y + h as f32 <= 0.0 || top > text.origin.y + text.size.height {
            return None;
        }
        Some(Bounds::new(
            gpui::point(text.origin.x, top),
            gpui::size(text.size.width, px(h as f32)),
        ))
    }

    /// 已解析的引用数，按声明行排序。布局仅消费缓存。
    pub(crate) fn set_reference_lenses(
        &mut self,
        lenses: Arc<[ReferenceLens]>,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.reference_lenses, &lenses) || self.reference_lenses == lenses {
            return;
        }
        let anchor = if self.current_top() > 0.0 {
            self.anchor_line()
        } else {
            None
        };
        self.reference_lenses = lenses;
        self.rebuild_view_zones();
        self.restore_anchor(anchor);
        cx.notify();
    }

    pub(crate) fn visible_reference_lenses(&self) -> &[ReferenceLens] {
        let Some(v) = self.viewport() else {
            return &[];
        };
        let start = self
            .reference_lenses
            .partition_point(|lens| lens.line < v.first_line);
        let end = self
            .reference_lenses
            .partition_point(|lens| lens.line <= v.last_line.saturating_add(1));
        &self.reference_lenses[start..end]
    }

    pub(crate) fn reference_lens_bounds(&self, line: u64) -> Option<Bounds<Pixels>> {
        if self.folding.map().is_hidden(line) {
            return None;
        }
        let metrics = self.metrics()?;
        let visual = self.wrap.map.visual_range(line).start;
        let height = REFERENCE_LENS_HEIGHT;
        let y = (metrics.line_top(visual, &self.zones) - self.current_top()) * metrics.line_height
            - height;
        let text = self.layout.text;
        if y + height <= self.sticky_height as f64 || y >= f64::from(text.size.height) {
            return None;
        }
        let source = self.line_source(line)?;
        let indent = if let Some(entry) = self.lines.peek(&line) {
            let column = source.len() - source.trim_start_matches([' ', '\t']).len();
            let shaped = self.shapes.peek(&self.shape_key(entry));
            let xs = self.xs_for(entry, shaped.map(Rc::as_ref));
            entry.display.x_for_source(&xs, column as u32)
        } else {
            // 视口底部可能只露出计数，声明所在的正文行还没准备好。
            let columns = super::guides::indent_columns(&source, self.options.tab_size)?;
            columns as f32 * (self.font.cell_width + self.font.letter_spacing)
        };
        let x = text.origin.x + px(indent - self.scroll.x as f32);
        let width = text.origin.x + text.size.width - x;
        (width > px(0.0)).then(|| {
            Bounds::new(
                gpui::point(x, text.origin.y + px(y as f32)),
                gpui::size(width, px(height as f32)),
            )
        })
    }

    pub(crate) fn reference_lens_clip(&self) -> Bounds<Pixels> {
        let text = self.layout.text;
        let sticky = px(self.sticky_height);
        Bounds::new(
            gpui::point(text.origin.x, text.origin.y + sticky),
            gpui::size(text.size.width, (text.size.height - sticky).max(px(0.0))),
        )
    }

    /// 单行渲染上限挂钩（字符数）：`Some(None)` 为不限，`Some(Some(n))` 为 n 个字符，
    /// `None` 恢复按 `editor.stopRenderingLineAfter`。由 #22 接入。
    pub fn set_line_render_limit(&mut self, limit: Option<Option<usize>>, cx: &mut Context<Self>) {
        if self.render_limit_override != limit {
            self.render_limit_override = limit;
            self.links.reset();
            self.refresh_link_pointer(cx);
            self.lines.clear();
            // #58：截断点变了，换行点整体重算。
            self.wrap.applied = None;
            cx.notify();
        }
    }

    pub(crate) fn render_limit(&self) -> Option<usize> {
        self.render_limit_override
            .unwrap_or(self.options.stop_rendering_line_after)
    }

    /// 只检查已缓存的光标字素，不能在状态栏绘制时读取 mmap 或重新获取整行。
    pub(crate) fn unicode_at(
        &self,
        p: Position,
    ) -> Option<(char, rove_syntax::unicode_highlight::Kind)> {
        let opts = self.options.unicode_highlight;
        if !opts.enabled() {
            return None;
        }
        let entry = self.lines.peek(&p.line.0)?;
        let stops = entry.display.stops();
        let column = u32::try_from(p.column.0).ok()?;
        let i = entry.display.stop_index_for_source(column);
        let end = stops.get(i + 1)?.src;
        if column >= end {
            return None;
        }
        opts.first(entry.source.get(stops[i].src as usize..end as usize)?)
    }

    /// 已准备（可绘制）的某行源文本；行尚未进入缓存时为 `None`。供测试与 #20 断言使用。
    pub fn painted_text(&self, line: u64) -> Option<Arc<str>> {
        self.lines.peek(&line).map(|e| e.source.clone())
    }

    /// 某行是否已有正式整形结果（预取的行也算）。
    pub fn is_line_shaped(&self, line: u64) -> bool {
        self.lines
            .peek(&line)
            .is_some_and(|e| self.shapes.contains(&self.shape_key(e)))
    }

    /// 平滑滚动动画是否进行中。
    pub fn is_animating(&self) -> bool {
        self.animation.is_some()
    }

    /// 某行是否因渲染上限被截断（行尚未准备时为 `None`）。
    pub fn is_line_truncated(&self, line: u64) -> Option<bool> {
        self.lines.peek(&line).map(|e| e.display.truncated)
    }

    /// 滚动条使用的总行数估计（#22）：行索引未建完时，未索引的部分按已索引部分的平均行长
    /// 线性外推，滚动范围不随索引推进忽大忽小。`None` 恢复按已知行数。
    ///
    /// 只影响内容高度（滚动条、滚到底的位置），不改变任何一行的行号，也不改变视口顶端的行，
    /// 所以估计值变化时看到的内容不动。估计值小于已知行数时按已知行数。
    pub fn set_scroll_line_estimate(&mut self, estimate: Option<u64>, cx: &mut Context<Self>) {
        if self.scroll_line_estimate != estimate {
            self.scroll_line_estimate = estimate;
            cx.notify();
        }
    }

    pub fn scroll_line_estimate(&self) -> Option<u64> {
        self.scroll_line_estimate
    }

    /// 点落在某行的行内覆盖物上时返回 (行号, 覆盖物文字)（#22 的截断标记可点击）。
    pub fn overlay_at_point(&mut self, point: Point<Pixels>) -> Option<(u64, Arc<str>)> {
        self.overlay_hit(point).map(|hit| (hit.line, hit.text))
    }

    fn overlay_hit(&mut self, point: Point<Pixels>) -> Option<OverlayHit> {
        let m = self.metrics()?;
        let text = self.layout.text;
        if !text.contains(&point) {
            return None;
        }
        let origin = text.origin;
        let y = (point.y - origin.y).to_f64();
        let coord = self.current_top() + y / m.line_height;
        let visual = line_at_coord(coord, &m, &self.zones);
        let top = m.line_top(visual, &self.zones);
        if !(top..top + 1.0).contains(&coord) {
            return None;
        }
        let (line, segment) = self.wrap.map.to_doc(visual);
        if segment + 1 < self.wrap.map.span(line) {
            return None;
        }
        let x = (point.x - origin.x).to_f64() + self.scroll.x;
        let (entry, shaped) = self.line_geometry(line)?;
        let xs = self.xs_for(&entry, shaped.as_deref());
        let shift = self
            .segment_geometry(line, &entry, &xs, segment)
            .map_or(0.0, |(shift, _)| shift as f32);
        let merged = entry.merged.as_ref()?;
        for overlay in &merged.overlays {
            let start = entry.display.x_for_source(&xs, overlay.column) + shift;
            for part in self.overlay_parts(overlay, start) {
                if x >= f64::from(part.x) && x < f64::from(part.end()) {
                    return Some(OverlayHit {
                        line,
                        text: part.text.clone(),
                        command: part.command.cloned(),
                    });
                }
            }
        }
        None
    }

    /// 点击落在行内覆盖物上时发事件并返回真（插入符不动）。
    pub(crate) fn overlay_clicked(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(OverlayHit {
            line,
            text,
            command,
        }) = self.overlay_hit(point)
        else {
            return false;
        };
        cx.emit(CodeViewEvent::OverlayClicked {
            line,
            text,
            command,
        });
        true
    }

    // ------------------------------------------------------------------ 选区

    pub fn selection(&self) -> Selection {
        self.cursor.selection
    }

    /// 设置选区（坐标会钳制到合法范围并对齐字符边界）。`reveal` 为 `Some` 时滚动使插入符可见。
    pub fn set_selection(
        &mut self,
        selection: Selection,
        reveal: Option<Reveal>,
        cx: &mut Context<Self>,
    ) {
        let s = self.clamp_selection(selection);
        // 光标落进折叠：展开（VS Code 行为）。
        self.unfold_to_reveal(s.active.line.0, cx);
        // #52：显式设置单个选区意味着回到单光标。
        self.secondary.clear();
        self.column_select = None;
        self.match_session = None;
        self.cursor.set(s);
        if let Some(r) = reveal {
            self.reveal_position(s.active, r, cx);
        }
        self.selection_changed(SelectionSource::Api, cx);
    }

    pub(crate) fn clamp_selection(&self, s: Selection) -> Selection {
        Selection::new(self.clamp_position(s.anchor), self.clamp_position(s.active))
    }

    pub(crate) fn clamp_position(&self, p: Position) -> Position {
        let Some(text) = self.text.as_deref() else {
            return Position::default();
        };
        let last = text.lines().known.saturating_sub(1);
        let line = p.line.0.min(last);
        let Ok(range) = text.line_range(Line(line)) else {
            return pos(line, 0);
        };
        let col = p.column.0.min(range.end().0 - range.start().0);
        // UTF-8 字符最多四字节。通过文本源检查边界，无须复制行。
        for back in 0..4 {
            let candidate = pos(line, col.saturating_sub(back));
            if text.offset(candidate).is_ok() {
                return candidate;
            }
        }
        pos(line, 0)
    }

    /// 选区文本（保持原始换行符，含 CRLF）。
    pub fn selected_text(&self) -> Option<String> {
        let text = self.text.as_deref()?;
        let s = self.cursor.selection;
        let start = text.offset(s.start()).ok()?;
        let end = text.offset(s.end()).ok()?;
        let mut out = String::new();
        text.visit_chunks(rove_base::Span::new(start, end).ok()?, &mut |c| {
            out.push_str(c)
        })
        .ok()?;
        Some(out)
    }

    /// 复制时的文本：有选区复制选区；无选区且 `emptySelectionClipboard` 时复制当前行（含行终止符）。
    pub fn copy_text(&self) -> Option<String> {
        let text = self.text.as_deref()?;
        let s = self.cursor.selection;
        if !s.is_empty() {
            return self.selected_text();
        }
        if !self.options.empty_selection_clipboard {
            return None;
        }
        let line = s.active.line;
        let range = text.line_range(line).ok()?;
        let last = TextLines(text).line_count().saturating_sub(1);
        let end = if line.0 < last {
            text.line_range(Line(line.0 + 1)).ok()?.start()
        } else {
            range.end()
        };
        let mut out = String::new();
        text.visit_chunks(rove_base::Span::new(range.start(), end).ok()?, &mut |c| {
            out.push_str(c)
        })
        .ok()?;
        if line.0 >= last {
            // 末行没有终止符：VS Code 整行复制时补上文档的换行符。
            out.push_str(&self.document_eol());
        }
        Some(out)
    }

    /// 文档使用的换行符（取第一行的终止符；单行文件为 `\n`）。
    pub(crate) fn document_eol(&self) -> String {
        let Some(text) = self.text.as_deref() else {
            return "\n".into();
        };
        if TextLines(text).line_count() < 2 {
            return "\n".into();
        }
        let (Ok(a), Ok(b)) = (text.line_range(Line(0)), text.line_range(Line(1))) else {
            return "\n".into();
        };
        let mut out = String::new();
        if let Ok(span) = rove_base::Span::new(a.end(), b.start()) {
            let _ = text.visit_chunks(span, &mut |c| out.push_str(c));
        }
        if out.is_empty() {
            "\n".into()
        } else {
            out
        }
    }

    pub(crate) fn selection_changed(&mut self, source: SelectionSource, cx: &mut Context<Self>) {
        if self
            .sticky_reveal
            .is_some_and(|(position, _)| position != self.cursor.selection.active)
        {
            self.sticky_reveal = None;
        }
        self.smart_selection = None;
        // #47：光标撤销栈与撤销分组以会话为准。
        self.push_selection_to_session();
        // #53：光标离开后，自动补上的闭合符不再参与越过与成对删除。
        let caret = self.cursor.selection.active;
        self.auto_closed
            .retain_at(caret.line.0, caret.column.0 as usize);
        self.update_highlights(cx);
        self.caret_visible = true;
        self.blink_epoch.set(self.blink_epoch.get() + 1);
        self.blinking = false;
        cx.emit(CodeViewEvent::SelectionChanged {
            selection: self.cursor.selection,
            source,
        });
        cx.notify();
    }

    // ------------------------------------------------------------------ 滚动定位

    fn follow_top(&self, document_line: u64, metrics: &Metrics) -> f64 {
        let visual = self.view_line(document_line)
            + u64::from(self.visual_map().span(document_line).saturating_sub(1));
        (metrics.line_top(visual, &self.zones) + 1.0 - metrics.viewport_lines()).max(0.0)
    }

    pub(crate) fn follow_end(
        &mut self,
        document_line: u64,
        frame_pending: bool,
        cx: &mut Context<Self>,
    ) {
        if self.wrap.map.doc_lines() != self.doc_line_count() {
            self.sync_fold_map();
        }
        if let Some(metrics) = self.metrics() {
            let top = self.follow_top(document_line, &metrics);
            self.set_scroll_target(
                ScrollPosition {
                    top,
                    x: self.scroll.x,
                },
                false,
            );
            if !frame_pending {
                cx.notify();
            }
        } else {
            self.reveal_line(document_line, Reveal::Nearest, cx);
            self.release_pending_reveal();
        }
    }

    fn emit_user_scroll(&self, old_top: f64, cx: &mut Context<Self>) {
        let Some(metrics) = self.metrics() else {
            return;
        };
        let last = self.doc_line_count().saturating_sub(1);
        cx.emit(CodeViewEvent::UserScrolled {
            old_top,
            new_top: self.scroll.top,
            at_end: self.scroll.top + 0.01 >= self.follow_top(last, &metrics),
        });
    }

    pub fn scroll_position(&self) -> ScrollPosition {
        self.pending_reveal
            .as_ref()
            .map_or(self.scroll, |reveal| reveal.target)
    }

    /// 视口（上一帧布局的结果）。
    pub fn viewport(&self) -> Option<Viewport> {
        self.last_viewport
    }

    pub(crate) fn metrics(&self) -> Option<Metrics> {
        let mut m = self.layout.metrics.clone()?;
        // #22：索引未建完时按估计行数算内容高度（估计值永远不小于已知行数）。估计值是**文档行**，
        // 要换成视觉行，否则收起的折叠会被重新算进内容高度（#20）。#58：已知行走同一份视觉行
        // 映射（含折叠与软换行），还没索引到的行每行按一条视觉行估。
        let doc_lines = self
            .doc_line_count()
            .max(self.scroll_line_estimate.unwrap_or(0));
        let mapped = self.wrap.map.doc_lines();
        m.line_count = self
            .line_count()
            .saturating_add(doc_lines.saturating_sub(mapped))
            .max(1);
        m.line_height = self.font.line_height as f64;
        // #55：粘性区盖住顶部若干行，滚动定位按上一帧的高度避开它。
        m.sticky_height = self.sticky_height as f64;
        Some(m)
    }

    pub(crate) fn first_visible(&self) -> (u64, f64) {
        match self.metrics() {
            Some(m) => self.scroll.first_visible(&m, &self.zones),
            None => (0, 0.0),
        }
    }

    /// 设置滚动位置（f64 虚拟行与水平像素）。`animate` 时遵循 `editor.smoothScrolling`。
    pub fn set_scroll_position(
        &mut self,
        p: ScrollPosition,
        animate: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_scroll_target(p, animate);
        cx.notify();
    }

    fn set_scroll_target(&mut self, p: ScrollPosition, animate: bool) {
        self.pending_reveal = None;
        self.sticky_reveal = None;
        let target = self.scroll_target(p);
        self.apply_scroll_target(target, animate);
    }

    fn scroll_target(&self, p: ScrollPosition) -> ScrollPosition {
        let mut target = match self.metrics() {
            Some(m) => p.clamped(&m, &self.zones),
            None => ScrollPosition {
                top: p.top.max(0.0),
                x: p.x.max(0.0),
            },
        };
        // 能放进视口的换行行不能被滚轮或定位请求推离左缘。
        if !self.horizontal_scroll_allowed(self.wrap_width_hint()) {
            target.x = 0.0;
        }
        target
    }

    pub(crate) fn apply_scroll_target(&mut self, target: ScrollPosition, animate: bool) {
        if animate && self.options.smooth_scrolling && (target.top - self.scroll.top).abs() > 1e-9 {
            self.animation = Some(Animation {
                from: self.current_top(),
                to: target.top,
                start: Instant::now(),
            });
            self.scroll.x = target.x;
            self.scroll.top = target.top;
        } else {
            self.animation = None;
            self.scroll = target;
        }
    }

    /// 动画中的实际顶边位置（`scroll.top` 始终是目标位置）。
    pub(crate) fn current_top(&self) -> f64 {
        match &self.animation {
            Some(a) => {
                let t = a.start.elapsed().as_secs_f64() * 1000.0 / scroll::SMOOTH_SCROLL_MS;
                a.from + (a.to - a.from) * scroll::ease_out_cubic(t)
            }
            None => self.scroll.top,
        }
    }

    pub(crate) fn animating(&mut self) -> bool {
        if let Some(a) = &self.animation {
            if a.start.elapsed().as_secs_f64() * 1000.0 >= scroll::SMOOTH_SCROLL_MS {
                self.animation = None;
            }
        }
        self.animation.is_some()
    }

    /// 跳转到任意行（`workbench.action.gotoLine` 的落点接口）。行号超出已知范围时钳制到最后一个已知行。
    pub fn reveal_line(&mut self, line: u64, reveal: Reveal, cx: &mut Context<Self>) {
        let line = line.min(self.doc_line_count().saturating_sub(1));
        self.unfold_to_reveal(line, cx);
        self.reveal_document_segment(line, 0, reveal, cx);
    }

    pub(super) fn reveal_visual_line(&mut self, line: u64, reveal: Reveal, cx: &mut Context<Self>) {
        let (doc, segment) = self.wrap.map.to_doc(line);
        self.reveal_document_segment(doc, segment, reveal, cx);
    }

    fn reveal_document_segment(
        &mut self,
        doc: u64,
        segment: u32,
        reveal: Reveal,
        cx: &mut Context<Self>,
    ) {
        let from = self.scroll_position();
        let metrics = self.metrics();
        let request = RevealRequest {
            destination: RevealDestination::Line { doc, segment },
            reveal: if metrics.is_some() {
                reveal
            } else {
                Reveal::Top
            },
            surrounding: 0,
            from,
        };
        let target = match metrics.as_ref() {
            Some(metrics) => self.reveal_position_for(request, metrics),
            None => ScrollPosition {
                top: self.view_line(doc) as f64,
                x: from.x,
            },
        };
        self.reveal_scroll_target(target, request, metrics.is_some(), cx);
    }

    fn reveal_position_for(&mut self, request: RevealRequest, metrics: &Metrics) -> ScrollPosition {
        let line = match request.destination {
            RevealDestination::Line { doc, segment } => {
                self.view_line(doc)
                    + u64::from(segment.min(self.wrap.map.span(doc).saturating_sub(1)))
            }
            RevealDestination::Position(position) => self.visual_line_of(position),
        };
        request.from.reveal_line(
            line,
            request.reveal,
            request.surrounding,
            metrics,
            &self.zones,
        )
    }

    pub(crate) fn refresh_pending_reveal(
        &mut self,
        pending: &mut PendingReveal,
        metrics: &mut Metrics,
    ) {
        let generation = self.reveal_row_generation();
        if pending.row_generation.geometry != generation.geometry {
            pending.rows = RevealRows::default();
        } else if pending.row_generation.decorations != generation.decorations {
            pending.rows.retain_current_decorations(&self.decorations);
        }
        pending.row_generation = generation;
        let mut request = pending.request;
        metrics.line_count = self.line_count();
        // Intermediate animation frames are only used for painting and resuming.
        // Keep relative reveal policies anchored to the original viewport.
        if let Some(origin) = pending.origin {
            request.from.top = self.reveal_anchor_top(origin, metrics);
        }
        request.from = request.from.clamped(metrics, &self.zones);
        let mut target = self.reveal_position_for(request, metrics);
        if let RevealDestination::Position(position) = request.destination {
            // Preparing the target rows can discover a wider line in this same frame.
            if self.horizontal_scroll_allowed(metrics.viewport_width) {
                metrics.content_width = self.horizontal_content_width();
            }
            let line = position.line.0;
            let geometry = pending
                .rows
                .get(line)
                .map(|(entry, shaped)| (entry, Some(shaped)))
                .or_else(|| self.line_geometry(line));
            if let Some((entry, shaped)) = geometry {
                let wrapped = self.wrap_of_shaped(line, &entry, shaped.as_deref());
                self.commit_wrap();
                metrics.line_count = self.line_count();
                let column = position.column.0 as u32;
                let segment = wrapped.segment_of(column);
                let visual = self.view_line(line) + u64::from(segment);
                target = request.from.reveal_line(
                    visual,
                    request.reveal,
                    request.surrounding,
                    metrics,
                    &self.zones,
                );
                let xs = self.xs_for(&entry, shaped.as_deref());
                let range = wrapped.segment_range(segment, entry.display.source_len);
                let start = entry.display.x_for_source(&xs, range.start);
                let indent = wrapped.indent_columns(segment) as f32 * self.font.cell_width;
                let x = f64::from(entry.display.x_for_source(&xs, column) - start + indent);
                target = target.reveal_x(x, x + f64::from(self.font.cell_width), metrics);
            }
        }
        if !self.horizontal_scroll_allowed(metrics.viewport_width) {
            target.x = 0.0;
        }
        pending.target = target.clamped(metrics, &self.zones);
    }

    pub(crate) fn reveal_viewport_anchor(
        &mut self,
        top: f64,
        metrics: &Metrics,
    ) -> (Position, f64) {
        let (line, y) = ScrollPosition { top, x: 0.0 }.first_visible(metrics, &self.zones);
        let (doc, segment) = self.wrap.map.to_doc(line);
        let column = if segment == 0 {
            0
        } else {
            self.line_geometry(doc).map_or(0, |(entry, shaped)| {
                self.wrap_of_shaped(doc, &entry, shaped.as_deref())
                    .segment_range(segment, entry.display.source_len)
                    .start
            })
        };
        (pos(doc, u64::from(column)), -y / metrics.line_height)
    }

    pub(crate) fn reveal_anchor_top(&mut self, anchor: (Position, f64), metrics: &Metrics) -> f64 {
        let (position, offset) = anchor;
        let line = if position.column.0 == 0 {
            self.view_line(position.line.0)
        } else {
            self.visual_line_of(position)
        };
        metrics.line_top(line, &self.zones) + offset
    }

    fn reveal_row_generation(&self) -> RevealRowGeneration {
        RevealRowGeneration {
            geometry: (
                self.font.generation,
                self.options.tab_size,
                self.render_limit(),
            ),
            decorations: self.decorations.generation,
        }
    }

    pub(crate) fn clear_presented_reveal(&mut self) {
        self.presented_reveal = None;
    }

    pub(crate) fn present_reveal(&mut self, pending: PendingReveal) {
        self.presented_reveal = Some(PresentedReveal {
            source_version: pending.source_version,
            row_generation: pending.row_generation,
            rows: pending.rows,
        });
    }

    fn presented_reveal_row(&self, line: u64) -> Option<RevealRow> {
        let presented = self.presented_reveal.as_ref()?;
        let generation = self.reveal_row_generation();
        if presented.source_version != self.version()
            || presented.row_generation.geometry != generation.geometry
        {
            return None;
        }
        let row = presented.rows.get(line)?;
        if presented.row_generation.decorations != generation.decorations
            && !self.decorations.is_current(line, row.0.merged.as_ref())
        {
            return None;
        }
        Some(row)
    }

    fn reveal_scroll_target(
        &mut self,
        position: ScrollPosition,
        request: RevealRequest,
        animate: bool,
        cx: &mut Context<Self>,
    ) {
        self.sticky_reveal = None;
        let target = self.scroll_target(position);
        let needs_column_layout = matches!(request.destination, RevealDestination::Position(p)
            if p.column.0 > 0 && (self.layout.metrics.is_none() || position.x > target.x));
        if self.effective_level() == SizeClass::Normal
            && self.text.as_ref().is_some_and(|text| text.lines().complete)
            && self.composition.is_none()
            && ((target.top - self.current_top()).abs() > 1e-9 || needs_column_layout)
        {
            let origin = self
                .metrics()
                .map(|metrics| self.reveal_viewport_anchor(request.from.top, &metrics));
            self.pending_reveal = Some(PendingReveal {
                request,
                origin,
                target,
                first_attempt: true,
                animate,
                last_animated_viewport: None,
                source_version: self.version(),
                rows: RevealRows::default(),
                row_generation: self.reveal_row_generation(),
                started: Instant::now(),
                attempts: 0,
            });
            self.scroll.top = self.current_top();
            self.animation = None;
            self.prepare_on_layout = false;
        } else {
            self.set_scroll_target(position, animate);
            self.prepare_on_layout = true;
        }
        cx.notify();
    }

    pub(crate) fn release_pending_reveal(&mut self) {
        if let Some(pending) = self.pending_reveal.take() {
            self.apply_scroll_target(pending.target, pending.animate);
        }
    }

    pub(crate) fn reveal_prepare_budget(&self, first_attempt: bool) -> Duration {
        self.slice_budget.min(PREPARE_SLICE)
            * if first_attempt {
                JUMP_PREPARE_SLICES
            } else {
                1
            }
    }

    /// 让某个位置（行 + 列）可见。
    pub fn reveal_position(&mut self, p: Position, reveal: Reveal, cx: &mut Context<Self>) {
        let p = self.clamp_position(p);
        let surrounding = self.options.cursor_surrounding_lines;
        self.unfold_to_reveal(p.line.0, cx);
        let request = RevealRequest {
            destination: RevealDestination::Position(p),
            reveal,
            surrounding,
            from: self.scroll_position(),
        };
        if let Some(m) = self.metrics() {
            let mut target = self.reveal_position_for(request, &m);
            if let Some((x0, x1)) = self.caret_x_range(p) {
                target = target.reveal_x(x0, x1 + self.font.cell_width as f64, &m);
            }
            self.reveal_scroll_target(target, request, true, cx);
        } else {
            let target = ScrollPosition {
                top: self.view_line(p.line.0) as f64,
                x: request.from.x,
            };
            self.reveal_scroll_target(target, request, false, cx);
        }
        if reveal == Reveal::CenterIfOutside && self.sticky_enabled() {
            self.sticky_reveal = Some((p, 0.0));
        }
    }

    /// Recheck a location after the painted viewport's sticky band changes height.
    pub(crate) fn recheck_sticky_reveal(&mut self, m: &Metrics, top: f64, cx: &mut Context<Self>) {
        let Some((position, previous_height)) = self.sticky_reveal else {
            return;
        };
        self.sticky_reveal = Some((position, self.sticky_height));
        if self.sticky_height <= previous_height {
            return;
        }
        let line = self.visual_line_of(position);
        let row = m.line_top(line, &self.zones);
        if row + 1.0 <= top || row >= top + m.sticky_lines() {
            return;
        }
        let request = RevealRequest {
            destination: RevealDestination::Position(position),
            from: ScrollPosition {
                top,
                x: self.scroll.x,
            },
            reveal: Reveal::CenterIfOutside,
            surrounding: 0,
        };
        let target = request
            .from
            .reveal_line(line, request.reveal, 0, m, &self.zones);
        if target.top != top {
            // Prepare cold rows through the same bounded path as the initial navigation.
            self.reveal_scroll_target(target, request, false, cx);
            self.sticky_reveal = Some((position, self.sticky_height));
        }
    }

    /// 某位置在文本坐标系中的 x 范围（像素，相对文本起点）。软换行时减去所在段的起点、
    /// 加上续行缩进，得到它在自己那条视觉行里的 x。
    fn caret_x_range(&mut self, p: Position) -> Option<(f64, f64)> {
        let (entry, shaped) = self.line_geometry(p.line.0)?;
        let xs = self.xs_for(&entry, shaped.as_deref());
        let x = entry.display.x_for_source(&xs, p.column.0 as u32) as f64;
        let seg = self.segment_of(p.line.0, &entry, p.column.0 as u32);
        let shift = self
            .segment_geometry(p.line.0, &entry, &xs, seg)
            .map_or(0.0, |(shift, _)| shift);
        Some((x + shift, x + shift))
    }

    /// 某列落在这一行的第几段（不换行时恒为 0）。
    pub(crate) fn segment_of(&mut self, line: u64, entry: &Rc<LineEntry>, column: u32) -> u32 {
        if self.wrap.columns == 0 {
            return 0;
        }
        self.wrap_of(line, entry).segment_of(column)
    }

    // ------------------------------------------------------------------ 坐标换算（命中测试）

    /// 窗口坐标 → 文档位置（行 + UTF-8 列），以上一帧布局为准。点在文本区之外时按最近位置钳制。
    /// 软换行时先按视觉行定位到 (缓冲行, 段)，再在段内按 x 命中。
    pub fn position_for_point(&mut self, point: Point<Pixels>) -> Option<Position> {
        let m = self.metrics()?;
        let text = self.layout.text;
        let y = (point.y - text.origin.y).to_f64();
        let coord = self.current_top() + y / m.line_height;
        let (line, seg) = self.wrap.map.to_doc(line_at_coord(coord, &m, &self.zones));
        let x = (point.x - text.origin.x).to_f64() + self.scroll.x;
        let (entry, shaped) = self.line_geometry(line)?;
        let xs = self.xs_for(&entry, shaped.as_deref());
        let (x, limit) = match self.segment_geometry(line, &entry, &xs, seg) {
            Some((shift, range)) => (x - shift, Some(range)),
            None => (x, None),
        };
        let mut col = entry.display.source_for_x(&xs, x as f32);
        if let Some(range) = limit {
            // 命中落在本段之外时钳到段边界（点续行右侧空白 → 段末，不要跑到下一段）。
            col = col.clamp(range.start, range.end);
        }
        Some(self.clamp_position(pos(line, col as u64)))
    }

    /// 某行某段的 (水平偏移, 源列区间)；不换行时为 `None`。
    pub(crate) fn segment_geometry(
        &mut self,
        line: u64,
        entry: &Rc<LineEntry>,
        xs: &[f32],
        seg: u32,
    ) -> Option<(f64, Range<u32>)> {
        if self.wrap.columns == 0 {
            return None;
        }
        let w = self.wrap_of(line, entry);
        if !w.is_wrapped() {
            return None;
        }
        let range = w.segment_range(seg, entry.display.source_len);
        let x0 = entry.display.x_for_source(xs, range.start) as f64;
        let shift = w.indent_columns(seg) as f64 * self.font.cell_width as f64 - x0;
        Some((shift, range))
    }

    /// 文档位置 → 窗口坐标（该位置左上角）。行不在视口内时为 `None`。
    pub fn point_for_position(&mut self, p: Position) -> Option<Point<Pixels>> {
        let m = self.metrics()?;
        if self.folding.map().is_hidden(p.line.0) {
            return None;
        }
        let view = self.visual_line_of(p);
        let top = (m.line_top(view, &self.zones) - self.current_top()) * m.line_height;
        if top + m.line_height < 0.0 || top > m.viewport_height {
            return None;
        }
        let (x, _) = self.caret_x_range(p)?;
        let text = self.layout.text;
        Some(gpui::point(
            text.origin.x + px((x - self.scroll.x) as f32),
            text.origin.y + px(top as f32),
        ))
    }

    /// 取某行的显示形式与（若已缓存的）整形结果；行缓存未命中时同步读这一行（只用于事件处理）。
    pub(crate) fn line_geometry(
        &mut self,
        line: u64,
    ) -> Option<(Rc<LineEntry>, Option<Rc<Shaped>>)> {
        if let Some((entry, shaped)) = self.presented_reveal_row(line) {
            return Some((entry, Some(shaped)));
        }
        let entry = match self.lines.peek(&line) {
            Some(e) => e.clone(),
            None => self.build_entry(line)?,
        };
        let shaped = self.shapes.peek(&self.shape_key(&entry)).cloned();
        Some((entry, shaped))
    }

    // ------------------------------------------------------------------ 命令

    /// 按 VS Code 命令 ID 执行（#14 的命令桥调用这里）。未知 ID 返回 `false`。
    pub fn execute(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let old_top = self.scroll.top;
        let handled = self.execute_command(id, window, cx);
        if handled
            && matches!(
                id,
                "cursorTop"
                    | "cursorTopSelect"
                    | "cursorBottom"
                    | "cursorBottomSelect"
                    | "cursorPageUp"
                    | "cursorPageUpSelect"
                    | "cursorPageDown"
                    | "cursorPageDownSelect"
                    | "scrollLineUp"
                    | "scrollLineDown"
                    | "scrollPageUp"
                    | "scrollPageDown"
            )
        {
            self.emit_user_scroll(old_top, cx);
        }
        handled
    }

    fn execute_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.execute_smart_selection(id, window, cx) {
            return true;
        }
        // #52：多光标、列选择与行操作。
        if let Some(handled) = self.execute_multicursor(id, window, cx) {
            return handled;
        }
        // #47：编辑类命令。
        if let Some(handled) = self.execute_edit(id, window, cx) {
            return handled;
        }
        // #55：粘性滚动（含焦点在粘性区时的 `↑` / `↓` / `Enter` / `Esc`）。
        if self.execute_sticky(id, window, cx) {
            return true;
        }
        if (id == "cursorLeft" || id == "cursorRight")
            && self.sticky_tab_move(id == "cursorLeft", cx)
        {
            return true;
        }
        let page = self.metrics().map_or(1, |m| m.page_lines());
        let mv = |m: Move, extend: bool| Some((m, extend));
        let movement = match id {
            "cursorUp" => mv(Move::Up, false),
            "cursorUpSelect" => mv(Move::Up, true),
            "cursorDown" => mv(Move::Down, false),
            "cursorDownSelect" => mv(Move::Down, true),
            "cursorLeft" => mv(Move::Left, false),
            "cursorLeftSelect" => mv(Move::Left, true),
            "cursorRight" => mv(Move::Right, false),
            "cursorRightSelect" => mv(Move::Right, true),
            "cursorHome" => mv(Move::Home, false),
            "cursorHomeSelect" => mv(Move::Home, true),
            "cursorEnd" => mv(Move::End, false),
            "cursorEndSelect" => mv(Move::End, true),
            "cursorTop" => mv(Move::Top, false),
            "cursorTopSelect" => mv(Move::Top, true),
            "cursorBottom" => mv(Move::Bottom, false),
            "cursorBottomSelect" => mv(Move::Bottom, true),
            "cursorPageUp" => mv(Move::PageUp, false),
            "cursorPageUpSelect" => mv(Move::PageUp, true),
            "cursorPageDown" => mv(Move::PageDown, false),
            "cursorPageDownSelect" => mv(Move::PageDown, true),
            _ => None,
        };
        if let Some((m, extend)) = movement {
            let Some(text) = self.text.clone() else {
                return true;
            };
            let tab = self.options.tab_size;
            let before = self.cursor.selection.active.line.0;
            // #52：次光标各自移动，移动后按设置合并。
            let lines = TextLines(&*text);
            if self.wrap.columns > 0 {
                // #58：软换行下 Up / Down / Home / End / PageUp / PageDown 按视觉行走。
                // 每个光标各取自己附近的换行段，次光标离主光标很远时也不会退回等宽行为。
                let mut segs = Vec::with_capacity(self.secondary.len() + 1);
                segs.push(self.wrap_segments(before, page + 2));
                for i in 0..self.secondary.len() {
                    let center = self.secondary[i].selection.active.line.0;
                    segs.push(self.wrap_segments(center, page + 2));
                }
                for (c, s) in self.secondary.iter_mut().zip(segs[1..].iter()) {
                    c.move_caret_visual(&lines, s, m, extend, tab, page);
                }
                self.cursor
                    .move_caret_visual(&lines, &segs[0], m, extend, tab, page);
            } else {
                for c in &mut self.secondary {
                    c.move_caret(&lines, m, extend, tab, page);
                }
                self.cursor.move_caret(&lines, m, extend, tab, page);
            }
            self.skip_folded_lines(before);
            // 只有真的合并掉了光标才整体重建（重建会丢掉各光标记忆的可见列）。
            if self.has_multiple_selections() {
                let merged = self.normalize_selections(self.selections());
                if merged.len() != self.secondary.len() + 1 {
                    self.apply_selections(merged);
                }
            }
            self.column_select = None;
            self.reveal_caret(cx);
            self.selection_changed(SelectionSource::Keyboard, cx);
            return true;
        }
        match id {
            "scrollLineUp" | "scrollLineDown" | "scrollPageUp" | "scrollPageDown" => {
                let n = if id.contains("Page") {
                    page as f64
                } else {
                    1.0
                };
                let d = if id.ends_with("Up") { -n } else { n };
                let p = ScrollPosition {
                    top: self.scroll.top + d,
                    x: self.scroll.x,
                };
                self.set_scroll_position(p, true, cx);
            }
            "editor.action.selectAll" => {
                if let Some(text) = self.text.clone() {
                    // #52：全选回到单光标。
                    self.secondary.clear();
                    self.column_select = None;
                    self.cursor.select_all(&TextLines(&*text));
                    self.selection_changed(SelectionSource::Keyboard, cx);
                }
            }
            "expandLineSelection" => {
                if let Some(text) = self.text.clone() {
                    self.secondary.clear();
                    self.column_select = None;
                    self.cursor.expand_line_selection(&TextLines(&*text));
                    self.reveal_caret(cx);
                    self.selection_changed(SelectionSource::Keyboard, cx);
                }
            }
            "cancelSelection" => {
                self.secondary.clear();
                self.column_select = None;
                self.cursor.cancel_selection();
                self.selection_changed(SelectionSource::Keyboard, cx);
            }
            "editor.action.clipboardCopyAction" => {
                if let Some(s) = self.copy_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                }
            }
            "workbench.action.files.toggleActiveEditorReadonlyInSession" => {
                cx.emit(CodeViewEvent::ToggleReadonlyRequested);
            }
            _ if super::folding::FOLD_COMMANDS.contains(&id) => {
                if self.folding_enabled() {
                    let s = self.cursor.selection;
                    let lines = [s.active.line.0];
                    let mut end = s.end().line.0;
                    // VS Code：选区止于下一行行首时不含那一行。
                    if end > s.start().line.0 && s.end().column.0 == 0 {
                        end -= 1;
                    }
                    let before = self.folding.generation;
                    self.folding.execute(id, &lines, (s.start().line.0, end));
                    if self.folding.generation != before {
                        self.folds_changed(cx);
                    }
                }
            }
            // #58：只切换当前编辑器会话的软换行，不写回 `settings.json`。
            "editor.action.toggleWordWrap" => self.toggle_word_wrap(cx),
            super::minimap::TOGGLE => {
                let enabled = !self.options.minimap.enabled;
                self.options.minimap.enabled = enabled;
                self.write_setting(super::minimap::ENABLED.id, Value::Bool(enabled), cx);
                cx.notify();
            }
            "editor.action.fontZoomIn" => self.set_zoom_level(self.zoom + 1, cx),
            "editor.action.fontZoomOut" => self.set_zoom_level(self.zoom - 1, cx),
            "editor.action.fontZoomReset" => self.set_zoom_level(0, cx),
            _ => return false,
        }
        true
    }

    fn reveal_caret(&mut self, cx: &mut Context<Self>) {
        let p = self.cursor.selection.active;
        self.reveal_position(p, Reveal::Nearest, cx);
    }

    // ------------------------------------------------------------------ 鼠标

    pub(crate) fn mouse_down_text(
        &mut self,
        point: Point<Pixels>,
        click_count: usize,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        // #47：组合中途点击：先在原位置提交组合串，再按新位置放插入符。
        self.commit_composition(None, cx);
        let Some(p) = self.position_for_point(point) else {
            return;
        };
        let Some(text) = self.text.clone() else {
            return;
        };
        if click_count == 1 && !shift {
            if self.review.is_collapsed_refactor_header(p.line.0) {
                self.toggle_review_refactor_fold(p.line.0, cx);
                return;
            }
            if self.click_unfolds(point, p.line.0) {
                if self.folding.toggle_header(p.line.0) {
                    self.folds_changed(cx);
                }
                return;
            }
        }
        let separators = self.options.word_separators.clone();
        let (granularity, unit) = match click_count {
            1 => (Granularity::Character, (p, p)),
            2 => {
                let t = TextLines(&*text).line_text(p.line.0).unwrap_or_default();
                let (a, b) = selection::word_range_at(&t, p.column.0 as usize, &separators);
                (
                    Granularity::Word,
                    (pos(p.line.0, a as u64), pos(p.line.0, b as u64)),
                )
            }
            _ => (Granularity::Line, line_unit(&TextLines(&*text), p.line.0)),
        };
        let sel = if shift && click_count == 1 {
            Selection::new(self.cursor.selection.anchor, p)
        } else if click_count == 1 {
            Selection::caret(p)
        } else {
            Selection::new(unit.0, unit.1)
        };
        let origin = if shift && click_count == 1 {
            let a = self.cursor.selection.anchor;
            (a, a)
        } else {
            unit
        };
        // #52：普通点击回到单光标。
        self.secondary.clear();
        self.column_select = None;
        self.match_session = None;
        self.cursor.set(sel);
        self.drag = Some(Drag::Text {
            granularity,
            origin,
        });
        if self.options.cursor_surrounding_all {
            self.reveal_caret(cx);
        }
        self.selection_changed(SelectionSource::Mouse, cx);
        if click_count == 2 && self.layout.text.contains(&point) {
            cx.emit(TextDoubleClicked(sel));
        }
    }

    /// #52：按住多光标修饰键按下（加光标；拖动则添加一段选区）。
    pub(crate) fn mouse_down_add_cursor(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        self.commit_composition(None, cx);
        let Some(p) = self.position_for_point(point) else {
            return;
        };
        self.drag = self
            .add_cursor_at(p, cx)
            .map(|index| Drag::AddedText { origin: p, index });
    }

    /// #52：`Shift+Alt+拖动`按下：开始列选择。
    pub(crate) fn mouse_down_column(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        self.commit_composition(None, cx);
        let Some(p) = self.position_for_point(point) else {
            return;
        };
        self.column_select_to(p, p, cx);
        self.drag = Some(Drag::Column { origin: p });
    }

    /// #40：`Ctrl+点击`（多光标修饰键为 Alt 时 VS Code 的“转到定义”）：插入符移到点击处，再交给宿主跳转。
    pub(crate) fn mouse_down_link(
        &mut self,
        point: Point<Pixels>,
        side: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.position_for_point(point) else {
            return;
        };
        // #52：跳转回到单光标。
        self.secondary.clear();
        self.column_select = None;
        self.match_session = None;
        self.cursor.set(Selection::caret(p));
        self.drag = None;
        self.selection_changed(SelectionSource::Mouse, cx);
        cx.emit(CodeViewEvent::LinkClicked { position: p, side });
    }

    pub(super) fn mouse_down_link_menu(
        &mut self,
        point: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(position) = self.position_for_point(point) else {
            return false;
        };
        if self.link_at(position).is_none() {
            return false;
        }
        cx.emit(CodeViewEvent::LinkMenuRequested { position, point });
        true
    }

    /// #55：指针落在粘性区里的第几行（按上一帧布局）。不在粘性区里时为 `None`。
    pub fn sticky_index_at(&self, point: Point<Pixels>) -> Option<usize> {
        let band = self.layout.sticky?;
        if !band.contains(&point) {
            return None;
        }
        let lh = self.font.line_height.max(1.0);
        let index = ((point.y - band.origin.y).to_f64() / lh as f64)
            .floor()
            .max(0.0) as usize;
        (index < self.sticky.lines().len()).then_some(index)
    }

    /// #55：粘性区里按下左键。普通点击跳转并定位到该行；`Ctrl+点击` 与正文一致（转到定义）。
    /// 返回是否吃掉了这次点击。
    pub(crate) fn mouse_down_sticky(
        &mut self,
        point: Point<Pixels>,
        ctrl: bool,
        alt: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.sticky_index_at(point) else {
            return false;
        };
        let Some(sticky) = self.sticky.lines().get(index).copied() else {
            return false;
        };
        self.sticky.blur();
        if ctrl {
            let column = self.sticky_column_at(sticky.line, point).unwrap_or(0);
            let p = self.clamp_position(pos(sticky.line, column));
            self.cursor.set(Selection::caret(p));
            self.drag = None;
            self.selection_changed(SelectionSource::Mouse, cx);
            cx.emit(CodeViewEvent::LinkClicked {
                position: p,
                side: alt,
            });
        } else {
            self.go_to_sticky_line(index, cx);
        }
        true
    }

    /// 粘性行上某个 x 对应的源列（水平滚动按 `editor.stickyScroll.scrollWithEditor`）。
    fn sticky_column_at(&mut self, line: u64, point: Point<Pixels>) -> Option<u64> {
        let x =
            (point.x - self.layout.text.origin.x).to_f64() + self.sticky_content_offset() as f64;
        let (entry, shaped) = self.line_geometry(line)?;
        let xs = self.xs_for(&entry, shaped.as_deref());
        Some(entry.display.source_for_x(&xs, x as f32) as u64)
    }

    /// #55：粘性区的悬停行（`editorStickyScrollHover.background`）。
    pub(crate) fn sticky_hover(&mut self, point: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let index = point.and_then(|p| self.sticky_index_at(p));
        if self.sticky.set_hover(index) {
            cx.notify();
        }
    }

    /// #40：指针在文本区上移动（`point = None` 表示离开文本区）或修饰键变化。
    pub(crate) fn pointer_moved(
        &mut self,
        point: Option<Point<Pixels>>,
        ctrl: bool,
        cx: &mut Context<Self>,
    ) {
        match point {
            Some(point) => {
                self.pointer = Some(point);
                self.link_pointer_modifier = ctrl;
                if let Some(position) = self.position_for_point(point) {
                    cx.emit(CodeViewEvent::PointerMoved {
                        position,
                        point,
                        ctrl,
                    });
                }
            }
            None => {
                if self.pointer.take().is_some() {
                    cx.emit(CodeViewEvent::PointerLeft);
                }
            }
        }
    }

    pub(super) fn refresh_link_pointer(&mut self, cx: &mut Context<Self>) {
        self.modifiers_changed(self.link_pointer_modifier, cx);
    }

    /// #40：修饰键变化时，在上一次的指针位置重发 `PointerMoved`（按下 Ctrl 不动鼠标也出现下划线）。
    pub(crate) fn modifiers_changed(&mut self, ctrl: bool, cx: &mut Context<Self>) {
        if let Some(point) = self.pointer {
            self.pointer_moved(Some(point), ctrl, cx);
        }
    }

    /// #40：指针下是否显示手形光标（`Ctrl+悬停` 在可跳转的标识符上）。
    pub fn set_link_cursor(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.link_cursor != on {
            self.link_cursor = on;
            cx.notify();
        }
    }

    /// #40：语义同名高亮接管单词高亮。`Some(has)`：停用文本单词高亮（选区相似匹配不受影响），
    /// `hasWordHighlights` 取 `has`；`None`：回到文本模式（#20，非 C# 文件与近似结果）。
    pub fn set_semantic_word_highlights(&mut self, state: Option<bool>, cx: &mut Context<Self>) {
        if self.semantic_words == state {
            return;
        }
        let mode_changed = self.semantic_words.is_some() != state.is_some();
        self.semantic_words = state;
        if mode_changed {
            self.update_occurrences(cx);
        }
        cx.notify();
    }

    /// 语义同名高亮的状态（见 [`Self::set_semantic_word_highlights`]）。
    pub fn semantic_word_highlights(&self) -> Option<bool> {
        self.semantic_words
    }

    /// 点击行号选中整行（VS Code 行为）。
    pub(crate) fn mouse_down_gutter(
        &mut self,
        point: Point<Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.metrics() else { return };
        let Some(text) = self.text.clone() else {
            return;
        };
        let y = (point.y - self.layout.text.origin.y).to_f64();
        let view = line_at_coord(self.current_top() + y / m.line_height, &m, &self.zones);
        let line = self.doc_line(view);
        // 折叠控件列：点击切换该行开始的折叠（优先处理审查重构折叠）。
        let x = f32::from(point.x - self.layout.gutter.origin.x);
        if self.layout.fold_column.contains(&x) {
            if self.review.is_refactor_header(line) {
                self.toggle_review_refactor_fold(line, cx);
                return;
            }
            if self.folding.header(line).is_some() {
                if self.folding.toggle_header(line) {
                    self.folds_changed(cx);
                }
                return;
            }
        }
        let unit = line_unit(&TextLines(&*text), line);
        let sel = if shift {
            let a = self.cursor.selection.anchor;
            extend_by_unit((a, a), unit)
        } else {
            Selection::new(unit.0, unit.1)
        };
        // #52：行号栏上的整行选择回到单光标。
        self.secondary.clear();
        self.column_select = None;
        self.match_session = None;
        self.cursor.set(sel);
        self.drag = Some(Drag::Text {
            granularity: Granularity::Line,
            origin: if shift {
                (self.cursor.selection.anchor, self.cursor.selection.anchor)
            } else {
                unit
            },
        });
        self.selection_changed(SelectionSource::Mouse, cx);
    }

    pub(crate) fn mouse_drag_text(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        // #52：列选择拖动与“加一段选区”的拖动。
        match self.drag {
            Some(Drag::Column { origin }) => {
                if let Some(p) = self.position_for_point(point) {
                    self.column_select_to(origin, p, cx);
                }
                return;
            }
            Some(Drag::AddedText { origin, index }) => {
                if let Some(p) = self.position_for_point(point) {
                    let mut items = self.selections();
                    let Some(item) = items.get_mut(index).filter(|s| s.anchor == origin) else {
                        self.drag = None;
                        return;
                    };
                    let selection = Selection::new(origin, p);
                    *item = selection;
                    let before_merge = items.len();
                    let merged = self.normalize_selections(items);
                    // 次选区被合并后，鼠标继续延展承接了这段范围的选区。
                    // 未合并时按原下标找，允许关闭重叠合并时存在相同范围。
                    let retained = if merged.len() == before_merge {
                        Some(index)
                    } else {
                        merged.iter().position(|s| {
                            s.start() <= selection.start() && selection.end() <= s.end()
                        })
                    };
                    self.drag = retained.map(|index| Drag::AddedText {
                        origin: merged[index].anchor,
                        index,
                    });
                    self.apply_selections(merged);
                    self.selection_changed(SelectionSource::Mouse, cx);
                }
                return;
            }
            _ => {}
        }
        let Some(Drag::Text {
            granularity,
            origin,
        }) = self.drag
        else {
            return;
        };
        let Some(p) = self.position_for_point(point) else {
            return;
        };
        let Some(text) = self.text.clone() else {
            return;
        };
        let current = match granularity {
            Granularity::Character => (p, p),
            Granularity::Word => {
                let t = TextLines(&*text).line_text(p.line.0).unwrap_or_default();
                let (a, b) = selection::word_range_for_drag(
                    &t,
                    p.column.0 as usize,
                    &self.options.word_separators,
                );
                (pos(p.line.0, a as u64), pos(p.line.0, b as u64))
            }
            Granularity::Line => line_unit(&TextLines(&*text), p.line.0),
        };
        let sel = if granularity == Granularity::Character {
            Selection::new(origin.0, p)
        } else {
            extend_by_unit(origin, current)
        };
        if sel != self.cursor.selection {
            self.cursor.set(sel);
            // 拖出视口时自动滚动（不受 cursorSurroundingLines 影响）。
            if let Some(m) = self.metrics() {
                let view = self.view_line(sel.active.line.0);
                let s = self
                    .scroll
                    .reveal_line(view, Reveal::Nearest, 0, &m, &self.zones);
                if s != self.scroll {
                    self.set_scroll_position(s, false, cx);
                }
            }
            self.selection_changed(SelectionSource::Mouse, cx);
        }
    }

    pub(crate) fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    /// 滚动条轨道点击：`scrollByPage` 时翻页，否则把滑块中心移到点击处（VS Code 行为）。
    pub(crate) fn scrollbar_down(
        &mut self,
        point: Point<Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.metrics() else { return };
        let (bar, thumb) = if vertical {
            (self.layout.vbar, self.layout.vthumb)
        } else {
            (self.layout.hbar, self.layout.hthumb)
        };
        let (Some(bar), Some(thumb)) = (bar, thumb) else {
            return;
        };
        let along = |p: Point<Pixels>, b: Bounds<Pixels>| -> f64 {
            if vertical {
                (p.y - b.origin.y).to_f64()
            } else {
                (p.x - b.origin.x).to_f64()
            }
        };
        let (track, thumb_start, thumb_len) = if vertical {
            (
                bar.size.height.to_f64(),
                along(thumb.origin, bar),
                thumb.size.height.to_f64(),
            )
        } else {
            (
                bar.size.width.to_f64(),
                along(thumb.origin, bar),
                thumb.size.width.to_f64(),
            )
        };
        let at = along(point, bar);
        if at >= thumb_start && at <= thumb_start + thumb_len {
            let grab = at - thumb_start;
            self.drag = Some(if vertical {
                Drag::VThumb { grab }
            } else {
                Drag::HThumb { grab }
            });
            cx.notify();
            return;
        }
        let mut p = self.scroll;
        if self.options.scroll_by_page {
            let dir = if at < thumb_start { -1.0 } else { 1.0 };
            if vertical {
                p.top += dir * m.page_lines() as f64;
            } else {
                p.x += dir * m.viewport_width;
            }
        } else if vertical {
            let total = m.total_lines(&self.zones);
            p.top = scroll::pos_for_thumb(track, m.viewport_lines(), total, at - thumb_len / 2.0);
        } else {
            let total = m.content_width + m.beyond_last_column;
            p.x = scroll::pos_for_thumb(track, m.viewport_width, total, at - thumb_len / 2.0);
        }
        let old_top = self.scroll.top;
        self.set_scroll_position(p, false, cx);
        if vertical {
            self.emit_user_scroll(old_top, cx);
        }
    }

    pub(crate) fn scrollbar_drag(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(m) = self.metrics() else { return };
        match self.drag {
            Some(Drag::VThumb { grab }) => {
                let Some(bar) = self.layout.vbar else { return };
                let at = (point.y - bar.origin.y).to_f64() - grab;
                let total = m.total_lines(&self.zones);
                let top =
                    scroll::pos_for_thumb(bar.size.height.to_f64(), m.viewport_lines(), total, at);
                let old_top = self.scroll.top;
                self.set_scroll_position(
                    ScrollPosition {
                        top,
                        x: self.scroll.x,
                    },
                    false,
                    cx,
                );
                self.emit_user_scroll(old_top, cx);
            }
            Some(Drag::HThumb { grab }) => {
                let Some(bar) = self.layout.hbar else { return };
                let at = (point.x - bar.origin.x).to_f64() - grab;
                let total = m.content_width + m.beyond_last_column;
                let x = scroll::pos_for_thumb(bar.size.width.to_f64(), m.viewport_width, total, at);
                self.set_scroll_position(
                    ScrollPosition {
                        top: self.scroll.top,
                        x,
                    },
                    false,
                    cx,
                );
            }
            _ => {}
        }
    }

    /// 滚轮：`Ctrl` + 滚轮在 `mouseWheelZoom` 时缩放；`Alt` 加速；`Shift` 水平滚动。
    pub(crate) fn wheel(
        &mut self,
        delta: gpui::ScrollDelta,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let lh = self.font.line_height as f64;
        let (dx, dy) = match delta {
            gpui::ScrollDelta::Lines(p) => (p.x as f64 * lh, p.y as f64 * lh),
            gpui::ScrollDelta::Pixels(p) => (p.x.to_f64(), p.y.to_f64()),
        };
        if modifiers.control {
            if self.options.mouse_wheel_zoom && dy != 0.0 {
                let level = self.zoom + if dy > 0.0 { 1 } else { -1 };
                self.set_zoom_level(level, cx);
            }
            return;
        }
        let o = WheelOptions {
            sensitivity: self.options.wheel_sensitivity,
            fast_sensitivity: self.options.fast_scroll_sensitivity,
            predominant_axis: self.options.scroll_predominant_axis,
        };
        let (dx, dy) = scroll::wheel_delta(dx, dy, modifiers.alt, modifiers.shift, &o);
        // 内容随手势移动：向下滚（dy < 0）时视口向下。
        let p = ScrollPosition {
            top: self.scroll.top - dy / lh,
            x: self.scroll.x - dx,
        };
        let pixel_precise = matches!(delta, gpui::ScrollDelta::Pixels(_));
        let old_top = self.scroll.top;
        self.set_scroll_position(p, !pixel_precise, cx);
        if dy != 0.0 {
            self.emit_user_scroll(old_top, cx);
        }
    }

    // ------------------------------------------------------------------ 焦点与插入符闪烁

    pub(crate) fn focus_changed(
        &mut self,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if focused == self.focused {
            return;
        }
        if !focused {
            // #47：失焦时组合串在原位置提交，不留残片。
            self.commit_composition(Some(window), cx);
            // #55：焦点离开编辑器时 `stickyScrollFocused` 一并收回。
            self.sticky.blur();
        }
        self.focused = focused;
        self.caret_visible = true;
        self.blinking = false;
        self.blink_epoch.set(self.blink_epoch.get() + 1);
        if focused {
            self.blame.reset();
            self.start_blink(window, cx);
        }
    }

    pub(crate) fn start_blink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::options::CursorBlinking;
        if self.blinking || !self.focused || self.options.cursor_blinking == CursorBlinking::Solid {
            return;
        }
        self.blinking = true;
        let epoch = self.blink_epoch.clone();
        let mine = epoch.get();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(BLINK_INTERVAL).await;
            if epoch.get() != mine {
                break;
            }
            let alive = this.update(cx, |v, cx| {
                v.caret_visible = !v.caret_visible;
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------ 帧外准备（读文本、装饰、整形、预取）

    pub(crate) fn shape_key(&self, e: &LineEntry) -> ShapeKey {
        ShapeKey {
            hash: e.hash,
            text: e.display.text.clone(),
            runs: e.font_runs.clone(),
            font_generation: self.font.generation,
        }
    }

    /// #47：没有装饰的显示条目（输入法组合行）。
    pub(crate) fn plain_entry(&self, display: DisplayLine, source: Arc<str>) -> LineEntry {
        let len = display.text.len() as u32;
        LineEntry {
            hash: content_hash(&display.text),
            display,
            source,
            merged: None,
            paint_runs: Vec::new(),
            font_runs: Arc::from([(len, 0u8)]),
            xs: RefCell::new(None),
            wrap: RefCell::new(None),
        }
    }

    /// #47：编辑后立即读入并整形一行（事件处理里调用，避免下一帧画占位）。
    pub(crate) fn ensure_line_now(&mut self, line: u64, window: &mut Window) {
        self.ensure_entry(line);
        self.ensure_shaped(line, window);
    }

    /// #47：整形一个不在行缓存里的条目（组合行）。
    pub(crate) fn shape_entry_now(&mut self, entry: &LineEntry, window: &mut Window) {
        let key = self.shape_key(entry);
        if self.shapes.contains(&key) {
            return;
        }
        let shaped = self.shape(entry, window);
        let cost = shaped.glyphs.len() * 48 + entry.display.text.len() + 96;
        self.shapes.insert(key, Rc::new(shaped), cost);
    }

    /// 读一行并构建显示形式与装饰（不整形）。
    fn build_entry(&mut self, line: u64) -> Option<Rc<LineEntry>> {
        let text = self.text.clone()?;
        if line >= text.lines().known {
            return None;
        }
        let source: Arc<str> = read_line(&*text, line)?.into();
        let display = DisplayLine::build(&source, self.options.tab_size, self.render_limit());
        let entry = self.decorate_entry(line, display, source);
        Some(self.store_entry(line, entry))
    }

    fn decorate_entry(&mut self, line: u64, display: DisplayLine, source: Arc<str>) -> LineEntry {
        self.decorations.prepare(line, &source);
        let merged = self.decorations.cached(line).cloned();
        let mut paint_runs = Vec::new();
        let mut font_runs: Vec<(u32, u8)> = Vec::new();
        let total = display.text.len() as u32;
        let mut cursor = 0u32;
        if let Some(m) = &merged {
            for r in &m.runs {
                let a = display.display_for_source(r.range.start);
                let b = display.display_for_source(r.range.end.min(display.rendered_source_len()));
                if a >= b {
                    continue;
                }
                paint_runs.push((a..b, r.style));
                let bits = r.style.bold.unwrap_or(false) as u8
                    | (r.style.italic.unwrap_or(false) as u8) << 1;
                if bits != 0 {
                    if a > cursor {
                        font_runs.push((a - cursor, 0));
                    }
                    font_runs.push((b - a, bits));
                    cursor = b;
                }
            }
        }
        if cursor < total || font_runs.is_empty() {
            font_runs.push((total - cursor, 0));
        }
        LineEntry {
            hash: content_hash(&display.text),
            display,
            source,
            merged,
            paint_runs,
            font_runs: font_runs.into(),
            xs: RefCell::new(None),
            wrap: RefCell::new(None),
        }
    }

    fn store_entry(&mut self, line: u64, entry: LineEntry) -> Rc<LineEntry> {
        // 重建行缓存后仍可复用整形缓存；这时也要重新计入文档宽度。
        if let Some(shaped) = self.shapes.peek(&self.shape_key(&entry)) {
            let xs = self.xs_for(&entry, Some(shaped));
            self.content_width = self
                .content_width
                .max(f64::from(*xs.last().unwrap_or(&0.0)));
        }
        let cost = entry.cache_cost();
        let e = Rc::new(entry);
        self.lines.insert(line, e.clone(), cost);
        e
    }

    /// 准备一行：保证显示形式与装饰最新。返回是否有变化。
    pub(crate) fn ensure_entry(&mut self, line: u64) -> bool {
        match self.lines.peek(&line).cloned() {
            Some(e) => {
                if self.decorations.needs(line) {
                    let entry = self.decorate_entry(line, e.display.clone(), e.source.clone());
                    let changed = entry.paint_runs != e.paint_runs || entry.merged != e.merged;
                    self.store_entry(line, entry);
                    changed
                } else {
                    false
                }
            }
            None => self.build_entry(line).is_some(),
        }
    }

    /// 整形一行（必须在帧外调用）。返回是否新整形了。
    pub(crate) fn ensure_shaped(&mut self, line: u64, window: &mut Window) -> bool {
        let Some(entry) = self.lines.peek(&line).cloned() else {
            return false;
        };
        let key = self.shape_key(&entry);
        if self.shapes.contains(&key) {
            return self.prepare_overlays(&entry, window);
        }
        self.shape_and_store(&entry, key, window);
        self.prepare_overlays(&entry, window);
        true
    }

    pub(crate) fn cached_reveal_row(&self, line: u64) -> Option<RevealRow> {
        let entry = self.lines.peek(&line)?.clone();
        let shaped = self.shapes.peek(&self.shape_key(&entry))?.clone();
        Some((entry, shaped))
    }

    pub(crate) fn prepare_reveal_row(
        &mut self,
        line: u64,
        window: &mut Window,
    ) -> Option<RevealRow> {
        self.ensure_entry(line);
        let entry = self.lines.peek(&line)?.clone();
        let key = self.shape_key(&entry);
        let shaped = match self.shapes.peek(&key) {
            Some(shaped) => shaped.clone(),
            None => self.shape_and_store(&entry, key, window),
        };
        // An overlay's insertion can evict the body from the shared cache.
        // The target frame keeps the same body it just prepared.
        self.prepare_overlays(&entry, window);
        Some((entry, shaped))
    }

    fn shape_and_store(
        &mut self,
        entry: &LineEntry,
        key: ShapeKey,
        window: &mut Window,
    ) -> Rc<Shaped> {
        let shaped = Rc::new(self.shape(entry, window));
        let cost = shaped.cache_cost(entry);
        let xs = self.xs_for(entry, Some(&shaped));
        self.content_width = self.content_width.max(*xs.last().unwrap_or(&0.0) as f64);
        self.shapes.insert(key, shaped.clone(), cost);
        shaped
    }

    fn prepare_overlays(&mut self, entry: &LineEntry, window: &mut Window) -> bool {
        let Some(merged) = &entry.merged else {
            return false;
        };
        let mut changed = false;
        for overlay in &merged.overlays {
            changed |= self.ensure_overlay_shaped(&overlay.text, window);
            if let Some(action) = &overlay.action {
                changed |= self.ensure_overlay_shaped(&action.text, window);
            }
        }
        changed
    }

    fn overlays_need_shape(&self, entry: &LineEntry) -> bool {
        entry.merged.as_ref().is_some_and(|merged| {
            merged.overlays.iter().any(|overlay| {
                !self.shapes.contains(&self.overlay_key(&overlay.text))
                    || overlay.action.as_ref().is_some_and(|action| {
                        !self.shapes.contains(&self.overlay_key(&action.text))
                    })
            })
        })
    }

    pub(crate) fn overlay_parts<'a>(
        &'a self,
        overlay: &'a Overlay,
        start: f32,
    ) -> impl Iterator<Item = OverlayPart<'a>> {
        let primary = self
            .shapes
            .peek(&self.overlay_key(&overlay.text))
            .map(|shaped| OverlayPart {
                x: start,
                shaped: shaped.as_ref(),
                text: &overlay.text,
                command: None,
            });
        let secondary = primary.as_ref().and_then(|primary| {
            let action = overlay.action.as_ref()?;
            let shaped = self.shapes.peek(&self.overlay_key(&action.text))?;
            Some(OverlayPart {
                x: primary.end() + OVERLAY_ACTION_GAP,
                shaped: shaped.as_ref(),
                text: &action.text,
                command: Some(&action.command),
            })
        });
        [primary, secondary].into_iter().flatten()
    }

    pub(crate) fn overlay_key(&self, text: &Arc<str>) -> ShapeKey {
        ShapeKey {
            hash: content_hash(text),
            text: text.clone(),
            runs: Arc::from([(text.len() as u32, 0u8)]),
            font_generation: self.font.generation,
        }
    }

    fn ensure_overlay_shaped(&mut self, text: &Arc<str>, window: &mut Window) -> bool {
        let key = self.overlay_key(text);
        if self.shapes.contains(&key) {
            return false;
        }
        let runs = [TextRun {
            len: text.len(),
            font: self.font.fonts[0].clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let layout = window
            .text_system()
            .layout_line(text, self.font.size, &runs, None);
        let shaped = Shaped {
            glyphs: Vec::new(),
            layout,
        };
        self.shapes
            .insert(key, Rc::new(shaped), text.len() * 48 + 96);
        true
    }

    pub(crate) fn shape(&self, entry: &LineEntry, window: &mut Window) -> Shaped {
        let runs: Vec<TextRun> = entry
            .font_runs
            .iter()
            .filter(|(len, _)| *len > 0)
            .map(|&(len, bits)| TextRun {
                len: len as usize,
                font: self.font.fonts[bits as usize & 3].clone(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let layout =
            window
                .text_system()
                .layout_line(&entry.display.text, self.font.size, &runs, None);
        let glyphs: Vec<(u32, f32)> = layout
            .runs
            .iter()
            .flat_map(|r| {
                r.glyphs
                    .iter()
                    .map(|g| (g.index as u32, f32::from(g.position.x)))
            })
            .collect();
        let mut glyphs = glyphs;
        glyphs.sort_by_key(|g| g.0);
        Shaped { layout, glyphs }
    }

    /// 本行字素簇边界的 x 表：有整形结果时由共享的字形几何按本行 stops 现算（按字体代次备忘），
    /// 否则用等宽近似（占位是短暂状态，不备忘）。长度恒等于本行 stops 数。
    pub(crate) fn xs_for(&self, entry: &LineEntry, shaped: Option<&Shaped>) -> Rc<[f32]> {
        let Some(s) = shaped else {
            return entry
                .display
                .monospace_xs(self.font.cell_width, self.font.letter_spacing)
                .into();
        };
        let generation = self.font.generation;
        if let Some((g, xs)) = &*entry.xs.borrow() {
            if *g == generation {
                return xs.clone();
            }
        }
        let xs: Rc<[f32]> = entry
            .display
            .shaped_xs(
                &s.glyphs,
                f32::from(s.layout.width),
                self.font.letter_spacing,
            )
            .into();
        *entry.xs.borrow_mut() = Some((generation, xs.clone()));
        xs
    }

    /// 绘制后调度空闲准备切片（已调度则跳过）。
    pub(crate) fn schedule_prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prepare_scheduled {
            return;
        }
        self.prepare_scheduled = true;
        cx.spawn_in(window, async move |this, cx| {
            let _ = this.update_in(cx, |v, window, cx| v.prepare_slice(window, cx));
        })
        .detach();
    }

    /// 是否还有可见行或预取行需要准备。
    pub(crate) fn needs_prepare(&self) -> bool {
        !self.wrap.pending.is_empty() || self.pending_lines().next().is_some()
    }

    fn prefetch_range(&self) -> Range<u64> {
        let n = self.visible.end.saturating_sub(self.visible.start).max(1);
        let count = self.line_count();
        if self.direction >= 0 {
            self.visible.end..(self.visible.end + n).min(count)
        } else {
            self.visible.start.saturating_sub(n)..self.visible.start
        }
    }

    /// 需要准备的行（文档行）：先可见行，再沿滚动方向预取一屏，再反方向半屏（按屏幕行计）。
    fn pending_lines(&self) -> impl Iterator<Item = u64> + '_ {
        let count = self.line_count();
        let n = self.visible.end.saturating_sub(self.visible.start).max(1);
        let ahead = self.prefetch_range();
        let behind = if self.direction >= 0 {
            self.visible.start.saturating_sub(n / 2)..self.visible.start
        } else {
            self.visible.end..(self.visible.end + n / 2).min(count)
        };
        let known = self.text.as_ref().map_or(0, |t| t.lines().known);
        // #55：粘性行多半在视口之外，也要读文本与整形，否则粘性区一直画占位。
        let sticky: Vec<u64> = self.sticky.lines().iter().map(|l| l.line).collect();
        sticky
            .into_iter()
            .chain(
                self.visible
                    .clone()
                    .chain(ahead)
                    .chain(behind)
                    // `self.visible` 等都是视觉行区间，必须走 `VisualMap`（含软换行）换算成
                    // 缓冲行，否则软换行开启后视觉行号大于缓冲行号，可见行永远整形不到（整屏灰条）。
                    .map(move |v| self.doc_line(v)),
            )
            .filter(move |l| *l < known)
            .filter(move |l| match self.lines.peek(l) {
                None => true,
                Some(e) => {
                    self.decorations.needs(*l)
                        || !self.shapes.contains(&self.shape_key(e))
                        || self.overlays_need_shape(e)
                }
            })
    }

    /// 一个空闲切片：在预算内读文本、算装饰、整形，可见行优先，然后预取。
    pub fn prepare_slice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_scheduled = false;
        if self.text.is_none() {
            return;
        }
        // #30：空闲整形也要用当前缩放；缩放刚变过就先作废，别把旧度量写回缓存。
        if self.note_scale_factor(window) {
            cx.notify();
        }
        let deadline = Instant::now() + self.slice_budget;
        let mut changed = false;
        // 可见行的文本与装饰先全部到位（很快），保证下一帧至少能画占位。
        // #55：粘性行跟可见行同等对待，整形好之后立刻重绘，粘性区不会一直停在占位上。
        let visible: Vec<u64> = self
            .sticky
            .lines()
            .iter()
            .map(|l| l.line)
            .chain(self.visible.clone().map(|v| self.doc_line(v)))
            .collect();
        for &line in &visible {
            changed |= self.ensure_entry(line);
        }
        let pending: Vec<u64> = self.pending_lines().collect();
        let mut progress = changed;
        let mut out_of_time = false;
        for (i, line) in pending.into_iter().enumerate() {
            // 每片至少推进一行，预算再小也不会原地重排。
            if i > 0 && Instant::now() >= deadline {
                out_of_time = true;
                break;
            }
            let visible = visible.contains(&line);
            let e = self.ensure_entry(line);
            let s = self.ensure_shaped(line, window);
            progress |= e | s;
            if visible {
                changed |= e | s;
            }
        }
        // #58：剩下的预算用来分帧重算换行点（视口宽度变化时最多 30 万行）。
        // 这一步只改映射（滚动条长度、行号位置），不影响已经画出来的那一帧。
        let more_wrap = self.wrap_slice(deadline);
        if changed {
            cx.notify();
        }
        // 读不到的行（例如 #8 尚未索引）不会无限重排：没有进展就等下一帧再试。
        if more_wrap || (out_of_time && progress) {
            if more_wrap {
                cx.notify();
            }
            self.schedule_prepare(window, cx);
        }
    }

    /// #132：跳转落位后的第一帧，在绘制前同步把将要显示的行准备好（读文本、算装饰、整形），
    /// 让目标帧直接是正式字形而不是等宽占位（`F12` 的「画面完成」口径）。布局时调用一次，
    /// 预算内做不完的留给空闲切片（`prepare_slice`）按原样补。
    ///
    /// 可见范围按上一帧的度量估算（跳转不改变视口大小），两端各多备一行；没有度量（首次布局）
    /// 时什么也不做：那一帧本来就还没有目标位置。
    pub(crate) fn prepare_jump(&mut self, window: &mut Window) {
        if self.text.is_none() {
            return;
        }
        let Some(m) = self.metrics() else {
            return;
        };
        let top = self.current_top().clamp(0.0, m.max_top(&self.zones));
        let (first, y0) = ScrollPosition { top, x: 0.0 }.first_visible(&m, &self.zones);
        let rows = ((m.viewport_height - y0) / m.line_height).ceil() as u64 + 1;
        let count = self.line_count();
        let deadline = Instant::now() + self.slice_budget * JUMP_PREPARE_SLICES;
        for (i, view_line) in (first..(first + rows).min(count)).enumerate() {
            // 至少推进一行：预算为 0 时与空闲切片一样，仍然逐帧补。
            if i > 0 && Instant::now() >= deadline {
                break;
            }
            let line = self.doc_line(view_line);
            self.ensure_entry(line);
            self.ensure_shaped(line, window);
        }
    }

    /// 视口位置变化后记录方向与可见范围（prepaint 调用）。
    pub(crate) fn note_visible(&mut self, range: Range<u64>, top: f64) {
        if top > self.last_top {
            self.direction = 1;
        } else if top < self.last_top {
            self.direction = -1;
        }
        self.last_top = top;
        self.visible = range;
        let first = self.doc_line(self.visible.start);
        let last = self.doc_line(self.visible.end.saturating_sub(1));
        let keep = first.saturating_sub(4096)..last + 4096;
        if let Some(pending) = &self.pending_reveal {
            // Keep the cache identity of prepared target rows while painting the old viewport.
            self.decorations
                .retain_near_with_prepared(keep, |line| pending.rows.contains_prepared(line));
        } else {
            self.decorations.retain_near(keep);
        }
    }

    /// #30：检测窗口缩放变化（跨显示器拖动、系统缩放改变、`WM_DPICHANGED`）。
    ///
    /// 缩放变了就把整形结果整体作废：字形光栅化、次像素定位与整形缓存键里的字体代次都跟着缩放走，
    /// 复用旧缩放下的结果会让命中测试与插入符位置错一点。首帧（`scale_factor == 0.0`）只记录，不作废。
    /// 帧开始与每个空闲准备切片开始时各检查一次——否则缩放变更事件与下一帧之间的那次空闲整形会用
    /// 旧的字体代次把缓存补满。返回是否发生了变化。
    pub(crate) fn note_scale_factor(&mut self, window: &Window) -> bool {
        let scale = window.scale_factor();
        if self.font.scale_factor == scale {
            return false;
        }
        let changed = self.font.scale_factor != 0.0;
        self.font.scale_factor = scale;
        if changed {
            self.invalidate_shapes();
        }
        changed
    }

    /// #30：首帧登记窗口几何订阅。`CodeView::new` 拿不到 `Window`（装配时视图先于窗口存在），
    /// 所以在第一次布局时登记：此后跨显示器拖动（`WM_DPICHANGED` → `bounds_changed`）会在**事件
    /// 到达时**就作废整形结果，而不是等到下一帧，空闲切片不会在这中间用旧缩放补缓存。
    pub(crate) fn watch_window_bounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bounds_observer.is_some() {
            return;
        }
        self.bounds_observer = Some(cx.observe_window_bounds(window, |view, window, cx| {
            if view.note_scale_factor(window) {
                // 插入符的逻辑坐标没变，但它换算出来的物理客户区坐标变了：让输入法候选框重新
                // 定位（`vendor/gpui/ROVE_PATCHES.md`「Known gaps」第一条——`WM_DPICHANGED`
                // 本身不会刷新候选框几何）。
                window.invalidate_character_coordinates();
                cx.notify();
            }
        }));
    }

    pub(crate) fn line_number_ready(&mut self, window: &mut Window) {
        self.note_scale_factor(window);
        if self.font.digits.is_some() {
            return;
        }
        let ts = window.text_system();
        let runs = [TextRun {
            len: 10,
            font: self.font.fonts[0].clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let layout = ts.layout_line("0123456789", self.font.size, &runs, None);
        let mut glyphs: [Option<GlyphId>; 10] = [None; 10];
        let mut font_id = FontId(0);
        for run in &layout.runs {
            for g in &run.glyphs {
                if g.index < 10 {
                    glyphs[g.index] = Some(g.id);
                    font_id = run.font_id;
                }
            }
        }
        let advance = f32::from(layout.width) / 10.0;
        self.font.cell_width = advance.max(1.0);
        self.font.digits = Some(Rc::new(Digits {
            font_id,
            glyphs,
            advance,
            ascent: layout.ascent.into(),
            descent: layout.descent.into(),
        }));
    }

    // ------------------------------------------------------------------ 语法着色（#20）

    /// 换语法快照（#9/#94 的分析结果，与当前文本同一版本）。`changed` 来自
    /// `SyntaxUpdate::changed_lines`：`None` 让整层失效（首次解析、丢失基线），`Some(ranges)` 只让这些行
    /// 失效。重算前继续用旧样式绘制；首次结果到达前显示纯文本，到达后一次性替换。
    /// #59：换一份语义着色结果。只让**被覆盖的行**（新旧结果的并集）失效，
    /// 重算前继续用旧样式绘制（不闪烁）。返回失效的行区间，便于测试断言。
    pub fn set_semantic_styles(
        &mut self,
        styles: SemanticStyles,
        cx: &mut Context<Self>,
    ) -> Vec<Range<u64>> {
        let invalid = self.semantic.borrow_mut().update(styles);
        self.invalidate_semantic_lines(&invalid, cx);
        invalid
    }

    /// #59（D9）：换一份不生效的预处理区域（整行区间，半开）。
    pub fn set_inactive_regions(
        &mut self,
        regions: Vec<Range<u64>>,
        cx: &mut Context<Self>,
    ) -> Vec<Range<u64>> {
        let invalid = self.semantic.borrow_mut().update_inactive(regions);
        self.invalidate_semantic_lines(&invalid, cx);
        invalid
    }

    /// #59：语义着色的总开关（设置关闭、语言不是 C#、级别关闭时为假）。
    /// 关掉时清空结果，宿主据此**不再发起查询**。
    pub fn set_semantic_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.semantic.borrow().enabled == enabled {
            return;
        }
        self.semantic.borrow_mut().enabled = enabled;
        let invalid = if enabled {
            Vec::new()
        } else {
            self.semantic.borrow_mut().clear()
        };
        if invalid.is_empty() {
            self.decorations.invalidate(&self.semantic_layer, None);
            cx.notify();
        } else {
            self.invalidate_semantic_lines(&invalid, cx);
        }
    }

    /// 语义着色当前是否生效（级别关闭或开关为假时为假）。
    pub fn semantic_enabled(&self) -> bool {
        self.semantic.borrow().enabled && self.effective_level() == SizeClass::Normal
    }

    fn invalidate_semantic_lines(&mut self, lines: &[Range<u64>], cx: &mut Context<Self>) {
        for r in lines {
            self.decorations
                .invalidate(&self.semantic_layer, Some(r.clone()));
        }
        if !lines.is_empty() {
            self.invalidate_minimap_rows(Some(lines), cx);
            cx.notify();
        }
    }

    pub fn set_syntax(
        &mut self,
        snapshot: Option<Arc<dyn SyntaxSnapshot>>,
        changed: Option<&[LineRange]>,
        cx: &mut Context<Self>,
    ) {
        let folds_of = |s: &Option<super::highlight::SyntaxPair>| {
            s.as_ref().is_some_and(|(s, _)| !s.folds().is_empty())
        };
        let had_folds = folds_of(&self.syntax.borrow().current);
        let text = self.text.clone();
        let invalid = self.syntax.borrow_mut().update(snapshot, text, changed);
        match &invalid {
            None => self.decorations.invalidate(&self.syntax_layer, None),
            Some(ranges) => {
                for r in ranges {
                    self.decorations
                        .invalidate(&self.syntax_layer, Some(r.clone()));
                }
            }
        }
        // #57：注释与字符串的范围由 token 决定，所以变化行的括号也要重算。
        {
            let mut pairs = self.bracket_pairs.borrow_mut();
            match &invalid {
                None => pairs.invalidate_all(),
                Some(ranges) => pairs.note_lines(
                    ranges
                        .iter()
                        .map(|r| super::bracket_pairs::parser::LineEdit {
                            old: r.clone(),
                            new: r.clone(),
                        })
                        .collect(),
                ),
            }
        }
        self.invalidate_minimap_rows(invalid.as_deref(), cx);
        self.last_syntax_invalidation = Some(invalid);
        if had_folds || folds_of(&self.syntax.borrow().current) {
            self.recompute_folds(cx);
        }
        self.sync_bracket_pairs();
        self.update_brackets();
        cx.notify();
    }

    /// 当前的语法快照。
    pub fn syntax_snapshot(&self) -> Option<Arc<dyn SyntaxSnapshot>> {
        self.syntax
            .borrow()
            .current
            .as_ref()
            .map(|(s, _)| s.clone())
    }

    /// 当前显示文本所用的解析版本。编辑会话接管文件时内容相同，文本与解析的版本号可以不同。
    pub fn current_syntax_version(&self) -> Option<Version> {
        let text = self.text.as_ref()?;
        let layer = self.syntax.borrow();
        let (snapshot, analyzed) = layer.current.as_ref()?;
        (layer.pending.is_empty() && Arc::ptr_eq(text, analyzed)).then(|| snapshot.version())
    }

    /// 上一次 [`CodeView::set_syntax`] 让哪些行失效（`Some(None)` 为整层；测试用）。
    pub fn take_syntax_invalidation(&mut self) -> Option<Option<Vec<Range<u64>>>> {
        self.last_syntax_invalidation.take()
    }

    /// 选项、配色与级别变化后，更新各功能层的参数。
    fn apply_feature_options(&mut self) {
        let p = &self.palette;
        {
            let mut syntax = self.syntax.borrow_mut();
            syntax.max_line_length = self.options.max_tokenization_line_length;
            syntax.enabled = self.effective_level() != SizeClass::Huge;
        }
        // #59：语义着色在大文件与超大文件上关闭（`UX_SPEC` §3.1），原因登记在
        // `disabled_features()` 里；超长行同样不着色（`editor.maxTokenizationLineLength`）。
        {
            let level_allows = self.effective_level() == SizeClass::Normal;
            let mut semantic = self.semantic.borrow_mut();
            let max_line_length = self.options.max_tokenization_line_length;
            let opacity = p.unnecessary_code_opacity;
            if (
                semantic.max_line_length,
                semantic.level_allows,
                semantic.unnecessary_opacity,
            ) != (max_line_length, level_allows, opacity)
            {
                semantic.max_line_length = max_line_length;
                semantic.level_allows = level_allows;
                semantic.unnecessary_opacity = opacity;
                self.decorations.invalidate(&self.semantic_layer, None);
            }
        }
        // #57：括号对着色。大文件与超大文件整体关闭（`UX_SPEC` §3.1）。
        {
            let level = self.effective_level();
            let kinds = self.bracket_kinds();
            let mut pairs = self.bracket_pairs.borrow_mut();
            pairs.colors = p.bracket_pairs;
            pairs.enabled = self.options.bracket_pair_colorization;
            pairs.level_allows = level == SizeClass::Normal;
            pairs.independent_pool = self.options.independent_color_pool_per_bracket_type;
            pairs.highlight_active = self.options.highlight_active_bracket_pair;
            // #57 第二部分：参考线也要用这棵树，所以着色关了、参考线开着时照样建树。
            // 只看 `editor.guides.bracketPairs`：它为 `false` 时一条参考线都不画
            //（水平线也归它管），树就不必为参考线而建。
            pairs.guides = self.options.guides_bracket_pairs != super::guides::GuideMode::Off;
            if pairs.limit != self.options.bracket_maximum {
                pairs.limit = self.options.bracket_maximum;
                // 上限变了要重新判定「是不是括号太多」。
                pairs.reset();
            }
            pairs.set_kinds(kinds);
        }
        self.brackets.borrow_mut().1 = TextStyle {
            foreground: p.bracket_match_foreground,
            background: p.bracket_match_background,
            border: p.bracket_match_border,
            ..Default::default()
        };
        let mut o = self.occurrences.borrow_mut();
        o.word = TextStyle {
            background: p.word_highlight_text_background,
            border: p.word_highlight_text_border,
            ..Default::default()
        };
        o.selection = TextStyle {
            background: p.selection_highlight_background,
            border: p.selection_highlight_border,
            ..Default::default()
        };
    }

    // ------------------------------------------------------------------ 文档级别与只读（#20）

    /// 文档级别（UX_SPEC §3.1，由 #17 的打开文档服务给出）。大文件关闭同名高亮与基于语法的折叠，
    /// 超大文件再关闭语法高亮与全部折叠。
    pub fn set_document_level(&mut self, level: SizeClass, cx: &mut Context<Self>) {
        if self.level == level {
            return;
        }
        self.level = level;
        self.minimap.clear(cx);
        if level == SizeClass::Huge {
            self.links.reset();
            self.refresh_link_pointer(cx);
        }
        self.apply_feature_options();
        // #55：大文件与超大文件关闭粘性滚动。
        self.sticky.clear();
        self.sticky_height = 0.0;
        self.decorations.invalidate(&self.syntax_layer, None);
        self.recompute_folds(cx);
        self.update_highlights(cx);
        cx.notify();
    }

    pub fn document_level(&self) -> SizeClass {
        self.level
    }

    /// `editor.largeFileOptimizations` 为假时不启用“大文件”这一级。
    pub(super) fn effective_level(&self) -> SizeClass {
        match self.level {
            SizeClass::Large if !self.options.large_file_optimizations => SizeClass::Normal,
            l => l,
        }
    }

    /// 当前因文档级别被关闭的功能（#22 据此组装状态栏悬停提示）。
    pub fn disabled_features(&self) -> Vec<Feature> {
        match self.effective_level() {
            // #57：括号太多（压缩 JSON、生成代码）时整体关闭着色，原因同样可以查询到。
            SizeClass::Normal => {
                if self.bracket_pairs.borrow().over_limit() {
                    vec![Feature::BracketPairColorization]
                } else {
                    Vec::new()
                }
            }
            SizeClass::Large => vec![
                Feature::Minimap,
                Feature::StickyScroll,
                Feature::BracketPairColorization,
                Feature::OccurrencesHighlight,
                Feature::SemanticHighlighting,
                Feature::SyntaxFolding,
                Feature::BackgroundHighlighting,
            ],
            SizeClass::Huge => vec![
                Feature::Minimap,
                Feature::StickyScroll,
                Feature::BracketPairColorization,
                Feature::OccurrencesHighlight,
                Feature::SemanticHighlighting,
                Feature::SyntaxHighlighting,
                Feature::Folding,
                Feature::WordWrap,
                Feature::Links,
            ],
        }
    }

    /// 只读原因（空为可编辑）。宿主按文档计算：见 [`presented_read_only`] 与“在会话中切换只读模式”。
    pub fn set_read_only(&mut self, reasons: Arc<[ReadOnlyReason]>, cx: &mut Context<Self>) {
        if self.read_only != reasons {
            self.read_only = reasons;
            cx.notify();
        }
    }

    pub fn read_only(&self) -> &[ReadOnlyReason] {
        &self.read_only
    }

    pub fn is_read_only(&self) -> bool {
        !self.read_only.is_empty()
    }

    /// 用户在视图里输入了字符。只读时发出 [`CodeViewEvent::EditBlocked`]（可编辑时字符经输入法接口
    /// 写入，见 `edit.rs`）。
    pub fn typed(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            self.edit_blocked(cx);
        }
    }

    // ------------------------------------------------------------------ 折叠（#20）

    /// 折叠是否可用（`foldingEnabled` 上下文键）。
    pub fn folding_enabled(&self) -> bool {
        self.options.folding && self.effective_level() != SizeClass::Huge && self.text.is_some()
    }

    /// 当前折叠（写回标签的 `ViewState::folds`）。
    pub fn folds(&self) -> Vec<LineRange> {
        self.folding.collapsed()
    }

    /// 恢复保存的折叠（切换标签时，在恢复滚动位置之前调用）。不发事件。
    pub fn set_folds(&mut self, folds: &[LineRange], cx: &mut Context<Self>) {
        if self.folding_enabled() {
            self.folding.restore(folds);
            self.sync_fold_map();
            cx.notify();
        }
    }

    /// 可折叠区间（语法、标记、缩进、注释、手动）。
    pub fn fold_ranges(&self) -> &[FoldRange] {
        self.folding.ranges()
    }

    /// 区间是否已经算出来（后台计算）。
    pub fn folding_ready(&self) -> bool {
        self.folding.is_ready()
    }

    /// 文档行 ↔ 屏幕行映射（R54/R55/R57 共用）。
    pub fn fold_map(&self) -> &FoldMap {
        self.folding.map()
    }

    /// 折叠映射与当前生效的那一份是否已经不同（布局时的快速判断，不克隆）。
    pub(crate) fn fold_map_changed(&self) -> bool {
        *self.folding.map() != self.applied_map
    }

    /// 折叠或行数变化后：重建视觉行映射与嵌入区域，保持视口首行稳定。
    pub(crate) fn sync_fold_map(&mut self) {
        self.links.revisit_viewport();
        let doc_lines = self.doc_line_count();
        // #55：折叠会改变「屏幕行 ↔ 文档行」的对应，粘性行的有效区间随之失效
        //（被折叠掉的父级仍然要出现在粘性区，所以只是重算，不清空）。
        self.sticky.invalidate();
        self.folding.set_doc_lines(doc_lines);
        let map = self.folding.map().clone();
        let grew = self.wrap.map.doc_lines() != doc_lines;
        if map == self.applied_map && !grew {
            self.rebuild_view_zones();
            return;
        }
        // 锚点按**旧**映射取（此时 `self.wrap.map` 还是旧的）。
        let anchor = self.anchor_line();
        self.applied_map = map.clone();
        self.invalidate_minimap_mapping();
        let known = self.wrap.map.doc_lines();
        self.wrap.map.set_doc_lines(doc_lines);
        self.wrap.map.set_folds(map);
        if grew && self.wrap.map.is_wrapping() && doc_lines > known {
            // #8 的索引又读出若干行：只有新增的行要算换行点。
            self.wrap.pending.mark(known..doc_lines);
        }
        self.rebuild_view_zones();
        self.restore_anchor(anchor);
    }

    fn rebuild_view_zones(&mut self) {
        let mut zones = ViewZones::default();
        for (after, h) in self.doc_zones.iter() {
            if !self.folding.map().is_hidden(after) {
                // 嵌入区域落在这一缓冲行的**最后一条**视觉行之下。
                let range = self.wrap.map.visual_range(after);
                zones.set(range.end.saturating_sub(1), h);
            }
        }
        let mut previous = None;
        let height = REFERENCE_LENS_HEIGHT;
        for lens in self.reference_lenses.iter() {
            if previous == Some(lens.line) || self.folding.map().is_hidden(lens.line) {
                continue;
            }
            previous = Some(lens.line);
            if lens.line == 0 {
                zones.set_leading(height);
            } else {
                let prior = self.folding.map().prev_visible(lens.line - 1);
                let last_segment = self.wrap.map.visual_range(prior).end.saturating_sub(1);
                zones.set(last_segment, zones.get(last_segment) + height);
            }
        }
        self.zones = zones;
    }

    fn folds_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_fold_map();
        // 折叠住了光标：光标回到折叠首行（VS Code 行为）。
        let s = self.cursor.selection;
        let map = self.folding.map();
        if map.is_hidden(s.active.line.0) || map.is_hidden(s.anchor.line.0) {
            let line = map.prev_visible(s.active.line.0);
            let p = self.clamp_position(pos(line, s.active.column.0));
            self.cursor.set(Selection::caret(p));
            self.selection_changed(SelectionSource::Api, cx);
        }
        cx.emit(CodeViewEvent::FoldsChanged(self.folding.collapsed().into()));
        cx.notify();
    }

    /// 目标行在折叠里：展开它（跳转、选区接口）。
    pub(crate) fn unfold_to_reveal(&mut self, line: u64, cx: &mut Context<Self>) {
        let review_expanded = self.review.expand_containing(line);
        if review_expanded {
            self.sync_review_folds_to_folding();
        }
        if self.folding.reveal(line) {
            self.folds_changed(cx);
        } else if review_expanded {
            self.sync_fold_map();
            cx.notify();
        }
    }

    /// 上下移动后落进折叠：跳过整段折叠。
    fn skip_folded_lines(&mut self, before: u64) {
        let s = self.cursor.selection;
        let line = s.active.line.0;
        let map = self.folding.map();
        if !map.is_hidden(line) {
            return;
        }
        let target = if line > before {
            map.next_visible(line, self.doc_line_count())
                .unwrap_or_else(|| map.prev_visible(line))
        } else {
            map.prev_visible(line)
        };
        let p = self.clamp_position(pos(target, s.active.column.0));
        let anchor = if s.is_empty() { p } else { s.anchor };
        self.cursor.set(Selection::new(anchor, p));
    }

    /// 折叠首行行尾“⋯”占位标记的 x 范围（相对文本起点）。
    pub(crate) fn placeholder_x(&self, line_end: f32) -> (f32, f32) {
        let cw = self.font.cell_width;
        let start = line_end + cw * 0.6;
        (start, start + cw * 2.6)
    }

    /// 点击折叠首行行尾之后：点在占位标记上，或开启了 `unfoldOnClickAfterEndOfLine`，就展开。
    fn click_unfolds(&mut self, point: Point<Pixels>, line: u64) -> bool {
        if !matches!(self.folding.header(line), Some((_, true))) {
            return false;
        }
        let Some((entry, shaped)) = self.line_geometry(line) else {
            return false;
        };
        let xs = self.xs_for(&entry, shaped.as_deref());
        let end = *xs.last().unwrap_or(&0.0);
        let x = ((point.x - self.layout.text.origin.x).to_f64() + self.scroll.x) as f32;
        let (a, b) = self.placeholder_x(end);
        (a..=b).contains(&x) || (self.options.unfold_on_click_after_end_of_line && x > end)
    }

    /// 后台重算可折叠区间（文本、语言、语法快照、相关设置或级别变化时）。
    pub(crate) fn recompute_folds(&mut self, cx: &mut Context<Self>) {
        self.fold_task += 1;
        let folding = self.folding_enabled();
        if !folding {
            if !self.folding.ranges().is_empty() || !self.folding.collapsed_keys().is_empty() {
                let had_region_headers = self.options.minimap.region_headers
                    && self
                        .folding
                        .ranges()
                        .iter()
                        .any(|range| range.source == super::folding::FoldSource::Region);
                self.folding.clear();
                if had_region_headers {
                    self.invalidate_minimap_mapping();
                }
                self.folds_changed(cx);
            }
            // #55：`editor.folding` 关着时粘性滚动的缩进模型仍然要有区间，所以不在这里返回。
            if !self.sticky_enabled() {
                self.sticky_indent.clear();
                self.sticky.invalidate();
                return;
            }
        }
        let Some(text) = self.text.clone() else {
            return;
        };
        let task = self.fold_task;
        let language = self.language.clone();
        let syntax: Arc<[rove_syntax::Fold]> = self
            .syntax
            .borrow()
            .current
            .as_ref()
            .map_or_else(|| Arc::from([]), |(s, _)| s.folds());
        let strategy = self.options.folding_strategy;
        let tab = self.options.tab_size as usize;
        let syntax_allowed = self.effective_level() == SizeClass::Normal;
        let mut max = self.options.folding_maximum_regions;
        if matches!(language.as_deref(), Some("json" | "jsonc")) {
            max = max.min(self.options.json_max_items_computed);
        }
        // #55：粘性滚动的缩进模型要的是纯缩进区间（与折叠区间同一份文本，一起算）。
        let sticky = self.sticky_enabled();
        let job = cx.background_executor().spawn(async move {
            let len = text.byte_len();
            let mut source = String::with_capacity(len as usize);
            let span =
                rove_base::Span::new(rove_base::ByteOffset(0), rove_base::ByteOffset(len)).ok()?;
            text.visit_chunks(span, &mut |c| source.push_str(c)).ok()?;
            let ranges = folding.then(|| {
                super::folding::compute_ranges(
                    &source,
                    language.as_deref(),
                    &syntax,
                    strategy,
                    tab,
                    syntax_allowed,
                )
            });
            let indent = if sticky {
                super::folding::indentation_ranges(&source, language.as_deref(), tab)
            } else {
                Vec::new()
            };
            Some((ranges, indent))
        });
        cx.spawn(async move |this, cx| {
            let Some((ranges, indent)) = job.await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                if v.fold_task != task {
                    return;
                }
                v.sticky_indent = indent;
                v.sticky.invalidate();
                match ranges {
                    Some(ranges) => {
                        let regions = |ranges: &[FoldRange]| {
                            ranges
                                .iter()
                                .filter(|range| range.source == super::folding::FoldSource::Region)
                                .map(|range| range.start)
                                .collect::<Vec<_>>()
                        };
                        let previous = v
                            .options
                            .minimap
                            .region_headers
                            .then(|| regions(v.folding.ranges()));
                        v.folding.set_computed(ranges, max);
                        if previous.is_some_and(|old| old != regions(v.folding.ranges())) {
                            v.invalidate_minimap_mapping();
                        }
                        v.folds_changed(cx);
                    }
                    None => cx.notify(),
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ 粘性滚动（#55）

    /// 符号树（#26 的 `DocumentSymbols`）。宿主在新版本到达时调用；大纲模型据此计算粘性行。
    pub fn set_symbols(
        &mut self,
        symbols: Option<Arc<rove_syntax::symbols::DocumentSymbols>>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&self.symbols, &symbols) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.symbols = symbols;
        self.sticky.invalidate();
        cx.notify();
    }

    pub fn symbols(&self) -> Option<&Arc<rove_syntax::symbols::DocumentSymbols>> {
        self.symbols.as_ref()
    }

    /// 粘性滚动是否可用：`editor.stickyScroll.enabled` 开启、有文本，且文档级别允许
    /// （UX_SPEC §3.1：大文件与超大文件都关闭，原因见 [`CodeView::disabled_features`]）。
    pub fn sticky_enabled(&self) -> bool {
        self.options.sticky_scroll
            && self.text.is_some()
            && self.effective_level() == SizeClass::Normal
    }

    /// 当前的粘性行（由外到内），没有时为空。
    pub fn sticky_lines(&self) -> &[StickyLine] {
        self.sticky.lines()
    }

    /// 粘性区高度（像素，上一帧）。
    pub fn sticky_height(&self) -> f32 {
        self.sticky_height
    }

    /// 实际生效的粘性滚动模型（三档回退之后）。
    pub fn sticky_model(&self) -> Option<StickyModel> {
        self.sticky.effective_model()
    }

    /// 焦点是否在粘性区（`stickyScrollFocused` 上下文键）。
    pub fn sticky_focused(&self) -> bool {
        self.sticky.focus().is_some()
    }

    /// 粘性区里聚焦的行下标。
    pub fn sticky_focus(&self) -> Option<usize> {
        self.sticky.focus()
    }

    /// 一帧之内更新粘性行：`top` 是本帧的滚动位置（虚拟行）。返回粘性区高度（像素）。
    ///
    /// 粘性区盖住视口顶部，所以作用域链要按「粘性区下面的第一行」算：先用上一帧的行数试算，
    /// 行数变了再算一次（最多两次，收敛）。链本身有行区间缓存，绝大多数帧只是一次区间判断。
    pub(crate) fn update_sticky(&mut self, m: &Metrics, top: f64) -> f32 {
        if !self.sticky_enabled() {
            if !self.sticky.lines().is_empty() || self.sticky.focus().is_some() {
                self.sticky.clear();
            }
            self.sticky_height = 0.0;
            return 0.0;
        }
        let lh = self.font.line_height.max(1.0) as f64;
        // 粘性区最多占视口的一半（VS Code 同样留出正文）。
        let room = ((m.viewport_height / lh / 2.0).floor() as usize).max(1);
        let max = self.options.sticky_scroll_max_line_count.min(room);
        let model = self.options.sticky_scroll_model;
        let doc_lines = self.doc_line_count();
        let mut count = self.sticky.lines().len();
        for _ in 0..2 {
            let view_line = (top + count as f64)
                .floor()
                .max(0.0)
                .min(self.line_count().saturating_sub(1) as f64) as u64;
            let first = self.doc_line(view_line).min(doc_lines.saturating_sub(1));
            let sources = StickySources {
                symbols: self.symbols.as_deref(),
                folds: self.folding.ranges(),
                indent: &self.sticky_indent,
            };
            self.sticky.update(first, max, model, sources);
            let next = self.sticky.lines().len();
            if next == count {
                break;
            }
            count = next;
        }
        self.sticky_height = self.sticky.lines().len() as f32 * self.font.line_height;
        self.sticky_height
    }

    /// 粘性行的水平偏移（像素）：`editor.stickyScroll.scrollWithEditor` 为真时跟着正文横向滚动。
    pub fn sticky_content_offset(&self) -> f32 {
        if self.options.sticky_scroll_with_editor {
            self.scroll.x as f32
        } else {
            0.0
        }
    }

    /// 点击 / 键盘确认一条粘性行：跳到该行并把插入符放在行首（经滚动定位接口，粘性区高度已计入）。
    pub fn go_to_sticky_line(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(sticky) = self.sticky.lines().get(index).copied() else {
            return;
        };
        let p = self.clamp_position(pos(sticky.line, 0));
        self.cursor.set(Selection::caret(p));
        self.selection_changed(SelectionSource::Api, cx);
        self.reveal_line(sticky.line, Reveal::Top, cx);
        cx.notify();
    }

    /// 粘性滚动的命令（`execute` 分发）。
    fn execute_sticky(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match id {
            "editor.action.toggleStickyScroll" => {
                let enabled = !self.options.sticky_scroll;
                self.options.sticky_scroll = enabled;
                if !enabled {
                    self.sticky.clear();
                    self.sticky_height = 0.0;
                }
                self.write_setting("editor.stickyScroll.enabled", Value::Bool(enabled), cx);
            }
            "editor.action.focusStickyScroll" => {
                if self.sticky.focus_first() {
                    window.focus(&self.focus);
                }
            }
            "editor.action.selectNextStickyScrollLine" => {
                self.sticky.move_focus(true);
            }
            "editor.action.selectPreviousStickyScrollLine" => {
                self.sticky.move_focus(false);
            }
            "editor.action.goToFocusedStickyScrollLine" => {
                if let Some(index) = self.sticky.focus() {
                    self.sticky.blur();
                    self.go_to_sticky_line(index, cx);
                }
            }
            "editor.action.selectEditor" => {
                self.sticky.blur();
                window.focus(&self.focus);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// 写回设置（#13 的保留格式写入）。写不进去时只改本视图的内存状态，重载时以文件为准。
    fn write_setting(&self, key: &'static str, value: Value, cx: &mut Context<Self>) {
        let task = self.services.settings.write(
            key.into(),
            rove_config::Scope::default(),
            value,
            rove_base::Cancellation::default(),
        );
        let task = cx.background_executor().spawn(task);
        cx.spawn(async move |_, _| {
            if let Err(e) = task.await {
                eprintln!("{key}: {e}");
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------ 括号匹配与同名高亮（#20）

    /// 选区变化后更新括号匹配与同名高亮。括号对树要先更新：活动括号对以它为准。
    pub(crate) fn update_highlights(&mut self, cx: &mut Context<Self>) {
        self.invalidate_minimap_marks();
        self.sync_bracket_pairs();
        self.update_brackets();
        self.update_occurrences(cx);
    }

    // ------------------------------------------------------------------ 括号对树与着色（#57）

    /// 当前生效的括号定义：`brackets` 决定哪些括号参与匹配，`colorizedBracketPairs`
    /// （未定义时回落到 `brackets`）决定哪些参与着色；两者取并集建同一棵树。
    /// 用户的 `editor.language.brackets` / `editor.language.colorizedBracketPairs` 优先。
    fn bracket_kinds(&self) -> Vec<BracketKind> {
        super::bracket_pairs::kinds_for(
            self.language_config().map(|c| &**c.data()),
            self.options.language_brackets.as_deref(),
            self.options.language_colorized_brackets.as_deref(),
        )
    }

    /// 必要时重新解析括号对树；树变了就让着色层整体失效（重算仍按行懒惰进行，不闪烁）。
    pub(crate) fn sync_bracket_pairs(&mut self) {
        // 不按 `is_dirty` 提前返回：设置或文档级别变化时树要被丢掉，这一步也归 `update` 判断
        //（它自己会在「没变化且已解析过」时立即返回）。
        let Some(text) = self.text.clone() else {
            self.bracket_pairs.borrow_mut().reset();
            return;
        };
        let changed = {
            let syntax = self.syntax.borrow();
            let doc = BracketDoc {
                text: &*text,
                syntax: &syntax,
            };
            let mut pairs = self.bracket_pairs.borrow_mut();
            match &syntax.current {
                None => pairs.update_snapshot(&doc, &text, None),
                Some((snapshot, source))
                    if syntax.pending.is_empty() && Arc::ptr_eq(source, &text) =>
                {
                    pairs.update_snapshot(&doc, &text, Some(snapshot))
                }
                Some(_) => pairs.update(&doc),
            }
        };
        if changed {
            self.decorations.invalidate(&self.bracket_color_layer, None);
        }
    }

    /// 某一行上的括号及其嵌套深度（集成测试与 #56 的概览标尺用）。
    pub fn bracket_depths(&self, line: u64) -> Vec<super::bracket_pairs::query::BracketHit> {
        self.bracket_pairs.borrow().brackets_in_line(line)
    }

    /// 某一行上参与着色的括号：(行内字节区间, 深度, 颜色键)。
    pub fn bracket_colors(&self, line: u64) -> Vec<(Range<u32>, u32, &'static str)> {
        self.bracket_pairs.borrow().colored_keys(line)
    }

    /// 当前高亮的括号对。
    pub fn bracket_match(&self) -> Option<BracketMatch> {
        self.brackets.borrow().0.clone()
    }

    // ------------------------------------------------------------------ 参考线（#57 第二部分）

    /// 一行的源文本：优先用行缓存，没命中再读文本源。
    fn line_source(&self, line: u64) -> Option<Arc<str>> {
        if let Some(entry) = self.lines.peek(&line) {
            return Some(entry.source.clone());
        }
        let text = self.text.as_ref()?;
        super::columns::read_line(&**text, line).map(Arc::from)
    }

    /// 某一行里某个源字节列的**可见列**（Tab 展开、全宽字符算两列）。
    fn visible_column_at(&self, line: u64, column: u32) -> u32 {
        if let Some(entry) = self.lines.peek(&line) {
            return entry.display.visible_column(column);
        }
        // 没命中行缓存（括号对跨过视口时左右括号那一行可能在视口外）：现算，并且只算到这一列
        //（字节数不小于字符数，所以这个上限一定覆盖得到目标列），长行上不白跑整行。
        match self.line_source(line) {
            Some(text) => {
                DisplayLine::build(&text, self.options.tab_size, Some(column as usize + 1))
                    .visible_column(column)
            }
            None => column,
        }
    }

    /// 一行的缩进参考线条数（只对有内容的行返回 `Some`）。
    fn content_levels(&self, line: u64) -> Option<u32> {
        let tab = self.options.tab_size;
        let source = self.line_source(line)?;
        super::guides::indent_columns(&source, tab).map(|c| super::guides::levels(c, tab))
    }

    /// 活动缩进参考线（`editor.guides.highlightActiveIndentation`）。
    ///
    /// `visible` 是当前视口的缓冲行区间：与 VS Code 一样只在可见范围里找块的上下边界，
    /// 代价与视口大小成正比，与文档大小无关。
    pub fn active_indent_guide(&self, visible: Range<u64>) -> Option<super::guides::ActiveIndent> {
        use super::guides::ActiveIndentMode;
        let mode = self.options.highlight_active_indentation;
        if mode == ActiveIndentMode::Off || !self.options.guides_indentation {
            return None;
        }
        // `true` 时让位给括号对参考线标出的活动括号对；`"always"` 两条都画。
        if mode == ActiveIndentMode::On
            && self.options.guides_bracket_pairs != super::guides::GuideMode::Off
            && self.active_guide_pair().is_some()
        {
            return None;
        }
        super::guides::active_indent_guide(
            self.cursor.selection.active.line.0,
            self.doc_line_count(),
            visible,
            GUIDE_SEARCH,
            false,
            &|line| self.content_levels(line),
        )
    }

    /// 光标所在的活动括号对参考线（跨行、配对完整的最内层括号对）。
    pub fn active_guide_pair(&self) -> Option<super::bracket_pairs::query::GuidePair> {
        let a = self.cursor.selection.active;
        self.bracket_pairs
            .borrow()
            .active_guide_pair(a.line.0, a.column.0 as u32)
    }

    /// 可见区间内的括号对参考线（`editor.guides.bracketPairs` /
    /// `editor.guides.bracketPairsHorizontal`），按行升序。
    ///
    /// **`editor.guides.bracketPairs` 说了算**：它为 `false` 时一条都不画，水平线也不画
    /// （VS Code 的 `indentGuides.ts` 只在它不为 `false` 时才去取括号对参考线，所以默认设置
    /// `false` + `"active"` 下什么都看不到）。`bracketPairsHorizontal` 只决定已经要画的那些
    /// 括号对里哪些再加一条水平连接线。
    ///
    /// 可见列要读左右括号那两行的文本，视口内的行走行缓存，跨过视口的括号对每对最多多读两行
    /// （条数等于嵌套层数）。
    pub fn bracket_pair_guides(&self, visible: Range<u64>) -> Vec<super::guides::BracketGuide> {
        use super::guides::GuideMode;
        let mode = self.options.guides_bracket_pairs;
        let horizontal_mode = self.options.guides_bracket_pairs_horizontal;
        if mode == GuideMode::Off || visible.is_empty() {
            return Vec::new();
        }
        let active = self.active_guide_pair();
        // 只画活动的那一对，而光标又不在任何跨行括号对里：不用遍历树了。
        if active.is_none() && mode != GuideMode::On {
            return Vec::new();
        }
        let pairs = self.bracket_pairs.borrow().guide_pairs(visible.clone());
        let mut out = Vec::new();
        for pair in pairs {
            let is_active = active.as_ref() == Some(&pair);
            if !mode.wants(is_active) {
                continue;
            }
            let horizontal = horizontal_mode.wants(is_active);
            let close_source = self.line_source(pair.close.lines);
            let close_is_first = close_source.as_deref().is_none_or(|text| {
                text.find(|c: char| c != ' ' && c != '\t')
                    .is_none_or(|i| i as u32 >= pair.close.columns)
            });
            let geometry = super::guides::PairGeometry {
                open_line: pair.open.lines,
                open_column: self.visible_column_at(pair.open.lines, pair.open.columns),
                close_line: pair.close.lines,
                close_column: self.visible_column_at(pair.close.lines, pair.close.columns),
                close_is_first,
                level: pair.level,
                level_of_kind: pair.level_of_kind,
                active: is_active,
            };
            super::guides::bracket_guide_lines(&geometry, visible.clone(), horizontal, &mut out);
        }
        out.sort_by_key(|g| (g.line, g.column, g.level));
        out
    }

    fn update_brackets(&mut self) {
        let new = self.find_brackets();
        let old = self.brackets.borrow().0.clone();
        if old != new {
            let lines: Vec<u64> = old
                .iter()
                .chain(new.iter())
                .flat_map(|m| m.lines())
                .collect();
            self.brackets.borrow_mut().0 = new;
            for l in lines {
                self.decorations
                    .invalidate(&self.bracket_layer, Some(l..l + 1));
            }
        }
    }

    pub(crate) fn language_config(
        &self,
    ) -> Option<&'static rove_syntax::language_config::CompiledLanguageConfiguration> {
        let language = self.language.as_deref()?;
        rove_syntax::language_config::BuiltinLanguages::shared()
            .0
            .compiled(language)
    }

    fn find_brackets(&self) -> Option<BracketMatch> {
        // #57：`editor.guides.highlightActiveBracketPair` 为假时完全不高亮。
        if !self.options.highlight_active_bracket_pair {
            return None;
        }
        self.find_brackets_at(self.cursor.selection.active, self.options.match_brackets)
    }

    pub(super) fn find_brackets_at(
        &self,
        a: Position,
        mode: super::brackets::MatchBrackets,
    ) -> Option<BracketMatch> {
        {
            // 括号对树可用时一律以它为准：嵌套与未配对的情况比就近扫描准，
            // 而 `editor.matchBrackets`（always / near / never）的语义不变。
            let pairs = self.bracket_pairs.borrow();
            if pairs.has_tree() {
                return pairs.active_pair(a.line.0, a.column.0 as u32, mode);
            }
        }
        let text = self.text.as_ref()?;
        let overrides = self.options.language_brackets.as_ref().map(|pairs| {
            pairs
                .iter()
                .map(|(open, close)| rove_syntax::Pair {
                    open: open.clone(),
                    close: close.clone(),
                })
                .collect::<Vec<_>>()
        });
        let pairs = overrides.as_deref().or_else(|| {
            self.language_config()
                .map(|config| config.data().brackets.as_ref())
        })?;
        // 选区变化也会同步刷新高亮。未建树时，绘制和显式命令共用扫描预算。
        let remaining = Cell::new(brackets::SCAN_BYTES);
        let read = |l: u64| -> Option<Arc<str>> {
            let source = self
                .lines
                .peek(&l)
                .filter(|entry| entry.source.len() as u64 <= remaining.get())
                .map(|e| e.source.clone())
                .or_else(|| {
                    read_line_with_byte_limit(&**text, l, remaining.get()).map(Arc::from)
                })?;
            remaining.set(remaining.get() - source.len() as u64);
            Some(source)
        };
        let syntax = self.syntax.borrow();
        let skip = |l: u64, c: u32| syntax.in_string_or_comment(l, c);
        brackets::find(pairs, a.line.0, a.column.0 as u32, mode, &read, &skip)
    }

    /// `hasWordHighlights` 上下文键的取值。
    pub fn has_word_highlights(&self) -> bool {
        match self.semantic_words {
            Some(has) => has,
            None => self.occurrences.borrow().has_word_highlights(),
        }
    }

    /// 第一行之上的额外空间（像素，缩放前）。查找条打开时留出它的高度，让第一行能滚到查找条下面
    /// （#21，`editor.find.addExtraSpaceOnTop`）。已滚动时同步调整滚动位置，内容不跳动。
    pub fn set_top_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        let inset = inset.max(0.0);
        if (inset - self.top_inset).abs() < f32::EPSILON {
            return;
        }
        let delta = (inset - self.top_inset) as f64;
        self.top_inset = inset;
        let lh = self.font.line_height as f64;
        if self.scroll.top > 0.0 && lh > 0.0 {
            let target = ScrollPosition {
                top: (self.scroll.top + delta / lh).max(0.0),
                x: self.scroll.x,
            };
            self.set_scroll_position(target, false, cx);
        }
        cx.notify();
    }

    pub fn top_inset(&self) -> f32 {
        self.top_inset
    }

    /// 插入符所在的单词（#21 `actions.find` 的种子；与同名高亮用同一套分词规则）。
    pub fn word_at_caret(&self) -> Option<String> {
        let text = self.text.as_ref()?;
        let s = self.cursor.selection;
        let lines = TextLines(&**text);
        let line = lines.line_text(s.active.line.0)?;
        let (a, b) = self
            .word_rule()
            .word_at(&line, s.active.column.0 as usize)?;
        Some(line[a..b].to_string())
    }

    /// #40：`p` 所在的单词（与同名高亮同一套分词规则）：（起始列, 结束列, 文本），UTF-8 字节列。
    pub fn word_range_at(&self, p: Position) -> Option<(u64, u64, String)> {
        self.word_range_at_with_limit(p, u64::MAX)
    }

    pub(crate) fn word_range_at_with_limit(
        &self,
        p: Position,
        max_bytes: u64,
    ) -> Option<(u64, u64, String)> {
        let text = self.text.as_ref()?;
        let line = read_line_with_byte_limit(&**text, p.line.0, max_bytes)?;
        let (a, b) = self.word_rule().word_at(&line, p.column.0 as usize)?;
        Some((a as u64, b as u64, line[a..b].to_string()))
    }

    /// 当前同名高亮的文本（单词或选中文本）。
    pub fn occurrence_text(&self) -> Option<Arc<str>> {
        match &self.occurrences.borrow().target {
            Some(Target::Word { text, .. }) | Some(Target::Selection { text, .. }) => {
                Some(text.clone())
            }
            None => None,
        }
    }

    pub(super) fn word_rule(&self) -> WordRule {
        self.language_config()
            .map(WordRule::Language)
            .unwrap_or_else(|| WordRule::Separators(self.options.word_separators.clone()))
    }

    fn occurrence_target(&self) -> Option<Target> {
        let text = self.text.as_ref()?;
        let s = self.cursor.selection;
        if !s.is_empty() {
            // 跨行选区的相似匹配需要跨行查找，本视图按行匹配，暂不支持（selectionHighlightMultiline）。
            if !self.options.selection_highlight || s.start().line != s.end().line {
                return None;
            }
            let first = s.start().column.0;
            let byte_len = s.end().column.0 - first;
            let max_bytes = MAX_SELECTION_LINE_BYTES.min(
                self.options
                    .selection_highlight_max_length
                    .saturating_mul(4) as u64,
            );
            if byte_len > max_bytes {
                return None;
            }
            let t = self.selected_text()?;
            if t.trim().is_empty()
                || t.chars().count() > self.options.selection_highlight_max_length
            {
                return None;
            }
            return Some(Target::Selection {
                text: t.into(),
                case_sensitive: self.options.selected_text_case_sensitive,
                exclude: (s.start().line.0, first as usize),
            });
        }
        if !self.options.occurrences_highlight
            || self.effective_level() != SizeClass::Normal
            || self.semantic_words.is_some()
        {
            return None;
        }
        let line = read_line_with_byte_limit(&**text, s.active.line.0, MAX_SELECTION_LINE_BYTES)?;
        let rule = self.word_rule();
        let (a, b) = rule.word_at(&line, s.active.column.0 as usize)?;
        Some(Target::Word {
            text: line[a..b].into(),
            rule,
        })
    }

    fn update_occurrences(&mut self, cx: &mut Context<Self>) {
        let target = self.occurrence_target();
        let same = match (&self.occurrences.borrow().target, &target) {
            (None, None) => true,
            (Some(Target::Word { text: a, .. }), Some(Target::Word { text: b, .. })) => a == b,
            (
                Some(Target::Selection {
                    text: a,
                    exclude: x,
                    case_sensitive: c,
                }),
                Some(Target::Selection {
                    text: b,
                    exclude: y,
                    case_sensitive: d,
                }),
            ) => a == b && x == y && c == d,
            _ => false,
        };
        if same {
            self.refresh_minimap_occurrences(self.occurrence_epoch.get(), cx);
            return;
        }
        self.occurrence_epoch.set(self.occurrence_epoch.get() + 1);
        let delay = self.options.occurrences_highlight_delay_ms;
        let deferred = delay > 0 && matches!(target, Some(Target::Word { .. }));
        self.occurrences.borrow_mut().target = if deferred { None } else { target.clone() };
        self.refresh_minimap_occurrences(self.occurrence_epoch.get(), cx);
        self.decorations.invalidate(&self.occurrence_layer, None);
        if deferred {
            let epoch = self.occurrence_epoch.clone();
            let mine = epoch.get();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                if epoch.get() != mine {
                    return;
                }
                let _ = this.update(cx, |v, cx| {
                    v.occurrences.borrow_mut().target = target;
                    v.refresh_minimap_occurrences(mine, cx);
                    v.decorations.invalidate(&v.occurrence_layer, None);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    // ------------------------------------------------------------------ 统计（基准、测试）

    /// 开始/停止记录每帧统计。
    pub fn record_frames(&mut self, on: bool) {
        self.recording = on.then(Vec::new);
    }

    pub fn take_frame_samples(&mut self) -> Vec<FrameStats> {
        self.recording
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn last_frame(&self) -> FrameStats {
        self.last_frame
    }

    pub fn shape_cache_stats(&self) -> CacheStats {
        self.shapes.stats()
    }

    pub fn line_cache_stats(&self) -> CacheStats {
        self.lines.stats()
    }

    /// 调整缓存容量（字节估算，计入内存预算）。
    pub fn set_cache_capacity(&mut self, shape_bytes: usize, line_bytes: usize) {
        self.shapes.set_capacity(shape_bytes);
        self.lines.set_capacity(line_bytes);
    }

    /// 调整空闲准备切片的时间预算（基准用）。
    pub fn set_prepare_budget(&mut self, budget: Duration) {
        self.slice_budget = budget;
    }
}

/// 虚拟行坐标 → 行号（考虑上内边距与嵌入区域）。
pub(crate) fn line_at_coord(coord: f64, m: &Metrics, zones: &ViewZones) -> u64 {
    m.line_at(coord, zones)
}
