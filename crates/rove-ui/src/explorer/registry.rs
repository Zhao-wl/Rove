//! 资源管理器的登记项（#23）：命令（VS Code ID）、界面字符串、上下文键与命令的 GPUI action。
//!
//! - 设置项（`explorer.*`、`workbench.editor.decorations.*`）在 `rove_config` 的内置目录里；
//! - 颜色键（`symbolIcon.fileForeground` / `folderForeground`、`list.*`、`sideBar*`）是 #10 登记的 P0 键，
//!   `gitDecoration.*` 按 THEME_COLORS 静默忽略；
//! - 视图小节 `workbench.explorer.fileView` 与容器由 #16 的 `shell::catalog` 登记，默认键位来自 #14 的
//!   VS Code 默认键位表（`enter`、`ctrl+enter`、`space`、`home` / `end` / `left` / `right`、`ctrl+shift+e`），
//!   这里都不重复登记；
//! - #63 的文件操作命令与反馈同样由此登记。
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use std::sync::Arc;

pub const OPEN_AND_PASS_FOCUS: &str = "explorer.openAndPassFocus";
pub const OPEN_TO_SIDE: &str = "explorer.openToSide";
pub const OPEN_PRESERVE_FOCUS: &str = "filesExplorer.openFilePreserveFocus";
pub const FIRST_COMPRESSED: &str = "firstCompressedFolder";
pub const LAST_COMPRESSED: &str = "lastCompressedFolder";
pub const NEXT_COMPRESSED: &str = "nextCompressedFolder";
pub const PREVIOUS_COMPRESSED: &str = "previousCompressedFolder";
pub const SHOW_ACTIVE_FILE: &str = "workbench.files.action.showActiveFileInExplorer";
/// 空状态按钮执行的命令（对话框由 #28 / #16 提供）。
pub const OPEN_FOLDER: &str = "workbench.action.files.openFolder";

pub const SELECT_COMPARE: &str = "selectForCompare";
pub const COMPARE_WITH: &str = "compareFiles";
pub const COMPARE_PAIR: &str = "compareSelected";
pub const COMPARE_HEAD: &str = "git.openChange";
pub const COMPARE_SAVED: &str = "workbench.files.action.compareWithSaved";
pub const COPY_PATH: &str = "copyFilePath";
pub const COPY_RELATIVE_PATH: &str = "copyRelativeFilePath";
pub const COPY_ACTIVE_PATH: &str = "workbench.action.files.copyPathOfActiveFile";
pub const REVEAL_PATH: &str = "revealFileInOS";
pub const REVEAL_ACTIVE_PATH: &str = "workbench.action.files.revealActiveFileInWindows";
pub const REVEAL_FAILED: &str = "explorer.reveal.failed";

pub const NEW_FILE: &str = "explorer.newFile";
pub const NEW_FOLDER: &str = "explorer.newFolder";
pub const CREATE_FILE: &str = "workbench.files.action.createFileFromExplorer";
pub const CREATE_FOLDER: &str = "workbench.files.action.createFolderFromExplorer";
pub const RENAME_FILE: &str = "renameFile";
pub const REFRESH_FILES: &str = "workbench.files.action.refreshFilesExplorer";

pub fn is_name_command(id: &str) -> bool {
    matches!(
        id,
        NEW_FILE | NEW_FOLDER | CREATE_FILE | CREATE_FOLDER | RENAME_FILE
    )
}

pub const COPY_FILES: &str = "filesExplorer.copy";
pub const CUT_FILES: &str = "filesExplorer.cut";
pub const PASTE_FILES: &str = "filesExplorer.paste";
pub const CANCEL_CUT: &str = "filesExplorer.cancelCut";

pub fn is_clipboard_command(id: &str) -> bool {
    cfg!(windows) && matches!(id, COPY_FILES | CUT_FILES | PASTE_FILES | CANCEL_CUT)
}

pub const DELETE_FILE: &str = "deleteFile";
pub const MOVE_TO_TRASH: &str = "moveFileToTrash";
pub const UNDO_FILE_OPERATION: &str = "undo";
pub const FILE_OP_CONFIRM: &str = "explorer.operation.confirm";
pub const FILE_OP_CANCEL: &str = "explorer.operation.cancel";
pub const FILE_OP_REMEMBER: &str = "explorer.operation.remember";
pub const FILE_OP_FEEDBACK_PREFIX: &str = "explorer.fileOperation.";

#[derive(Clone, Copy)]
pub enum MenuWhen {
    Create,
    Item,
    Writable,
    Recycle,
    Permanent,
    Basket,
}

pub const FILE_CONTEXT_MENU: &[(&str, MenuWhen)] = &[
    (NEW_FILE, MenuWhen::Create),
    (NEW_FOLDER, MenuWhen::Create),
    (RENAME_FILE, MenuWhen::Writable),
    (MOVE_TO_TRASH, MenuWhen::Recycle),
    (DELETE_FILE, MenuWhen::Permanent),
    #[cfg(windows)]
    (COPY_FILES, MenuWhen::Item),
    #[cfg(windows)]
    (CUT_FILES, MenuWhen::Writable),
    #[cfg(windows)]
    (PASTE_FILES, MenuWhen::Create),
    (SELECT_COMPARE, MenuWhen::Item),
    (COMPARE_WITH, MenuWhen::Item),
    (COMPARE_PAIR, MenuWhen::Item),
    (COPY_PATH, MenuWhen::Item),
    (COPY_RELATIVE_PATH, MenuWhen::Item),
    (REVEAL_PATH, MenuWhen::Item),
    (crate::context_basket::registry::ADD, MenuWhen::Basket),
];

/// VS Code 上下文键（默认键位的 when 子句用到）。
pub mod context {
    pub const FILES_EXPLORER_FOCUS: &str = "filesExplorerFocus";
    pub const VIEWLET_FOCUS: &str = "explorerViewletFocus";
    pub const FOLDERS_VIEW_VISIBLE: &str = "foldersViewVisible";
    pub const RESOURCE_IS_FOLDER: &str = "explorerResourceIsFolder";
    pub const RESOURCE_IS_ROOT: &str = "explorerResourceIsRoot";
    pub const RESOURCE_READONLY: &str = "explorerResourceReadonly";
    pub const RESOURCE_TRASHABLE: &str = "explorerResourceMoveableToTrash";
    pub const RESOURCE_CUT: &str = "explorerResourceCut";
    pub const COMPRESSED_FOCUS: &str = "explorerViewletCompressedFocus";
    pub const COMPRESSED_FIRST_FOCUS: &str = "explorerViewletCompressedFirstFocus";
    pub const COMPRESSED_LAST_FOCUS: &str = "explorerViewletCompressedLastFocus";
}

/// (命令 ID, 标题字符串 key, 中文标题)
pub const COMMANDS: &[(&str, &str, &str)] = &[
    #[cfg(windows)]
    (
        COPY_FILES,
        "explorer.command.copyFiles",
        rove_i18n::zh_cn::ABOUT_COPY,
    ),
    #[cfg(windows)]
    (
        CUT_FILES,
        "explorer.command.cutFiles",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CUT,
    ),
    #[cfg(windows)]
    (
        PASTE_FILES,
        "explorer.command.pasteFiles",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_PASTE,
    ),
    #[cfg(windows)]
    (
        CANCEL_CUT,
        "explorer.command.cancelCut",
        rove_i18n::zh_cn::EXPLORER_COMMAND_CANCEL_CUT,
    ),
    (
        DELETE_FILE,
        "explorer.command.delete",
        rove_i18n::zh_cn::EXPLORER_COMMAND_DELETE,
    ),
    (
        MOVE_TO_TRASH,
        "explorer.command.trash",
        rove_i18n::zh_cn::EXPLORER_COMMAND_TRASH,
    ),
    (
        NEW_FILE,
        "explorer.command.newFile",
        rove_i18n::zh_cn::EXPLORER_COMMAND_NEW_FILE,
    ),
    (
        NEW_FOLDER,
        "explorer.command.newFolder",
        rove_i18n::zh_cn::EXPLORER_COMMAND_NEW_FOLDER,
    ),
    (
        CREATE_FILE,
        "explorer.command.createFile",
        rove_i18n::zh_cn::EXPLORER_COMMAND_CREATE_FILE,
    ),
    (
        CREATE_FOLDER,
        "explorer.command.createFolder",
        rove_i18n::zh_cn::EXPLORER_COMMAND_CREATE_FOLDER,
    ),
    (
        RENAME_FILE,
        "explorer.command.rename",
        rove_i18n::zh_cn::EXPLORER_COMMAND_RENAME,
    ),
    (
        REFRESH_FILES,
        "explorer.command.refresh",
        rove_i18n::zh_cn::EXPLORER_COMMAND_REFRESH,
    ),
    (
        SELECT_COMPARE,
        "compare.selectForCompare",
        rove_i18n::zh_cn::FILE_COMPARE_SELECT_COMPARE,
    ),
    (
        COMPARE_WITH,
        "compare.compareFiles",
        rove_i18n::zh_cn::FILE_COMPARE_COMPARE_WITH,
    ),
    (
        COMPARE_PAIR,
        "compare.compareSelected",
        rove_i18n::zh_cn::FILE_COMPARE_COMPARE_PAIR,
    ),
    (
        COMPARE_HEAD,
        "compare.git.openChange",
        rove_i18n::zh_cn::FILE_COMPARE_HEAD_COMMAND,
    ),
    (
        COMPARE_SAVED,
        "compare.workbench.files.action.compareWithSaved",
        rove_i18n::zh_cn::FILE_COMPARE_COMPARE_SAVED,
    ),
    (
        COPY_PATH,
        "explorer.command.copyPath",
        rove_i18n::zh_cn::EXPLORER_COMMAND_COPY_PATH,
    ),
    (
        COPY_RELATIVE_PATH,
        "explorer.command.copyRelativePath",
        rove_i18n::zh_cn::EXPLORER_COMMAND_COPY_RELATIVE_PATH,
    ),
    (
        COPY_ACTIVE_PATH,
        "explorer.command.copyActivePath",
        rove_i18n::zh_cn::EXPLORER_COMMAND_COPY_ACTIVE_PATH,
    ),
    (
        REVEAL_PATH,
        "explorer.command.revealInOs",
        rove_i18n::zh_cn::EXPLORER_COMMAND_REVEAL_IN_OS,
    ),
    (
        REVEAL_ACTIVE_PATH,
        "explorer.command.revealActiveInOs",
        rove_i18n::zh_cn::EXPLORER_COMMAND_REVEAL_ACTIVE_IN_OS,
    ),
    (
        OPEN_AND_PASS_FOCUS,
        "explorer.command.open",
        rove_i18n::zh_cn::EXPLORER_COMMAND_OPEN,
    ),
    (
        OPEN_TO_SIDE,
        "explorer.command.openToSide",
        rove_i18n::zh_cn::EXPLORER_COMMAND_OPEN_TO_SIDE,
    ),
    (
        OPEN_PRESERVE_FOCUS,
        "explorer.command.openPreserveFocus",
        rove_i18n::zh_cn::EXPLORER_COMMAND_OPEN_PRESERVE_FOCUS,
    ),
    (
        FIRST_COMPRESSED,
        "explorer.command.firstCompressed",
        rove_i18n::zh_cn::EXPLORER_COMMAND_FIRST_COMPRESSED,
    ),
    (
        LAST_COMPRESSED,
        "explorer.command.lastCompressed",
        rove_i18n::zh_cn::EXPLORER_COMMAND_LAST_COMPRESSED,
    ),
    (
        NEXT_COMPRESSED,
        "explorer.command.nextCompressed",
        rove_i18n::zh_cn::EXPLORER_COMMAND_NEXT_COMPRESSED,
    ),
    (
        PREVIOUS_COMPRESSED,
        "explorer.command.previousCompressed",
        rove_i18n::zh_cn::EXPLORER_COMMAND_PREVIOUS_COMPRESSED,
    ),
    (
        SHOW_ACTIVE_FILE,
        "explorer.command.showActiveFile",
        rove_i18n::zh_cn::EXPLORER_COMMAND_SHOW_ACTIVE_FILE,
    ),
];

/// 界面字符串。
pub const STRINGS: &[(&str, &str)] = &[
    (
        "explorer.paste.native",
        rove_i18n::zh_cn::EXPLORER_PASTE_NATIVE,
    ),
    (
        "explorer.paste.replace",
        rove_i18n::zh_cn::EXPLORER_PASTE_REPLACE,
    ),
    (
        "explorer.drop.confirm",
        rove_i18n::zh_cn::EXPLORER_DROP_CONFIRM,
    ),
    (
        "explorer.operation.continue",
        rove_i18n::zh_cn::EXPLORER_OPERATION_CONTINUE,
    ),
    (
        "explorer.delete.recycle",
        rove_i18n::zh_cn::EXPLORER_DELETE_RECYCLE,
    ),
    (
        "explorer.delete.permanent",
        rove_i18n::zh_cn::EXPLORER_DELETE_PERMANENT,
    ),
    (
        "explorer.delete.fallback",
        rove_i18n::zh_cn::EXPLORER_DELETE_FALLBACK,
    ),
    (
        "explorer.delete.recycleButton",
        rove_i18n::zh_cn::EXPLORER_COMMAND_TRASH,
    ),
    (
        "explorer.delete.permanentButton",
        rove_i18n::zh_cn::EXPLORER_COMMAND_DELETE,
    ),
    ("explorer.operation.cancel", rove_i18n::zh_cn::COMMON_CANCEL),
    (
        "explorer.operation.neverAsk",
        rove_i18n::zh_cn::EXPLORER_OPERATION_NEVER_ASK,
    ),
    (
        "explorer.operation.targetOpen",
        rove_i18n::zh_cn::EXPLORER_OPERATION_TARGET_OPEN,
    ),
    (
        "explorer.operation.sourceChanged",
        rove_i18n::zh_cn::EXPLORER_OPERATION_SOURCE_CHANGED,
    ),
    ("explorer.operation.retry", rove_i18n::zh_cn::COMMON_RETRY),
    (
        "explorer.operation.failed",
        rove_i18n::zh_cn::EXPLORER_OPERATION_FAILED,
    ),
    (
        "explorer.operation.busy",
        rove_i18n::zh_cn::EXPLORER_OPERATION_BUSY,
    ),
    (
        "explorer.operation.locked",
        rove_i18n::zh_cn::EXPLORER_OPERATION_LOCKED,
    ),
    (
        "explorer.operation.long",
        rove_i18n::zh_cn::EXPLORER_OPERATION_LONG,
    ),
    (
        "explorer.operation.denied",
        rove_i18n::zh_cn::EXPLORER_OPERATION_DENIED,
    ),
    (
        "explorer.operation.sourceRetained",
        rove_i18n::zh_cn::EXPLORER_OPERATION_SOURCE_RETAINED,
    ),
    (
        "explorer.undo.restore",
        rove_i18n::zh_cn::EXPLORER_UNDO_RESTORE,
    ),
    (
        "explorer.undo.restoreButton",
        rove_i18n::zh_cn::EXPLORER_UNDO_RESTORE_BUTTON,
    ),
    ("explorer.name.empty", rove_i18n::zh_cn::EXPLORER_NAME_EMPTY),
    (
        "explorer.name.device",
        rove_i18n::zh_cn::EXPLORER_NAME_DEVICE,
    ),
    (
        "explorer.name.invalid",
        rove_i18n::zh_cn::EXPLORER_NAME_INVALID,
    ),
    (
        "explorer.name.exists",
        rove_i18n::zh_cn::EXPLORER_NAME_EXISTS,
    ),
    (
        "explorer.name.denied",
        rove_i18n::zh_cn::EXPLORER_NAME_DENIED,
    ),
    (
        "explorer.name.readonly",
        rove_i18n::zh_cn::EXPLORER_NAME_READONLY,
    ),
    (
        "explorer.name.locked",
        rove_i18n::zh_cn::EXPLORER_NAME_LOCKED,
    ),
    ("explorer.name.long", rove_i18n::zh_cn::EXPLORER_NAME_LONG),
    ("explorer.name.other", rove_i18n::zh_cn::EXPLORER_NAME_OTHER),
    (
        "explorer.name.recovery",
        rove_i18n::zh_cn::EXPLORER_NAME_RECOVERY,
    ),
    (REVEAL_FAILED, rove_i18n::zh_cn::EXPLORER_REVEAL_FAILED),
    ("explorer.empty", rove_i18n::zh_cn::EXPLORER_EMPTY),
    (
        "explorer.openFolder",
        rove_i18n::zh_cn::EXPLORER_OPEN_FOLDER,
    ),
    ("explorer.loading", rove_i18n::zh_cn::COMMON_LOADING),
    (
        "explorer.readFailed.permission",
        rove_i18n::zh_cn::EXPLORER_READ_FAILED_PERMISSION,
    ),
    (
        "explorer.readFailed.missing",
        rove_i18n::zh_cn::EXPLORER_READ_FAILED_MISSING,
    ),
    (
        "explorer.readFailed.tooLong",
        rove_i18n::zh_cn::EXPLORER_READ_FAILED_TOO_LONG,
    ),
    (
        "explorer.readFailed.other",
        rove_i18n::zh_cn::EXPLORER_READ_FAILED_OTHER,
    ),
    (
        "explorer.badge.readonly",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_LOCK,
    ),
    (
        "explorer.branch.title",
        rove_i18n::zh_cn::EXPLORER_BRANCH_TITLE,
    ),
    (
        "explorer.branch.only",
        rove_i18n::zh_cn::EXPLORER_BRANCH_ONLY,
    ),
    (
        "explorer.branch.author",
        rove_i18n::zh_cn::EXPLORER_BRANCH_AUTHOR,
    ),
    (
        "explorer.branch.commit",
        rove_i18n::zh_cn::EXPLORER_BRANCH_COMMIT,
    ),
    (
        "explorer.branch.allAuthors",
        rove_i18n::zh_cn::EXPLORER_BRANCH_ALL_AUTHORS,
    ),
    (
        "explorer.branch.whole",
        rove_i18n::zh_cn::EXPLORER_BRANCH_WHOLE,
    ),
    (
        "explorer.branch.parent",
        rove_i18n::zh_cn::EXPLORER_BRANCH_PARENT,
    ),
    (
        "explorer.branch.base",
        rove_i18n::zh_cn::EXPLORER_BRANCH_BASE,
    ),
    (
        "explorer.branch.clear",
        rove_i18n::zh_cn::EXPLORER_BRANCH_CLEAR,
    ),
    (
        "explorer.branch.files",
        rove_i18n::zh_cn::EXPLORER_BRANCH_FILES,
    ),
    (
        "explorer.branch.empty",
        rove_i18n::zh_cn::EXPLORER_BRANCH_EMPTY,
    ),
    (
        "explorer.branch.unavailable",
        rove_i18n::zh_cn::EXPLORER_BRANCH_UNAVAILABLE,
    ),
    (
        "explorer.branch.deleted",
        rove_i18n::zh_cn::EXPLORER_BRANCH_DELETED,
    ),
    (
        "explorer.git.onlyChanges",
        rove_i18n::zh_cn::EXPLORER_GIT_ONLY_CHANGES,
    ),
    (
        "explorer.git.allFiles",
        rove_i18n::zh_cn::EXPLORER_GIT_ALL_FILES,
    ),
    ("explorer.git.empty", rove_i18n::zh_cn::EXPLORER_GIT_EMPTY),
    (
        "explorer.git.deleted",
        rove_i18n::zh_cn::EXPLORER_GIT_DELETED,
    ),
    (
        "explorer.git.untracked",
        rove_i18n::zh_cn::EXPLORER_GIT_UNTRACKED,
    ),
    (
        "explorer.git.modified",
        rove_i18n::zh_cn::EXPLORER_GIT_MODIFIED,
    ),
    ("compare.loading", rove_i18n::zh_cn::FILE_COMPARE_LOADING),
    ("compare.pick", rove_i18n::zh_cn::FILE_COMPARE_PICK),
    ("compare.chosen", rove_i18n::zh_cn::FILE_COMPARE_CHOSEN),
    ("compare.head", rove_i18n::zh_cn::FILE_COMPARE_HEAD),
    ("compare.outside", rove_i18n::zh_cn::FILE_COMPARE_OUTSIDE),
    ("compare.noHead", rove_i18n::zh_cn::FILE_COMPARE_NO_HEAD),
    (
        "compare.untracked",
        rove_i18n::zh_cn::FILE_COMPARE_UNTRACKED,
    ),
    (
        "compare.missingHead",
        rove_i18n::zh_cn::FILE_COMPARE_MISSING_HEAD,
    ),
    (
        "compare.binaryHead",
        rove_i18n::zh_cn::FILE_COMPARE_BINARY_HEAD,
    ),
    ("compare.saved", rove_i18n::zh_cn::FILE_COMPARE_SAVED),
    ("compare.current", rove_i18n::zh_cn::FILE_COMPARE_CURRENT),
    ("compare.dirty", rove_i18n::zh_cn::FILE_COMPARE_DIRTY),
    ("compare.failed", rove_i18n::zh_cn::FILE_COMPARE_FAILED),
    ("compare.large", rove_i18n::zh_cn::FILE_COMPARE_LARGE),
    ("compare.previous", rove_i18n::zh_cn::FILE_COMPARE_PREVIOUS),
    ("compare.next", rove_i18n::zh_cn::FILE_COMPARE_NEXT),
    ("compare.refresh", rove_i18n::zh_cn::FILE_COMPARE_REFRESH),
    ("compare.close", rove_i18n::zh_cn::FILE_COMPARE_CLOSE),
    ("compare.changed", rove_i18n::zh_cn::FILE_COMPARE_CHANGED),
    ("compare.same", rove_i18n::zh_cn::FILE_COMPARE_SAME),
    ("compare.coarse", rove_i18n::zh_cn::FILE_COMPARE_COARSE),
    ("compare.readonly", rove_i18n::zh_cn::FILE_COMPARE_READONLY),
    ("explorer.git.staged", rove_i18n::zh_cn::EXPLORER_GIT_STAGED),
    (
        "explorer.git.stagedAndModified",
        rove_i18n::zh_cn::EXPLORER_GIT_STAGED_AND_MODIFIED,
    ),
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

/// 本模块命令的 GPUI action；键位服务按 when 解析后分发，资源管理器（或宿主）处理。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = explorer, no_json)]
pub struct ExplorerAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(ExplorerAction(cmd)) as Box<dyn Action>)
}
