//! 代码视图使用的颜色键：登记（VS Code 内置默认值）与解析。
//!
//! 主题（#10）若已登记同名键则跳过；视图解析颜色时先问当前主题，主题未登记或明确未设色时
//! 用这里的默认值，确保在 #10 合并前后都能正确显示。

use rove_base::Result;
use rove_theme::{Color, ColorDefaults, ColorRegistry, Theme, ThemeKind};

const fn rgba(v: u32) -> Option<Color> {
    Some(Color(
        (v >> 24) as u8,
        (v >> 16) as u8,
        (v >> 8) as u8,
        v as u8,
    ))
}

/// (键, 深色, 浅色, 深色高对比, 浅色高对比)。`None` 表示 VS Code 明确不设色。
/// 数值取自 VS Code 1.145 的颜色登记默认值（`editorColorRegistry.ts`、`colorRegistry.ts`）；
/// `editorGutter.background` 跟随 `editor.background`，在解析时处理。
/// 一个颜色键的默认值：(键, 深色, 浅色, 深色高对比, 浅色高对比)。
pub type ColorDefault = (
    &'static str,
    Option<Color>,
    Option<Color>,
    Option<Color>,
    Option<Color>,
);

pub const COLORS: &[ColorDefault] = &[
    (
        "editor.background",
        rgba(0x1E1E1EFF),
        rgba(0xFFFFFFFF),
        rgba(0x000000FF),
        rgba(0xFFFFFFFF),
    ),
    (
        "editor.foreground",
        rgba(0xD4D4D4FF),
        rgba(0x000000FF),
        rgba(0xFFFFFFFF),
        rgba(0x292929FF),
    ),
    (
        "editorLineNumber.foreground",
        rgba(0x858585FF),
        rgba(0x237893FF),
        rgba(0xFFFFFFFF),
        rgba(0x292929FF),
    ),
    (
        "editorLineNumber.activeForeground",
        rgba(0xC6C6C6FF),
        rgba(0x0B216FFF),
        rgba(0xF38518FF),
        rgba(0x0F4A85FF),
    ),
    ("editorLineNumber.dimmedForeground", None, None, None, None),
    ("editorGutter.background", None, None, None, None),
    // #59（D9）：不生效预处理代码的不透明度（alpha 通道即不透明度；高对比度主题不置灰）。
    (
        "editorUnnecessaryCode.opacity",
        rgba(0x000000AA),
        rgba(0x00000077),
        None,
        None,
    ),
    ("editor.lineHighlightBackground", None, None, None, None),
    (
        "editor.lineHighlightBorder",
        rgba(0x282828FF),
        rgba(0xEEEEEEFF),
        rgba(0xF38518FF),
        rgba(0x0F4A85FF),
    ),
    (
        "editor.inactiveLineHighlightBackground",
        None,
        None,
        None,
        None,
    ),
    (
        "editorCursor.foreground",
        rgba(0xAEAFADFF),
        rgba(0x000000FF),
        rgba(0xFFFFFFFF),
        rgba(0x0F4A85FF),
    ),
    ("editorCursor.background", None, None, None, None),
    (
        "editor.selectionBackground",
        rgba(0x264F78FF),
        rgba(0xADD6FFFF),
        rgba(0xFFFFFFFF),
        rgba(0x0F4A85FF),
    ),
    (
        "editor.selectionForeground",
        None,
        None,
        rgba(0x000000FF),
        rgba(0xFFFFFFFF),
    ),
    (
        "editor.inactiveSelectionBackground",
        rgba(0x3A3D41FF),
        rgba(0xE5EBF1FF),
        rgba(0xFFFFFF80),
        rgba(0x0F4A8580),
    ),
    (
        "scrollbar.shadow",
        rgba(0x000000FF),
        rgba(0xDDDDDDFF),
        None,
        None,
    ),
    (
        "scrollbarSlider.background",
        rgba(0x79797966),
        rgba(0x64646466),
        rgba(0x6FC3DF99),
        rgba(0x0F4A8566),
    ),
    (
        "scrollbarSlider.hoverBackground",
        rgba(0x646464B3),
        rgba(0x646464B3),
        rgba(0x6FC3DF80),
        rgba(0x0F4A8580),
    ),
    (
        "scrollbarSlider.activeBackground",
        rgba(0xBFBFBF66),
        rgba(0x00000099),
        rgba(0x6FC3DFFF),
        rgba(0x0F4A85FF),
    ),
];

/// Review Workbench 颜色键常量（适配深色 / 浅色 / 高对比度主题，用户主题与 colorCustomizations 可覆盖）。
pub const REVIEW_HEAT_HIGH_BACKGROUND: &str = "review.heatHighBackground";
pub const REVIEW_HEAT_HIGH_GUTTER: &str = "review.heatHighGutter";
pub const REVIEW_HEAT_MID_BACKGROUND: &str = "review.heatMidBackground";
pub const REVIEW_HEAT_MID_GUTTER: &str = "review.heatMidGutter";
pub const REVIEW_REFACTOR_FOLD_BACKGROUND: &str = "review.refactorFoldBackground";
pub const REVIEW_REFACTOR_FOLD_FOREGROUND: &str = "review.refactorFoldForeground";
pub const REVIEW_BLAST_INNER_NODE: &str = "review.blastInnerNode";
pub const REVIEW_BLAST_OUTER_NODE: &str = "review.blastOuterNode";
pub const REVIEW_SEQUENCE_ADDED: &str = "review.sequenceAdded";
pub const REVIEW_SEQUENCE_REMOVED: &str = "review.sequenceRemoved";

/// Review Workbench 颜色键的默认配色：(键, 深色, 浅色, 深色高对比, 浅色高对比)。
/// 暗色对齐 `2026 Dark` 语义色板（`#f48771` / `#e5ba7d` / `#73c991` / `#242526`），
/// 同步保证浅色与高对比度主题下的清晰可读性。
pub const REVIEW_COLORS: &[ColorDefault] = &[
    // F2：高热行底色（≤14% 透明度）与 3px 热力色带。
    (
        REVIEW_HEAT_HIGH_BACKGROUND,
        rgba(0xF4877124),
        rgba(0xD32F2F1F),
        rgba(0xFF6B6B33),
        rgba(0xB5200D24),
    ),
    (
        REVIEW_HEAT_HIGH_GUTTER,
        rgba(0xF48771FF),
        rgba(0xD32F2FFF),
        rgba(0xFF6B6BFF),
        rgba(0xB5200DFF),
    ),
    // F2：中热行底色（≤10% 透明度）与 3px 热力色带。
    (
        REVIEW_HEAT_MID_BACKGROUND,
        rgba(0xE5BA7D19),
        rgba(0xBF880319),
        rgba(0xFFD27D2E),
        rgba(0x89550320),
    ),
    (
        REVIEW_HEAT_MID_GUTTER,
        rgba(0xE5BA7DFF),
        rgba(0xBF8803FF),
        rgba(0xFFD27DFF),
        rgba(0x895503FF),
    ),
    // F3：纯重构内联折叠胶囊的背景与文字前景色。
    (
        REVIEW_REFACTOR_FOLD_BACKGROUND,
        rgba(0x242526FF),
        rgba(0xEFF1F3FF),
        rgba(0x1F2328FF),
        rgba(0xE8ECF0FF),
    ),
    (
        REVIEW_REFACTOR_FOLD_FOREGROUND,
        rgba(0xA0A6AAFF),
        rgba(0x57606AFF),
        rgba(0xFFFFFFFF),
        rgba(0x0F4A85FF),
    ),
    // F5：影响半径图谱内环（已改，绿）与外环（未改，琥珀）。
    (
        REVIEW_BLAST_INNER_NODE,
        rgba(0x73C991FF),
        rgba(0x2E8B57FF),
        rgba(0x89D185FF),
        rgba(0x1A7F37FF),
    ),
    (
        REVIEW_BLAST_OUTER_NODE,
        rgba(0xE5BA7DFF),
        rgba(0xBF8803FF),
        rgba(0xFFD27DFF),
        rgba(0x9A6700FF),
    ),
    // F6：运行时序 Diff 的新增调用（绿）与短路/移除调用（红）。
    (
        REVIEW_SEQUENCE_ADDED,
        rgba(0x73C991FF),
        rgba(0x2E8B57FF),
        rgba(0x89D185FF),
        rgba(0x1A7F37FF),
    ),
    (
        REVIEW_SEQUENCE_REMOVED,
        rgba(0xF48771FF),
        rgba(0xD32F2FFF),
        rgba(0xFF6B6BFF),
        rgba(0xCF222EFF),
    ),
];

/// #20 使用的颜色键。默认值不在本模块重复，取 #10 生成的 VS Code 默认值表
/// （`rove_theme::defaults::static_defaults`，含派生）；其中 `editor.wordHighlight*` 是 P1 键，
/// 主题服务的 P0 登记表里没有，需经 [`theme_registry`] 一并登记，用户主题才能覆盖它们。
pub const FEATURE_COLORS: &[&str] = &[
    "editorBracketMatch.background",
    "editorBracketMatch.border",
    "editorBracketMatch.foreground",
    "editor.wordHighlightBackground",
    "editor.wordHighlightBorder",
    "editor.wordHighlightStrongBackground",
    "editor.wordHighlightStrongBorder",
    "editor.wordHighlightTextBackground",
    "editor.wordHighlightTextBorder",
    "editor.selectionHighlightBackground",
    "editor.selectionHighlightBorder",
    "editor.foldBackground",
    "editor.foldPlaceholderForeground",
    "editorGutter.foldingControlForeground",
    "editorIndentGuide.background1",
    "editorIndentGuide.background2",
    "editorIndentGuide.background3",
    "editorIndentGuide.background4",
    "editorIndentGuide.background5",
    "editorIndentGuide.background6",
    "editorWhitespace.foreground",
    "editorUnicodeHighlight.border",
    // #47：输入法组合串的下边框。
    "editor.compositionBorder",
    // #52：主光标与次光标（默认都派生自 `editorCursor.*`）。
    "editorMultiCursor.primary.foreground",
    "editorMultiCursor.primary.background",
    "editorMultiCursor.secondary.foreground",
    "editorMultiCursor.secondary.background",
    // #55：粘性滚动（THEME_COLORS.md 的 Editor widget colors）。
    "editorStickyScroll.background",
    "editorStickyScroll.border",
    "editorStickyScroll.shadow",
    "editorStickyScrollGutter.background",
    "editorStickyScrollHover.background",
    // #57：括号对着色（按嵌套深度循环取 1–6，未配对的用 unexpectedBracket）。
    "editorBracketHighlight.foreground1",
    "editorBracketHighlight.foreground2",
    "editorBracketHighlight.foreground3",
    "editorBracketHighlight.foreground4",
    "editorBracketHighlight.foreground5",
    "editorBracketHighlight.foreground6",
    "editorBracketHighlight.unexpectedBracket.foreground",
    // #57 第二部分：括号对参考线与活动缩进参考线。
    "editorBracketPairGuide.background1",
    "editorBracketPairGuide.background2",
    "editorBracketPairGuide.background3",
    "editorBracketPairGuide.background4",
    "editorBracketPairGuide.background5",
    "editorBracketPairGuide.background6",
    "editorBracketPairGuide.activeBackground1",
    "editorBracketPairGuide.activeBackground2",
    "editorBracketPairGuide.activeBackground3",
    "editorBracketPairGuide.activeBackground4",
    "editorBracketPairGuide.activeBackground5",
    "editorBracketPairGuide.activeBackground6",
    "editorIndentGuide.activeBackground1",
    "editorIndentGuide.activeBackground2",
    "editorIndentGuide.activeBackground3",
    "editorIndentGuide.activeBackground4",
    "editorIndentGuide.activeBackground5",
    "editorIndentGuide.activeBackground6",
    // #307：类型声明上方的引用计数。
    "editorCodeLens.foreground",
];

/// 主题服务用的颜色登记表：全部 P0 键，加上代码视图用到的其余键（[`COLORS`]、[`FEATURE_COLORS`]）。
pub fn theme_registry() -> ColorRegistry {
    let mut registry = rove_theme::service::p0_registry();
    register(&mut registry).expect("code view colors");
    crate::find::registry::register_colors(&mut registry).expect("find colors");
    // #40：悬停卡片与 `Ctrl+悬停` 链接的颜色，用户主题也能覆盖。
    crate::nav::registry::register_colors(&mut registry).expect("nav colors");
    // #25：搜索视图。
    crate::search::registry::register_colors(&mut registry).expect("search colors");
    // #41：速览窗口的 16 个 peekView* 键。
    crate::peek::registry::register_colors(&mut registry).expect("peek colors");
    // #29：Markdown 预览样式里的颜色变量（含 markdownAlert.*）。
    crate::markdown::registry::register_colors(&mut registry).expect("markdown colors");
    // #28：欢迎页的三个 welcomePage.* 键。
    crate::welcome::registry::register_colors(&mut registry).expect("welcome colors");
    // #76：「关于」浮层用到的 editorWidget.* / button.* / descriptionForeground。
    crate::about::registry::register_colors(&mut registry).expect("about colors");
    crate::settings_ui::registry::register_colors(&mut registry).expect("settings colors");
    crate::review::registry::register_colors(&mut registry).expect("review colors");
    registry
}

/// 登记颜色键；已存在的键跳过（主题或其他视图已登记）。
pub fn register(registry: &mut ColorRegistry) -> Result<()> {
    let marker_keys = super::minimap::MarkerKind::ALL
        .into_iter()
        .flat_map(|kind| {
            let style = kind.style();
            [Some(style.ruler), style.minimap].into_iter().flatten()
        });
    for key in FEATURE_COLORS
        .iter()
        .copied()
        .chain(super::minimap::PANEL_COLOR_KEYS.iter().copied())
        .chain(marker_keys)
    {
        if registry.get(key).is_some() {
            continue;
        }
        if let Some(defaults) = rove_theme::defaults::static_defaults(key) {
            registry.register(key, defaults)?;
        }
    }
    for &(key, dark, light, hcd, hcl) in COLORS.iter().chain(REVIEW_COLORS.iter()) {
        if registry.get(key).is_some() {
            continue;
        }
        registry.register(
            key,
            ColorDefaults {
                dark,
                light,
                high_contrast_dark: hcd,
                high_contrast_light: hcl,
            },
        )?;
    }
    Ok(())
}

/// 解析后的调色板；主题变化时整体重建，绘制只读这里。
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub background: Color,
    pub foreground: Color,
    pub line_number: Color,
    pub line_number_active: Color,
    pub line_number_dimmed: Color,
    pub gutter_background: Color,
    pub line_highlight_background: Option<Color>,
    pub line_highlight_border: Option<Color>,
    pub inactive_line_highlight_background: Option<Color>,
    pub cursor: Color,
    pub cursor_text: Option<Color>,
    pub selection: Color,
    pub selection_foreground: Option<Color>,
    pub inactive_selection: Color,
    pub scrollbar_shadow: Option<Color>,
    pub slider: Color,
    pub slider_hover: Color,
    pub slider_active: Color,
    // #20
    pub bracket_match_background: Option<Color>,
    pub bracket_match_border: Option<Color>,
    pub bracket_match_foreground: Option<Color>,
    pub word_highlight_text_background: Option<Color>,
    pub word_highlight_text_border: Option<Color>,
    pub selection_highlight_background: Option<Color>,
    pub selection_highlight_border: Option<Color>,
    pub fold_background: Option<Color>,
    pub fold_placeholder_foreground: Option<Color>,
    pub folding_control_foreground: Color,
    /// `editorIndentGuide.background1`–`background6`，按缩进层级循环取。
    pub indent_guides: [Option<Color>; 6],
    /// #57：`editorIndentGuide.activeBackground1`–`activeBackground6`（活动缩进参考线）。
    /// 某一级没设色或完全透明时回落到第 1 级（VS Code 的普通缩进参考线只用 `activeBackground1`）。
    pub indent_guides_active: [Option<Color>; 6],
    /// #57：`editorBracketHighlight.foreground1`–`foreground6` 与未配对括号的颜色。
    pub bracket_pairs: super::bracket_pairs::BracketColors,
    pub whitespace: Option<Color>,
    pub unicode_border: Option<Color>,
    /// #47：`editor.compositionBorder`（输入法组合串下方的线）。
    pub composition_border: Option<Color>,
    /// #52：主光标（`editorMultiCursor.primary.*`，默认派生自 `editorCursor.*`）。
    pub multi_cursor_primary: Color,
    pub multi_cursor_primary_text: Option<Color>,
    /// #52：次光标（`editorMultiCursor.secondary.*`）。
    pub multi_cursor_secondary: Color,
    pub multi_cursor_secondary_text: Option<Color>,
    // #55：粘性滚动。速览窗口把这两个背景键映射到 `peekViewEditorStickyScroll*`（见 #41 的主题适配）。
    pub sticky_background: Color,
    pub sticky_border: Option<Color>,
    pub sticky_shadow: Option<Color>,
    pub sticky_gutter_background: Color,
    pub sticky_hover_background: Option<Color>,
    /// #59（D9）：不生效预处理代码的不透明度（`editorUnnecessaryCode.opacity` 的 alpha）。
    pub unnecessary_code_opacity: Option<u8>,
    /// Review Workbench（F2/F3）：热力图边栏、低饱和行底色与重构折叠胶囊颜色。
    pub review_heat_high_background: Option<Color>,
    pub review_heat_high_gutter: Option<Color>,
    pub review_heat_mid_background: Option<Color>,
    pub review_heat_mid_gutter: Option<Color>,
    pub review_refactor_fold_background: Color,
    pub review_refactor_fold_foreground: Color,
    pub review_refactor_fold_border: Color,
    pub review_refactor_fold_hover_background: Option<Color>,
    pub review_tooltip_background: Color,
    pub review_tooltip_foreground: Color,
    pub review_tooltip_border: Color,
}

/// 完全透明（`#00000000`）在 VS Code 的参考线配色里表示「没设这个颜色」，不是「画成透明」。
fn opaque(color: Option<Color>) -> Option<Color> {
    color.filter(|c| c.3 != 0)
}

fn fallback(key: &str, kind: ThemeKind) -> Option<Color> {
    if FEATURE_COLORS.contains(&key) {
        return rove_theme::defaults::static_defaults(key).and_then(|d| d.for_kind(kind));
    }
    COLORS
        .iter()
        .chain(REVIEW_COLORS.iter())
        .find(|c| c.0 == key)
        .and_then(|&(_, d, l, hcd, hcl)| match kind {
            ThemeKind::Dark => d,
            ThemeKind::Light => l,
            ThemeKind::HighContrastDark => hcd,
            ThemeKind::HighContrastLight => hcl,
        })
}

impl Palette {
    /// 先问主题；主题没有这个键（`NotFound`）时用本模块的默认值。主题明确返回 `None` 表示不设色。
    pub fn resolve(theme: &dyn Theme, kind: ThemeKind) -> Self {
        let get = |key: &str| match theme.color(key) {
            Ok(c) => c,
            Err(_) => fallback(key, kind),
        };
        let background = get("editor.background").unwrap_or(Color(0x1E, 0x1E, 0x1E, 255));
        let foreground = get("editor.foreground").unwrap_or(Color(0xD4, 0xD4, 0xD4, 255));
        let line_number = get("editorLineNumber.foreground").unwrap_or(foreground);
        let selection = get("editor.selectionBackground").unwrap_or(Color(0x26, 0x4F, 0x78, 255));
        let line_highlight_background = get("editor.lineHighlightBackground");
        Self {
            background,
            foreground,
            line_number,
            line_number_active: get("editorLineNumber.activeForeground").unwrap_or(line_number),
            // VS Code：未设色时为前景色的半透明。
            line_number_dimmed: get("editorLineNumber.dimmedForeground").unwrap_or(Color(
                line_number.0,
                line_number.1,
                line_number.2,
                line_number.3 / 2,
            )),
            gutter_background: get("editorGutter.background").unwrap_or(background),
            line_highlight_background,
            line_highlight_border: get("editor.lineHighlightBorder"),
            inactive_line_highlight_background: get("editor.inactiveLineHighlightBackground")
                .or(line_highlight_background),
            cursor: get("editorCursor.foreground").unwrap_or(foreground),
            cursor_text: get("editorCursor.background"),
            selection,
            selection_foreground: get("editor.selectionForeground"),
            inactive_selection: get("editor.inactiveSelectionBackground").unwrap_or(Color(
                selection.0,
                selection.1,
                selection.2,
                selection.3 / 2,
            )),
            scrollbar_shadow: get("scrollbar.shadow"),
            slider: get("scrollbarSlider.background").unwrap_or(Color(0x79, 0x79, 0x79, 0x66)),
            slider_hover: get("scrollbarSlider.hoverBackground")
                .unwrap_or(Color(0x64, 0x64, 0x64, 0xB3)),
            slider_active: get("scrollbarSlider.activeBackground")
                .unwrap_or(Color(0xBF, 0xBF, 0xBF, 0x66)),
            bracket_match_background: get("editorBracketMatch.background"),
            bracket_match_border: get("editorBracketMatch.border"),
            bracket_match_foreground: get("editorBracketMatch.foreground"),
            word_highlight_text_background: get("editor.wordHighlightTextBackground"),
            word_highlight_text_border: get("editor.wordHighlightTextBorder"),
            selection_highlight_background: get("editor.selectionHighlightBackground"),
            selection_highlight_border: get("editor.selectionHighlightBorder"),
            fold_background: get("editor.foldBackground"),
            fold_placeholder_foreground: get("editor.foldPlaceholderForeground"),
            folding_control_foreground: get("editorGutter.foldingControlForeground")
                .unwrap_or(foreground),
            indent_guides: [
                get("editorIndentGuide.background1"),
                get("editorIndentGuide.background2"),
                get("editorIndentGuide.background3"),
                get("editorIndentGuide.background4"),
                get("editorIndentGuide.background5"),
                get("editorIndentGuide.background6"),
            ],
            bracket_pairs: {
                let depth = [
                    get("editorBracketHighlight.foreground1"),
                    get("editorBracketHighlight.foreground2"),
                    get("editorBracketHighlight.foreground3"),
                    get("editorBracketHighlight.foreground4"),
                    get("editorBracketHighlight.foreground5"),
                    get("editorBracketHighlight.foreground6"),
                ];
                // #57 第二部分：参考线颜色按 VS Code 的 themingParticipant 回落——
                // `editorBracketPairGuide.backgroundN` 没设色或完全透明时用同一级的括号颜色
                // 打三成透明度，`activeBackgroundN` 则直接用括号颜色本身。
                let mut guide = [None; super::bracket_pairs::DEPTH_COLORS];
                let mut active_guide = [None; super::bracket_pairs::DEPTH_COLORS];
                for i in 0..super::bracket_pairs::DEPTH_COLORS {
                    guide[i] = opaque(get(super::bracket_pairs::GUIDE_KEYS[i])).or_else(|| {
                        depth[i].map(|c| Color(c.0, c.1, c.2, (c.3 as f32 * 0.3) as u8))
                    });
                    active_guide[i] =
                        opaque(get(super::bracket_pairs::ACTIVE_GUIDE_KEYS[i])).or(depth[i]);
                }
                super::bracket_pairs::BracketColors {
                    depth,
                    unexpected: get("editorBracketHighlight.unexpectedBracket.foreground"),
                    guide,
                    active_guide,
                }
            },
            indent_guides_active: {
                let keys = super::bracket_pairs::ACTIVE_INDENT_KEYS;
                let first = opaque(get(keys[0]));
                std::array::from_fn(|i| opaque(get(keys[i])).or(first))
            },
            whitespace: get("editorWhitespace.foreground"),
            unicode_border: get("editorUnicodeHighlight.border"),
            composition_border: get("editor.compositionBorder"),
            multi_cursor_primary: get("editorMultiCursor.primary.foreground")
                .unwrap_or_else(|| get("editorCursor.foreground").unwrap_or(foreground)),
            multi_cursor_primary_text: get("editorMultiCursor.primary.background")
                .or_else(|| get("editorCursor.background")),
            multi_cursor_secondary: get("editorMultiCursor.secondary.foreground")
                .unwrap_or_else(|| get("editorCursor.foreground").unwrap_or(foreground)),
            multi_cursor_secondary_text: get("editorMultiCursor.secondary.background")
                .or_else(|| get("editorCursor.background")),
            // 未设色时跟随正文背景（VS Code 的默认值也是 `editor.background` 的派生）。
            sticky_background: get("editorStickyScroll.background").unwrap_or(background),
            sticky_border: get("editorStickyScroll.border"),
            sticky_shadow: get("editorStickyScroll.shadow").or(get("scrollbar.shadow")),
            sticky_gutter_background: get("editorStickyScrollGutter.background")
                .unwrap_or(get("editorGutter.background").unwrap_or(background)),
            sticky_hover_background: get("editorStickyScrollHover.background"),
            // #59（D9）：不生效的预处理区域按 `editorUnnecessaryCode.opacity` 的 alpha 变淡。
            unnecessary_code_opacity: super::semantic::opacity_of(
                get("editorUnnecessaryCode.opacity"),
                kind,
            ),
            review_heat_high_background: opaque(get(REVIEW_HEAT_HIGH_BACKGROUND)),
            review_heat_high_gutter: opaque(get(REVIEW_HEAT_HIGH_GUTTER)),
            review_heat_mid_background: opaque(get(REVIEW_HEAT_MID_BACKGROUND)),
            review_heat_mid_gutter: opaque(get(REVIEW_HEAT_MID_GUTTER)),
            review_refactor_fold_background: get(REVIEW_REFACTOR_FOLD_BACKGROUND)
                .or_else(|| fallback(REVIEW_REFACTOR_FOLD_BACKGROUND, kind))
                .unwrap_or(background),
            review_refactor_fold_foreground: get(REVIEW_REFACTOR_FOLD_FOREGROUND)
                .or_else(|| fallback(REVIEW_REFACTOR_FOLD_FOREGROUND, kind))
                .unwrap_or(line_number),
            review_refactor_fold_border: get("menu.border")
                .or_else(|| get("editorWidget.border"))
                .unwrap_or(Color(
                    line_number.0,
                    line_number.1,
                    line_number.2,
                    line_number.3 / 2,
                )),
            review_refactor_fold_hover_background: opaque(get("list.hoverBackground"))
                .or_else(|| opaque(get("toolbar.hoverBackground"))),
            review_tooltip_background: get("menu.background")
                .or_else(|| get("editorHoverWidget.background"))
                .unwrap_or(background),
            review_tooltip_foreground: get("menu.foreground")
                .or_else(|| get("editorHoverWidget.foreground"))
                .unwrap_or(foreground),
            review_tooltip_border: get("menu.border")
                .or_else(|| get("editorHoverWidget.border"))
                .unwrap_or(line_number),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_theme::DefaultTheme;

    #[test]
    fn theme_values_win_and_missing_keys_fall_back() {
        let mut colors = ColorRegistry::default();
        let red = Some(Color(255, 0, 0, 255));
        colors
            .register(
                "editor.background",
                ColorDefaults {
                    dark: red,
                    light: red,
                    high_contrast_dark: red,
                    high_contrast_light: red,
                },
            )
            .unwrap();
        register(&mut colors).unwrap();
        register(&mut colors).unwrap();
        for key in super::super::minimap::PANEL_COLOR_KEYS {
            assert!(colors.get(key).is_some(), "{key} must be registered");
        }
        let theme = DefaultTheme {
            colors,
            kind: ThemeKind::Dark,
        };
        let p = Palette::resolve(&theme, ThemeKind::Dark);
        assert_eq!(Some(p.background), red);
        assert_eq!(p.gutter_background, p.background);
        assert_eq!(p.selection, Color(0x26, 0x4F, 0x78, 255));
        assert_eq!(p.line_highlight_background, None);
        assert_eq!(p.line_highlight_border, Some(Color(0x28, 0x28, 0x28, 255)));
        // 主题完全没有登记时同样可用。
        let empty = DefaultTheme {
            colors: ColorRegistry::default(),
            kind: ThemeKind::Light,
        };
        let p = Palette::resolve(&empty, ThemeKind::Light);
        assert_eq!(p.background, Color(255, 255, 255, 255));
    }

    #[test]
    fn review_color_keys_register_and_resolve_across_all_theme_kinds() {
        let registry = theme_registry();
        let expected_keys = [
            REVIEW_HEAT_HIGH_BACKGROUND,
            REVIEW_HEAT_HIGH_GUTTER,
            REVIEW_HEAT_MID_BACKGROUND,
            REVIEW_HEAT_MID_GUTTER,
            REVIEW_REFACTOR_FOLD_BACKGROUND,
            REVIEW_REFACTOR_FOLD_FOREGROUND,
            REVIEW_BLAST_INNER_NODE,
            REVIEW_BLAST_OUTER_NODE,
            REVIEW_SEQUENCE_ADDED,
            REVIEW_SEQUENCE_REMOVED,
        ];
        for key in expected_keys {
            let defaults = registry
                .get(key)
                .unwrap_or_else(|| panic!("{key} must be registered in theme_registry"));
            for kind in [
                ThemeKind::Dark,
                ThemeKind::Light,
                ThemeKind::HighContrastDark,
                ThemeKind::HighContrastLight,
            ] {
                let color = defaults
                    .for_kind(kind)
                    .unwrap_or_else(|| panic!("{key} missing default for {kind:?}"));
                assert!(color.3 > 0, "{key} for {kind:?} should have non-zero alpha");
            }
        }
        // Dark 2026 restraint check (PRD §3.3): high <= 14% alpha, mid <= 10% alpha.
        let dark = DefaultTheme {
            colors: registry,
            kind: ThemeKind::Dark,
        };
        let p = Palette::resolve(&dark, ThemeKind::Dark);
        let high_bg = p.review_heat_high_background.unwrap();
        let mid_bg = p.review_heat_mid_background.unwrap();
        assert!(f32::from(high_bg.3) / 255.0 <= 0.145);
        assert!(f32::from(mid_bg.3) / 255.0 <= 0.105);
        assert_eq!(
            p.review_heat_high_gutter,
            Some(Color(0xF4, 0x87, 0x71, 0xFF))
        );
        assert_eq!(
            p.review_heat_mid_gutter,
            Some(Color(0xE5, 0xBA, 0x7D, 0xFF))
        );
    }
}
