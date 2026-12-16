//! 侧边「引用」视图的登记项（#60）：命令（VS Code ID）、界面字符串、视图贡献点、上下文键名，
//! 以及 `references.preferredLocation` 的**一处判定**。
//!
//! - 设置项 `references.preferredLocation` 由 `rove_config::register_builtin` 按 compat/SETTINGS.md
//!   登记，这里只读（[`preferred_location`]）；
//! - 默认键位来自 #14 生成的 VS Code 默认键位表（`shift+alt+f12`、`f4`、`shift+f4`），
//!   when 条件逐条照抄，这里不重复登记、也不附加任何键位；
//! - 颜色键复用 #18 列表与 #16 侧边栏已登记的键，这里不新增颜色。

use crate::contributions::{Contribution, ContributionRegistry, Placement};
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_config::{Key, Scope, Settings};
use rove_i18n::{Message, StringTable};
use std::sync::Arc;

/// 面板里的「引用」视图（`KEYBINDINGS.md` §7 附录「P0 · 布局」，无默认键位）。
/// 同名的命令用于显示该视图，视图贡献点也用这个 ID。
pub const VIEW: &str = "workbench.view.extension.references-view";

pub const FIND_REFERENCES: &str = "references-view.findReferences";
pub const FIND_IMPLEMENTATIONS: &str = "references-view.findImplementations";
pub const NEXT: &str = "references-view.next";
pub const PREV: &str = "references-view.prev";
pub const CLEAR: &str = "references-view.clear";
pub const CLEAR_HISTORY: &str = "references-view.clearHistory";
pub const COPY: &str = "references-view.copy";
pub const COPY_ALL: &str = "references-view.copyAll";
pub const COPY_PATH: &str = "references-view.copyPath";
pub const PICK_FROM_HISTORY: &str = "references-view.pickFromHistory";
pub const REFIND: &str = "references-view.refind";
pub const PIN: &str = "rove.references.pinResults";
pub const REFRESH: &str = "references-view.refresh";
pub const REMOVE_REFERENCE_ITEM: &str = "references-view.removeReferenceItem";
pub const TREE_FOCUS: &str = "references-view.tree.focus";
pub const TREE_RESET_VIEW_LOCATION: &str = "references-view.tree.resetViewLocation";

pub const SUBTYPES: &str = "references-view.showSubtypes";
pub const SUPERTYPES: &str = "references-view.showSupertypes";
pub const REMOVE_TYPE: &str = "references-view.removeTypeItem";
pub const INCOMING: &str = "references-view.showIncomingCalls";
pub const OUTGOING: &str = "references-view.showOutgoingCalls";
pub const REMOVE_CALL: &str = "references-view.removeCallItem";
pub fn is_call_command(id: &str) -> bool {
    matches!(id, INCOMING | OUTGOING | REMOVE_CALL)
}
pub fn is_type_command(id: &str) -> bool {
    matches!(id, SUBTYPES | SUPERTYPES | REMOVE_TYPE)
}
/// 类型与调用层级共用引用面板。
pub const HIERARCHY: &[(&str, &str, &str)] = &[
    (
        REMOVE_CALL,
        "references.command.removeCallItem",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REMOVE_CALL_ITEM,
    ),
    (
        REMOVE_TYPE,
        "references.command.removeTypeItem",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REMOVE_TYPE_ITEM,
    ),
    (
        INCOMING,
        "references.command.showIncomingCalls",
        rove_i18n::zh_cn::REFERENCES_COMMAND_SHOW_INCOMING_CALLS,
    ),
    (
        OUTGOING,
        "references.command.showOutgoingCalls",
        rove_i18n::zh_cn::REFERENCES_COMMAND_SHOW_OUTGOING_CALLS,
    ),
    (
        SUBTYPES,
        "references.command.showSubtypes",
        rove_i18n::zh_cn::REFERENCES_COMMAND_SHOW_SUBTYPES,
    ),
    (
        SUPERTYPES,
        "references.command.showSupertypes",
        rove_i18n::zh_cn::REFERENCES_COMMAND_SHOW_SUPERTYPES,
    ),
];

/// 本视图实现的命令：(命令 ID, 标题字符串 key, 中文标题)。标题取 VS Code 中文语言包的措辞。
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        VIEW,
        "references.command.showView",
        rove_i18n::zh_cn::REFERENCES_COMMAND_SHOW_VIEW,
    ),
    (
        FIND_REFERENCES,
        "references.command.findReferences",
        rove_i18n::zh_cn::REFERENCES_COMMAND_FIND_REFERENCES,
    ),
    (
        FIND_IMPLEMENTATIONS,
        "references.command.findImplementations",
        rove_i18n::zh_cn::REFERENCES_COMMAND_FIND_IMPLEMENTATIONS,
    ),
    (
        NEXT,
        "references.command.next",
        rove_i18n::zh_cn::PEEK_COMMAND_NEXT,
    ),
    (
        PREV,
        "references.command.prev",
        rove_i18n::zh_cn::PEEK_COMMAND_PREVIOUS,
    ),
    (
        CLEAR,
        "references.command.clear",
        rove_i18n::zh_cn::REFERENCES_COMMAND_CLEAR,
    ),
    (
        CLEAR_HISTORY,
        "references.command.clearHistory",
        rove_i18n::zh_cn::REFERENCES_COMMAND_CLEAR_HISTORY,
    ),
    (
        COPY,
        "references.command.copy",
        rove_i18n::zh_cn::ABOUT_COPY,
    ),
    (
        COPY_ALL,
        "references.command.copyAll",
        rove_i18n::zh_cn::REFERENCES_COMMAND_COPY_ALL,
    ),
    (
        COPY_PATH,
        "references.command.copyPath",
        rove_i18n::zh_cn::EXPLORER_COMMAND_COPY_PATH,
    ),
    (
        PICK_FROM_HISTORY,
        "references.command.pickFromHistory",
        rove_i18n::zh_cn::REFERENCES_COMMAND_PICK_FROM_HISTORY,
    ),
    (
        REFIND,
        "references.command.refind",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REFIND,
    ),
    (
        REFRESH,
        "references.command.refresh",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REFRESH,
    ),
    (
        PIN,
        "references.command.pinResults",
        rove_i18n::zh_cn::V11_REFERENCES_COMMAND_PINRESULTS,
    ),
    (
        REMOVE_REFERENCE_ITEM,
        "references.command.removeReferenceItem",
        rove_i18n::zh_cn::REFERENCES_COMMAND_REMOVE_REFERENCE_ITEM,
    ),
    (
        TREE_FOCUS,
        "references.command.treeFocus",
        rove_i18n::zh_cn::REFERENCES_COMMAND_TREE_FOCUS,
    ),
    (
        TREE_RESET_VIEW_LOCATION,
        "references.command.treeResetViewLocation",
        rove_i18n::zh_cn::REFERENCES_COMMAND_TREE_RESET_VIEW_LOCATION,
    ),
];

/// 命令分类（命令面板里显示为“编辑器: …”，与代码视图、速览共用）。
pub const CATEGORY_KEY: &str = "codeView.category";

/// 本模块发布的 VS Code 上下文键（`KEYBINDINGS.md` 导航一节的 when 子句逐条照抄）。
pub mod context {
    /// 引用视图里有结果。`f4` / `shift+f4` 的 when 的前半段。
    pub const HAS_RESULT: &str = "reference-list.hasResult";
    /// 当前结果可以用 `f4` / `shift+f4` 逐条导航（历史列表与空结果为假）。
    pub const CAN_NAVIGATE: &str = "references-view.canNavigate";
}

pub const STRINGS: &[(&str, &str)] = &[
    (
        "references.view.title",
        rove_i18n::zh_cn::REFERENCES_VIEW_TITLE,
    ),
    (
        "references.title.references",
        rove_i18n::zh_cn::REFERENCES_TITLE_REFERENCES,
    ),
    ("calls.static", rove_i18n::zh_cn::CALLS_STATIC),
    ("calls.empty", rove_i18n::zh_cn::CALLS_EMPTY),
    ("calls.unavailable", rove_i18n::zh_cn::CALLS_UNAVAILABLE),
    ("calls.recursive", rove_i18n::zh_cn::CALLS_RECURSIVE),
    ("calls.jump", rove_i18n::zh_cn::CALLS_JUMP),
    ("types.empty", rove_i18n::zh_cn::TYPES_EMPTY),
    ("types.unavailable", rove_i18n::zh_cn::TYPES_UNAVAILABLE),
    (
        "references.title.implementations",
        rove_i18n::zh_cn::PEEK_TITLE_IMPLEMENTATIONS,
    ),
    (
        "references.marker.approximate",
        rove_i18n::zh_cn::NAV_PEEK_APPROXIMATE,
    ),
    ("references.empty", rove_i18n::zh_cn::PEEK_EMPTY_REFERENCES),
    (
        "references.empty.approximate",
        rove_i18n::zh_cn::PEEK_EMPTY_REFERENCES_APPROXIMATE,
    ),
    (
        "references.empty.implementations",
        rove_i18n::zh_cn::PEEK_EMPTY_IMPLEMENTATIONS,
    ),
    (
        "references.empty.implementations.approximate",
        rove_i18n::zh_cn::PEEK_EMPTY_IMPLEMENTATIONS_APPROXIMATE,
    ),
    (
        "references.noResult",
        rove_i18n::zh_cn::REFERENCES_NO_RESULT,
    ),
    (
        "references.filter.read",
        rove_i18n::zh_cn::REFERENCES_FILTER_READ,
    ),
    (
        "references.filter.write",
        rove_i18n::zh_cn::REFERENCES_FILTER_WRITE,
    ),
    (
        "references.filter.invoke",
        rove_i18n::zh_cn::REFERENCES_FILTER_INVOKE,
    ),
    (
        "references.filter.type",
        rove_i18n::zh_cn::REFERENCES_FILTER_TYPE,
    ),
    (
        "references.filter.unknown",
        rove_i18n::zh_cn::REFERENCES_FILTER_UNKNOWN,
    ),
    (
        "references.filter.file",
        rove_i18n::zh_cn::REFERENCES_FILTER_FILE,
    ),
    (
        "references.filter.directory",
        rove_i18n::zh_cn::REFERENCES_FILTER_DIRECTORY,
    ),
    (
        "references.filter.clear",
        rove_i18n::zh_cn::REFERENCES_FILTER_CLEAR,
    ),
    ("references.loading", rove_i18n::zh_cn::REFERENCES_LOADING),
    ("references.fileCount", "{count}"),
    ("references.lineNumber", "{line}"),
    (
        "references.history.title",
        rove_i18n::zh_cn::REFERENCES_HISTORY_TITLE,
    ),
    (
        "references.history.empty",
        rove_i18n::zh_cn::REFERENCES_HISTORY_EMPTY,
    ),
    ("references.copy.item", "{path}:{line}:{column}"),
];

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in COMMANDS.iter().chain(HIERARCHY) {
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
    let commands = COMMANDS.iter().chain(HIERARCHY).map(|(_, k, t)| (*k, *t));
    for (key, text) in STRINGS.iter().copied().chain(commands) {
        match table.register(key, Arc::from(text)) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// 面板里的「引用」视图（`UX_SPEC` §1.4：与「问题」并列）。
pub fn register_contributions(r: &mut ContributionRegistry) -> Result<()> {
    r.register(
        VIEW,
        Contribution {
            title: Message::key("references.view.title"),
            placement: Placement::Panel,
            // 「问题」是 0、索引详情是 30；引用视图排在它们后面。
            order: 40,
            icon: Some("references".into()),
            command: Some(VIEW.into()),
            when: None,
            factory_key: VIEW.into(),
        },
    )
}

/// 本模块命令的 GPUI action；由工作台的引用视图宿主处理，键位服务按 when 解析后分发。
/// 层级命令按实现范围提供 action。
#[derive(Clone, PartialEq, Action)]
#[action(namespace = references, no_json)]
pub struct ReferencesAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .chain(HIERARCHY)
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(ReferencesAction(cmd)) as Box<dyn Action>)
}

/// `references.preferredLocation`：`Shift+F12`（`editor.action.goToReferences`）把结果放在哪里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreferredLocation {
    /// 默认值：速览窗口（#41，决策 D3 的默认展示方式）。
    Peek,
    /// 侧边「引用」视图（D3 的备选形态）。
    View,
}

/// **唯一的一处判定**：`Shift+F12` 用速览还是侧边视图。#41 调用它，不要在两边各写一份
/// （issue #60 目标第 3 节）。无效值与缺省都回到 VS Code 的默认值 `peek`
/// （`FEATURES.md` §13 规则 5：没有用户设置时不改变默认值）。
pub fn preferred_location(settings: &dyn Settings) -> PreferredLocation {
    match Key::<String>::new("references.preferredLocation")
        .read(settings, &Scope::default())
        .as_deref()
    {
        Ok("view") => PreferredLocation::View,
        _ => PreferredLocation::Peek,
    }
}

/// [`preferred_location`] 的布尔形式：为真时 `editor.action.goToReferences` 在侧边视图中展示。
pub fn opens_in_view(settings: &dyn Settings) -> bool {
    preferred_location(settings) == PreferredLocation::View
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_base::{Cancellation, Events, NoEvents, Task, Value};
    use rove_config::{DefaultSettings, SettingRegistry, SettingsChange};

    struct Over(DefaultSettings, Option<&'static str>);
    impl Settings for Over {
        fn read(&self, key: &str, scope: &Scope) -> rove_base::Result<Value> {
            match (key, self.1) {
                ("references.preferredLocation", Some(v)) => Ok(Value::String(Arc::from(v))),
                _ => self.0.read(key, scope),
            }
        }
        fn write(&self, _: Arc<str>, _: Scope, _: Value, c: Cancellation) -> Task<()> {
            self.0.write("x".into(), Scope::default(), Value::Null, c)
        }
        fn changes(&self) -> &dyn Events<SettingsChange> {
            &NoEvents
        }
    }

    fn settings(value: Option<&'static str>) -> Over {
        let mut registry = SettingRegistry::default();
        rove_config::register_builtin(&mut registry).unwrap();
        Over(DefaultSettings(registry), value)
    }

    #[test]
    fn registers_every_command_string_and_the_panel_view() {
        let mut r = CommandRegistry::default();
        register_commands(&mut r).unwrap();
        // 重复登记不报错（共享热点：其他模块可能先登记了同一个 VS Code 命令）。
        register_commands(&mut r).unwrap();
        let mut t = StringTable::default();
        register_strings(&mut t).unwrap();
        for (id, key, _) in COMMANDS {
            assert!(r.get(id).is_some(), "{id}");
            assert!(t.get(key).is_some(), "{key}");
            assert!(action_for(id).is_some(), "{id}");
        }
        for (key, _) in STRINGS {
            assert!(t.get(key).is_some(), "{key}");
        }
        let mut c = ContributionRegistry::default();
        register_contributions(&mut c).unwrap();
        let view = c.get(VIEW).unwrap();
        assert!(matches!(view.placement, Placement::Panel));
        assert_eq!(view.command.as_deref(), Some(VIEW));
    }

    /// 两种层级的命令都有可执行入口。
    #[test]
    fn all_hierarchy_commands_are_active() {
        assert_eq!(HIERARCHY.len(), 6);
        let mut r = CommandRegistry::default();
        register_commands(&mut r).unwrap();
        let mut t = StringTable::default();
        register_strings(&mut t).unwrap();
        for (id, key, _) in HIERARCHY {
            assert!(r.get(id).is_some(), "{id}");
            assert!(t.get(key).is_some(), "{key}");
            assert!(action_for(id).is_some(), "{id}");
        }
    }

    /// `KEYBINDINGS.md` 导航一节的三条：命令与 when 条件逐条照抄生成的默认键位表。
    #[test]
    fn the_navigation_keybindings_match_the_table_verbatim() {
        let defaults = rove_commands::keybindings::default_rules();
        let find = |id: &str| {
            defaults
                .iter()
                .find(|d| &*d.rule.command == id)
                .unwrap_or_else(|| panic!("{id} 应在生成的 VS Code 默认键位表里"))
        };
        let f = find(FIND_REFERENCES);
        assert_eq!(f.rule.key.as_deref(), Some("shift+alt+f12"));
        assert_eq!(f.rule.when.as_deref(), Some("editorHasReferenceProvider"));
        let n = find(NEXT);
        assert_eq!(n.rule.key.as_deref(), Some("f4"));
        assert_eq!(
            n.rule.when.as_deref(),
            Some("reference-list.hasResult && references-view.canNavigate")
        );
        let p = find(PREV);
        assert_eq!(p.rule.key.as_deref(), Some("shift+f4"));
        assert_eq!(p.rule.when.as_deref(), n.rule.when.as_deref());
        // 速览的 `f4` / `shift+f4` 条目一条不改：两条 when 同时存在、互不干扰。
        let peek_next = defaults
            .iter()
            .find(|d| &*d.rule.command == crate::peek::registry::NEXT)
            .unwrap();
        assert_eq!(
            peek_next.rule.when.as_deref(),
            Some("inReferenceSearchEditor || referenceSearchVisible")
        );
        // 视图本身没有默认键位。
        assert!(!defaults.iter().any(|d| &*d.rule.command == VIEW));
    }

    #[test]
    fn preferred_location_defaults_to_peek_and_honours_view() {
        assert_eq!(preferred_location(&settings(None)), PreferredLocation::Peek);
        assert!(!opens_in_view(&settings(None)));
        assert_eq!(
            preferred_location(&settings(Some("view"))),
            PreferredLocation::View
        );
        assert!(opens_in_view(&settings(Some("view"))));
        assert_eq!(
            preferred_location(&settings(Some("peek"))),
            PreferredLocation::Peek
        );
        // 无效值回到默认值。
        assert_eq!(
            preferred_location(&settings(Some("sidebar"))),
            PreferredLocation::Peek
        );
    }
}
