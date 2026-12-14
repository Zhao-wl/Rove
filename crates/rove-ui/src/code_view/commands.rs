//! 代码视图的命令：VS Code 命令 ID、标题字符串登记，以及到 GPUI action 的临时桥接。

use rove_base::{Result, Value};
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;
use std::sync::Arc;

/// (命令 ID, 标题字符串 key, 中文标题)。命令 ID 与 VS Code 一致。
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "scrollLineUp",
        "codeView.command.scrollLineUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SCROLL_LINE_UP,
    ),
    (
        "scrollLineDown",
        "codeView.command.scrollLineDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SCROLL_LINE_DOWN,
    ),
    (
        "scrollPageUp",
        "codeView.command.scrollPageUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SCROLL_PAGE_UP,
    ),
    (
        "scrollPageDown",
        "codeView.command.scrollPageDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SCROLL_PAGE_DOWN,
    ),
    (
        "cursorUp",
        "codeView.command.cursorUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_UP,
    ),
    (
        "cursorUpSelect",
        "codeView.command.cursorUpSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_UP_SELECT,
    ),
    (
        "cursorDown",
        "codeView.command.cursorDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_DOWN,
    ),
    (
        "cursorDownSelect",
        "codeView.command.cursorDownSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_DOWN_SELECT,
    ),
    (
        "cursorLeft",
        "codeView.command.cursorLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LEFT,
    ),
    (
        "cursorLeftSelect",
        "codeView.command.cursorLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LEFT_SELECT,
    ),
    (
        "cursorRight",
        "codeView.command.cursorRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_RIGHT,
    ),
    (
        "cursorRightSelect",
        "codeView.command.cursorRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_RIGHT_SELECT,
    ),
    (
        "cursorHome",
        "codeView.command.cursorHome",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_HOME,
    ),
    (
        "cursorHomeSelect",
        "codeView.command.cursorHomeSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_HOME_SELECT,
    ),
    (
        "cursorEnd",
        "codeView.command.cursorEnd",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_END,
    ),
    (
        "cursorEndSelect",
        "codeView.command.cursorEndSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_END_SELECT,
    ),
    (
        "cursorTop",
        "codeView.command.cursorTop",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_TOP,
    ),
    (
        "cursorTopSelect",
        "codeView.command.cursorTopSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_TOP_SELECT,
    ),
    (
        "cursorBottom",
        "codeView.command.cursorBottom",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_BOTTOM,
    ),
    (
        "cursorBottomSelect",
        "codeView.command.cursorBottomSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_BOTTOM_SELECT,
    ),
    (
        "cursorPageUp",
        "codeView.command.cursorPageUp",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_PAGE_UP,
    ),
    (
        "cursorPageUpSelect",
        "codeView.command.cursorPageUpSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_PAGE_UP_SELECT,
    ),
    (
        "cursorPageDown",
        "codeView.command.cursorPageDown",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_PAGE_DOWN,
    ),
    (
        "cursorPageDownSelect",
        "codeView.command.cursorPageDownSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_PAGE_DOWN_SELECT,
    ),
    (
        "editor.action.selectAll",
        "codeView.command.selectAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_ALL,
    ),
    (
        "expandLineSelection",
        "codeView.command.expandLineSelection",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_EXPAND_LINE_SELECTION,
    ),
    (
        "cancelSelection",
        "codeView.command.cancelSelection",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CANCEL_SELECTION,
    ),
    (
        "editor.action.clipboardCopyAction",
        "codeView.command.copy",
        rove_i18n::zh_cn::ABOUT_COPY,
    ),
    (
        "editor.action.fontZoomIn",
        "codeView.command.fontZoomIn",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FONT_ZOOM_IN,
    ),
    (
        "editor.action.fontZoomOut",
        "codeView.command.fontZoomOut",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FONT_ZOOM_OUT,
    ),
    (
        "editor.action.fontZoomReset",
        "codeView.command.fontZoomReset",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FONT_ZOOM_RESET,
    ),
    // #58：软换行（`alt+z`，只切换当前编辑器会话，不写回设置）。
    (
        "editor.action.toggleWordWrap",
        "codeView.command.toggleWordWrap",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_WORD_WRAP,
    ),
    (
        super::minimap::TOGGLE,
        "codeView.command.toggleMinimap",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_MINIMAP,
    ),
    // #20：折叠（KEYBINDINGS.md 阅读一节）与“在此会话中切换只读”。
    (
        super::smart_selection::EXPAND,
        "codeView.command.smartSelect.expand",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SMART_SELECT_EXPAND,
    ),
    (
        super::smart_selection::GROW,
        "codeView.command.smartSelect.grow",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SMART_SELECT_EXPAND,
    ),
    (
        super::smart_selection::SHRINK,
        "codeView.command.smartSelect.shrink",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SMART_SELECT_SHRINK,
    ),
    (
        super::smart_selection::JUMP_TO_BRACKET,
        "codeView.command.jumpToBracket",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_JUMP_TO_BRACKET,
    ),
    (
        super::smart_selection::SELECT_TO_BRACKET,
        "codeView.command.selectToBracket",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_TO_BRACKET,
    ),
    (
        super::smart_selection::REMOVE_BRACKETS,
        "codeView.command.removeBrackets",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_REMOVE_BRACKETS,
    ),
    (
        "editor.fold",
        "codeView.command.fold",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD,
    ),
    (
        "editor.unfold",
        "codeView.command.unfold",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD,
    ),
    (
        "editor.toggleFold",
        "codeView.command.toggleFold",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_FOLD,
    ),
    (
        "editor.foldRecursively",
        "codeView.command.foldRecursively",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_RECURSIVELY,
    ),
    (
        "editor.unfoldRecursively",
        "codeView.command.unfoldRecursively",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD_RECURSIVELY,
    ),
    (
        "editor.toggleFoldRecursively",
        "codeView.command.toggleFoldRecursively",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_FOLD_RECURSIVELY,
    ),
    (
        "editor.foldAll",
        "codeView.command.foldAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL,
    ),
    (
        "editor.unfoldAll",
        "codeView.command.unfoldAll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD_ALL,
    ),
    (
        "editor.foldLevel1",
        "codeView.command.foldLevel1",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL1,
    ),
    (
        "editor.foldLevel2",
        "codeView.command.foldLevel2",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL2,
    ),
    (
        "editor.foldLevel3",
        "codeView.command.foldLevel3",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL3,
    ),
    (
        "editor.foldLevel4",
        "codeView.command.foldLevel4",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL4,
    ),
    (
        "editor.foldLevel5",
        "codeView.command.foldLevel5",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL5,
    ),
    (
        "editor.foldLevel6",
        "codeView.command.foldLevel6",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL6,
    ),
    (
        "editor.foldLevel7",
        "codeView.command.foldLevel7",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_LEVEL7,
    ),
    (
        "editor.foldAllBlockComments",
        "codeView.command.foldAllBlockComments",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL_BLOCK_COMMENTS,
    ),
    (
        "editor.foldAllMarkerRegions",
        "codeView.command.foldAllMarkerRegions",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL_MARKER_REGIONS,
    ),
    (
        "editor.unfoldAllMarkerRegions",
        "codeView.command.unfoldAllMarkerRegions",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD_ALL_MARKER_REGIONS,
    ),
    (
        "editor.foldAllExcept",
        "codeView.command.foldAllExcept",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD_ALL_EXCEPT,
    ),
    (
        "editor.unfoldAllExcept",
        "codeView.command.unfoldAllExcept",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNFOLD_ALL_EXCEPT,
    ),
    (
        "editor.createFoldingRangeFromSelection",
        "codeView.command.createFoldingRangeFromSelection",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CREATE_FOLDING_RANGE_FROM_SELECTION,
    ),
    (
        "editor.removeManualFoldingRanges",
        "codeView.command.removeManualFoldingRanges",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_REMOVE_MANUAL_FOLDING_RANGES,
    ),
    (
        "workbench.action.files.toggleActiveEditorReadonlyInSession",
        "codeView.command.toggleReadonlyInSession",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_READONLY_IN_SESSION,
    ),
    // #47：编辑基础（KEYBINDINGS「编辑基础」）、剪切粘贴、改写模式、缩进转换。`type` / `default:type`
    // 带参数（`{ "text": … }`），没有 GPUI action，经命令桥交给窗口再转给聚焦的代码视图。
    (
        "lineBreakInsert",
        "codeView.command.lineBreakInsert",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_LINE_BREAK_INSERT,
    ),
    (
        "tab",
        "codeView.command.tab",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TAB,
    ),
    (
        "outdent",
        "codeView.command.outdent",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_OUTDENT,
    ),
    (
        "editor.action.indentLines",
        "codeView.command.indentLines",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INDENT_LINES,
    ),
    (
        "editor.action.outdentLines",
        "codeView.command.outdentLines",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_OUTDENT_LINES,
    ),
    (
        "deleteLeft",
        "codeView.command.deleteLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_LEFT,
    ),
    (
        "deleteRight",
        "codeView.command.deleteRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_RIGHT,
    ),
    (
        "deleteWordLeft",
        "codeView.command.deleteWordLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_LEFT,
    ),
    (
        "deleteWordRight",
        "codeView.command.deleteWordRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_RIGHT,
    ),
    (
        "deleteWordStartLeft",
        "codeView.command.deleteWordStartLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_START_LEFT,
    ),
    (
        "deleteWordStartRight",
        "codeView.command.deleteWordStartRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_START_RIGHT,
    ),
    (
        "deleteWordEndLeft",
        "codeView.command.deleteWordEndLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_END_LEFT,
    ),
    (
        "deleteWordEndRight",
        "codeView.command.deleteWordEndRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_END_RIGHT,
    ),
    (
        "deleteWordPartLeft",
        "codeView.command.deleteWordPartLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_PART_LEFT,
    ),
    (
        "deleteWordPartRight",
        "codeView.command.deleteWordPartRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_WORD_PART_RIGHT,
    ),
    (
        "deleteAllLeft",
        "codeView.command.deleteAllLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_ALL_LEFT,
    ),
    (
        "deleteAllRight",
        "codeView.command.deleteAllRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DELETE_ALL_RIGHT,
    ),
    (
        "cursorWordLeft",
        "codeView.command.cursorWordLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_LEFT,
    ),
    (
        "cursorWordLeftSelect",
        "codeView.command.cursorWordLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_LEFT_SELECT,
    ),
    (
        "cursorWordRight",
        "codeView.command.cursorWordRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_RIGHT,
    ),
    (
        "cursorWordRightSelect",
        "codeView.command.cursorWordRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_RIGHT_SELECT,
    ),
    (
        "cursorWordStartLeft",
        "codeView.command.cursorWordStartLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_START_LEFT,
    ),
    (
        "cursorWordStartLeftSelect",
        "codeView.command.cursorWordStartLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_START_LEFT_SELECT,
    ),
    (
        "cursorWordStartRight",
        "codeView.command.cursorWordStartRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_START_RIGHT,
    ),
    (
        "cursorWordStartRightSelect",
        "codeView.command.cursorWordStartRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_START_RIGHT_SELECT,
    ),
    (
        "cursorWordEndLeft",
        "codeView.command.cursorWordEndLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_END_LEFT,
    ),
    (
        "cursorWordEndLeftSelect",
        "codeView.command.cursorWordEndLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_END_LEFT_SELECT,
    ),
    (
        "cursorWordEndRight",
        "codeView.command.cursorWordEndRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_END_RIGHT,
    ),
    (
        "cursorWordEndRightSelect",
        "codeView.command.cursorWordEndRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_END_RIGHT_SELECT,
    ),
    (
        "cursorWordPartLeft",
        "codeView.command.cursorWordPartLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_LEFT,
    ),
    (
        "cursorWordPartLeftSelect",
        "codeView.command.cursorWordPartLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_LEFT_SELECT,
    ),
    (
        "cursorWordPartStartLeft",
        "codeView.command.cursorWordPartStartLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_START_LEFT,
    ),
    (
        "cursorWordPartStartLeftSelect",
        "codeView.command.cursorWordPartStartLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_START_LEFT_SELECT,
    ),
    (
        "cursorWordPartRight",
        "codeView.command.cursorWordPartRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_RIGHT,
    ),
    (
        "cursorWordPartRightSelect",
        "codeView.command.cursorWordPartRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_PART_RIGHT_SELECT,
    ),
    (
        "cursorWordAccessibilityLeft",
        "codeView.command.cursorWordAccessibilityLeft",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_ACCESSIBILITY_LEFT,
    ),
    (
        "cursorWordAccessibilityLeftSelect",
        "codeView.command.cursorWordAccessibilityLeftSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_ACCESSIBILITY_LEFT_SELECT,
    ),
    (
        "cursorWordAccessibilityRight",
        "codeView.command.cursorWordAccessibilityRight",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_ACCESSIBILITY_RIGHT,
    ),
    (
        "cursorWordAccessibilityRightSelect",
        "codeView.command.cursorWordAccessibilityRightSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_WORD_ACCESSIBILITY_RIGHT_SELECT,
    ),
    (
        "cursorLineStart",
        "codeView.command.cursorLineStart",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LINE_START,
    ),
    (
        "cursorLineStartSelect",
        "codeView.command.cursorLineStartSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LINE_START_SELECT,
    ),
    (
        "cursorLineEnd",
        "codeView.command.cursorLineEnd",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LINE_END,
    ),
    (
        "cursorLineEndSelect",
        "codeView.command.cursorLineEndSelect",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_LINE_END_SELECT,
    ),
    (
        "undo",
        "codeView.command.undo",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_UNDO,
    ),
    (
        "redo",
        "codeView.command.redo",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_REDO,
    ),
    (
        "cursorUndo",
        "codeView.command.cursorUndo",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_UNDO,
    ),
    (
        "cursorRedo",
        "codeView.command.cursorRedo",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CURSOR_REDO,
    ),
    (
        "editor.action.setSelectionAnchor",
        "codeView.command.setSelectionAnchor",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SET_SELECTION_ANCHOR,
    ),
    (
        "editor.action.selectFromAnchorToCursor",
        "codeView.command.selectFromAnchorToCursor",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_FROM_ANCHOR_TO_CURSOR,
    ),
    (
        "editor.action.goToSelectionAnchor",
        "codeView.command.goToSelectionAnchor",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_GO_TO_SELECTION_ANCHOR,
    ),
    (
        "editor.action.cancelSelectionAnchor",
        "codeView.command.cancelSelectionAnchor",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CANCEL_SELECTION_ANCHOR,
    ),
    (
        "editor.action.insertLineBefore",
        "codeView.command.insertLineBefore",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INSERT_LINE_BEFORE,
    ),
    (
        "editor.action.insertLineAfter",
        "codeView.command.insertLineAfter",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INSERT_LINE_AFTER,
    ),
    (
        "editor.action.clipboardCutAction",
        "codeView.command.cut",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_CUT,
    ),
    (
        "editor.action.clipboardPasteAction",
        "codeView.command.paste",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_PASTE,
    ),
    (
        "editor.action.toggleOvertypeInsertMode",
        "codeView.command.toggleOvertypeInsertMode",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_OVERTYPE_INSERT_MODE,
    ),
    (
        "editor.action.indentationToSpaces",
        "codeView.command.indentationToSpaces",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INDENTATION_TO_SPACES,
    ),
    (
        "editor.action.indentationToTabs",
        "codeView.command.indentationToTabs",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_INDENTATION_TO_TABS,
    ),
    (
        "type",
        "codeView.command.type",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DEFAULT_TYPE,
    ),
    (
        "default:type",
        "codeView.command.defaultType",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_DEFAULT_TYPE,
    ),
    // #53：注释切换。
    (
        "editor.action.commentLine",
        "codeView.command.commentLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_COMMENT_LINE,
    ),
    (
        "editor.action.addCommentLine",
        "codeView.command.addCommentLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_ADD_COMMENT_LINE,
    ),
    (
        "editor.action.removeCommentLine",
        "codeView.command.removeCommentLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_REMOVE_COMMENT_LINE,
    ),
    (
        "editor.action.blockComment",
        "codeView.command.blockComment",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_BLOCK_COMMENT,
    ),
    // #55：粘性滚动（KEYBINDINGS.md 阅读一节的 3 条键位、§7 附录「P1 · 阅读」的 2 条，以及 P2 的 `selectEditor`）。
    (
        "editor.action.toggleStickyScroll",
        "codeView.command.toggleStickyScroll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_TOGGLE_STICKY_SCROLL,
    ),
    (
        "editor.action.focusStickyScroll",
        "codeView.command.focusStickyScroll",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOCUS_STICKY_SCROLL,
    ),
    (
        "editor.action.selectNextStickyScrollLine",
        "codeView.command.selectNextStickyScrollLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_NEXT_STICKY_SCROLL_LINE,
    ),
    (
        "editor.action.selectPreviousStickyScrollLine",
        "codeView.command.selectPreviousStickyScrollLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_PREVIOUS_STICKY_SCROLL_LINE,
    ),
    (
        "editor.action.goToFocusedStickyScrollLine",
        "codeView.command.goToFocusedStickyScrollLine",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_GO_TO_FOCUSED_STICKY_SCROLL_LINE,
    ),
    (
        "editor.action.selectEditor",
        "codeView.command.selectEditor",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_SELECT_EDITOR,
    ),
];

/// 全部命令：代码视图自己的加上 #52 的多光标 / 列选择 / 行操作。
pub fn all_commands() -> impl Iterator<Item = &'static (&'static str, &'static str, &'static str)> {
    COMMANDS.iter().chain(super::multicursor::COMMANDS)
}

/// #20 的界面字符串：只读提示（UX_SPEC §3.4、§6：先说发生了什么，再说可以怎么做）与按级别关闭的功能名。
pub const STRINGS: &[(&str, &str)] = &[
    (
        "codeView.readonly.cannotEdit",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_CANNOT_EDIT,
    ),
    (
        "codeView.readonly.cannotEditToggle",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_CANNOT_EDIT_TOGGLE,
    ),
    (
        "codeView.readonly.reason.hugeFile",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_HUGE_FILE,
    ),
    (
        "codeView.readonly.reason.metadata",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_METADATA,
    ),
    (
        "codeView.readonly.reason.permissions",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_PERMISSIONS,
    ),
    (
        "codeView.readonly.reason.readonlyInclude",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_READONLY_INCLUDE,
    ),
    (
        "codeView.readonly.reason.extraReadonlyInclude",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_EXTRA_READONLY_INCLUDE,
    ),
    (
        "codeView.readonly.reason.session",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_REASON_SESSION,
    ),
    (
        "codeView.readonly.lock",
        rove_i18n::zh_cn::CODE_VIEW_READONLY_LOCK,
    ),
    (
        "codeView.feature.occurrencesHighlight",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_OCCURRENCES_HIGHLIGHT,
    ),
    (
        "codeView.feature.syntaxFolding",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SYNTAX_FOLDING,
    ),
    (
        "codeView.feature.backgroundHighlighting",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_BACKGROUND_HIGHLIGHTING,
    ),
    (
        "codeView.feature.syntaxHighlighting",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SYNTAX_HIGHLIGHTING,
    ),
    (
        "codeView.feature.folding",
        rove_i18n::zh_cn::CODE_VIEW_COMMAND_FOLD,
    ),
    (
        "codeView.feature.stickyScroll",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_STICKY_SCROLL,
    ),
    (
        "codeView.feature.minimap",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_MINIMAP,
    ),
    (
        "codeView.feature.wordWrap",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_WORD_WRAP,
    ),
    (
        "codeView.feature.links",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_LINKS,
    ),
    // #57
    (
        "codeView.feature.bracketPairColorization",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_BRACKET_PAIR_COLORIZATION,
    ),
    // #59
    (
        "codeView.feature.semanticHighlighting",
        rove_i18n::zh_cn::CODE_VIEW_FEATURE_SEMANTIC_HIGHLIGHTING,
    ),
];

/// 分类标题（命令面板里显示为“编辑器: …”）。
pub const CATEGORY_KEY: &str = "codeView.category";

/// 登记命令（已登记的 ID 跳过，便于 #14 先行登记全量 VS Code 命令）。
pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in all_commands() {
        if registry.get(id).is_some() {
            continue;
        }
        registry.register(
            *id,
            Command {
                title_key: (*title).into(),
                category_key: Some(CATEGORY_KEY.into()),
            },
        )?;
    }
    Ok(())
}

/// 登记界面字符串（命令标题与分类）。
pub fn register_strings(table: &mut StringTable) -> Result<()> {
    if table.get(CATEGORY_KEY).is_none() {
        table.register(
            CATEGORY_KEY,
            Arc::from(rove_i18n::zh_cn::CODE_VIEW_CATEGORY),
        )?;
    }
    for (_, key, zh) in all_commands() {
        if table.get(key).is_none() {
            table.register(*key, Arc::from(*zh))?;
        }
    }
    for (key, zh) in STRINGS {
        if table.get(key).is_none() {
            table.register(*key, Arc::from(*zh))?;
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = code_view, no_json)]
pub(crate) struct SelectToBracketWithArgs(pub Value);

// 命令 ID → GPUI action。默认键位来自 #14 生成的 VS Code 默认键位表，由键位服务（`crate::keys`）
// 按 when 子句解析后分发到这里；代码视图在 key context 上发布 `editorTextFocus` 等上下文键。
macro_rules! command_actions {
    ($($action:ident => $id:literal),* $(,)?) => {
        gpui::actions!(code_view, [$($action),*]);
        /// 命令 ID → GPUI action。
        pub fn action_for(id: &str) -> Option<Box<dyn gpui::Action>> {
            match id {
                $($id => Some(Box::new($action)),)*
                _ => None,
            }
        }
        /// 给代码视图的根元素挂上全部命令的 action 处理器。
        pub(super) fn on_actions(
            el: gpui::Div,
            cx: &mut gpui::Context<super::view::CodeView>,
        ) -> gpui::Div {
            use gpui::InteractiveElement;
            el.on_action(cx.listener(|v, action: &SelectToBracketWithArgs, _, cx| {
                v.select_to_bracket(super::smart_selection::includes_brackets(&action.0), cx);
            }))$(.on_action(cx.listener(|v, _: &$action, window, cx| {
                v.execute($id, window, cx);
            })))*
        }
    };
}

command_actions! {
    ScrollLineUp => "scrollLineUp",
    ScrollLineDown => "scrollLineDown",
    ScrollPageUp => "scrollPageUp",
    ScrollPageDown => "scrollPageDown",
    CursorUp => "cursorUp",
    CursorUpSelect => "cursorUpSelect",
    CursorDown => "cursorDown",
    CursorDownSelect => "cursorDownSelect",
    CursorLeft => "cursorLeft",
    CursorLeftSelect => "cursorLeftSelect",
    CursorRight => "cursorRight",
    CursorRightSelect => "cursorRightSelect",
    CursorHome => "cursorHome",
    CursorHomeSelect => "cursorHomeSelect",
    CursorEnd => "cursorEnd",
    CursorEndSelect => "cursorEndSelect",
    CursorTop => "cursorTop",
    CursorTopSelect => "cursorTopSelect",
    CursorBottom => "cursorBottom",
    CursorBottomSelect => "cursorBottomSelect",
    CursorPageUp => "cursorPageUp",
    CursorPageUpSelect => "cursorPageUpSelect",
    CursorPageDown => "cursorPageDown",
    CursorPageDownSelect => "cursorPageDownSelect",
    SelectAll => "editor.action.selectAll",
    ExpandLineSelection => "expandLineSelection",
    CancelSelection => "cancelSelection",
    ClipboardCopy => "editor.action.clipboardCopyAction",
    FontZoomIn => "editor.action.fontZoomIn",
    FontZoomOut => "editor.action.fontZoomOut",
    FontZoomReset => "editor.action.fontZoomReset",
    ToggleWordWrap => "editor.action.toggleWordWrap",
    ToggleMinimap => "editor.action.toggleMinimap",
    SmartSelectExpand => "editor.action.smartSelect.expand",
    SmartSelectShrink => "editor.action.smartSelect.shrink",
    SmartSelectGrow => "editor.action.smartSelect.grow",
    JumpToBracket => "editor.action.jumpToBracket",
    SelectToBracket => "editor.action.selectToBracket",
    RemoveBrackets => "editor.action.removeBrackets",
    Fold => "editor.fold",
    Unfold => "editor.unfold",
    ToggleFold => "editor.toggleFold",
    FoldRecursively => "editor.foldRecursively",
    UnfoldRecursively => "editor.unfoldRecursively",
    ToggleFoldRecursively => "editor.toggleFoldRecursively",
    FoldAll => "editor.foldAll",
    UnfoldAll => "editor.unfoldAll",
    FoldLevel1 => "editor.foldLevel1",
    FoldLevel2 => "editor.foldLevel2",
    FoldLevel3 => "editor.foldLevel3",
    FoldLevel4 => "editor.foldLevel4",
    FoldLevel5 => "editor.foldLevel5",
    FoldLevel6 => "editor.foldLevel6",
    FoldLevel7 => "editor.foldLevel7",
    FoldAllBlockComments => "editor.foldAllBlockComments",
    FoldAllMarkerRegions => "editor.foldAllMarkerRegions",
    UnfoldAllMarkerRegions => "editor.unfoldAllMarkerRegions",
    FoldAllExcept => "editor.foldAllExcept",
    UnfoldAllExcept => "editor.unfoldAllExcept",
    CreateFoldingRangeFromSelection => "editor.createFoldingRangeFromSelection",
    RemoveManualFoldingRanges => "editor.removeManualFoldingRanges",
    ToggleReadonlyInSession => "workbench.action.files.toggleActiveEditorReadonlyInSession",
    EditLineBreakInsert => "lineBreakInsert",
    EditTab => "tab",
    EditOutdent => "outdent",
    EditIndentLines => "editor.action.indentLines",
    EditOutdentLines => "editor.action.outdentLines",
    EditDeleteLeft => "deleteLeft",
    EditDeleteRight => "deleteRight",
    EditDeleteWordLeft => "deleteWordLeft",
    EditDeleteWordRight => "deleteWordRight",
    EditDeleteWordStartLeft => "deleteWordStartLeft",
    EditDeleteWordStartRight => "deleteWordStartRight",
    EditDeleteWordEndLeft => "deleteWordEndLeft",
    EditDeleteWordEndRight => "deleteWordEndRight",
    EditDeleteWordPartLeft => "deleteWordPartLeft",
    EditDeleteWordPartRight => "deleteWordPartRight",
    EditDeleteAllLeft => "deleteAllLeft",
    EditDeleteAllRight => "deleteAllRight",
    EditCursorWordLeft => "cursorWordLeft",
    EditCursorWordLeftSelect => "cursorWordLeftSelect",
    EditCursorWordRight => "cursorWordRight",
    EditCursorWordRightSelect => "cursorWordRightSelect",
    EditCursorWordStartLeft => "cursorWordStartLeft",
    EditCursorWordStartLeftSelect => "cursorWordStartLeftSelect",
    EditCursorWordStartRight => "cursorWordStartRight",
    EditCursorWordStartRightSelect => "cursorWordStartRightSelect",
    EditCursorWordEndLeft => "cursorWordEndLeft",
    EditCursorWordEndLeftSelect => "cursorWordEndLeftSelect",
    EditCursorWordEndRight => "cursorWordEndRight",
    EditCursorWordEndRightSelect => "cursorWordEndRightSelect",
    EditCursorWordPartLeft => "cursorWordPartLeft",
    EditCursorWordPartLeftSelect => "cursorWordPartLeftSelect",
    EditCursorWordPartStartLeft => "cursorWordPartStartLeft",
    EditCursorWordPartStartLeftSelect => "cursorWordPartStartLeftSelect",
    EditCursorWordPartRight => "cursorWordPartRight",
    EditCursorWordPartRightSelect => "cursorWordPartRightSelect",
    EditCursorWordAccessibilityLeft => "cursorWordAccessibilityLeft",
    EditCursorWordAccessibilityLeftSelect => "cursorWordAccessibilityLeftSelect",
    EditCursorWordAccessibilityRight => "cursorWordAccessibilityRight",
    EditCursorWordAccessibilityRightSelect => "cursorWordAccessibilityRightSelect",
    EditCursorLineStart => "cursorLineStart",
    EditCursorLineStartSelect => "cursorLineStartSelect",
    EditCursorLineEnd => "cursorLineEnd",
    EditCursorLineEndSelect => "cursorLineEndSelect",
    EditUndo => "undo",
    EditRedo => "redo",
    EditCursorUndo => "cursorUndo",
    EditCursorRedo => "cursorRedo",
    EditSetSelectionAnchor => "editor.action.setSelectionAnchor",
    EditSelectFromAnchorToCursor => "editor.action.selectFromAnchorToCursor",
    EditGoToSelectionAnchor => "editor.action.goToSelectionAnchor",
    EditCancelSelectionAnchor => "editor.action.cancelSelectionAnchor",
    EditInsertLineBefore => "editor.action.insertLineBefore",
    EditInsertLineAfter => "editor.action.insertLineAfter",
    EditCut => "editor.action.clipboardCutAction",
    EditPaste => "editor.action.clipboardPasteAction",
    EditToggleOvertypeInsertMode => "editor.action.toggleOvertypeInsertMode",
    EditIndentationToSpaces => "editor.action.indentationToSpaces",
    EditIndentationToTabs => "editor.action.indentationToTabs",
    // #52：多光标。
    MultiInsertCursorAbove => "editor.action.insertCursorAbove",
    MultiInsertCursorBelow => "editor.action.insertCursorBelow",
    MultiInsertCursorAtEndOfEachLineSelected => "editor.action.insertCursorAtEndOfEachLineSelected",
    MultiRemoveSecondaryCursors => "removeSecondaryCursors",
    MultiAddSelectionToNextFindMatch => "editor.action.addSelectionToNextFindMatch",
    MultiAddSelectionToPreviousFindMatch => "editor.action.addSelectionToPreviousFindMatch",
    MultiMoveSelectionToNextFindMatch => "editor.action.moveSelectionToNextFindMatch",
    MultiMoveSelectionToPreviousFindMatch => "editor.action.moveSelectionToPreviousFindMatch",
    MultiSelectHighlights => "editor.action.selectHighlights",
    MultiChangeAll => "editor.action.changeAll",
    // #52：列选择。
    MultiColumnSelectUp => "cursorColumnSelectUp",
    MultiColumnSelectDown => "cursorColumnSelectDown",
    MultiColumnSelectLeft => "cursorColumnSelectLeft",
    MultiColumnSelectRight => "cursorColumnSelectRight",
    MultiColumnSelectPageUp => "cursorColumnSelectPageUp",
    MultiColumnSelectPageDown => "cursorColumnSelectPageDown",
    // #52：行操作。
    LineCopyUp => "editor.action.copyLinesUpAction",
    LineCopyDown => "editor.action.copyLinesDownAction",
    LineMoveUp => "editor.action.moveLinesUpAction",
    LineMoveDown => "editor.action.moveLinesDownAction",
    LineDelete => "editor.action.deleteLines",
    LineTrimTrailingWhitespace => "editor.action.trimTrailingWhitespace",
    LineDuplicateSelection => "editor.action.duplicateSelection",
    LineJoinLines => "editor.action.joinLines",
    LineSortAscending => "editor.action.sortLinesAscending",
    LineSortDescending => "editor.action.sortLinesDescending",
    LineTranspose => "editor.action.transpose",
    LineTransposeLetters => "editor.action.transposeLetters",
    LineTransformToUppercase => "editor.action.transformToUppercase",
    LineTransformToLowercase => "editor.action.transformToLowercase",
    LineTransformToTitlecase => "editor.action.transformToTitlecase",
    LineTransformToCamelcase => "editor.action.transformToCamelcase",
    LineTransformToPascalcase => "editor.action.transformToPascalcase",
    LineTransformToSnakecase => "editor.action.transformToSnakecase",
    LineTransformToKebabcase => "editor.action.transformToKebabcase",
    EditCommentLine => "editor.action.commentLine",
    EditAddCommentLine => "editor.action.addCommentLine",
    EditRemoveCommentLine => "editor.action.removeCommentLine",
    EditBlockComment => "editor.action.blockComment",
    ToggleStickyScroll => "editor.action.toggleStickyScroll",
    FocusStickyScroll => "editor.action.focusStickyScroll",
    SelectNextStickyScrollLine => "editor.action.selectNextStickyScrollLine",
    SelectPreviousStickyScrollLine => "editor.action.selectPreviousStickyScrollLine",
    GoToFocusedStickyScrollLine => "editor.action.goToFocusedStickyScrollLine",
    SelectEditor => "editor.action.selectEditor",
}

/// 键位上下文名，以及聚焦时发布的 VS Code 上下文键（只读代码视图）。
pub const KEY_CONTEXT: &str = "CodeView";
pub const FOCUS_CONTEXT_KEYS: &[&str] = &["editorTextFocus", "editorFocus", "textInputFocus"];
/// 只读时发布（#20：只读来自超大文件、元数据视图、磁盘只读属性与只读规则，可在会话中临时取消）。
pub const READONLY_CONTEXT_KEY: &str = "editorReadonly";
/// 折叠可用时发布（`editor.folding` 开启且文档级别允许折叠）。
pub const FOLDING_CONTEXT_KEY: &str = "foldingEnabled";
/// 有单词高亮时发布（#40 的 `editor.action.wordHighlight.next/prev` 依赖它）。
pub const WORD_HIGHLIGHTS_CONTEXT_KEY: &str = "hasWordHighlights";
/// #47：设置了选择定位点（`editor.action.setSelectionAnchor`）时发布。
pub const SELECTION_ANCHOR_CONTEXT_KEY: &str = "selectionAnchorSet";
/// #55：焦点在粘性区时发布。与 #18 列表的 `treestickyScrollFocused` 是两个不同的键。
pub const STICKY_SCROLL_FOCUSED_CONTEXT_KEY: &str = "stickyScrollFocused";
/// #47：带参数、没有 GPUI action 的命令（命令桥 → 窗口 → 聚焦的代码视图）。
pub const TYPE_COMMANDS: &[&str] = &["type", "default:type"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_action_title_and_string() {
        let mut r = CommandRegistry::default();
        register(&mut r).unwrap();
        register(&mut r).unwrap();
        let mut t = StringTable::default();
        register_strings(&mut t).unwrap();
        for (id, key, _) in all_commands() {
            assert!(
                action_for(id).is_some() || TYPE_COMMANDS.contains(id),
                "{id} 缺少 action"
            );
            assert_eq!(&*r.get(id).unwrap().title_key, *key);
            assert!(t.get(key).is_some());
        }
    }
}
