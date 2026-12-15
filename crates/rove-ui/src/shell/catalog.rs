//! 工作台的全部登记项（#16）：命令、默认键位、设置项、颜色键、界面字符串、菜单项、视图与状态栏条目。
//!
//! 一律通过 #1 的登记机制加入，不写死在界面代码里；界面只引用这里登记的 ID / key。
//! 默认键位不在这里：它们来自 #14 生成的 VS Code 默认键位表，由键位服务（`crate::keys`）统一解析，
//! 用户的 keybindings.json 可以覆盖。工作台只在焦点元素上发布 VS Code 上下文键（见下）。
use super::menus::{MenuId, MenuItem, MenuRegistry};
use crate::contributions::{Contribution, ContributionRegistry, Placement};
use rove_base::{Result, Value};
use rove_commands::{Command, CommandRegistry};
use rove_config::{Setting, SettingRegistry};
use rove_i18n::{Message, StringTable};
use rove_theme::{Color, ColorDefaults, ColorRegistry};
use std::sync::Arc;

// ------------------------------------------------------------------ 视图与状态栏

pub const EXPLORER: &str = "workbench.view.explorer";
pub const SEARCH: &str = "workbench.view.search";
pub const OPEN_EDITORS: &str = "workbench.explorer.openEditorsView";
pub const FILE_VIEW: &str = "workbench.explorer.fileView";
pub const BOOKMARKS: &str = "rove.view.bookmarks";
pub const PROBLEMS: &str = "workbench.panel.markers";
pub const STATUS_PROBLEMS: &str = "status.problems";
pub const STATUS_NOTIFICATIONS: &str = "status.notifications";
/// 视图容器由工作台通用工厂绘制（标题 + 可折叠小节）。
pub const CONTAINER_FACTORY: &str = "workbench.viewContainer";
/// 状态栏条目的内容由 `StatusBar::set` 提供，绘制用通用工厂。
pub const STATUS_FACTORY: &str = "workbench.statusItem";

/// 工作台自带的贡献：两个视图容器、资源管理器的“文件夹”小节、问题面板、问题计数与通知铃铛。
/// 大纲（#26）、上下文篮子（R65）等由各自 issue 追加登记。
pub fn register_contributions(r: &mut ContributionRegistry) -> Result<()> {
    let entries = [
        (
            EXPLORER,
            "view.explorer",
            Placement::ActivityBar,
            0,
            Some("files"),
            Some("workbench.view.explorer"),
            CONTAINER_FACTORY,
        ),
        (
            SEARCH,
            "view.search",
            Placement::ActivityBar,
            10,
            Some("search"),
            Some("workbench.view.search"),
            CONTAINER_FACTORY,
        ),
        // 资源管理器的小节顺序：打开的编辑器 0、文件夹 10、大纲 20（UX_SPEC §1.3）。
        (
            OPEN_EDITORS,
            "view.openEditors",
            Placement::Sidebar {
                container: EXPLORER.into(),
            },
            0,
            None,
            None,
            OPEN_EDITORS,
        ),
        (
            FILE_VIEW,
            "view.folders",
            Placement::Sidebar {
                container: EXPLORER.into(),
            },
            10,
            None,
            None,
            FILE_VIEW,
        ),
        (
            PROBLEMS,
            "view.problems",
            Placement::Panel,
            0,
            Some("warning"),
            Some("workbench.actions.view.problems"),
            PROBLEMS,
        ),
        (
            BOOKMARKS,
            "bookmarks.title",
            Placement::Panel,
            40,
            None,
            Some("rove.bookmarks.show"),
            BOOKMARKS,
        ),
        (
            STATUS_PROBLEMS,
            "status.problems.name",
            Placement::StatusLeft,
            50,
            None,
            Some("workbench.actions.view.toggleProblems"),
            STATUS_FACTORY,
        ),
        // 通知铃铛固定在最右侧。
        (
            STATUS_NOTIFICATIONS,
            "status.notifications.name",
            Placement::StatusRight,
            i32::MIN,
            None,
            Some("notifications.toggleList"),
            STATUS_FACTORY,
        ),
    ];
    for (id, title, placement, order, icon, command, factory) in entries {
        r.register(
            id,
            Contribution {
                title: Message::key(title),
                placement,
                order,
                icon: icon.map(Arc::from),
                command: command.map(Arc::from),
                when: None,
                factory_key: factory.into(),
            },
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ 命令与默认键位

/// (命令 ID, 标题字符串 key 对应的中文, 分类)
const COMMANDS: &[(&str, &str, Option<&str>)] = &[
    (
        "workbench.action.toggleSidebarVisibility",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_SIDEBAR_VISIBILITY,
        Some("view"),
    ),
    (
        "workbench.action.toggleAuxiliaryBar",
        rove_i18n::zh_cn::V11_COMMAND_WORKBENCH_ACTION_TOGGLEAUXILIARYBAR,
        Some("view"),
    ),
    (
        "workbench.action.focusAuxiliaryBar",
        rove_i18n::zh_cn::V11_COMMAND_WORKBENCH_ACTION_FOCUSAUXILIARYBAR,
        Some("view"),
    ),
    (
        "workbench.action.focusSideBar",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_SIDE_BAR,
        Some("view"),
    ),
    (
        "workbench.action.toggleSidebarPosition",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_SIDEBAR_POSITION,
        Some("view"),
    ),
    (
        "workbench.action.togglePanel",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_PANEL,
        Some("view"),
    ),
    (
        "workbench.action.closePanel",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_CLOSE_PANEL,
        Some("view"),
    ),
    (
        "workbench.action.focusPanel",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_PANEL,
        Some("view"),
    ),
    (
        "workbench.actions.view.problems",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTIONS_VIEW_PROBLEMS,
        Some("view"),
    ),
    (
        "workbench.actions.view.toggleProblems",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTIONS_VIEW_TOGGLE_PROBLEMS,
        Some("view"),
    ),
    (
        "workbench.action.focusNextPart",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_NEXT_PART,
        Some("view"),
    ),
    (
        "workbench.action.focusPreviousPart",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_PREVIOUS_PART,
        Some("view"),
    ),
    (
        "workbench.action.focusActivityBar",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_ACTIVITY_BAR,
        Some("view"),
    ),
    (
        "workbench.action.focusStatusBar",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FOCUS_STATUS_BAR,
        Some("view"),
    ),
    (
        "workbench.action.toggleStatusbarVisibility",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_STATUSBAR_VISIBILITY,
        Some("view"),
    ),
    (
        "workbench.statusBar.focusFirst",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_STATUS_BAR_FOCUS_FIRST,
        Some("view"),
    ),
    (
        "workbench.statusBar.focusLast",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_STATUS_BAR_FOCUS_LAST,
        Some("view"),
    ),
    (
        "workbench.statusBar.focusNext",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_STATUS_BAR_FOCUS_NEXT,
        Some("view"),
    ),
    (
        "workbench.statusBar.focusPrevious",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_STATUS_BAR_FOCUS_PREVIOUS,
        Some("view"),
    ),
    (
        "workbench.statusBar.clearFocus",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_STATUS_BAR_CLEAR_FOCUS,
        Some("view"),
    ),
    (
        "workbench.view.explorer",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_VIEW_EXPLORER,
        Some("view"),
    ),
    (
        "workbench.view.search",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_VIEW_SEARCH,
        Some("view"),
    ),
    (
        "workbench.action.findInFiles",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FIND_IN_FILES,
        Some("view"),
    ),
    (
        "workbench.action.zoomIn",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_IN,
        Some("view"),
    ),
    (
        "workbench.action.zoomOut",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_OUT,
        Some("view"),
    ),
    (
        "workbench.action.zoomReset",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_RESET,
        Some("view"),
    ),
    (
        "workbench.action.closeWindow",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_CLOSE_WINDOW,
        None,
    ),
    (
        "workbench.action.quit",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_QUIT,
        None,
    ),
    (
        "notifications.showList",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_SHOW_LIST,
        Some("notifications"),
    ),
    (
        "notifications.hideList",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_HIDE_LIST,
        Some("notifications"),
    ),
    (
        "rove.bookmarks.toggle",
        rove_i18n::zh_cn::V11_COMMAND_ROVE_BOOKMARKS_TOGGLE,
        Some("view"),
    ),
    (
        "rove.bookmarks.next",
        rove_i18n::zh_cn::V11_COMMAND_ROVE_BOOKMARKS_NEXT,
        Some("view"),
    ),
    (
        "rove.bookmarks.previous",
        rove_i18n::zh_cn::V11_COMMAND_ROVE_BOOKMARKS_PREVIOUS,
        Some("view"),
    ),
    (
        "rove.bookmarks.show",
        rove_i18n::zh_cn::V11_COMMAND_ROVE_BOOKMARKS_SHOW,
        Some("view"),
    ),
    (
        "notifications.toggleList",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_TOGGLE_LIST,
        Some("notifications"),
    ),
    (
        "notifications.hideToasts",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_HIDE_TOASTS,
        Some("notifications"),
    ),
    (
        "notifications.clearAll",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_CLEAR_ALL,
        Some("notifications"),
    ),
    (
        "notifications.toggleDoNotDisturbMode",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_TOGGLE_DO_NOT_DISTURB_MODE,
        Some("notifications"),
    ),
    (
        "notifications.focusToasts",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_FOCUS_TOASTS,
        Some("notifications"),
    ),
    (
        "notifications.focusFirstToast",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_FOCUS_FIRST_TOAST,
        Some("notifications"),
    ),
    (
        "notifications.focusLastToast",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_FOCUS_LAST_TOAST,
        Some("notifications"),
    ),
    (
        "notifications.focusNextToast",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_FOCUS_NEXT_TOAST,
        Some("notifications"),
    ),
    (
        "notifications.focusPreviousToast",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_FOCUS_PREVIOUS_TOAST,
        Some("notifications"),
    ),
    (
        "notification.clear",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_CLEAR,
        Some("notifications"),
    ),
    (
        "notification.expand",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_EXPAND,
        Some("notifications"),
    ),
    (
        "notification.collapse",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_COLLAPSE,
        Some("notifications"),
    ),
    (
        "notification.toggle",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_TOGGLE,
        Some("notifications"),
    ),
    (
        "notification.acceptPrimaryAction",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_ACCEPT_PRIMARY_ACTION,
        Some("notifications"),
    ),
    (
        "workbench.action.toggleFullScreen",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_FULL_SCREEN,
        Some("view"),
    ),
    (
        "workbench.action.toggleZenMode",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_ZEN_MODE,
        Some("view"),
    ),
    (
        "workbench.action.exitZenMode",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_EXIT_ZEN_MODE,
        Some("view"),
    ),
    (
        "workbench.action.toggleCenteredLayout",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_CENTERED_LAYOUT,
        Some("view"),
    ),
];

/// 工作台实现了的命令 ID（菜单与命令面板据此决定是否显示）。
pub fn implemented_commands() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().map(|c| c.0)
}
pub fn is_implemented(id: &str) -> bool {
    COMMANDS.iter().any(|c| c.0 == id)
}
pub fn command_title_key(id: &str) -> String {
    format!("command.{id}")
}

pub fn register_commands(r: &mut CommandRegistry) -> Result<()> {
    for (id, _, category) in COMMANDS {
        r.register(
            *id,
            Command {
                title_key: command_title_key(id).into(),
                category_key: category.map(|c| Arc::from(format!("category.{c}"))),
            },
        )?;
    }
    Ok(())
}

/// 发布在 GPUI key context 上的 VS Code 上下文键：状态栏获得焦点、通知 toast 获得焦点、toast 可见、
/// 通知中心可见。键位服务按这些名字求值 when 子句。
pub const CONTEXT_STATUS_BAR: &str = "statusBarFocused";
pub const CONTEXT_NOTIFICATION: &str = "notificationFocus";
pub const CONTEXT_TOASTS: &str = "notificationToastsVisible";
pub const CONTEXT_CENTER: &str = "notificationCenterVisible";
/// 模态框打开（Rove 内部上下文，只用于模态框的 Esc）。
pub const CONTEXT_MODAL: &str = "roveModalOpen";

/// 菜单与悬停提示里显示的键位文字（VS Code 风格：`Ctrl+Shift+M`），取自生效的键位表（含用户覆盖）。
pub fn key_label(id: &str, cx: &gpui::App) -> Option<String> {
    crate::keys::key_label(id, cx)
}

// ------------------------------------------------------------------ 菜单

/// (菜单, 组, 顺序, 命令, 菜单标题 key)。组名与组内顺序照搬 VS Code 的菜单贡献
/// （`1_new` / `2_open` / `4_save` / `6_close`……），标题取 VS Code 中文语言包的措辞。
///
/// 这里只登记**本仓库真正实现了的**命令：命令由各模块在自己的登记表里登记（`crate::keys`
/// 的命令表），菜单项只引用 ID。没实现的命令（跨文件替换、问题导航、展开/缩小选定内容……）
/// 一律不写，写了也不会显示（[`super::menus::visible_items`]）。
const MENU_ITEMS: &[(MenuId, &str, i32, &str, &str)] = &[
    // ---------------------------------------------------------------- 文件
    (
        MenuId::File,
        "1_new",
        10,
        "workbench.action.files.newUntitledFile",
        "menu.newUntitledFile",
    ),
    (
        MenuId::File,
        "2_open",
        10,
        "workbench.action.files.openFile",
        "menu.openFile",
    ),
    (
        MenuId::File,
        "2_open",
        20,
        "workbench.action.files.openFolder",
        "menu.openFolder",
    ),
    (
        MenuId::File,
        "2_open",
        30,
        "workbench.action.openRecent",
        "menu.openRecent",
    ),
    (
        MenuId::File,
        "4_save",
        10,
        "workbench.action.files.save",
        "menu.save",
    ),
    (
        MenuId::File,
        "4_save",
        20,
        "workbench.action.files.saveAs",
        "menu.saveAs",
    ),
    (
        MenuId::File,
        "4_save",
        30,
        "workbench.action.files.saveAll",
        "menu.saveAll",
    ),
    (
        MenuId::File,
        "6_close",
        10,
        "workbench.action.files.revert",
        "menu.revertFile",
    ),
    (
        MenuId::File,
        "6_close",
        20,
        "workbench.action.closeActiveEditor",
        "menu.closeEditor",
    ),
    (
        MenuId::File,
        "6_close",
        30,
        "workbench.action.closeWindow",
        "menu.closeWindow",
    ),
    (
        MenuId::File,
        "7_quit",
        10,
        "workbench.action.quit",
        "menu.quit",
    ),
    // ---------------------------------------------------------------- 编辑
    (MenuId::Edit, "1_do", 10, "undo", "menu.undo"),
    (MenuId::Edit, "1_do", 20, "redo", "menu.redo"),
    (
        MenuId::Edit,
        "2_ccp",
        10,
        "editor.action.clipboardCutAction",
        "menu.cut",
    ),
    (
        MenuId::Edit,
        "2_ccp",
        20,
        "editor.action.clipboardCopyAction",
        "menu.copy",
    ),
    (
        MenuId::Edit,
        "2_ccp",
        30,
        "editor.action.clipboardPasteAction",
        "menu.paste",
    ),
    (MenuId::Edit, "3_find", 10, "actions.find", "menu.find"),
    (
        MenuId::Edit,
        "3_find",
        20,
        "editor.action.startFindReplaceAction",
        "menu.replace",
    ),
    (
        MenuId::Edit,
        "4_find_global",
        10,
        "workbench.action.findInFiles",
        "menu.findInFiles",
    ),
    (
        MenuId::Edit,
        "5_insert",
        10,
        "editor.action.commentLine",
        "menu.toggleLineComment",
    ),
    (
        MenuId::Edit,
        "5_insert",
        20,
        "editor.action.blockComment",
        "menu.toggleBlockComment",
    ),
    // ---------------------------------------------------------------- 选择
    (
        MenuId::Selection,
        "1_basic",
        10,
        "editor.action.selectAll",
        "menu.selectAll",
    ),
    (
        MenuId::Selection,
        "2_line",
        10,
        "editor.action.copyLinesUpAction",
        "menu.copyLinesUp",
    ),
    (
        MenuId::Selection,
        "2_line",
        20,
        "editor.action.copyLinesDownAction",
        "menu.copyLinesDown",
    ),
    (
        MenuId::Selection,
        "2_line",
        30,
        "editor.action.moveLinesUpAction",
        "menu.moveLinesUp",
    ),
    (
        MenuId::Selection,
        "2_line",
        40,
        "editor.action.moveLinesDownAction",
        "menu.moveLinesDown",
    ),
    (
        MenuId::Selection,
        "3_multi",
        10,
        "editor.action.insertCursorAbove",
        "menu.insertCursorAbove",
    ),
    (
        MenuId::Selection,
        "3_multi",
        20,
        "editor.action.insertCursorBelow",
        "menu.insertCursorBelow",
    ),
    (
        MenuId::Selection,
        "3_multi",
        30,
        "editor.action.insertCursorAtEndOfEachLineSelected",
        "menu.insertCursorAtEndOfLines",
    ),
    (
        MenuId::Selection,
        "3_multi",
        40,
        "editor.action.addSelectionToPreviousFindMatch",
        "menu.addSelectionToPreviousFindMatch",
    ),
    (
        MenuId::Selection,
        "3_multi",
        50,
        "editor.action.addSelectionToNextFindMatch",
        "menu.addSelectionToNextFindMatch",
    ),
    (
        MenuId::Selection,
        "3_multi",
        60,
        "editor.action.selectHighlights",
        "menu.selectHighlights",
    ),
    // ---------------------------------------------------------------- 查看
    (
        MenuId::View,
        "1_open",
        10,
        "workbench.action.showCommands",
        "menu.commandPalette",
    ),
    (
        MenuId::View,
        "2_views",
        10,
        "workbench.view.explorer",
        "menu.explorer",
    ),
    (
        MenuId::View,
        "2_views",
        20,
        "workbench.view.search",
        "menu.search",
    ),
    (
        MenuId::View,
        "3_panels",
        10,
        "workbench.actions.view.problems",
        "menu.problems",
    ),
    (
        MenuId::View,
        "4_appearance",
        10,
        "workbench.action.toggleSidebarVisibility",
        "menu.toggleSidebar",
    ),
    (
        MenuId::View,
        "4_appearance",
        15,
        "workbench.action.toggleAuxiliaryBar",
        "menu.toggleAuxiliary",
    ),
    (
        MenuId::View,
        "4_appearance",
        20,
        "workbench.action.toggleSidebarPosition",
        "menu.toggleSidebarPosition",
    ),
    (
        MenuId::View,
        "4_appearance",
        30,
        "workbench.action.toggleStatusbarVisibility",
        "menu.toggleStatusBar",
    ),
    (
        MenuId::View,
        "4_appearance",
        40,
        "workbench.action.togglePanel",
        "menu.togglePanel",
    ),
    (
        MenuId::View,
        "5_zoom",
        10,
        "workbench.action.zoomIn",
        "menu.zoomIn",
    ),
    (
        MenuId::View,
        "5_zoom",
        20,
        "workbench.action.zoomOut",
        "menu.zoomOut",
    ),
    (
        MenuId::View,
        "5_zoom",
        30,
        "workbench.action.zoomReset",
        "menu.zoomReset",
    ),
    (
        MenuId::View,
        "6_editor",
        10,
        "editor.action.toggleWordWrap",
        "menu.toggleWordWrap",
    ),
    // ---------------------------------------------------------------- 转到
    (
        MenuId::Go,
        "1_history_nav",
        10,
        "workbench.action.navigateBack",
        "menu.navigateBack",
    ),
    (
        MenuId::Go,
        "1_history_nav",
        20,
        "workbench.action.navigateForward",
        "menu.navigateForward",
    ),
    (
        MenuId::Go,
        "1_history_nav",
        30,
        "workbench.action.navigateToLastEditLocation",
        "menu.lastEditLocation",
    ),
    (
        MenuId::Go,
        "3_global_nav",
        10,
        "workbench.action.quickOpen",
        "menu.gotoFile",
    ),
    (
        MenuId::Go,
        "3_global_nav",
        20,
        "workbench.action.showAllSymbols",
        "menu.gotoSymbolInWorkspace",
    ),
    (
        MenuId::Go,
        "4_symbol_nav",
        10,
        "editor.action.revealDefinition",
        "menu.gotoDefinition",
    ),
    (
        MenuId::Go,
        "4_symbol_nav",
        20,
        "editor.action.goToDeclaration",
        "menu.gotoDeclaration",
    ),
    (
        MenuId::Go,
        "4_symbol_nav",
        30,
        "editor.action.goToTypeDefinition",
        "menu.gotoTypeDefinition",
    ),
    (
        MenuId::Go,
        "4_symbol_nav",
        40,
        "editor.action.goToImplementation",
        "menu.gotoImplementation",
    ),
    (
        MenuId::Go,
        "4_symbol_nav",
        50,
        "editor.action.goToReferences",
        "menu.gotoReferences",
    ),
    (
        MenuId::Go,
        "5_infile_nav",
        10,
        "workbench.action.gotoSymbol",
        "menu.gotoSymbolInEditor",
    ),
    (
        MenuId::Go,
        "5_infile_nav",
        20,
        "workbench.action.gotoLine",
        "menu.gotoLine",
    ),
    // ---------------------------------------------------------------- 齿轮与帮助
    (
        MenuId::Manage,
        "1_commands",
        10,
        "workbench.action.showCommands",
        "menu.commandPalette",
    ),
    (
        MenuId::Help,
        "1_welcome",
        10,
        "workbench.action.showWelcomePage",
        "menu.welcome",
    ),
    (
        MenuId::Help,
        "2_notifications",
        10,
        "notifications.toggleDoNotDisturbMode",
        "menu.toggleDnd",
    ),
];

pub fn register_menus(r: &mut MenuRegistry) -> Result<()> {
    for (menu, group, order, command, title) in MENU_ITEMS {
        r.register(
            format!("{}.{command}", menu.title_key()),
            MenuItem {
                menu: *menu,
                group: (*group).into(),
                order: *order,
                command: (*command).into(),
                title: Some(Message::key(*title)),
            },
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ 设置

/// VS Code 默认值（compat/SETTINGS.md）。工作台不写回设置；切换类命令先尝试 `Settings::write`，
/// 不支持写入时只改当前窗口的运行期值。
const SETTINGS: &[(&str, SettingDefault)] = &[
    ("window.titleBarStyle", SettingDefault::Str("custom")),
    (
        "window.customTitleBarVisibility",
        SettingDefault::Str("auto"),
    ),
    ("window.controlsStyle", SettingDefault::Str("native")),
    ("window.commandCenter", SettingDefault::Bool(true)),
    ("window.menuBarVisibility", SettingDefault::Str("classic")),
    ("window.menuStyle", SettingDefault::Str("inherit")),
    ("window.zoomLevel", SettingDefault::Num(0.0)),
    ("window.zoomPerWindow", SettingDefault::Bool(true)),
    ("window.restoreWindows", SettingDefault::Str("all")),
    (
        "workbench.layoutControl.enabled",
        SettingDefault::Bool(true),
    ),
    ("workbench.sideBar.location", SettingDefault::Str("left")),
    (
        "workbench.panel.defaultLocation",
        SettingDefault::Str("bottom"),
    ),
    ("workbench.panel.showLabels", SettingDefault::Bool(true)),
    ("workbench.statusBar.visible", SettingDefault::Bool(true)),
    (
        "workbench.notifications.position",
        SettingDefault::Str("bottom-right"),
    ),
    (
        "workbench.notifications.showInTitleBar",
        SettingDefault::Bool(true),
    ),
    ("zenMode.fullScreen", SettingDefault::Bool(true)),
    ("zenMode.centerLayout", SettingDefault::Bool(true)),
    ("zenMode.hideActivityBar", SettingDefault::Bool(true)),
    ("zenMode.hideStatusBar", SettingDefault::Bool(true)),
    ("zenMode.hideLineNumbers", SettingDefault::Bool(true)),
    ("zenMode.showTabs", SettingDefault::Str("multiple")),
    ("zenMode.silentNotifications", SettingDefault::Bool(true)),
    ("zenMode.restore", SettingDefault::Bool(true)),
];
#[derive(Clone, Copy)]
enum SettingDefault {
    Str(&'static str),
    Bool(bool),
    Num(f64),
}
pub fn register_settings(r: &mut SettingRegistry) -> Result<()> {
    for (key, default) in SETTINGS {
        r.register(
            *key,
            Setting {
                default: match default {
                    SettingDefault::Str(s) => Value::String((*s).into()),
                    SettingDefault::Bool(b) => Value::Bool(*b),
                    SettingDefault::Num(n) => Value::Number(*n),
                },
                rove_default: None,
                language_overridable: false,
            },
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ 颜色

/// (key, 深色, 浅色)。取值对照 VS Code 2026 默认主题（深色与 `2026-dark.json` 保持同一色系，
/// 浅色取 Light Modern）；None 为明确不设色。高对比度主题由 #10 加载主题文件时提供，
/// 这里的高对比度默认值暂取同侧（深 / 浅）的值。
type Rgba = Option<u32>;
const COLORS: &[(&str, Rgba, Rgba)] = &[
    (
        "titleBar.activeBackground",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "titleBar.activeForeground",
        Some(0xccccccff),
        Some(0x1e1e1eff),
    ),
    (
        "titleBar.inactiveBackground",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "titleBar.inactiveForeground",
        Some(0x8c8c8cff),
        Some(0x8b949eff),
    ),
    ("titleBar.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    (
        "commandCenter.foreground",
        Some(0xccccccff),
        Some(0x1e1e1eff),
    ),
    (
        "commandCenter.activeForeground",
        Some(0xffffffff),
        Some(0x1e1e1eff),
    ),
    (
        "commandCenter.inactiveForeground",
        Some(0x8c8c8cff),
        Some(0x8b949eff),
    ),
    (
        "commandCenter.background",
        Some(0xffffff0d),
        Some(0x0000000a),
    ),
    (
        "commandCenter.activeBackground",
        Some(0xffffff14),
        Some(0x00000014),
    ),
    ("commandCenter.border", Some(0xffffff1f), Some(0x00000020)),
    (
        "commandCenter.inactiveBorder",
        Some(0xffffff14),
        Some(0x00000014),
    ),
    (
        "commandCenter.activeBorder",
        Some(0xffffff2e),
        Some(0x0000002e),
    ),
    (
        "menubar.selectionForeground",
        Some(0xccccccff),
        Some(0x1e1e1eff),
    ),
    (
        "menubar.selectionBackground",
        Some(0xffffff1a),
        Some(0xb8b8b850),
    ),
    ("menubar.selectionBorder", None, None),
    ("menu.foreground", Some(0xccccccff), Some(0x3b3b3bff)),
    ("menu.background", Some(0x202122ff), Some(0xffffffff)),
    (
        "menu.selectionForeground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    (
        "menu.selectionBackground",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    ("menu.selectionBorder", None, None),
    (
        "menu.separatorBackground",
        Some(0x454545ff),
        Some(0xd4d4d4ff),
    ),
    ("menu.border", Some(0x454545ff), Some(0xcececeff)),
    ("activityBar.background", Some(0x191a1bff), Some(0xf8f8f8ff)),
    ("activityBar.foreground", Some(0xd7d7d7ff), Some(0x1f1f1fff)),
    (
        "activityBar.inactiveForeground",
        Some(0x868686ff),
        Some(0x616161ff),
    ),
    ("activityBar.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    (
        "activityBar.activeBorder",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    ("activityBar.activeBackground", None, None),
    (
        "activityBar.activeFocusBorder",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    ("activityBar.dropBorder", Some(0xd7d7d7ff), Some(0x1f1f1fff)),
    (
        "activityBarBadge.background",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    (
        "activityBarBadge.foreground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    ("sideBar.background", Some(0x191a1bff), Some(0xf8f8f8ff)),
    ("sideBar.foreground", Some(0xbfbfbfff), Some(0x3b3b3bff)),
    ("sideBar.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    (
        "sideBarTitle.foreground",
        Some(0xccccccff),
        Some(0x3b3b3bff),
    ),
    (
        "sideBarTitle.background",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "sideBarSectionHeader.background",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "sideBarSectionHeader.foreground",
        Some(0xccccccff),
        Some(0x3b3b3bff),
    ),
    (
        "sideBarSectionHeader.border",
        Some(0x2b2b2bff),
        Some(0xe5e5e5ff),
    ),
    ("panel.background", Some(0x191a1bff), Some(0xf8f8f8ff)),
    ("panel.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    (
        "panelTitle.activeBorder",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    (
        "panelTitle.activeForeground",
        Some(0xccccccff),
        Some(0x3b3b3bff),
    ),
    (
        "panelTitle.inactiveForeground",
        Some(0x9d9d9dff),
        Some(0x3b3b3bff),
    ),
    ("panelTitle.border", None, None),
    ("statusBar.background", Some(0x191a1bff), Some(0xf8f8f8ff)),
    ("statusBar.foreground", Some(0x8c8c8cff), Some(0x3b3b3bff)),
    ("statusBar.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    ("statusBar.focusBorder", Some(0x0078d4ff), Some(0x005fb8ff)),
    (
        "statusBar.noFolderBackground",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "statusBar.noFolderForeground",
        Some(0x8c8c8cff),
        Some(0x3b3b3bff),
    ),
    (
        "statusBarItem.activeBackground",
        Some(0xffffff2e),
        Some(0x1f1f1f1f),
    ),
    (
        "statusBarItem.hoverBackground",
        Some(0xffffff1f),
        Some(0x1f1f1f11),
    ),
    (
        "statusBarItem.hoverForeground",
        Some(0xffffffff),
        Some(0x1e1e1eff),
    ),
    (
        "statusBarItem.focusBorder",
        Some(0x0078d4ff),
        Some(0x005fb8ff),
    ),
    (
        "statusBarItem.prominentBackground",
        Some(0x6e768166),
        Some(0x6e768166),
    ),
    (
        "statusBarItem.prominentForeground",
        Some(0xffffffff),
        Some(0x1e1e1eff),
    ),
    (
        "statusBarItem.prominentHoverBackground",
        Some(0x6e768199),
        Some(0x6e768199),
    ),
    (
        "statusBarItem.prominentHoverForeground",
        Some(0xffffffff),
        Some(0x1e1e1eff),
    ),
    (
        "statusBarItem.errorBackground",
        Some(0xc72e0fff),
        Some(0xc72e0fff),
    ),
    (
        "statusBarItem.errorForeground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    (
        "statusBarItem.errorHoverBackground",
        Some(0xdb4f32ff),
        Some(0xdb4f32ff),
    ),
    (
        "statusBarItem.errorHoverForeground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    (
        "statusBarItem.warningBackground",
        Some(0x7a6400ff),
        Some(0x725102ff),
    ),
    (
        "statusBarItem.warningForeground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    (
        "statusBarItem.warningHoverBackground",
        Some(0x9c8000ff),
        Some(0x946a03ff),
    ),
    (
        "statusBarItem.warningHoverForeground",
        Some(0xffffffff),
        Some(0xffffffff),
    ),
    (
        "notifications.background",
        Some(0x202122ff),
        Some(0xffffffff),
    ),
    (
        "notifications.foreground",
        Some(0xccccccff),
        Some(0x3b3b3bff),
    ),
    ("notifications.border", Some(0x2b2b2bff), Some(0xe5e5e5ff)),
    (
        "notificationToast.border",
        Some(0x2b2b2bff),
        Some(0xe5e5e5ff),
    ),
    (
        "notificationCenter.border",
        Some(0x2b2b2bff),
        Some(0xe5e5e5ff),
    ),
    (
        "notificationCenterHeader.background",
        Some(0x191a1bff),
        Some(0xf8f8f8ff),
    ),
    (
        "notificationCenterHeader.foreground",
        Some(0xccccccff),
        Some(0x3b3b3bff),
    ),
    (
        "notificationLink.foreground",
        Some(0x4daafcff),
        Some(0x005fb8ff),
    ),
    (
        "notificationsErrorIcon.foreground",
        Some(0xf14c4cff),
        Some(0xe51400ff),
    ),
    (
        "notificationsWarningIcon.foreground",
        Some(0xcca700ff),
        Some(0xbf8803ff),
    ),
    (
        "notificationsInfoIcon.foreground",
        Some(0x3794ffff),
        Some(0x1a85ffff),
    ),
    ("progressBar.background", Some(0x0078d4ff), Some(0x005fb8ff)),
    ("window.activeBorder", None, None),
    ("window.inactiveBorder", None, None),
];

fn rgba(v: Rgba) -> Option<Color> {
    v.map(|v| Color((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8))
}
pub fn register_colors(r: &mut ColorRegistry) -> Result<()> {
    for (key, dark, light) in COLORS {
        r.register(
            *key,
            ColorDefaults {
                dark: rgba(*dark),
                light: rgba(*light),
                high_contrast_dark: rgba(*dark),
                high_contrast_light: rgba(*light),
            },
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ 界面字符串

const STRINGS: &[(&str, &str)] = &[
    ("category.view", rove_i18n::zh_cn::CATEGORY_VIEW),
    (
        "category.notifications",
        rove_i18n::zh_cn::CATEGORY_NOTIFICATIONS,
    ),
    ("menubar.file", rove_i18n::zh_cn::CATEGORY_FILE),
    ("menubar.edit", rove_i18n::zh_cn::MENUBAR_EDIT),
    ("menubar.selection", rove_i18n::zh_cn::COMMAND_LIST_SELECT),
    ("menubar.view", rove_i18n::zh_cn::CATEGORY_VIEW),
    ("menubar.go", rove_i18n::zh_cn::MENUBAR_GO),
    ("menubar.help", rove_i18n::zh_cn::MENUBAR_HELP),
    ("menubar.compact", rove_i18n::zh_cn::MENUBAR_COMPACT),
    ("activityBar.manage", rove_i18n::zh_cn::ACTIVITY_BAR_MANAGE),
    // 菜单项标题：取 VS Code 中文语言包的措辞（与命令标题可以不同，例如命令是「关闭活动标签」，
    // 菜单上写「关闭编辑器」）。
    (
        "menu.newUntitledFile",
        rove_i18n::zh_cn::MENU_NEW_UNTITLED_FILE,
    ),
    ("menu.openFile", rove_i18n::zh_cn::MENU_OPEN_FILE),
    ("menu.openFolder", rove_i18n::zh_cn::MENU_OPEN_FOLDER),
    ("menu.openRecent", rove_i18n::zh_cn::MENU_OPEN_RECENT),
    ("menu.save", rove_i18n::zh_cn::MENU_SAVE),
    ("menu.saveAs", rove_i18n::zh_cn::MENU_SAVE_AS),
    ("menu.saveAll", rove_i18n::zh_cn::MENU_SAVE_ALL),
    ("menu.revertFile", rove_i18n::zh_cn::MENU_REVERT_FILE),
    ("menu.closeEditor", rove_i18n::zh_cn::MENU_CLOSE_EDITOR),
    (
        "menu.closeWindow",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_CLOSE_WINDOW,
    ),
    ("menu.quit", rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_QUIT),
    ("menu.undo", rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNDO),
    ("menu.redo", rove_i18n::zh_cn::CODE_VIEW_COMMAND_REDO),
    ("menu.cut", rove_i18n::zh_cn::CODE_VIEW_COMMAND_CUT),
    ("menu.copy", rove_i18n::zh_cn::ABOUT_COPY),
    ("menu.paste", rove_i18n::zh_cn::CODE_VIEW_COMMAND_PASTE),
    ("menu.find", rove_i18n::zh_cn::COMMAND_LIST_FIND),
    ("menu.replace", rove_i18n::zh_cn::FIND_BUTTON_REPLACE),
    (
        "menu.findInFiles",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_FIND_IN_FILES,
    ),
    (
        "menu.toggleLineComment",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_COMMENT_LINE,
    ),
    (
        "menu.toggleBlockComment",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_BLOCK_COMMENT,
    ),
    (
        "menu.selectAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_ALL,
    ),
    (
        "menu.copyLinesUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_COPY_LINES_UP,
    ),
    (
        "menu.copyLinesDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_COPY_LINES_DOWN,
    ),
    (
        "menu.moveLinesUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_MOVE_LINES_UP,
    ),
    (
        "menu.moveLinesDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_MOVE_LINES_DOWN,
    ),
    (
        "menu.insertCursorAbove",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INSERT_CURSOR_ABOVE,
    ),
    (
        "menu.insertCursorBelow",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INSERT_CURSOR_BELOW,
    ),
    (
        "menu.insertCursorAtEndOfLines",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INSERT_CURSOR_AT_END_OF_EACH_LINE_SELECTED,
    ),
    (
        "menu.addSelectionToPreviousFindMatch",
        rove_i18n::zh_cn::MENU_ADD_SELECTION_TO_PREVIOUS_FIND_MATCH,
    ),
    (
        "menu.addSelectionToNextFindMatch",
        rove_i18n::zh_cn::MENU_ADD_SELECTION_TO_NEXT_FIND_MATCH,
    ),
    (
        "menu.selectHighlights",
        rove_i18n::zh_cn::FIND_COMMAND_SELECT_ALL_MATCHES,
    ),
    (
        "menu.navigateBack",
        rove_i18n::zh_cn::EDITORS_COMMAND_NAVIGATE_BACK,
    ),
    (
        "menu.navigateForward",
        rove_i18n::zh_cn::EDITORS_COMMAND_NAVIGATE_FORWARD,
    ),
    (
        "menu.lastEditLocation",
        rove_i18n::zh_cn::MENU_LAST_EDIT_LOCATION,
    ),
    ("menu.gotoFile", rove_i18n::zh_cn::COMMANDS_QUICK_OPEN),
    (
        "menu.gotoSymbolInWorkspace",
        rove_i18n::zh_cn::MENU_GOTO_SYMBOL_IN_WORKSPACE,
    ),
    (
        "menu.gotoDefinition",
        rove_i18n::zh_cn::MENU_GOTO_DEFINITION,
    ),
    (
        "menu.gotoDeclaration",
        rove_i18n::zh_cn::MENU_GOTO_DECLARATION,
    ),
    (
        "menu.gotoTypeDefinition",
        rove_i18n::zh_cn::MENU_GOTO_TYPE_DEFINITION,
    ),
    (
        "menu.gotoImplementation",
        rove_i18n::zh_cn::MENU_GOTO_IMPLEMENTATION,
    ),
    (
        "menu.gotoReferences",
        rove_i18n::zh_cn::MENU_GOTO_REFERENCES,
    ),
    (
        "menu.gotoSymbolInEditor",
        rove_i18n::zh_cn::MENU_GOTO_SYMBOL_IN_EDITOR,
    ),
    ("menu.gotoLine", rove_i18n::zh_cn::COMMANDS_GOTO_LINE),
    (
        "menu.toggleWordWrap",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_WORD_WRAP,
    ),
    ("menu.welcome", rove_i18n::zh_cn::MENU_WELCOME),
    ("menu.explorer", rove_i18n::zh_cn::MENU_EXPLORER),
    ("menu.search", rove_i18n::zh_cn::MENU_SEARCH),
    (
        "menu.problems",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTIONS_VIEW_PROBLEMS,
    ),
    ("menu.toggleSidebar", rove_i18n::zh_cn::MENU_TOGGLE_SIDEBAR),
    (
        "menu.toggleSidebarPosition",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_TOGGLE_SIDEBAR_POSITION,
    ),
    (
        "menu.toggleStatusBar",
        rove_i18n::zh_cn::MENU_TOGGLE_STATUS_BAR,
    ),
    ("menu.togglePanel", rove_i18n::zh_cn::MENU_TOGGLE_PANEL),
    (
        "menu.zoomIn",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_IN,
    ),
    (
        "menu.zoomOut",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_OUT,
    ),
    (
        "menu.zoomReset",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_ZOOM_RESET,
    ),
    (
        "menu.commandPalette",
        rove_i18n::zh_cn::MENU_COMMAND_PALETTE,
    ),
    ("menu.toggleDnd", rove_i18n::zh_cn::MENU_TOGGLE_DND),
    ("view.explorer", rove_i18n::zh_cn::MENU_EXPLORER),
    ("view.search", rove_i18n::zh_cn::MENU_SEARCH),
    ("view.folders", rove_i18n::zh_cn::VIEW_FOLDERS),
    (
        "view.problems",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTIONS_VIEW_PROBLEMS,
    ),
    ("view.empty", rove_i18n::zh_cn::VIEW_EMPTY),
    ("problems.empty", rove_i18n::zh_cn::PROBLEMS_EMPTY),
    (
        "status.problems.name",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTIONS_VIEW_PROBLEMS,
    ),
    (
        "menu.toggleAuxiliary",
        rove_i18n::zh_cn::V11_MENU_TOGGLEAUXILIARY,
    ),
    (
        "layout.toggleAuxiliary",
        rove_i18n::zh_cn::V11_LAYOUT_TOGGLEAUXILIARY,
    ),
    ("view.openEditors", rove_i18n::zh_cn::V11_VIEW_OPENEDITORS),
    (
        "view.openEditors.group",
        rove_i18n::zh_cn::V11_VIEW_OPENEDITORS_GROUP,
    ),
    (
        "view.openEditors.preview",
        rove_i18n::zh_cn::V11_VIEW_OPENEDITORS_PREVIEW,
    ),
    ("bookmarks.title", rove_i18n::zh_cn::V11_BOOKMARKS_TITLE),
    ("bookmarks.loading", rove_i18n::zh_cn::V11_BOOKMARKS_LOADING),
    (
        "bookmarks.noTarget",
        rove_i18n::zh_cn::V11_BOOKMARKS_NOTARGET,
    ),
    ("bookmarks.added", rove_i18n::zh_cn::V11_BOOKMARKS_ADDED),
    ("bookmarks.removed", rove_i18n::zh_cn::V11_BOOKMARKS_REMOVED),
    ("bookmarks.group", rove_i18n::zh_cn::V11_BOOKMARKS_GROUP),
    ("bookmarks.default", rove_i18n::zh_cn::V11_BOOKMARKS_DEFAULT),
    ("bookmarks.toggle", rove_i18n::zh_cn::V11_BOOKMARKS_TOGGLE),
    ("bookmarks.assign", rove_i18n::zh_cn::V11_BOOKMARKS_ASSIGN),
    ("bookmarks.remove", rove_i18n::zh_cn::V11_BOOKMARKS_REMOVE),
    ("bookmarks.next", rove_i18n::zh_cn::V11_BOOKMARKS_NEXT),
    (
        "bookmarks.previous",
        rove_i18n::zh_cn::V11_BOOKMARKS_PREVIOUS,
    ),
    ("bookmarks.empty", rove_i18n::zh_cn::V11_BOOKMARKS_EMPTY),
    ("bookmarks.missing", rove_i18n::zh_cn::V11_BOOKMARKS_MISSING),
    (
        "bookmarks.detached",
        rove_i18n::zh_cn::V11_BOOKMARKS_DETACHED,
    ),
    ("bookmarks.moved", rove_i18n::zh_cn::V11_BOOKMARKS_MOVED),
    (
        "bookmarks.location",
        rove_i18n::zh_cn::V11_BOOKMARKS_LOCATION,
    ),
    ("bookmarks.noFile", rove_i18n::zh_cn::V11_BOOKMARKS_NOFILE),
    ("bookmarks.failed", rove_i18n::zh_cn::V11_BOOKMARKS_FAILED),
    (
        "status.problems.text",
        "$(error) {errors}  $(warning) {warnings}",
    ),
    (
        "status.problems.none",
        rove_i18n::zh_cn::STATUS_PROBLEMS_NONE,
    ),
    (
        "status.problems.tooltip",
        rove_i18n::zh_cn::STATUS_PROBLEMS_TOOLTIP,
    ),
    (
        "status.notifications.name",
        rove_i18n::zh_cn::CATEGORY_NOTIFICATIONS,
    ),
    (
        "status.notifications.none",
        rove_i18n::zh_cn::NOTIFICATIONS_CENTER_EMPTY,
    ),
    (
        "status.notifications.some",
        rove_i18n::zh_cn::STATUS_NOTIFICATIONS_SOME,
    ),
    (
        "status.notifications.dnd",
        rove_i18n::zh_cn::STATUS_NOTIFICATIONS_DND,
    ),
    ("commandCenter.placeholder", "{name}"),
    (
        "commandCenter.tooltip",
        rove_i18n::zh_cn::COMMAND_CENTER_TOOLTIP,
    ),
    (
        "layout.toggleSidebar",
        rove_i18n::zh_cn::LAYOUT_TOGGLE_SIDEBAR,
    ),
    ("layout.togglePanel", rove_i18n::zh_cn::LAYOUT_TOGGLE_PANEL),
    ("window.minimize", rove_i18n::zh_cn::WINDOW_MINIMIZE),
    ("window.maximize", rove_i18n::zh_cn::WINDOW_MAXIMIZE),
    ("window.restore", rove_i18n::zh_cn::WINDOW_RESTORE),
    ("window.close", rove_i18n::zh_cn::ABOUT_CLOSE),
    (
        "panel.close",
        rove_i18n::zh_cn::COMMAND_WORKBENCH_ACTION_CLOSE_PANEL,
    ),
    ("panel.maximize", rove_i18n::zh_cn::PANEL_MAXIMIZE),
    (
        "notifications.center",
        rove_i18n::zh_cn::CATEGORY_NOTIFICATIONS,
    ),
    (
        "notifications.centerEmpty",
        rove_i18n::zh_cn::NOTIFICATIONS_CENTER_EMPTY,
    ),
    (
        "notifications.clearAll",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_CLEAR_ALL,
    ),
    (
        "notifications.toggleDnd",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_TOGGLE_DO_NOT_DISTURB_MODE,
    ),
    (
        "notifications.hide",
        rove_i18n::zh_cn::COMMAND_NOTIFICATIONS_HIDE_LIST,
    ),
    (
        "notifications.close",
        rove_i18n::zh_cn::COMMAND_NOTIFICATION_CLEAR,
    ),
    ("notifications.count", "{count}"),
    (
        "feedback.neverShowAgain",
        rove_i18n::zh_cn::FEEDBACK_NEVER_SHOW_AGAIN,
    ),
    ("feedback.close", rove_i18n::zh_cn::ABOUT_CLOSE),
    ("feedback.dialogTitle", "Rove"),
];

pub fn register_strings(t: &mut StringTable) -> Result<()> {
    for (key, value) in STRINGS {
        t.register(*key, Arc::from(*value))?;
    }
    for (id, title, _) in COMMANDS {
        t.register(command_title_key(id), Arc::from(*title))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_i18n::Strings;

    #[test]
    fn every_registration_resolves() {
        let mut strings = rove_i18n::chinese().unwrap();
        register_strings(&mut strings).unwrap();
        let mut commands = CommandRegistry::default();
        register_commands(&mut commands).unwrap();
        let mut menus = MenuRegistry::default();
        register_menus(&mut menus).unwrap();
        let mut views = ContributionRegistry::default();
        register_contributions(&mut views).unwrap();
        register_settings(&mut SettingRegistry::default()).unwrap();
        register_colors(&mut ColorRegistry::default()).unwrap();
        for (_, c) in commands.entries() {
            strings.text(&Message::key(c.title_key.clone())).unwrap();
            if let Some(k) = &c.category_key {
                strings.text(&Message::key(k.clone())).unwrap();
            }
        }
        for (_, m) in menus.entries() {
            strings.text(m.title.as_ref().unwrap()).unwrap();
            strings.text(&Message::key(m.menu.title_key())).unwrap();
        }
        for (_, v) in views.entries() {
            strings.text(&v.title).unwrap();
            if let Some(c) = &v.command {
                assert!(commands.get(c).is_some(), "{c} 未登记");
            }
        }
    }

    /// UX_SPEC §1.2：菜单栏是文件、编辑、选择、查看、转到、帮助（没有运行与终端），
    /// 每个菜单里的项与 VS Code 的菜单一致，并且只有本仓库真正实现了的命令才会出现。
    /// 以后再实现新命令、往菜单里加项，就在这张期望表里追加一行。
    #[test]
    fn the_menu_bar_lists_the_vscode_menus_in_order() {
        use crate::shell::menus::{visible_items, visible_menus};
        gpui::TestAppContext::single().update(|_cx| {
            let menus = crate::shell::view::default_menus();
            let center = crate::keys::default_commands().unwrap();
            let commands = center.registry();
            // 与界面一样的判定：工作台自己实现的，加上实现该命令的模块给出的 GPUI action。
            let implemented = |id: &str| is_implemented(id);
            let items = |menu: MenuId| -> Vec<String> {
                visible_items(&menus, menu, commands, &implemented)
                    .into_iter()
                    .map(|(_, item)| item.command.to_string())
                    .collect()
            };
            assert_eq!(
                visible_menus(&menus, commands, &implemented),
                MenuId::MENU_BAR.to_vec(),
                "六个菜单都至少有一项可用"
            );
            assert_eq!(
                items(MenuId::File),
                [
                    "workbench.action.files.newUntitledFile",
                    "workbench.action.files.openFile",
                    "workbench.action.files.openFolder",
                    "workbench.action.openRecent",
                    "workbench.action.files.save",
                    "workbench.action.files.saveAs",
                    "workbench.action.files.saveAll",
                    "workbench.action.files.revert",
                    "workbench.action.closeActiveEditor",
                    "workbench.action.closeWindow",
                    "workbench.action.quit",
                ]
            );
            assert_eq!(
                items(MenuId::Edit),
                [
                    "undo",
                    "redo",
                    "editor.action.clipboardCutAction",
                    "editor.action.clipboardCopyAction",
                    "editor.action.clipboardPasteAction",
                    "actions.find",
                    "editor.action.startFindReplaceAction",
                    "workbench.action.findInFiles",
                    "editor.action.commentLine",
                    "editor.action.blockComment",
                ]
            );
            assert_eq!(
                items(MenuId::Selection),
                [
                    "editor.action.selectAll",
                    "editor.action.copyLinesUpAction",
                    "editor.action.copyLinesDownAction",
                    "editor.action.moveLinesUpAction",
                    "editor.action.moveLinesDownAction",
                    "editor.action.insertCursorAbove",
                    "editor.action.insertCursorBelow",
                    "editor.action.insertCursorAtEndOfEachLineSelected",
                    "editor.action.addSelectionToPreviousFindMatch",
                    "editor.action.addSelectionToNextFindMatch",
                    "editor.action.selectHighlights",
                ]
            );
            assert_eq!(
                items(MenuId::Go),
                [
                    "workbench.action.navigateBack",
                    "workbench.action.navigateForward",
                    "workbench.action.navigateToLastEditLocation",
                    "workbench.action.quickOpen",
                    "workbench.action.showAllSymbols",
                    "editor.action.revealDefinition",
                    "editor.action.goToDeclaration",
                    "editor.action.goToTypeDefinition",
                    "editor.action.goToImplementation",
                    "editor.action.goToReferences",
                    "workbench.action.gotoSymbol",
                    "workbench.action.gotoLine",
                ]
            );
            assert_eq!(
                items(MenuId::Help),
                [
                    "workbench.action.showWelcomePage",
                    "notifications.toggleDoNotDisturbMode",
                ]
            );
            // 查看菜单：命令面板在最前，其余是 #16 自己的视图 / 外观 / 缩放项。
            let view = items(MenuId::View);
            assert_eq!(
                view.first().map(String::as_str),
                Some("workbench.action.showCommands")
            );
            assert!(view.iter().any(|c| c == "editor.action.toggleWordWrap"));
            // 没实现的命令不许出现在菜单里（跨文件替换、问题导航、展开选定内容……）。
            for (_, item) in menus.entries() {
                assert!(
                    commands.get(&item.command).is_some(),
                    "{} 未登记",
                    item.command
                );
            }
        });
    }

    #[test]
    fn key_labels_follow_vscode_style() {
        gpui::TestAppContext::single().update(|cx| {
            assert_eq!(
                key_label("workbench.action.toggleSidebarVisibility", cx).as_deref(),
                Some("Ctrl+B")
            );
            assert_eq!(
                key_label("workbench.actions.view.problems", cx).as_deref(),
                Some("Ctrl+Shift+M")
            );
            assert_eq!(
                key_label("notifications.showList", cx).as_deref(),
                Some("Ctrl+K Ctrl+Shift+N")
            );
            assert_eq!(
                key_label("workbench.action.focusNextPart", cx).as_deref(),
                Some("F6")
            );
            assert_eq!(
                key_label("workbench.action.zoomIn", cx).as_deref(),
                Some("Ctrl+=")
            );
            assert_eq!(key_label("rove.index.rebuild", cx), None);
        });
    }
}
