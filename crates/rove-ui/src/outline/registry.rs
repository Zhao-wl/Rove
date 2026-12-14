//! 大纲、面包屑与转到符号的登记项：命令（VS Code ID）、界面字符串、视图小节。
//! 设置项（`outline.*`、`breadcrumbs.*`）由 `rove_config::register_builtin` 按 compat/SETTINGS.md 登记；
//! 颜色键（`symbolIcon.*`、`breadcrumb*`）是 #10 主题服务登记的 P0 键；默认键位来自 #14 生成的
//! VS Code 默认键位表（`ctrl+shift+o`、`ctrl+shift+;`、`ctrl+shift+.` 等），这里都不重复登记。
use crate::contributions::{Contribution, ContributionRegistry, Placement};
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::{Message, StringTable};
use std::sync::Arc;

/// 大纲小节的视图 ID 与工厂 key（与 VS Code 的视图 ID 相同）。
pub const OUTLINE_VIEW: &str = "outline";

pub const GOTO_SYMBOL: &str = "workbench.action.gotoSymbol";
pub const FOCUS: &str = "breadcrumbs.focus";
pub const FOCUS_AND_SELECT: &str = "breadcrumbs.focusAndSelect";
pub const FOCUS_NEXT: &str = "breadcrumbs.focusNext";
pub const FOCUS_PREVIOUS: &str = "breadcrumbs.focusPrevious";
pub const FOCUS_NEXT_WITH_PICKER: &str = "breadcrumbs.focusNextWithPicker";
pub const FOCUS_PREVIOUS_WITH_PICKER: &str = "breadcrumbs.focusPreviousWithPicker";
pub const REVEAL_FOCUSED: &str = "breadcrumbs.revealFocused";
pub const REVEAL_FOCUSED_ASIDE: &str = "breadcrumbs.revealFocusedFromTreeAside";
pub const SELECT_FOCUSED: &str = "breadcrumbs.selectFocused";
pub const SELECT_EDITOR: &str = "breadcrumbs.selectEditor";
pub const TOGGLE_TO_ON: &str = "breadcrumbs.toggleToOn";
pub const TOGGLE: &str = "breadcrumbs.toggle";
pub const COPY_PATH: &str = "breadcrumbs.copyPath";
pub const OUTLINE_FOCUS: &str = "outline.focus";
pub const OUTLINE_COLLAPSE: &str = "outline.collapse";
pub const OUTLINE_FOLLOW_CURSOR: &str = "outline.followCursor";

/// (命令 ID, 标题字符串 key, 中文标题)
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        GOTO_SYMBOL,
        "outline.command.gotoSymbol",
        rove_i18n::zh_cn::MENU_GOTO_SYMBOL_IN_EDITOR,
    ),
    (
        FOCUS,
        "breadcrumbs.command.focus",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS,
    ),
    (
        FOCUS_AND_SELECT,
        "breadcrumbs.command.focusAndSelect",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS_AND_SELECT,
    ),
    (
        FOCUS_NEXT,
        "breadcrumbs.command.focusNext",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS_NEXT,
    ),
    (
        FOCUS_PREVIOUS,
        "breadcrumbs.command.focusPrevious",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS_PREVIOUS,
    ),
    (
        FOCUS_NEXT_WITH_PICKER,
        "breadcrumbs.command.focusNextWithPicker",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS_NEXT_WITH_PICKER,
    ),
    (
        FOCUS_PREVIOUS_WITH_PICKER,
        "breadcrumbs.command.focusPreviousWithPicker",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_FOCUS_PREVIOUS_WITH_PICKER,
    ),
    (
        REVEAL_FOCUSED,
        "breadcrumbs.command.revealFocused",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_REVEAL_FOCUSED,
    ),
    (
        REVEAL_FOCUSED_ASIDE,
        "breadcrumbs.command.revealFocusedFromTreeAside",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_REVEAL_FOCUSED_FROM_TREE_ASIDE,
    ),
    (
        SELECT_FOCUSED,
        "breadcrumbs.command.selectFocused",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_SELECT_FOCUSED,
    ),
    (
        SELECT_EDITOR,
        "breadcrumbs.command.selectEditor",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_SELECT_EDITOR,
    ),
    (
        TOGGLE_TO_ON,
        "breadcrumbs.command.toggleToOn",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_TOGGLE_TO_ON,
    ),
    (
        TOGGLE,
        "breadcrumbs.command.toggle",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_TOGGLE,
    ),
    (
        COPY_PATH,
        "breadcrumbs.command.copyPath",
        rove_i18n::zh_cn::BREADCRUMBS_COMMAND_COPY_PATH,
    ),
    (
        OUTLINE_FOCUS,
        "outline.command.focus",
        rove_i18n::zh_cn::OUTLINE_COMMAND_FOCUS,
    ),
    (
        OUTLINE_COLLAPSE,
        "outline.command.collapse",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL,
    ),
    (
        OUTLINE_FOLLOW_CURSOR,
        "outline.command.followCursor",
        rove_i18n::zh_cn::OUTLINE_COMMAND_FOLLOW_CURSOR,
    ),
];

/// 界面字符串（UX_SPEC §6.3 的空状态等）。
pub const STRINGS: &[(&str, &str)] = &[
    ("view.outline", rove_i18n::zh_cn::VIEW_OUTLINE),
    ("outline.empty", rove_i18n::zh_cn::OUTLINE_EMPTY),
    ("outline.noEditor", rove_i18n::zh_cn::OUTLINE_NO_EDITOR),
    ("outline.tooLarge", rove_i18n::zh_cn::OUTLINE_TOO_LARGE),
    ("outline.loading", rove_i18n::zh_cn::OUTLINE_LOADING),
    ("outline.noSymbols", rove_i18n::zh_cn::OUTLINE_NO_SYMBOLS),
    ("outline.truncated", rove_i18n::zh_cn::OUTLINE_TRUNCATED),
    ("outline.document", rove_i18n::zh_cn::OUTLINE_DOCUMENT),
    (
        "outline.followCursorOn",
        rove_i18n::zh_cn::OUTLINE_FOLLOW_CURSOR_ON,
    ),
    (
        "outline.followCursorOff",
        rove_i18n::zh_cn::OUTLINE_FOLLOW_CURSOR_OFF,
    ),
    (
        "gotoSymbol.placeholder",
        rove_i18n::zh_cn::GOTO_SYMBOL_PLACEHOLDER,
    ),
    (
        "gotoSymbol.noSymbols",
        rove_i18n::zh_cn::GOTO_SYMBOL_NO_SYMBOLS,
    ),
    (
        "gotoSymbol.noEditor",
        rove_i18n::zh_cn::GOTO_SYMBOL_NO_EDITOR,
    ),
    (
        "gotoSymbol.noResults",
        rove_i18n::zh_cn::GOTO_SYMBOL_NO_RESULTS,
    ),
    ("gotoSymbol.group", "{kind} ({count})"),
    ("breadcrumbs.empty", rove_i18n::zh_cn::BREADCRUMBS_EMPTY),
    ("symbolKind.file", rove_i18n::zh_cn::CATEGORY_FILE),
    ("symbolKind.module", rove_i18n::zh_cn::SYMBOL_KIND_MODULE),
    (
        "symbolKind.namespace",
        rove_i18n::zh_cn::SYMBOL_KIND_NAMESPACE,
    ),
    ("symbolKind.package", rove_i18n::zh_cn::SYMBOL_KIND_PACKAGE),
    ("symbolKind.class", rove_i18n::zh_cn::SYMBOL_KIND_CLASS),
    ("symbolKind.method", rove_i18n::zh_cn::SYMBOL_KIND_METHOD),
    (
        "symbolKind.property",
        rove_i18n::zh_cn::SYMBOL_KIND_PROPERTY,
    ),
    ("symbolKind.field", rove_i18n::zh_cn::SYMBOL_KIND_FIELD),
    (
        "symbolKind.constructor",
        rove_i18n::zh_cn::SYMBOL_KIND_CONSTRUCTOR,
    ),
    ("symbolKind.enum", rove_i18n::zh_cn::SYMBOL_KIND_ENUM),
    (
        "symbolKind.interface",
        rove_i18n::zh_cn::SYMBOL_KIND_INTERFACE,
    ),
    (
        "symbolKind.function",
        rove_i18n::zh_cn::SYMBOL_KIND_FUNCTION,
    ),
    (
        "symbolKind.variable",
        rove_i18n::zh_cn::SYMBOL_KIND_VARIABLE,
    ),
    (
        "symbolKind.constant",
        rove_i18n::zh_cn::SYMBOL_KIND_CONSTANT,
    ),
    ("symbolKind.string", rove_i18n::zh_cn::SYMBOL_KIND_STRING),
    ("symbolKind.number", rove_i18n::zh_cn::SYMBOL_KIND_NUMBER),
    ("symbolKind.boolean", rove_i18n::zh_cn::SYMBOL_KIND_BOOLEAN),
    ("symbolKind.array", rove_i18n::zh_cn::SYMBOL_KIND_ARRAY),
    ("symbolKind.object", rove_i18n::zh_cn::SYMBOL_KIND_OBJECT),
    ("symbolKind.key", rove_i18n::zh_cn::SYMBOL_KIND_KEY),
    ("symbolKind.null", "null"),
    (
        "symbolKind.enumMember",
        rove_i18n::zh_cn::SYMBOL_KIND_ENUM_MEMBER,
    ),
    ("symbolKind.struct", rove_i18n::zh_cn::SYMBOL_KIND_STRUCT),
    ("symbolKind.event", rove_i18n::zh_cn::SYMBOL_KIND_EVENT),
    (
        "symbolKind.operator",
        rove_i18n::zh_cn::SYMBOL_KIND_OPERATOR,
    ),
    (
        "symbolKind.typeParameter",
        rove_i18n::zh_cn::SYMBOL_KIND_TYPE_PARAMETER,
    ),
    (
        "symbolKind.parameter",
        rove_i18n::zh_cn::SYMBOL_KIND_PARAMETER,
    ),
    (
        "symbolKind.document",
        rove_i18n::zh_cn::SYMBOL_KIND_DOCUMENT,
    ),
    ("symbolKind.other", rove_i18n::zh_cn::SYMBOL_KIND_OTHER),
];

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in COMMANDS {
        match registry.register(
            *id,
            Command {
                title_key: (*title).into(),
                category_key: None,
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

/// 资源管理器中的“大纲”小节：顺序 20（打开的编辑器 0、文件夹 10，UX_SPEC §1.3）。
pub fn register_contributions(registry: &mut ContributionRegistry) -> Result<()> {
    registry.register(
        OUTLINE_VIEW,
        Contribution {
            title: Message::key("view.outline"),
            placement: Placement::Sidebar {
                container: crate::shell::catalog::EXPLORER.into(),
            },
            order: 20,
            icon: None,
            command: Some(OUTLINE_FOCUS.into()),
            when: None,
            factory_key: OUTLINE_VIEW.into(),
        },
    )
}

/// 本模块命令的 GPUI action；由窗口（宿主）处理，键位服务按 when 解析后分发。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = outline, no_json)]
pub struct OutlineAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(OutlineAction(cmd)) as Box<dyn Action>)
}
