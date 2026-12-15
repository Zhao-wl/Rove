use gpui::Action;
use rove_base::Result;
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use rove_theme::ColorRegistry;
use std::sync::Arc;

pub const EDITOR: &str = "workbench.editor.settings";
pub const RESOURCE: &str = "rove-settings:";
pub const TAB_TITLE: &str = "settings.tabTitle";

pub const OPEN_UI: &str = "workbench.action.openSettings2";
pub const OPEN_JSON: &str = "workbench.action.openSettingsJson";
pub const SWITCH_JSON: &str = "settings.switchToJSON";
pub const CLEAR_SEARCH: &str = "settings.action.clearSearchResults";
pub const LEVEL_UP: &str = "settings.action.focusLevelUp";
pub const SEARCH_FROM_ROW: &str = "settings.action.focusSearchFromSettings";
pub const FOCUS_CONTROL: &str = "settings.action.focusSettingControl";
pub const LIST_FROM_SEARCH: &str = "settings.action.focusSettingsFromSearch";
pub const LIST_FROM_SEARCH_ENTER: &str = "settings.action.focusSettingsFromSearchOnEnter";
pub const FOCUS_LIST: &str = "settings.action.focusSettingsList";
pub const FOCUS_TOC: &str = "settings.action.focusTOC";
pub const SEARCH: &str = "settings.action.search";
pub const SHOW_MENU: &str = "settings.action.showContextMenu";
pub const PREVIOUS_SEARCH: &str = "settings.action.showPreviousSearch";
pub const FOCUS_FILE: &str = "settings.action.focusSettingsFile";

pub const IN_EDITOR: &str = "inSettingsEditor";
pub const IN_SEARCH: &str = "inSettingsSearch";
pub const ROW_FOCUS: &str = "settingRowFocus";
pub const FIRST_ROW_FOCUS: &str = "settingFirstRowFocus";
pub const TOC_FOCUS: &str = "settingsTocRowFocus";
pub const IN_JSON: &str = "inSettingsJSONEditor";

pub const MODE: rove_config::Key<String> = rove_config::Key::new("workbench.settings.editor");
pub const TOC_BEHAVIOR: rove_config::Key<String> =
    rove_config::Key::new("workbench.settings.settingsSearchTocBehavior");

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        OPEN_UI,
        "settings.command.openUI",
        rove_i18n::zh_cn::SETTINGS_COMMAND_OPEN_UI,
    ),
    (
        OPEN_JSON,
        "settings.command.openJSON",
        rove_i18n::zh_cn::SETTINGS_COMMAND_OPEN_JSON,
    ),
    (
        SWITCH_JSON,
        "settings.command.switchJSON",
        rove_i18n::zh_cn::SETTINGS_COMMAND_SWITCH_JSON,
    ),
    (
        CLEAR_SEARCH,
        "settings.command.clearSearch",
        rove_i18n::zh_cn::SETTINGS_COMMAND_CLEAR_SEARCH,
    ),
    (
        LEVEL_UP,
        "settings.command.levelUp",
        rove_i18n::zh_cn::SETTINGS_COMMAND_LEVEL_UP,
    ),
    (
        SEARCH_FROM_ROW,
        "settings.command.searchFromRow",
        rove_i18n::zh_cn::SETTINGS_COMMAND_SEARCH_FROM_ROW,
    ),
    (
        FOCUS_CONTROL,
        "settings.command.focusControl",
        rove_i18n::zh_cn::SETTINGS_COMMAND_FOCUS_CONTROL,
    ),
    (
        LIST_FROM_SEARCH,
        "settings.command.listFromSearch",
        rove_i18n::zh_cn::SETTINGS_COMMAND_LIST_FROM_SEARCH,
    ),
    (
        LIST_FROM_SEARCH_ENTER,
        "settings.command.listFromSearchEnter",
        rove_i18n::zh_cn::SETTINGS_COMMAND_LIST_FROM_SEARCH_ENTER,
    ),
    (
        FOCUS_LIST,
        "settings.command.focusList",
        rove_i18n::zh_cn::SETTINGS_COMMAND_FOCUS_LIST,
    ),
    (
        FOCUS_TOC,
        "settings.command.focusToc",
        rove_i18n::zh_cn::SETTINGS_COMMAND_FOCUS_TOC,
    ),
    (
        SEARCH,
        "settings.command.search",
        rove_i18n::zh_cn::SETTINGS_COMMAND_SEARCH,
    ),
    (
        SHOW_MENU,
        "settings.command.showMenu",
        rove_i18n::zh_cn::SETTINGS_COMMAND_SHOW_MENU,
    ),
    (
        PREVIOUS_SEARCH,
        "settings.command.previousSearch",
        rove_i18n::zh_cn::SETTINGS_COMMAND_PREVIOUS_SEARCH,
    ),
    (
        FOCUS_FILE,
        "settings.command.focusFile",
        rove_i18n::zh_cn::SETTINGS_COMMAND_FOCUS_FILE,
    ),
];

const STRINGS: &[(&str, &str)] = &[
    (TAB_TITLE, rove_i18n::zh_cn::SETTINGS_TAB_TITLE),
    (
        "settings.searchPlaceholder",
        rove_i18n::zh_cn::SETTINGS_COMMAND_SEARCH,
    ),
    (
        "settings.category.all",
        rove_i18n::zh_cn::SETTINGS_CATEGORY_ALL,
    ),
    (
        "settings.category.roveDescription",
        rove_i18n::zh_cn::SETTINGS_CATEGORY_ROVE_DESCRIPTION,
    ),
    ("settings.openJSON", rove_i18n::zh_cn::SETTINGS_OPEN_JSON),
    (
        "settings.roveDefault",
        rove_i18n::zh_cn::SETTINGS_ROVE_DEFAULT,
    ),
    (
        "settings.languageOverrides",
        rove_i18n::zh_cn::SETTINGS_LANGUAGE_OVERRIDES,
    ),
    ("settings.reset", rove_i18n::zh_cn::SETTINGS_RESET),
    ("settings.copyId", rove_i18n::zh_cn::SETTINGS_COPY_ID),
    ("settings.copyJson", rove_i18n::zh_cn::SETTINGS_COPY_JSON),
    ("settings.noResults", rove_i18n::zh_cn::SETTINGS_NO_RESULTS),
    (
        "settings.invalidFile",
        rove_i18n::zh_cn::SETTINGS_INVALID_FILE,
    ),
    ("settings.apply", rove_i18n::zh_cn::SETTINGS_APPLY),
    (
        "settings.invalidValue",
        rove_i18n::zh_cn::SETTINGS_INVALID_VALUE,
    ),
    (
        "settings.writeFailed",
        rove_i18n::zh_cn::SETTINGS_WRITE_FAILED,
    ),
    (
        "settings.unavailable",
        rove_i18n::zh_cn::SETTINGS_UNAVAILABLE,
    ),
];

pub const COLORS: &[&str] = &[
    "settings.headerForeground",
    "settings.modifiedItemIndicator",
    "settings.dropdownBackground",
    "settings.dropdownForeground",
    "settings.dropdownBorder",
    "settings.dropdownListBorder",
    "settings.checkboxBackground",
    "settings.checkboxForeground",
    "settings.checkboxBorder",
    "settings.rowHoverBackground",
    "settings.textInputBackground",
    "settings.textInputForeground",
    "settings.textInputBorder",
    "settings.numberInputBackground",
    "settings.numberInputForeground",
    "settings.numberInputBorder",
    "settings.focusedRowBackground",
    "settings.focusedRowBorder",
    "settings.headerBorder",
    "settings.sashBorder",
    "settings.settingsHeaderHoverForeground",
];

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in COMMANDS {
        registry.register(
            *id,
            Command {
                title_key: (*title).into(),
                category_key: None,
            },
        )?;
    }
    Ok(())
}

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    for (key, text) in STRINGS
        .iter()
        .copied()
        .chain(COMMANDS.iter().map(|(_, key, title)| (*key, *title)))
    {
        table.register(key, Arc::from(text))?;
    }
    Ok(())
}

pub fn register_colors(registry: &mut ColorRegistry) -> Result<()> {
    rove_theme::defaults::register_vscode_colors(registry, COLORS)
}

pub fn register_settings(registry: &mut rove_config::SettingRegistry) -> Result<()> {
    for key in [MODE.id, TOC_BEHAVIOR.id] {
        let entry = rove_config::catalog::catalog()
            .get(key)
            .ok_or(rove_base::Error::NotFound)?;
        registry.register(key, entry.setting.clone())?;
    }
    Ok(())
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = settings_ui, no_json)]
pub struct SettingsAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(command, _, _)| *command == id)
        .map(|(command, _, _)| Box::new(SettingsAction(command)) as Box<dyn Action>)
}
