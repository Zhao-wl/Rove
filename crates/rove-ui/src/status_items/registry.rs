//! #27 的登记项：状态栏条目、命令（VS Code ID）、界面字符串与 GPUI action。
//!
//! - 条目经 #1 的登记机制加入（键名、位置 `StatusRight`、优先级、默认命令），绘制用 #16 的
//!   通用工厂 [`STATUS_FACTORY`]；运行期内容由 `StatusBar::set` 提供，没有内容的条目不显示；
//! - 设置项不在这里登记：`editor.tabSize` / `insertSpaces` / `detectIndentation`、`files.encoding`
//!   / `files.candidateGuessEncodings` 都已由代码视图、编辑核心、文本缓冲或 `compat/SETTINGS.md`
//!   的内置目录登记，本模块只读；
//! - 默认键位同样不在这里：`ctrl+k m`（切换语言模式）、`ctrl+g`（转到行）来自 #14 生成的 VS Code
//!   默认键位表；
//! - `workbench.action.gotoLine` 由 #24 登记、`workbench.action.editor.changeEOL` 由 #49 登记，
//!   本模块只引用它们的 ID，不重复登记（重复时跳过）。

use crate::{
    contributions::{Contribution, ContributionRegistry, Placement},
    shell::catalog::STATUS_FACTORY,
};
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use std::sync::Arc;

// ------------------------------------------------------------------ 条目 ID 与顺序

/// 状态栏条目 ID（`StatusRight`）。`order` 数值越大越靠左，顺序与 VS Code 一致：
/// 行列 → 缩进 → 编码 → 换行符 → 语言 → 只读/超大文件 →（通知铃铛，`i32::MIN`）。
pub const CURSOR: &str = "rove.status.cursor";
pub const INDENT: &str = "rove.status.indentation";
pub const ENCODING: &str = "rove.status.encoding";
pub const EOL: &str = "rove.status.eol";
pub const LANGUAGE: &str = "rove.status.language";
/// 只读与超大文件是同一个条目的两种状态（#22 只提供数据，不另外登记条目）。
pub const READ_ONLY: &str = "rove.status.readOnly";

/// 右侧条目的登记顺序，供装配与测试使用。
pub const ITEMS: [(&str, &str, i32, Option<&str>); 6] = [
    (CURSOR, "status.cursor.name", 100, Some(GOTO_LINE)),
    (INDENT, "status.indent.name", 90, Some(CHANGE_INDENTATION)),
    (ENCODING, "status.encoding.name", 80, Some(CHANGE_ENCODING)),
    (EOL, "status.eol.name", 70, Some(CHANGE_EOL)),
    (
        LANGUAGE,
        "status.language.name",
        60,
        Some(CHANGE_LANGUAGE_MODE),
    ),
    (READ_ONLY, "status.readOnly.name", 50, None),
];

// ------------------------------------------------------------------ 命令 ID

/// #24 登记（转到行/列）；这里只作为光标位置条目的点击目标。
pub const CONFIGURE_LOCALE: &str = "workbench.action.configureLocale";
pub const GOTO_LINE: &str = "workbench.action.gotoLine";
/// #49 登记（更改行尾序列）；带参数 `"\n"` / `"\r\n"` 时直接统一，不带参数时打开选择器。
pub const CHANGE_EOL: &str = "workbench.action.editor.changeEOL";

pub const CHANGE_INDENTATION: &str = "changeEditorIndentation";
pub const INDENT_USING_SPACES: &str = "editor.action.indentUsingSpaces";
pub const INDENT_USING_TABS: &str = "editor.action.indentUsingTabs";
pub const DETECT_INDENTATION: &str = "editor.action.detectIndentation";
pub const CHANGE_ENCODING: &str = "workbench.action.editor.changeEncoding";
pub const CHANGE_LANGUAGE_MODE: &str = "workbench.action.editor.changeLanguageMode";
pub const DETECT_LANGUAGE: &str = "editor.detectLanguage";
pub const LANGUAGE_NOT_DETECTED: &str = "status.language.notDetected";

/// 本模块登记的命令：(ID, 标题字符串 key, 中文标题)。
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        CHANGE_INDENTATION,
        "status.command.changeIndentation",
        rove_i18n::zh_cn::STATUS_COMMAND_CHANGE_INDENTATION,
    ),
    (
        INDENT_USING_SPACES,
        "status.command.indentUsingSpaces",
        rove_i18n::zh_cn::STATUS_COMMAND_INDENT_USING_SPACES,
    ),
    (
        INDENT_USING_TABS,
        "status.command.indentUsingTabs",
        rove_i18n::zh_cn::STATUS_COMMAND_INDENT_USING_TABS,
    ),
    (
        DETECT_INDENTATION,
        "status.command.detectIndentation",
        rove_i18n::zh_cn::STATUS_COMMAND_DETECT_INDENTATION,
    ),
    (
        CHANGE_ENCODING,
        "status.command.changeEncoding",
        rove_i18n::zh_cn::STATUS_COMMAND_CHANGE_ENCODING,
    ),
    (
        CHANGE_LANGUAGE_MODE,
        "status.command.changeLanguageMode",
        rove_i18n::zh_cn::STATUS_COMMAND_CHANGE_LANGUAGE_MODE,
    ),
    (
        DETECT_LANGUAGE,
        "status.command.detectLanguage",
        rove_i18n::zh_cn::STATUS_COMMAND_DETECT_LANGUAGE,
    ),
    (
        CONFIGURE_LOCALE,
        "locale.configure",
        rove_i18n::zh_cn::LOCALE_CONFIGURE,
    ),
];

pub const CATEGORY_KEY: &str = "status.category";

/// 本模块处理的命令（窗口装配按它分流；`CHANGE_EOL` 的无参形式也归这里）。
pub fn is_status_command(id: &str) -> bool {
    id == CHANGE_EOL || COMMANDS.iter().any(|(command, _, _)| *command == id)
}

// ------------------------------------------------------------------ 登记

pub fn register_contributions(r: &mut ContributionRegistry) -> Result<()> {
    for (id, title, order, command) in ITEMS {
        r.register(
            id,
            Contribution {
                title: rove_i18n::Message::key(title),
                placement: Placement::StatusRight,
                order,
                icon: None,
                command: command.map(Arc::from),
                when: None,
                factory_key: STATUS_FACTORY.into(),
            },
        )?;
    }
    Ok(())
}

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

/// 界面字符串（UX_SPEC §1.5、§3.4–§3.6；文字与 VS Code 中文版一致）。
pub const STRINGS: &[(&str, &str)] = &[
    (CATEGORY_KEY, rove_i18n::zh_cn::CODE_VIEW_CATEGORY),
    ("locale.choose", rove_i18n::zh_cn::LOCALE_CHOOSE),
    ("locale.zh", rove_i18n::zh_cn::LOCALE_ZH),
    ("locale.en", "English"),
    ("locale.auto", rove_i18n::zh_cn::LOCALE_AUTO),
    ("locale.restart", rove_i18n::zh_cn::LOCALE_RESTART),
    ("locale.failed", rove_i18n::zh_cn::LOCALE_FAILED),
    // 条目的无障碍名称（悬停提示缺省值）。
    ("status.cursor.name", rove_i18n::zh_cn::STATUS_CURSOR_NAME),
    ("status.indent.name", rove_i18n::zh_cn::STATUS_INDENT_NAME),
    (
        "status.encoding.name",
        rove_i18n::zh_cn::STATUS_ENCODING_NAME,
    ),
    ("status.eol.name", rove_i18n::zh_cn::STATUS_EOL_NAME),
    (
        "status.language.name",
        rove_i18n::zh_cn::STATUS_LANGUAGE_NAME,
    ),
    (
        "status.readOnly.name",
        rove_i18n::zh_cn::STATUS_READ_ONLY_NAME,
    ),
    // 光标位置。
    (
        "status.cursor.position",
        rove_i18n::zh_cn::STATUS_CURSOR_POSITION,
    ),
    (
        "status.unicode.invisible",
        rove_i18n::zh_cn::V11_STATUS_UNICODE_INVISIBLE,
    ),
    (
        "status.unicode.bidi",
        rove_i18n::zh_cn::V11_STATUS_UNICODE_BIDI,
    ),
    (
        "status.unicode.ambiguous",
        rove_i18n::zh_cn::V11_STATUS_UNICODE_AMBIGUOUS,
    ),
    (
        "status.unicode.terminator",
        rove_i18n::zh_cn::V11_STATUS_UNICODE_TERMINATOR,
    ),
    (
        "status.cursor.positionSelected",
        rove_i18n::zh_cn::STATUS_CURSOR_POSITION_SELECTED,
    ),
    (
        "status.cursor.selections",
        rove_i18n::zh_cn::STATUS_CURSOR_SELECTIONS,
    ),
    (
        "status.cursor.selectionsCharacters",
        rove_i18n::zh_cn::STATUS_CURSOR_SELECTIONS_CHARACTERS,
    ),
    (
        "status.cursor.tooltip",
        rove_i18n::zh_cn::STATUS_CURSOR_TOOLTIP,
    ),
    // 缩进。
    (
        "status.indent.spaces",
        rove_i18n::zh_cn::STATUS_INDENT_SPACES,
    ),
    ("status.indent.tabs", rove_i18n::zh_cn::STATUS_INDENT_TABS),
    (
        "status.indent.tooltip",
        rove_i18n::zh_cn::STATUS_INDENT_TOOLTIP,
    ),
    (
        "status.indent.detected",
        rove_i18n::zh_cn::STATUS_INDENT_DETECTED,
    ),
    (
        "status.indent.pick.useSpaces",
        rove_i18n::zh_cn::STATUS_COMMAND_INDENT_USING_SPACES,
    ),
    (
        "status.indent.pick.useTabs",
        rove_i18n::zh_cn::STATUS_COMMAND_INDENT_USING_TABS,
    ),
    (
        "status.indent.pick.detect",
        rove_i18n::zh_cn::STATUS_COMMAND_DETECT_INDENTATION,
    ),
    (
        "status.indent.pick.toSpaces",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INDENTATION_TO_SPACES,
    ),
    (
        "status.indent.pick.toTabs",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INDENTATION_TO_TABS,
    ),
    ("status.indent.pick.size", "{size}"),
    (
        "status.indent.placeholder",
        rove_i18n::zh_cn::STATUS_INDENT_PLACEHOLDER,
    ),
    (
        "status.indent.group.view",
        rove_i18n::zh_cn::STATUS_INDENT_GROUP_VIEW,
    ),
    (
        "status.indent.group.convert",
        rove_i18n::zh_cn::STATUS_INDENT_GROUP_CONVERT,
    ),
    // 编码。
    (
        "status.encoding.tooltip",
        rove_i18n::zh_cn::STATUS_ENCODING_TOOLTIP,
    ),
    (
        "status.encoding.tooltipGuessed",
        rove_i18n::zh_cn::STATUS_ENCODING_TOOLTIP_GUESSED,
    ),
    ("status.encoding.bomSuffix", "{name} with BOM"),
    (
        "status.encoding.placeholder",
        rove_i18n::zh_cn::STATUS_ENCODING_PLACEHOLDER,
    ),
    (
        "status.encoding.reopen",
        rove_i18n::zh_cn::STATUS_ENCODING_REOPEN,
    ),
    (
        "status.encoding.save",
        rove_i18n::zh_cn::STATUS_ENCODING_SAVE,
    ),
    (
        "status.encoding.reopenPlaceholder",
        rove_i18n::zh_cn::STATUS_ENCODING_REOPEN_PLACEHOLDER,
    ),
    (
        "status.encoding.group.configured",
        rove_i18n::zh_cn::STATUS_ENCODING_GROUP_CONFIGURED,
    ),
    (
        "status.encoding.group.guessed",
        rove_i18n::zh_cn::STATUS_ENCODING_GROUP_GUESSED,
    ),
    (
        "status.encoding.group.common",
        rove_i18n::zh_cn::STATUS_ENCODING_GROUP_COMMON,
    ),
    (
        "status.encoding.reopened",
        rove_i18n::zh_cn::STATUS_ENCODING_REOPENED,
    ),
    (
        "status.encoding.reopenFailed",
        rove_i18n::zh_cn::STATUS_ENCODING_REOPEN_FAILED,
    ),
    // 换行符。
    ("status.eol.mixed", rove_i18n::zh_cn::STATUS_EOL_MIXED),
    (
        "status.eol.tooltip",
        rove_i18n::zh_cn::STATUS_EOL_PLACEHOLDER,
    ),
    (
        "status.eol.tooltipMixed",
        rove_i18n::zh_cn::STATUS_EOL_TOOLTIP_MIXED,
    ),
    (
        "status.eol.placeholder",
        rove_i18n::zh_cn::STATUS_EOL_PLACEHOLDER,
    ),
    ("status.eol.toLf", rove_i18n::zh_cn::STATUS_EOL_TO_LF),
    ("status.eol.toCrlf", rove_i18n::zh_cn::STATUS_EOL_TO_CRLF),
    // 语言模式。
    (
        "status.language.tooltip",
        rove_i18n::zh_cn::STATUS_LANGUAGE_TOOLTIP,
    ),
    (
        "status.language.placeholder",
        rove_i18n::zh_cn::STATUS_LANGUAGE_PLACEHOLDER,
    ),
    (
        LANGUAGE_NOT_DETECTED,
        rove_i18n::zh_cn::STATUS_LANGUAGE_NOT_DETECTED,
    ),
    ("status.language.csharp", "C#"),
    ("status.language.json", "JSON"),
    (
        "status.language.jsonc",
        rove_i18n::zh_cn::STATUS_LANGUAGE_JSONC,
    ),
    ("status.language.markdown", "Markdown"),
    ("status.language.xml", "XML"),
    ("status.language.yaml", "YAML"),
    (
        "status.language.plaintext",
        rove_i18n::zh_cn::STATUS_LANGUAGE_PLAINTEXT,
    ),
    ("status.language.hlsl", "HLSL"),
    ("status.language.shaderlab", "ShaderLab"),
    ("status.language.lua", "Lua"),
    ("status.language.proto", "Protobuf"),
    // 只读与超大文件。
    (
        "status.readOnly.text",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_LOCK,
    ),
    (
        "status.readOnly.hugeText",
        rove_i18n::zh_cn::STATUS_READ_ONLY_HUGE_TEXT,
    ),
    (
        "status.readOnly.largeText",
        rove_i18n::zh_cn::STATUS_READ_ONLY_LARGE_TEXT,
    ),
    (
        "status.readOnly.noneDisabled",
        rove_i18n::zh_cn::STATUS_READ_ONLY_NONE_DISABLED,
    ),
    (
        "status.readOnly.disabled",
        rove_i18n::zh_cn::STATUS_READ_ONLY_DISABLED,
    ),
    ("status.readOnly.separator", "、"),
    // 按文件大小关闭的功能名（清单与顺序来自 #8 的 `rove_buffer::disabled_features`）。
    (
        "status.feature.minimap",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_MINIMAP,
    ),
    (
        "status.feature.stickyScroll",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_STICKY_SCROLL,
    ),
    (
        "status.feature.bracketPairColorization",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_BRACKET_PAIR_COLORIZATION,
    ),
    (
        "status.feature.occurrencesHighlight",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_OCCURRENCES_HIGHLIGHT,
    ),
    (
        "status.feature.semanticHighlighting",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SEMANTIC_HIGHLIGHTING,
    ),
    (
        "status.feature.syntaxFolding",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SYNTAX_FOLDING,
    ),
    (
        "status.feature.syntaxHighlighting",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SYNTAX_HIGHLIGHTING,
    ),
    (
        "status.feature.folding",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD,
    ),
    (
        "status.feature.wordWrap",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_WORD_WRAP,
    ),
    (
        "status.feature.replace",
        rove_i18n::zh_cn::FIND_BUTTON_REPLACE,
    ),
];

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    let commands = COMMANDS.iter().map(|(_, key, title)| (*key, *title));
    for (key, text) in STRINGS.iter().copied().chain(commands) {
        match table.register(key, Arc::from(text)) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 本模块命令的 GPUI action（键位服务按命令 ID 分发；窗口在 `status_host` 里处理）。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = status, no_json)]
pub struct StatusAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(command, _, _)| *command == id)
        .map(|(command, _, _)| Box::new(StatusAction(command)) as Box<dyn Action>)
}
