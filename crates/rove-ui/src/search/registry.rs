//! 搜索视图的登记项（#25）：命令（VS Code ID）、界面字符串、颜色键、视图小节与命令的 GPUI action。
//!
//! - `workbench.view.search` / `workbench.action.findInFiles` 由 #16 的工作台登记并打开视图容器，
//!   本模块不重复登记；视图被显示后由宿主把焦点交给查询框；
//! - 设置项 `search.*` 由 `rove_search::settings::register_settings` 登记（`app_settings` 装配）；
//! - 默认键位来自 #14 生成的 VS Code 默认键位表（`f4`、`alt+c`、`delete`…），不重复登记；
//! - #62 的替换命令在同一注册表登记。搜索编辑器属于 P2。
use crate::contributions::{Contribution, ContributionRegistry, Placement};
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::{Message, StringTable};
use rove_theme::ColorRegistry;
use std::sync::Arc;

/// 搜索视图容器里的小节（视图 ID 与工厂 key）。
pub const SEARCH_VIEW: &str = "workbench.view.search.results";

pub const OPEN_RESULT: &str = "search.action.openResult";
pub const OPEN_RESULT_TO_SIDE: &str = "search.action.openResultToSide";
pub const NEXT_RESULT: &str = "search.action.focusNextSearchResult";
pub const PREVIOUS_RESULT: &str = "search.action.focusPreviousSearchResult";
pub const REMOVE: &str = "search.action.remove";
pub const COPY_MATCH: &str = "search.action.copyMatch";
pub const COPY_PATH: &str = "search.action.copyPath";
pub const COPY_ALL: &str = "search.action.copyAll";
pub const RESTRICT_TO_FOLDER: &str = "search.action.restrictSearchToFolder";
pub const CANCEL: &str = "search.action.cancel";
pub const CLEAR: &str = "search.action.clearSearchResults";
pub const PIN: &str = "rove.search.pinResults";
pub const REFRESH: &str = "search.action.refreshSearchResults";
pub const COLLAPSE_ALL: &str = "search.action.collapseSearchResults";
pub const EXPAND_ALL: &str = "search.action.expandSearchResults";
pub const FOCUS_FROM_RESULTS: &str = "search.action.focusSearchFromResults";
pub const NEXT_INPUT: &str = "search.focus.nextInputBox";
pub const PREVIOUS_INPUT: &str = "search.focus.previousInputBox";
pub const TOGGLE_CASE: &str = "toggleSearchCaseSensitive";
pub const TOGGLE_WORD: &str = "toggleSearchWholeWord";
pub const TOGGLE_REGEX: &str = "toggleSearchRegex";
/// #52：`ctrl+shift+l`，把结果列表里当前文件的匹配变成编辑器里的多光标。
pub const ADD_CURSORS: &str = "addCursorsAtSearchResults";
pub const REPLACE_IN_FILES: &str = "workbench.action.replaceInFiles";
pub const CLOSE_REPLACE: &str = "closeReplaceInFilesWidget";
pub const PRESERVE_CASE: &str = "toggleSearchPreserveCase";
pub const REPLACE_MATCH: &str = "search.action.replace";
pub const REPLACE_FILE: &str = "search.action.replaceAllInFile";
pub const REPLACE_FOLDER: &str = "search.action.replaceAllInFolder";
pub const REPLACE_ALL: &str = "search.action.replaceAll";
pub const UNDO_REPLACE: &str = "rove.search.undoReplaceAll";

/// 发布在搜索视图上的 VS Code 上下文键（默认键位的 when 子句用到）。
pub mod context {
    /// 全局：搜索视图正在显示。
    pub const VIEWLET_VISIBLE: &str = "searchViewletVisible";
    /// 全局：结果列表里有结果（`f4` / `shift+f4` 在编辑器里也可用）。
    pub const HAS_RESULT: &str = "hasSearchResult";
    pub const VIEWLET_FOCUS: &str = "searchViewletFocus";
    pub const INPUT_BOX_FOCUS: &str = "inputBoxFocus";
    pub const SEARCH_INPUT_FOCUS: &str = "searchInputBoxFocus";
    pub const FILE_OR_MATCH_FOCUS: &str = "fileMatchOrMatchFocus";
    pub const FILE_FOCUS: &str = "fileMatchFocus";
    pub const FOLDER_FOCUS: &str = "folderMatchFocus";
    pub const MATCH_FOCUS: &str = "matchFocus";
    pub const FIRST_MATCH_FOCUS: &str = "firstMatchFocus";
    pub const FILE_OR_FOLDER_RESOURCE_FOCUS: &str = "fileMatchOrFolderMatchWithResourceFocus";
    pub const FOLDER_RESOURCE_FOCUS: &str = "folderMatchWithResourceFocus";
    /// `searchState`：`0` 空闲、`1` 正在搜索（VS Code 的 `SearchUIState`）。
    pub const STATE: &str = "searchState";
    pub const REPLACE_ACTIVE: &str = "replaceActive";
    pub const REPLACE_INPUT_FOCUS: &str = "replaceInputBoxFocus";
    pub const EDITABLE_ITEM: &str = "isEditableItem";
}

/// (命令 ID, 标题字符串 key, 中文标题)
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        OPEN_RESULT,
        "search.command.openResult",
        rove_i18n::zh_cn::SEARCH_COMMAND_OPEN_RESULT,
    ),
    (
        OPEN_RESULT_TO_SIDE,
        "search.command.openResultToSide",
        rove_i18n::zh_cn::EXPLORER_COMMAND_OPEN_TO_SIDE,
    ),
    (
        NEXT_RESULT,
        "search.command.next",
        rove_i18n::zh_cn::SEARCH_COMMAND_NEXT,
    ),
    (
        PREVIOUS_RESULT,
        "search.command.previous",
        rove_i18n::zh_cn::SEARCH_COMMAND_PREVIOUS,
    ),
    (
        REMOVE,
        "search.command.remove",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REMOVE_REFERENCE_ITEM,
    ),
    (
        COPY_MATCH,
        "search.command.copyMatch",
        rove_i18n::zh_cn::ABOUT_COPY,
    ),
    (
        COPY_PATH,
        "search.command.copyPath",
        rove_i18n::zh_cn::EXPLORER_COMMAND_COPY_PATH,
    ),
    (
        COPY_ALL,
        "search.command.copyAll",
        rove_i18n::zh_cn::REFERENCES_COMMAND_COPY_ALL,
    ),
    (
        RESTRICT_TO_FOLDER,
        "search.command.restrictToFolder",
        rove_i18n::zh_cn::SEARCH_COMMAND_RESTRICT_TO_FOLDER,
    ),
    (
        CANCEL,
        "search.command.cancel",
        rove_i18n::zh_cn::SEARCH_COMMAND_CANCEL,
    ),
    (
        CLEAR,
        "search.command.clear",
        rove_i18n::zh_cn::SEARCH_COMMAND_CLEAR,
    ),
    (
        REFRESH,
        "search.command.refresh",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REFRESH,
    ),
    (
        COLLAPSE_ALL,
        "search.command.collapseAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL,
    ),
    (
        EXPAND_ALL,
        "search.command.expandAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD_ALL,
    ),
    (
        PIN,
        "search.command.pinResults",
        rove_i18n::zh_cn::V11_SEARCH_COMMAND_PINRESULTS,
    ),
    (
        FOCUS_FROM_RESULTS,
        "search.command.focusFromResults",
        rove_i18n::zh_cn::SEARCH_COMMAND_FOCUS_FROM_RESULTS,
    ),
    (
        NEXT_INPUT,
        "search.command.nextInput",
        rove_i18n::zh_cn::SEARCH_COMMAND_NEXT_INPUT,
    ),
    (
        PREVIOUS_INPUT,
        "search.command.previousInput",
        rove_i18n::zh_cn::SEARCH_COMMAND_PREVIOUS_INPUT,
    ),
    (
        TOGGLE_CASE,
        "search.command.toggleCase",
        rove_i18n::zh_cn::FIND_COMMAND_TOGGLE_CASE,
    ),
    (
        TOGGLE_WORD,
        "search.command.toggleWord",
        rove_i18n::zh_cn::FIND_COMMAND_TOGGLE_WHOLE_WORD,
    ),
    (
        TOGGLE_REGEX,
        "search.command.toggleRegex",
        rove_i18n::zh_cn::SEARCH_COMMAND_TOGGLE_REGEX,
    ),
    // #52：在搜索结果处添加光标。
    (
        ADD_CURSORS,
        "search.command.addCursorsAtSearchResults",
        rove_i18n::zh_cn::SEARCH_COMMAND_ADD_CURSORS_AT_SEARCH_RESULTS,
    ),
    (
        REPLACE_IN_FILES,
        "search.replace.open",
        rove_i18n::zh_cn::SEARCH_REPLACE_OPEN,
    ),
    (
        CLOSE_REPLACE,
        "search.replace.close",
        rove_i18n::zh_cn::SEARCH_REPLACE_CLOSE,
    ),
    (
        PRESERVE_CASE,
        "search.replace.case",
        rove_i18n::zh_cn::FIND_TOGGLE_PRESERVE_CASE,
    ),
    (
        REPLACE_MATCH,
        "search.replace.match",
        rove_i18n::zh_cn::SEARCH_REPLACE_MATCH,
    ),
    (
        REPLACE_FILE,
        "search.replace.file",
        rove_i18n::zh_cn::SEARCH_REPLACE_FILE,
    ),
    (
        REPLACE_FOLDER,
        "search.replace.folder",
        rove_i18n::zh_cn::SEARCH_REPLACE_FOLDER,
    ),
    (
        REPLACE_ALL,
        "search.replace.all",
        rove_i18n::zh_cn::FIND_BUTTON_REPLACE_ALL,
    ),
    (
        UNDO_REPLACE,
        "search.replace.undo",
        rove_i18n::zh_cn::SEARCH_REPLACE_UNDO,
    ),
];

/// 命令分类（命令面板里显示为“搜索: …”）。
pub const CATEGORY_KEY: &str = "search.category";

/// 其余界面字符串（UX_SPEC §6.2 / §6.3）。
pub const STRINGS: &[(&str, &str)] = &[
    ("search.category", rove_i18n::zh_cn::MENU_SEARCH),
    ("view.searchResults", rove_i18n::zh_cn::MENU_SEARCH),
    ("search.placeholder", rove_i18n::zh_cn::MENU_SEARCH),
    ("search.includes", rove_i18n::zh_cn::SEARCH_INCLUDES),
    ("search.excludes", rove_i18n::zh_cn::SEARCH_EXCLUDES),
    (
        "resultGroups.current",
        rove_i18n::zh_cn::V11_RESULTGROUPS_CURRENT,
    ),
    ("resultGroups.pin", rove_i18n::zh_cn::V11_RESULTGROUPS_PIN),
    (
        "resultGroups.refresh",
        rove_i18n::zh_cn::V11_RESULTGROUPS_REFRESH,
    ),
    (
        "resultGroups.close",
        rove_i18n::zh_cn::V11_RESULTGROUPS_CLOSE,
    ),
    (
        "resultGroups.stale",
        rove_i18n::zh_cn::V11_RESULTGROUPS_STALE,
    ),
    ("resultGroups.group", "{number} · {name}"),
    (
        "search.includes.placeholder",
        rove_i18n::zh_cn::SEARCH_INCLUDES_PLACEHOLDER,
    ),
    (
        "search.excludes.placeholder",
        rove_i18n::zh_cn::SEARCH_EXCLUDES_PLACEHOLDER,
    ),
    (
        "search.useExcludeSettings",
        rove_i18n::zh_cn::SEARCH_USE_EXCLUDE_SETTINGS,
    ),
    ("search.toggle.case", rove_i18n::zh_cn::FIND_TOGGLE_CASE),
    (
        "search.toggle.word",
        rove_i18n::zh_cn::FIND_TOGGLE_WHOLE_WORD,
    ),
    ("search.toggle.regex", rove_i18n::zh_cn::FIND_TOGGLE_REGEX),
    ("search.tooltip.withKey", "{label} ({key})"),
    ("search.summary", rove_i18n::zh_cn::SEARCH_SUMMARY),
    ("search.summary.one", rove_i18n::zh_cn::SEARCH_SUMMARY_ONE),
    ("search.searching", rove_i18n::zh_cn::SEARCH_SEARCHING),
    ("search.limitHit", rove_i18n::zh_cn::SEARCH_LIMIT_HIT),
    ("search.noResults", rove_i18n::zh_cn::SEARCH_NO_RESULTS),
    (
        "search.openSettings",
        rove_i18n::zh_cn::SEARCH_OPEN_SETTINGS,
    ),
    (
        "search.roveExcluded",
        rove_i18n::zh_cn::SEARCH_ROVE_EXCLUDED,
    ),
    (
        "search.searchExcluded",
        rove_i18n::zh_cn::SEARCH_SEARCH_EXCLUDED,
    ),
    (
        "search.invalidRegex",
        rove_i18n::zh_cn::SEARCH_INVALID_REGEX,
    ),
    ("search.cancelled", rove_i18n::zh_cn::SEARCH_CANCELLED),
    ("search.lineNumber", "{line}:"),
    (
        "search.replace.placeholder",
        rove_i18n::zh_cn::SEARCH_REPLACE_PLACEHOLDER,
    ),
    (
        "search.replace.summary",
        rove_i18n::zh_cn::SEARCH_REPLACE_SUMMARY,
    ),
    (
        "search.replace.applied",
        rove_i18n::zh_cn::SEARCH_REPLACE_APPLIED,
    ),
    (
        "search.replace.skipped",
        rove_i18n::zh_cn::SEARCH_REPLACE_SKIPPED,
    ),
    (
        "search.replace.failure",
        rove_i18n::zh_cn::SEARCH_REPLACE_FAILURE,
    ),
    (
        "search.replace.busyFiles",
        rove_i18n::zh_cn::SEARCH_REPLACE_BUSY_FILES,
    ),
    (
        "search.replace.readOnlyFiles",
        rove_i18n::zh_cn::SEARCH_REPLACE_READ_ONLY_FILES,
    ),
    (
        "search.replace.limit",
        rove_i18n::zh_cn::SEARCH_REPLACE_LIMIT,
    ),
    (
        "search.replace.preparing",
        rove_i18n::zh_cn::SEARCH_REPLACE_PREPARING,
    ),
    (
        "search.replace.applying",
        rove_i18n::zh_cn::SEARCH_REPLACE_APPLYING,
    ),
    ("search.replace.cancel", rove_i18n::zh_cn::COMMON_CANCEL),
    (
        "search.replace.cancelled",
        rove_i18n::zh_cn::SEARCH_REPLACE_CANCELLED,
    ),
    (
        "search.replace.undone",
        rove_i18n::zh_cn::SEARCH_REPLACE_UNDONE,
    ),
];

/// 视图用到的颜色键（均为 VS Code 颜色；默认值取 #10 的默认值表）。
pub const COLORS: &[&str] = &[
    "search.resultsInfoForeground",
    "editor.findMatchHighlightBackground",
    "badge.background",
    "badge.foreground",
    "progressBar.background",
    "input.background",
    "input.border",
    "input.foreground",
    "input.placeholderForeground",
    "inputOption.activeBackground",
    "inputOption.activeBorder",
    "inputOption.activeForeground",
    "inputOption.hoverBackground",
    "inputValidation.errorBackground",
    "inputValidation.errorBorder",
    "textLink.foreground",
    "descriptionForeground",
    "focusBorder",
    "sideBar.foreground",
    "icon.foreground",
    "errorForeground",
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

/// 搜索视图容器（#16 登记的 `workbench.view.search`）里唯一的小节。
pub fn register_contributions(registry: &mut ContributionRegistry) -> Result<()> {
    registry.register(
        SEARCH_VIEW,
        Contribution {
            title: Message::key("view.searchResults"),
            placement: Placement::Sidebar {
                container: crate::shell::catalog::SEARCH.into(),
            },
            order: 0,
            icon: None,
            command: None,
            when: None,
            factory_key: SEARCH_VIEW.into(),
        },
    )
}

/// 本模块命令的 GPUI action；由窗口（宿主）处理后转给搜索视图，键位服务按 when 解析后分发。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = search, no_json)]
pub struct SearchAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(SearchAction(cmd)) as Box<dyn Action>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_i18n::Strings;

    #[test]
    fn every_command_has_an_action_and_a_title() {
        let mut registry = CommandRegistry::default();
        register_commands(&mut registry).unwrap();
        let mut strings = StringTable::default();
        register_strings(&mut strings).unwrap();
        for (id, title, _) in COMMANDS {
            assert!(action_for(id).is_some(), "{id}");
            assert!(registry.get(id).is_some(), "{id}");
            assert!(strings.text(&Message::key(*title)).is_ok(), "{title}");
        }
        for id in [
            REPLACE_IN_FILES,
            CLOSE_REPLACE,
            PRESERVE_CASE,
            REPLACE_MATCH,
            REPLACE_FILE,
            REPLACE_FOLDER,
            REPLACE_ALL,
            UNDO_REPLACE,
        ] {
            assert!(registry.get(id).is_some(), "{id}");
        }
    }

    #[test]
    fn colors_have_vscode_defaults() {
        let mut colors = ColorRegistry::default();
        register_colors(&mut colors).unwrap();
        for key in COLORS {
            assert!(colors.get(key).is_some(), "{key}");
        }
    }
}
