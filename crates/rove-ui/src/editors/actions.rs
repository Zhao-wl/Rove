use super::{Axis, Direction, EditorService};
use gpui::Action;
use rove_base::Result;
use rove_commands::{Command, CommandRegistry};
use rove_i18n::StringTable;

#[derive(Clone, PartialEq, Action)]
#[action(namespace = editors, no_json)]
pub(crate) struct EditorAction(pub(crate) &'static str);

#[derive(Clone, Copy)]
enum GroupIndex {
    First,
    Previous,
    Next,
    Last,
}

#[derive(Clone, Copy)]
enum Operation {
    Split(Direction),
    Orthogonal,
    Secondary(bool),
    Transpose,
    Maximize,
    Lock(Option<bool>),
    Close,
    CloseGroup,
    CloseAllGroups,
    CloseTabs { all: bool, preserve_pinned: bool },
    Reopen,
    Keep,
    Pin(bool),
    Cycle(bool),
    LastTab,
    ShiftTab(bool),
    MoveTo(GroupIndex),
    History(bool),
    LastLocation,
    FocusDirection(Direction),
    MoveDirection(Direction),
    FocusIndex(usize),
    TabIndex(usize),
}
use Operation::*;

struct Spec {
    id: &'static str,
    title_key: &'static str,
    title: &'static str,
    operation: Operation,
}

macro_rules! spec {
    ($id:literal, $title:expr, $operation:expr) => {
        Spec {
            id: concat!("workbench.action.", $id),
            title_key: concat!("editors.command.", $id),
            title: $title,
            operation: $operation,
        }
    };
}

static COMMANDS: &[Spec] = &[
    spec!(
        "splitEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR,
        Split(Direction::Right)
    ),
    spec!(
        "splitEditorDown",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR_DOWN,
        Split(Direction::Down)
    ),
    spec!(
        "splitEditorUp",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR_UP,
        Split(Direction::Up)
    ),
    spec!(
        "splitEditorLeft",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR_LEFT,
        Split(Direction::Left)
    ),
    spec!(
        "splitEditorRight",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR,
        Split(Direction::Right)
    ),
    spec!(
        "splitEditorOrthogonal",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR_ORTHOGONAL,
        Orthogonal
    ),
    spec!(
        "splitEditorInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_SPLIT_EDITOR_IN_GROUP,
        Secondary(true)
    ),
    spec!(
        "joinEditorInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_JOIN_EDITOR_IN_GROUP,
        Secondary(false)
    ),
    spec!(
        "toggleEditorGroupLayout",
        rove_i18n::zh_cn::EDITORS_COMMAND_TOGGLE_EDITOR_GROUP_LAYOUT,
        Transpose
    ),
    spec!(
        "toggleMaximizeEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_TOGGLE_MAXIMIZE_EDITOR_GROUP,
        Maximize
    ),
    spec!(
        "toggleEditorGroupLock",
        rove_i18n::zh_cn::EDITORS_COMMAND_TOGGLE_EDITOR_GROUP_LOCK,
        Lock(None)
    ),
    spec!(
        "lockEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_LOCK_EDITOR_GROUP,
        Lock(Some(true))
    ),
    spec!(
        "unlockEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_UNLOCK_EDITOR_GROUP,
        Lock(Some(false))
    ),
    spec!(
        "closeActiveEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_ACTIVE_EDITOR,
        Close
    ),
    spec!(
        "closeGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_GROUP,
        CloseGroup
    ),
    spec!(
        "closeAllGroups",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_ALL_GROUPS,
        CloseAllGroups
    ),
    spec!(
        "closeEditorsInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_EDITORS_IN_GROUP,
        CloseTabs {
            all: false,
            preserve_pinned: false
        }
    ),
    spec!(
        "closeAllEditors",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_ALL_EDITORS,
        CloseTabs {
            all: true,
            preserve_pinned: true
        }
    ),
    spec!(
        "closeUnmodifiedEditors",
        rove_i18n::zh_cn::EDITORS_COMMAND_CLOSE_UNMODIFIED_EDITORS,
        CloseTabs {
            all: false,
            preserve_pinned: true
        }
    ),
    spec!(
        "reopenClosedEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_REOPEN_CLOSED_EDITOR,
        Reopen
    ),
    spec!(
        "keepEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_KEEP_EDITOR,
        Keep
    ),
    spec!(
        "pinEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_PIN_EDITOR,
        Pin(true)
    ),
    spec!(
        "unpinEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_UNPIN_EDITOR,
        Pin(false)
    ),
    spec!(
        "nextEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_NEXT_EDITOR,
        Cycle(true)
    ),
    spec!(
        "previousEditor",
        rove_i18n::zh_cn::EDITORS_COMMAND_PREVIOUS_EDITOR,
        Cycle(false)
    ),
    spec!(
        "nextEditorInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_NEXT_EDITOR_IN_GROUP,
        Cycle(true)
    ),
    spec!(
        "previousEditorInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_PREVIOUS_EDITOR_IN_GROUP,
        Cycle(false)
    ),
    spec!(
        "lastEditorInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_LAST_EDITOR_IN_GROUP,
        LastTab
    ),
    spec!(
        "moveEditorLeftInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_LEFT_IN_GROUP,
        ShiftTab(false)
    ),
    spec!(
        "moveEditorRightInGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_RIGHT_IN_GROUP,
        ShiftTab(true)
    ),
    spec!(
        "moveEditorToNextGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_TO_NEXT_GROUP,
        MoveTo(GroupIndex::Next)
    ),
    spec!(
        "moveEditorToPreviousGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_TO_PREVIOUS_GROUP,
        MoveTo(GroupIndex::Previous)
    ),
    spec!(
        "moveEditorToFirstGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_TO_FIRST_GROUP,
        MoveTo(GroupIndex::First)
    ),
    spec!(
        "moveEditorToLastGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_EDITOR_TO_LAST_GROUP,
        MoveTo(GroupIndex::Last)
    ),
    spec!(
        "navigateBack",
        rove_i18n::zh_cn::EDITORS_COMMAND_NAVIGATE_BACK,
        History(false)
    ),
    spec!(
        "navigateForward",
        rove_i18n::zh_cn::EDITORS_COMMAND_NAVIGATE_FORWARD,
        History(true)
    ),
    spec!(
        "navigateToLastEditLocation",
        rove_i18n::zh_cn::EDITORS_COMMAND_NAVIGATE_TO_LAST_EDIT_LOCATION,
        LastLocation
    ),
    spec!(
        "focusAboveGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_ABOVE_GROUP,
        FocusDirection(Direction::Up)
    ),
    spec!(
        "moveActiveEditorGroupUp",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_ACTIVE_EDITOR_GROUP_UP,
        MoveDirection(Direction::Up)
    ),
    spec!(
        "focusBelowGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_BELOW_GROUP,
        FocusDirection(Direction::Down)
    ),
    spec!(
        "moveActiveEditorGroupDown",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_ACTIVE_EDITOR_GROUP_DOWN,
        MoveDirection(Direction::Down)
    ),
    spec!(
        "focusLeftGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_LEFT_GROUP,
        FocusDirection(Direction::Left)
    ),
    spec!(
        "moveActiveEditorGroupLeft",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_ACTIVE_EDITOR_GROUP_LEFT,
        MoveDirection(Direction::Left)
    ),
    spec!(
        "focusRightGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_RIGHT_GROUP,
        FocusDirection(Direction::Right)
    ),
    spec!(
        "moveActiveEditorGroupRight",
        rove_i18n::zh_cn::EDITORS_COMMAND_MOVE_ACTIVE_EDITOR_GROUP_RIGHT,
        MoveDirection(Direction::Right)
    ),
    spec!(
        "focusFirstEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_FIRST_EDITOR_GROUP,
        FocusIndex(0)
    ),
    spec!(
        "focusSecondEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_SECOND_EDITOR_GROUP,
        FocusIndex(1)
    ),
    spec!(
        "focusThirdEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_THIRD_EDITOR_GROUP,
        FocusIndex(2)
    ),
    spec!(
        "focusFourthEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_FOURTH_EDITOR_GROUP,
        FocusIndex(3)
    ),
    spec!(
        "focusFifthEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_FIFTH_EDITOR_GROUP,
        FocusIndex(4)
    ),
    spec!(
        "focusSixthEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_SIXTH_EDITOR_GROUP,
        FocusIndex(5)
    ),
    spec!(
        "focusSeventhEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_SEVENTH_EDITOR_GROUP,
        FocusIndex(6)
    ),
    spec!(
        "focusEighthEditorGroup",
        rove_i18n::zh_cn::EDITORS_COMMAND_FOCUS_EIGHTH_EDITOR_GROUP,
        FocusIndex(7)
    ),
    spec!(
        "openEditorAtIndex1",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX1,
        TabIndex(0)
    ),
    spec!(
        "openEditorAtIndex2",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX2,
        TabIndex(1)
    ),
    spec!(
        "openEditorAtIndex3",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX3,
        TabIndex(2)
    ),
    spec!(
        "openEditorAtIndex4",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX4,
        TabIndex(3)
    ),
    spec!(
        "openEditorAtIndex5",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX5,
        TabIndex(4)
    ),
    spec!(
        "openEditorAtIndex6",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX6,
        TabIndex(5)
    ),
    spec!(
        "openEditorAtIndex7",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX7,
        TabIndex(6)
    ),
    spec!(
        "openEditorAtIndex8",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX8,
        TabIndex(7)
    ),
    spec!(
        "openEditorAtIndex9",
        rove_i18n::zh_cn::EDITORS_COMMAND_OPEN_EDITOR_AT_INDEX9,
        TabIndex(8)
    ),
];

pub(crate) fn register(registry: &mut CommandRegistry) -> Result<()> {
    for spec in COMMANDS {
        registry.register(
            spec.id,
            Command {
                title_key: spec.title_key.into(),
                category_key: None,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn strings(strings: &mut StringTable) -> Result<()> {
    for spec in COMMANDS {
        strings.register(spec.title_key, spec.title.into())?;
    }
    Ok(())
}

/// 命令 ID → GPUI action（键位服务 `crate::keys` 解析按键后分发；默认键位来自 VS Code 默认表）。
pub(crate) fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|spec| spec.id == id)
        .map(|spec| Box::new(EditorAction(spec.id)) as Box<dyn Action>)
}

pub(crate) fn execute(editor: &mut EditorService, id: &str) -> bool {
    let Some(spec) = COMMANDS.iter().find(|spec| spec.id == id) else {
        return false;
    };
    let group = editor.focused;
    let tab = editor.active().active;
    match spec.operation {
        Split(direction) => {
            let _ = editor.split(direction);
        }
        Orthogonal => {
            let direction = if editor.layout.parent_axis(group) == Some(Axis::Vertical) {
                Direction::Right
            } else {
                Direction::Down
            };
            let _ = editor.split(direction);
        }
        Secondary(split) => {
            if let Some(tab) = editor.groups.get_mut(&group).unwrap().current_mut() {
                tab.secondary = split.then(|| tab.view.clone());
            }
        }
        Transpose => editor.layout.transpose(),
        Maximize => editor.toggle_maximize(group),
        Lock(value) => {
            let pane = editor.groups.get_mut(&group).unwrap();
            pane.locked = value.unwrap_or(!pane.locked);
        }
        Close => {
            if let Some(tab) = tab {
                editor.close_tab(group, tab);
            } else {
                editor.close_group(group);
            }
        }
        CloseGroup => {
            editor.close_group(group);
        }
        CloseAllGroups => {
            for group in editor.layout.order() {
                editor.close_group(group);
            }
        }
        CloseTabs {
            all,
            preserve_pinned,
        } => editor.close_tabs((!all).then_some(group), preserve_pinned),
        Reopen => editor.reopen(),
        Keep => {
            if let Some(tab) = tab {
                editor.keep(group, tab);
            }
        }
        Pin(pinned) => {
            if let Some(tab) = tab {
                editor.pin(group, tab, pinned);
            }
        }
        Cycle(forward) => editor.cycle_tab(forward),
        LastTab => editor.activate_index(editor.active().tabs.len().saturating_sub(1)),
        ShiftTab(right) => editor.shift_tab(right),
        MoveTo(index) => {
            let groups = editor.layout.order();
            let current = groups.iter().position(|id| *id == group).unwrap();
            let target = match index {
                GroupIndex::First => 0,
                GroupIndex::Previous => current.saturating_sub(1),
                GroupIndex::Next => (current + 1).min(groups.len() - 1),
                GroupIndex::Last => groups.len() - 1,
            };
            if let Some(tab) = tab.filter(|_| target != current) {
                editor.drop_tab(group, tab, groups[target], None, None);
            }
        }
        History(forward) => editor.navigate(forward),
        LastLocation => editor.navigate_last(),
        FocusDirection(direction) => {
            if let Some(target) = editor.layout.neighbor(group, direction) {
                editor.focus(target);
            }
        }
        MoveDirection(direction) => {
            if let Some(target) = editor.layout.neighbor(group, direction) {
                editor.layout.swap(group, target);
            }
        }
        FocusIndex(index) => {
            if let Some(group) = editor.layout.order().get(index) {
                editor.focus(*group);
            }
        }
        TabIndex(index) => editor.activate_index(index),
    }
    true
}

/// 编辑器区域的 key context：发布 VS Code 默认键位 when 子句用到的上下文键。
pub(crate) fn context(editor: &EditorService) -> String {
    let mut keys = String::from("EditorGroups");
    let mut add = |on: bool, key: &str| {
        if on {
            keys.push(' ');
            keys.push_str(key);
        }
    };
    add(editor.can_back(), "canNavigateBack");
    add(editor.can_forward(), "canNavigateForward");
    let multiple = editor.groups.len() > 1;
    add(multiple, "multipleEditorGroups");
    add(multiple, "editorPartMultipleEditorGroups");
    add(editor.maximized.is_some(), "editorPartMaximizedEditorGroup");
    let current = editor.active().current();
    add(current.is_none(), "activeEditorGroupEmpty");
    if let Some(tab) = current {
        add(tab.pinned, "activeEditorIsPinned");
        add(tab.secondary.is_some(), "sideBySideEditorActive");
        add(tab.secondary.is_none(), "activeEditorCanSplitInGroup");
    }
    keys
}
