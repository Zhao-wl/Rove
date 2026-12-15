//! 欢迎页与首选项入口的登记项（#28）：命令（VS Code ID）、界面字符串、颜色键、齿轮菜单项与 GPUI action。
//!
//! - 设置项 `workbench.startupEditor`、`window.openFilesInNewWindow`、`window.openFoldersInNewWindow`、
//!   `workbench.colorTheme` 都在 `rove_config` 的内置目录里（`compat/SETTINGS.md`），这里不重复登记；
//! - 默认键位来自 #14 生成的 VS Code 默认键位表（`ctrl+o`、`ctrl+k ctrl+o`、`ctrl+r`、
//!   `ctrl+oem_comma`、`ctrl+k ctrl+s`、`ctrl+k ctrl+t`），这里不重复登记；
//!   `workbench.action.showWelcomePage` 在 VS Code 里也没有默认键位（KEYBINDINGS.md §2：沿用 VS Code 的命令 ID）；
//! - **不登记**：演练（`workbench.action.openWalkthrough`）、`welcome.showNewFileEntries`、
//!   图形化设置界面（`workbench.action.openSettings2`，见 R70）、新建文件 / 克隆仓库 / 连接远程。

use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use rove_theme::ColorRegistry;
use std::sync::Arc;

use crate::shell::menus::{MenuId, MenuItem, MenuRegistry};

pub const OPEN_FILE: &str = "workbench.action.files.openFile";
pub const OPEN_FOLDER: &str = "workbench.action.files.openFolder";
pub const OPEN_RECENT: &str = "workbench.action.openRecent";
pub const OPEN_SETTINGS: &str = "workbench.action.openSettings";
pub const OPEN_KEYBINDINGS: &str = "workbench.action.openGlobalKeybindings";
pub const SELECT_THEME: &str = "workbench.action.selectTheme";
pub const SHOW_WELCOME: &str = "workbench.action.showWelcomePage";
pub const SELECT_ICON_THEME: &str = "workbench.action.selectIconTheme";
pub const TOGGLE_COLOR_SCHEME: &str = "workbench.action.toggleLightDarkThemes";

/// 欢迎页的编辑器类型 ID 与它的资源名（虚拟文档，没有磁盘文件）。
pub const EDITOR_TYPE: &str = "rove.welcomePage";
pub const RESOURCE: &str = "rove-welcome";

/// `workbench.startupEditor`（VS Code 默认 `welcomePage`）。
pub const STARTUP_EDITOR: &str = "workbench.startupEditor";
pub const STARTUP_WELCOME: &str = "welcomePage";
pub const STARTUP_NONE: &str = "none";

/// 共用文件提示条的去重键（也是“不再提示”的持久化键，存在 Rove 自己的状态目录里）。
pub const SHARED_FILE_BAR: &str = "welcome.sharedFile";

/// (命令 ID, 标题字符串 key, 中文标题)
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        OPEN_FILE,
        "welcome.command.openFile",
        rove_i18n::zh_cn::MENU_OPEN_FILE,
    ),
    (
        OPEN_FOLDER,
        "welcome.command.openFolder",
        rove_i18n::zh_cn::MENU_OPEN_FOLDER,
    ),
    (
        OPEN_RECENT,
        "welcome.command.openRecent",
        rove_i18n::zh_cn::MENU_OPEN_RECENT,
    ),
    (
        OPEN_SETTINGS,
        "welcome.command.openSettings",
        rove_i18n::zh_cn::WELCOME_COMMAND_OPEN_SETTINGS,
    ),
    (
        OPEN_KEYBINDINGS,
        "welcome.command.openKeybindings",
        rove_i18n::zh_cn::WELCOME_COMMAND_OPEN_KEYBINDINGS,
    ),
    (
        SELECT_THEME,
        "welcome.command.selectTheme",
        rove_i18n::zh_cn::WELCOME_COMMAND_SELECT_THEME,
    ),
    (
        SHOW_WELCOME,
        "welcome.command.showWelcome",
        rove_i18n::zh_cn::MENU_WELCOME,
    ),
    (
        SELECT_ICON_THEME,
        "welcome.command.selectIconTheme",
        rove_i18n::zh_cn::WELCOME_COMMAND_SELECT_ICON_THEME,
    ),
    (
        TOGGLE_COLOR_SCHEME,
        "welcome.command.toggleColorScheme",
        rove_i18n::zh_cn::WELCOME_COMMAND_TOGGLE_COLOR_SCHEME,
    ),
];

/// 界面字符串（全部走登记机制，不写死）。
pub const STRINGS: &[(&str, &str)] = &[
    ("welcome.tabTitle", rove_i18n::zh_cn::MENU_WELCOME),
    (
        "welcome.noFolderTitle",
        rove_i18n::zh_cn::WELCOME_NO_FOLDER_TITLE,
    ),
    ("welcome.heading", "Rove"),
    ("welcome.subtitle", rove_i18n::zh_cn::ABOUT_TAGLINE),
    (
        "welcome.section.start",
        rove_i18n::zh_cn::WELCOME_SECTION_START,
    ),
    (
        "welcome.section.recent",
        rove_i18n::zh_cn::WELCOME_SECTION_RECENT,
    ),
    ("welcome.openFile", rove_i18n::zh_cn::WELCOME_OPEN_FILE),
    ("welcome.openFolder", rove_i18n::zh_cn::EXPLORER_OPEN_FOLDER),
    ("welcome.noRecent", rove_i18n::zh_cn::WELCOME_NO_RECENT),
    ("welcome.more", rove_i18n::zh_cn::WELCOME_MORE),
    ("welcome.remove", rove_i18n::zh_cn::WELCOME_REMOVE),
    (
        "welcome.showOnStartup",
        rove_i18n::zh_cn::WELCOME_SHOW_ON_STARTUP,
    ),
    ("welcome.sharedFile", rove_i18n::zh_cn::WELCOME_SHARED_FILE),
    (
        "welcome.theme.placeholder",
        rove_i18n::zh_cn::WELCOME_THEME_PLACEHOLDER,
    ),
    (
        "welcome.theme.fromExtensions",
        rove_i18n::zh_cn::WELCOME_THEME_FROM_EXTENSIONS,
    ),
    (
        "welcome.iconTheme.placeholder",
        rove_i18n::zh_cn::WELCOME_ICON_THEME_PLACEHOLDER,
    ),
    (
        "welcome.iconTheme.none",
        rove_i18n::zh_cn::WELCOME_ICON_THEME_NONE,
    ),
    ("welcome.iconTheme.seti", "Seti（Visual Studio Code）"),
    (
        "welcome.recent.placeholder",
        rove_i18n::zh_cn::WELCOME_RECENT_PLACEHOLDER,
    ),
    (
        "welcome.recent.empty",
        rove_i18n::zh_cn::WELCOME_RECENT_EMPTY,
    ),
    ("welcome.openFailed", rove_i18n::zh_cn::WELCOME_OPEN_FAILED),
    (
        "welcome.watermark.quickOpen",
        rove_i18n::zh_cn::WELCOME_WATERMARK_QUICK_OPEN,
    ),
    (
        "welcome.watermark.commandPalette",
        rove_i18n::zh_cn::WELCOME_WATERMARK_COMMAND_PALETTE,
    ),
    (
        "welcome.watermark.openFile",
        rove_i18n::zh_cn::WELCOME_OPEN_FILE,
    ),
    (
        "welcome.watermark.openFolder",
        rove_i18n::zh_cn::EXPLORER_OPEN_FOLDER,
    ),
];

/// 齿轮菜单（活动栏底部）的四项：命令面板由 #16 登记，这里补另外三项。
const MENU_ITEMS: &[(&str, i32, &str, &str)] = &[
    (
        "2_configuration",
        10,
        OPEN_SETTINGS,
        "welcome.menu.settings",
    ),
    (
        "2_configuration",
        20,
        OPEN_KEYBINDINGS,
        "welcome.menu.keybindings",
    ),
    ("2_configuration", 30, SELECT_THEME, "welcome.menu.theme"),
];

const MENU_STRINGS: &[(&str, &str)] = &[
    (
        "welcome.menu.settings",
        rove_i18n::zh_cn::SETTINGS_TAB_TITLE,
    ),
    (
        "welcome.menu.keybindings",
        rove_i18n::zh_cn::WELCOME_MENU_KEYBINDINGS,
    ),
    (
        "welcome.menu.theme",
        rove_i18n::zh_cn::WELCOME_COMMAND_SELECT_THEME,
    ),
];

/// 欢迎页用到的颜色键（THEME_COLORS.md 的 `welcomePage.*`）。只用这三个。
pub const COLORS: &[&str] = &[
    "welcomePage.background",
    "welcomePage.tileBackground",
    "welcomePage.tileHoverBackground",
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
    for (key, text) in STRINGS
        .iter()
        .copied()
        .chain(MENU_STRINGS.iter().copied())
        .chain(commands)
    {
        match table.register(key, Arc::from(text)) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn register_menus(registry: &mut MenuRegistry) -> Result<()> {
    for (group, order, command, title) in MENU_ITEMS {
        match registry.register(
            format!("{}.{command}", MenuId::Manage.title_key()),
            MenuItem {
                menu: MenuId::Manage,
                group: (*group).into(),
                order: *order,
                command: (*command).into(),
                title: Some(rove_i18n::Message::key(*title)),
            },
        ) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 颜色键：默认值取 #10 生成的 VS Code 颜色登记表，用户主题可以覆盖。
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

/// 本模块命令的 GPUI action；由窗口（宿主）处理，键位服务按 when 解析后分发。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = welcome, no_json)]
pub struct WelcomeAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(WelcomeAction(cmd)) as Box<dyn Action>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_i18n::Message;

    #[test]
    fn commands_strings_menus_and_colors_all_register() {
        let mut commands = CommandRegistry::default();
        register_commands(&mut commands).unwrap();
        // 重复登记不报错（其他模块可能先登记了同一个 VS Code ID）。
        register_commands(&mut commands).unwrap();
        let mut strings = StringTable::default();
        register_strings(&mut strings).unwrap();
        let mut menus = MenuRegistry::default();
        register_menus(&mut menus).unwrap();
        register_menus(&mut menus).unwrap();
        // 每个命令都有标题字符串，每个菜单项都指向已登记的命令与标题。
        for (_, command) in commands.entries() {
            rove_i18n::Strings::text(&strings, &Message::key(command.title_key.clone())).unwrap();
        }
        for (_, item) in menus.entries() {
            assert!(commands.get(&item.command).is_some(), "{}", item.command);
            rove_i18n::Strings::text(&strings, item.title.as_ref().unwrap()).unwrap();
            assert_eq!(item.menu, MenuId::Manage);
        }
        let mut colors = ColorRegistry::default();
        register_colors(&mut colors).unwrap();
        for key in COLORS {
            assert!(colors.get(key).is_some(), "{key}");
        }
        // 不登记演练与图形化设置界面。
        for id in [
            "workbench.action.openWalkthrough",
            "welcome.showNewFileEntries",
            "workbench.action.openSettings2",
        ] {
            assert!(commands.get(id).is_none(), "{id}");
        }
    }

    #[test]
    fn every_command_has_an_action() {
        for (id, _, _) in COMMANDS {
            assert!(action_for(id).is_some(), "{id}");
        }
        assert!(action_for("workbench.action.openWalkthrough").is_none());
    }
}
