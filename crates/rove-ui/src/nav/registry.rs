//! #40 的登记项：命令（VS Code ID）、界面字符串、颜色键与上下文键名。
//!
//! - 设置项（`editor.gotoLocation.*`、`editor.hover.*`、`editor.definitionLinkOpensInPeek`、
//!   `editor.occurrencesHighlight*`）由 `rove_config::register_builtin` 按 compat/SETTINGS.md 登记，这里只读
//!   （[`super::settings::NavSettings`]）；
//! - 默认键位来自 #14 生成的 VS Code 默认键位表（`f12`、`ctrl+k f12`、`ctrl+f12`、`ctrl+k ctrl+i`、`f7` 等），
//!   不重复登记；
//! - `editor.wordHighlight*` 颜色由代码视图（#20）登记，这里只登记悬停卡片与链接的颜色。

use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use rove_theme::{Color, ColorRegistry};
use std::sync::Arc;

pub const REVEAL_DEFINITION: &str = "editor.action.revealDefinition";
pub const REVEAL_DEFINITION_ASIDE: &str = "editor.action.revealDefinitionAside";
pub const GOTO_DECLARATION: &str = "editor.action.goToDeclaration";
pub const GOTO_IMPLEMENTATION: &str = "editor.action.goToImplementation";
/// #60：转到类型定义。VS Code 没有默认键位，命令面板里可用、用户可自行绑定。
pub const GOTO_TYPE_DEFINITION: &str = "editor.action.goToTypeDefinition";
pub const NEXT_SYMBOL: &str = "editor.gotoNextSymbolFromResult";
pub const NEXT_SYMBOL_CANCEL: &str = "editor.gotoNextSymbolFromResult.cancel";
pub const SHOW_HOVER: &str = "editor.action.showHover";
pub const SCROLL_UP_HOVER: &str = "editor.action.scrollUpHover";
pub const SCROLL_DOWN_HOVER: &str = "editor.action.scrollDownHover";
pub const SCROLL_LEFT_HOVER: &str = "editor.action.scrollLeftHover";
pub const SCROLL_RIGHT_HOVER: &str = "editor.action.scrollRightHover";
pub const PAGE_UP_HOVER: &str = "editor.action.pageUpHover";
pub const PAGE_DOWN_HOVER: &str = "editor.action.pageDownHover";
pub const GOTO_TOP_HOVER: &str = "editor.action.goToTopHover";
pub const GOTO_BOTTOM_HOVER: &str = "editor.action.goToBottomHover";
pub const INCREASE_HOVER_VERBOSITY: &str = "editor.action.increaseHoverVerbosityLevel";
pub const DECREASE_HOVER_VERBOSITY: &str = "editor.action.decreaseHoverVerbosityLevel";
pub const WORD_HIGHLIGHT_NEXT: &str = "editor.action.wordHighlight.next";
pub const WORD_HIGHLIGHT_PREV: &str = "editor.action.wordHighlight.prev";
pub const WORD_HIGHLIGHT_TRIGGER: &str = "editor.action.wordHighlight.trigger";

/// 本模块发布的 VS Code 上下文键（KEYBINDINGS.md 的 when 子句用到）。
pub mod context {
    /// 当前编辑器的语言有定义提供方（C#）。`f12` 的 when。
    pub const HAS_DEFINITION: &str = "editorHasDefinitionProvider";
    pub const HAS_DECLARATION: &str = "editorHasDeclarationProvider";
    pub const HAS_IMPLEMENTATION: &str = "editorHasImplementationProvider";
    /// #60：当前编辑器的语言有类型定义提供方（C#）。`editor.action.goToTypeDefinition` 没有默认键位，
    /// 所以这个键不在 KEYBINDINGS.md §6 的清单里；命令面板的可用性与用户自定义键位的 when 用它。
    pub const HAS_TYPE_DEFINITION: &str = "editorHasTypeDefinitionProvider";
    pub const HAS_REFERENCE: &str = "editorHasReferenceProvider";
    pub const HAS_HOVER: &str = "editorHasHoverProvider";
    /// 多候选的符号导航模式（`f12` 循环、`escape` 取消）。
    pub const HAS_SYMBOLS: &str = "hasSymbols";
    /// 悬停卡片可见 / 有焦点（卡片内的键盘导航）。
    pub const HOVER_VISIBLE: &str = "editorHoverVisible";
    pub const HOVER_FOCUSED: &str = "editorHoverFocused";

    /// C# 编辑器发布的“有提供方”键（D2：其他语言只有高亮和折叠，一个都不发布）。
    pub const PROVIDERS: &[&str] = &[
        HAS_DEFINITION,
        HAS_DECLARATION,
        HAS_IMPLEMENTATION,
        // #60：转到类型定义。
        HAS_TYPE_DEFINITION,
        HAS_REFERENCE,
        HAS_HOVER,
    ];
}

/// (命令 ID, 标题字符串 key, 中文标题)。标题取 VS Code 中文语言包的措辞。
pub const OPEN_LINK: &str = "editor.action.openLink";

pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        OPEN_LINK,
        "editor.link.openLabel",
        rove_i18n::zh_cn::EDITOR_LINK_OPEN_LABEL,
    ),
    (
        REVEAL_DEFINITION,
        "nav.command.revealDefinition",
        rove_i18n::zh_cn::MENU_GOTO_DEFINITION,
    ),
    (
        REVEAL_DEFINITION_ASIDE,
        "nav.command.revealDefinitionAside",
        rove_i18n::zh_cn::NAV_COMMAND_REVEAL_DEFINITION_ASIDE,
    ),
    (
        GOTO_DECLARATION,
        "nav.command.goToDeclaration",
        rove_i18n::zh_cn::MENU_GOTO_DECLARATION,
    ),
    (
        GOTO_IMPLEMENTATION,
        "nav.command.goToImplementation",
        rove_i18n::zh_cn::MENU_GOTO_IMPLEMENTATION,
    ),
    (
        GOTO_TYPE_DEFINITION,
        "nav.command.goToTypeDefinition",
        rove_i18n::zh_cn::MENU_GOTO_TYPE_DEFINITION,
    ),
    (
        NEXT_SYMBOL,
        "nav.command.nextSymbol",
        rove_i18n::zh_cn::NAV_COMMAND_NEXT_SYMBOL,
    ),
    (
        NEXT_SYMBOL_CANCEL,
        "nav.command.nextSymbolCancel",
        rove_i18n::zh_cn::NAV_COMMAND_NEXT_SYMBOL_CANCEL,
    ),
    (
        SHOW_HOVER,
        "nav.command.showHover",
        rove_i18n::zh_cn::NAV_COMMAND_SHOW_HOVER,
    ),
    (
        SCROLL_UP_HOVER,
        "nav.command.scrollUpHover",
        rove_i18n::zh_cn::NAV_COMMAND_SCROLL_UP_HOVER,
    ),
    (
        SCROLL_DOWN_HOVER,
        "nav.command.scrollDownHover",
        rove_i18n::zh_cn::NAV_COMMAND_SCROLL_DOWN_HOVER,
    ),
    (
        SCROLL_LEFT_HOVER,
        "nav.command.scrollLeftHover",
        rove_i18n::zh_cn::NAV_COMMAND_SCROLL_LEFT_HOVER,
    ),
    (
        SCROLL_RIGHT_HOVER,
        "nav.command.scrollRightHover",
        rove_i18n::zh_cn::NAV_COMMAND_SCROLL_RIGHT_HOVER,
    ),
    (
        PAGE_UP_HOVER,
        "nav.command.pageUpHover",
        rove_i18n::zh_cn::NAV_COMMAND_PAGE_UP_HOVER,
    ),
    (
        PAGE_DOWN_HOVER,
        "nav.command.pageDownHover",
        rove_i18n::zh_cn::NAV_COMMAND_PAGE_DOWN_HOVER,
    ),
    (
        GOTO_TOP_HOVER,
        "nav.command.goToTopHover",
        rove_i18n::zh_cn::NAV_COMMAND_GO_TO_TOP_HOVER,
    ),
    (
        GOTO_BOTTOM_HOVER,
        "nav.command.goToBottomHover",
        rove_i18n::zh_cn::NAV_COMMAND_GO_TO_BOTTOM_HOVER,
    ),
    (
        INCREASE_HOVER_VERBOSITY,
        "nav.command.increaseHoverVerbosity",
        rove_i18n::zh_cn::NAV_COMMAND_INCREASE_HOVER_VERBOSITY,
    ),
    (
        DECREASE_HOVER_VERBOSITY,
        "nav.command.decreaseHoverVerbosity",
        rove_i18n::zh_cn::NAV_COMMAND_DECREASE_HOVER_VERBOSITY,
    ),
    (
        WORD_HIGHLIGHT_NEXT,
        "nav.command.wordHighlightNext",
        rove_i18n::zh_cn::NAV_COMMAND_WORD_HIGHLIGHT_NEXT,
    ),
    (
        WORD_HIGHLIGHT_PREV,
        "nav.command.wordHighlightPrev",
        rove_i18n::zh_cn::NAV_COMMAND_WORD_HIGHLIGHT_PREV,
    ),
    (
        WORD_HIGHLIGHT_TRIGGER,
        "nav.command.wordHighlightTrigger",
        rove_i18n::zh_cn::NAV_COMMAND_WORD_HIGHLIGHT_TRIGGER,
    ),
];

/// 命令分类（命令面板里显示为“编辑器: …”，与代码视图共用）。
pub const CATEGORY_KEY: &str = "codeView.category";

/// 其余界面字符串（UX_SPEC §2.2、§6.1–§6.3 的措辞：先说发生了什么，不加“错误：”前缀）。
pub const STRINGS: &[(&str, &str)] = &[
    ("editor.link.confirm", rove_i18n::zh_cn::EDITOR_LINK_CONFIRM),
    ("editor.link.cancelLabel", rove_i18n::zh_cn::COMMON_CANCEL),
    (
        "editor.link.copyLabel",
        rove_i18n::zh_cn::EDITOR_LINK_COPY_LABEL,
    ),
    (
        "editor.link.notFound",
        rove_i18n::zh_cn::EDITOR_LINK_NOT_FOUND,
    ),
    (
        "editor.link.followCtrl",
        rove_i18n::zh_cn::EDITOR_LINK_FOLLOW_CTRL,
    ),
    (
        "editor.link.followAlt",
        rove_i18n::zh_cn::EDITOR_LINK_FOLLOW_ALT,
    ),
    ("nav.noDefinition", rove_i18n::zh_cn::NAV_NO_DEFINITION),
    (
        "nav.noDefinition.approximate",
        rove_i18n::zh_cn::NAV_NO_DEFINITION_APPROXIMATE,
    ),
    ("nav.noDeclaration", rove_i18n::zh_cn::NAV_NO_DECLARATION),
    (
        "nav.noDeclaration.approximate",
        rove_i18n::zh_cn::NAV_NO_DECLARATION_APPROXIMATE,
    ),
    (
        "nav.noTypeDefinition",
        rove_i18n::zh_cn::NAV_NO_TYPE_DEFINITION,
    ),
    (
        "nav.noTypeDefinition.approximate",
        rove_i18n::zh_cn::NAV_NO_TYPE_DEFINITION_APPROXIMATE,
    ),
    (
        "nav.noImplementation",
        rove_i18n::zh_cn::NAV_NO_IMPLEMENTATION,
    ),
    (
        "nav.noImplementation.approximate",
        rove_i18n::zh_cn::NAV_NO_IMPLEMENTATION_APPROXIMATE,
    ),
    ("nav.unity.missing", rove_i18n::zh_cn::NAV_UNITY_MISSING),
    ("nav.unity.ambiguous", rove_i18n::zh_cn::NAV_UNITY_AMBIGUOUS),
    ("nav.unity.pending", rove_i18n::zh_cn::NAV_UNITY_PENDING),
    ("nav.unity.invalid", rove_i18n::zh_cn::NAV_UNITY_INVALID),
    ("nav.unity.binary", rove_i18n::zh_cn::NAV_UNITY_BINARY),
    ("nav.unity.changed", rove_i18n::zh_cn::NAV_UNITY_CHANGED),
    (
        "nav.unity.unresolved",
        rove_i18n::zh_cn::NAV_UNITY_UNRESOLVED,
    ),
    (
        "nav.approximateJump",
        rove_i18n::zh_cn::NAV_APPROXIMATE_JUMP,
    ),
    ("nav.noMetadata", rove_i18n::zh_cn::NAV_NO_METADATA),
    ("nav.symbolPosition", rove_i18n::zh_cn::NAV_SYMBOL_POSITION),
    (
        "nav.peek.approximateCandidates",
        rove_i18n::zh_cn::NAV_PEEK_APPROXIMATE_CANDIDATES,
    ),
    (
        "nav.peek.approximate",
        rove_i18n::zh_cn::NAV_PEEK_APPROXIMATE,
    ),
    (
        "nav.hover.approximate",
        rove_i18n::zh_cn::NAV_HOVER_APPROXIMATE,
    ),
    ("nav.hover.loading", rove_i18n::zh_cn::COMMON_LOADING),
    ("nav.hover.param", rove_i18n::zh_cn::NAV_HOVER_PARAM),
    ("nav.hover.returns", rove_i18n::zh_cn::NAV_HOVER_RETURNS),
    ("nav.hover.exception", rove_i18n::zh_cn::NAV_HOVER_EXCEPTION),
    ("nav.hover.longLine", rove_i18n::zh_cn::NAV_HOVER_LONG_LINE),
];

/// 悬停卡片与链接的颜色键（VS Code 颜色，默认值取 #10 的默认值表）。
pub const COLORS: &[&str] = &[
    "editorHoverWidget.background",
    "editorHoverWidget.foreground",
    "editorHoverWidget.border",
    "editorHoverWidget.statusBarBackground",
    "editorHoverWidget.highlightForeground",
    "editorLink.activeForeground",
    "descriptionForeground",
    "textCodeBlock.background",
    "widget.shadow",
];

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in COMMANDS {
        match registry.register(
            *id,
            Command {
                title_key: (*title).into(),
                category_key: Some(CATEGORY_KEY.into()),
            },
        ) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    let commands = COMMANDS.iter().map(|(_, k, t)| (*k, *t));
    for (key, text) in STRINGS.iter().copied().chain(commands) {
        match table.register(key, Arc::from(text)) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 登记颜色键；已存在的键跳过（主题或其他视图已登记）。
pub fn register_colors(registry: &mut ColorRegistry) -> Result<()> {
    for key in COLORS {
        if registry.get(key).is_some() {
            continue;
        }
        if let Some(defaults) = rove_theme::defaults::static_defaults(key) {
            registry.register(*key, defaults)?;
        }
    }
    Ok(())
}

/// 悬停卡片与链接的调色板；主题缺键时用默认值表。
#[derive(Clone, Debug, PartialEq)]
pub struct NavColors {
    pub hover_background: Option<Color>,
    pub hover_foreground: Option<Color>,
    pub hover_border: Option<Color>,
    pub hover_status_background: Option<Color>,
    pub hover_highlight: Option<Color>,
    pub link: Option<Color>,
    pub description: Option<Color>,
    pub code_background: Option<Color>,
    pub shadow: Option<Color>,
}

impl NavColors {
    pub fn resolve(theme: &dyn rove_theme::Theme, kind: rove_theme::ThemeKind) -> Self {
        let get = |key: &str| match theme.color(key) {
            Ok(c) => c,
            Err(_) => rove_theme::defaults::static_defaults(key).and_then(|d| d.for_kind(kind)),
        };
        Self {
            hover_background: get("editorHoverWidget.background"),
            hover_foreground: get("editorHoverWidget.foreground"),
            hover_border: get("editorHoverWidget.border"),
            hover_status_background: get("editorHoverWidget.statusBarBackground"),
            hover_highlight: get("editorHoverWidget.highlightForeground"),
            link: get("editorLink.activeForeground"),
            description: get("descriptionForeground"),
            code_background: get("textCodeBlock.background"),
            shadow: get("widget.shadow"),
        }
    }
}

/// 本模块命令的 GPUI action；由工作台的导航宿主处理，键位服务按 when 解析后分发。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = nav, no_json)]
pub struct NavAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(NavAction(cmd)) as Box<dyn Action>)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_navigation_commands_strings_and_actions() {
        let mut r = CommandRegistry::default();
        register_commands(&mut r).unwrap();
        // 重复登记（其他消费方先登记了同一个 VS Code 命令）不报错。
        register_commands(&mut r).unwrap();
        let mut t = StringTable::default();
        register_strings(&mut t).unwrap();
        for (id, title, _) in COMMANDS {
            assert!(r.get(id).is_some());
            assert!(t.get(title).is_some(), "{title}");
            assert!(action_for(id).is_some());
        }
        for (key, _) in STRINGS {
            assert!(t.get(key).is_some());
        }
        assert!(action_for("editor.action.goToReferences").is_none());
    }

    #[test]
    fn every_color_key_resolves_to_a_default() {
        let mut registry = ColorRegistry::default();
        register_colors(&mut registry).unwrap();
        for key in COLORS {
            assert!(registry.get(key).is_some(), "{key}");
        }
    }

    /// 默认键位表里的命令都已登记（否则键位服务会忽略这些键位）。
    #[test]
    fn default_keys_reach_registered_commands() {
        let mut r = CommandRegistry::default();
        register_commands(&mut r).unwrap();
        for id in [
            REVEAL_DEFINITION,
            REVEAL_DEFINITION_ASIDE,
            GOTO_IMPLEMENTATION,
            NEXT_SYMBOL,
            NEXT_SYMBOL_CANCEL,
            SHOW_HOVER,
            WORD_HIGHLIGHT_NEXT,
            WORD_HIGHLIGHT_PREV,
            PAGE_DOWN_HOVER,
        ] {
            assert!(r.get(id).is_some(), "{id}");
        }
    }

    /// #60：`editor.action.goToTypeDefinition` 在 VS Code 里没有默认键位，Rove 也不自行分配。
    #[test]
    fn go_to_type_definition_has_no_default_keybinding() {
        let defaults = rove_commands::keybindings::default_rules();
        assert!(
            !defaults
                .iter()
                .any(|d| &*d.rule.command == GOTO_TYPE_DEFINITION),
            "转到类型定义不应有默认键位"
        );
        assert!(
            !crate::keys::module_defaults()
                .iter()
                .any(|r| &*r.command == GOTO_TYPE_DEFINITION),
            "Rove 也不为转到类型定义附加默认键位"
        );
        // 命令本身仍然登记、有 action，所以在命令面板里可用。
        let mut r = CommandRegistry::default();
        register_commands(&mut r).unwrap();
        assert!(r.get(GOTO_TYPE_DEFINITION).is_some());
        assert!(action_for(GOTO_TYPE_DEFINITION).is_some());
    }
}
