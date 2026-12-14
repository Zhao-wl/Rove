use rove_base::Result;
use rove_i18n::StringTable;
use std::sync::Arc;

pub const ADD: &str = "rove.contextBasket.add";
pub const FOCUS: &str = "rove.contextBasket.focus";
pub const CONTAINER: &str = "rove.view.contextBasket";
pub const SECTION: &str = "rove.contextBasket.items";
pub const COPY_MARKDOWN: &str = "rove.contextBasket.copyAsMarkdown";
pub const COPY_REFERENCES: &str = "rove.contextBasket.copyAsReferences";
pub const CLEAR: &str = "rove.contextBasket.clear";

pub const CONTEXT_LINES: rove_config::Key<f64> =
    rove_config::Key::new("rove.contextBasket.contextLines");
pub const CLEAR_AFTER_COPY: rove_config::Key<bool> =
    rove_config::Key::new("rove.contextBasket.clearAfterCopy");
pub const REFERENCE_TEMPLATE: rove_config::Key<String> =
    rove_config::Key::new("rove.contextBasket.referenceTemplate");

pub fn register_settings(registry: &mut rove_config::SettingRegistry) -> Result<()> {
    for key in [CONTEXT_LINES.id, CLEAR_AFTER_COPY.id, REFERENCE_TEMPLATE.id] {
        let entry = rove_config::catalog::catalog()
            .get(key)
            .ok_or(rove_base::Error::NotFound)?;
        registry.register(key, entry.setting.clone())?;
    }
    Ok(())
}

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    for (key, text) in [
        (
            "contextBasket.title",
            rove_i18n::zh_cn::CONTEXT_BASKET_TITLE,
        ),
        (
            "contextBasket.introduction",
            rove_i18n::zh_cn::CONTEXT_BASKET_INTRODUCTION,
        ),
        ("contextBasket.note", rove_i18n::zh_cn::CONTEXT_BASKET_NOTE),
        (
            "contextBasket.editNote",
            rove_i18n::zh_cn::CONTEXT_BASKET_EDIT_NOTE,
        ),
        (
            "contextBasket.remove",
            rove_i18n::zh_cn::CONTEXT_BASKET_REMOVE,
        ),
        (
            "contextBasket.empty",
            rove_i18n::zh_cn::CONTEXT_BASKET_EMPTY,
        ),
        (
            "contextBasket.stats",
            rove_i18n::zh_cn::CONTEXT_BASKET_STATS,
        ),
        (
            "contextBasket.stale",
            rove_i18n::zh_cn::CONTEXT_BASKET_STALE,
        ),
        (
            "contextBasket.missing",
            rove_i18n::zh_cn::CONTEXT_BASKET_MISSING,
        ),
        (
            "contextBasket.reselect",
            rove_i18n::zh_cn::CONTEXT_BASKET_RESELECT,
        ),
        (
            "contextBasket.copyMarkdown",
            rove_i18n::zh_cn::CONTEXT_BASKET_COPY_MARKDOWN,
        ),
        (
            "contextBasket.copyReferences",
            rove_i18n::zh_cn::CONTEXT_BASKET_COPY_REFERENCES,
        ),
        (
            "contextBasket.clear",
            rove_i18n::zh_cn::CONTEXT_BASKET_CLEAR,
        ),
        (
            "contextBasket.loading",
            rove_i18n::zh_cn::CONTEXT_BASKET_LOADING,
        ),
        (
            "contextBasket.saveFailed",
            rove_i18n::zh_cn::CONTEXT_BASKET_SAVE_FAILED,
        ),
        (
            "contextBasket.closeSaveFailed",
            rove_i18n::zh_cn::CONTEXT_BASKET_CLOSE_SAVE_FAILED,
        ),
        (
            "contextBasket.discardOnClose",
            rove_i18n::zh_cn::CONTEXT_BASKET_DISCARD_ON_CLOSE,
        ),
        (
            "contextBasket.noFile",
            rove_i18n::zh_cn::CONTEXT_BASKET_NO_FILE,
        ),
        (
            "contextBasket.sourceUnavailable",
            rove_i18n::zh_cn::CONTEXT_BASKET_SOURCE_UNAVAILABLE,
        ),
        (
            "contextBasket.addWholeFile",
            rove_i18n::zh_cn::CONTEXT_BASKET_ADD_WHOLE_FILE,
        ),
        (
            "contextBasket.selectionRequired",
            rove_i18n::zh_cn::CONTEXT_BASKET_SELECTION_REQUIRED,
        ),
        (
            "contextBasket.tooLong",
            rove_i18n::zh_cn::CONTEXT_BASKET_TOO_LONG,
        ),
        (
            "contextBasket.noExportableEntries",
            rove_i18n::zh_cn::CONTEXT_BASKET_NO_EXPORTABLE_ENTRIES,
        ),
        (
            "contextBasket.cleared",
            rove_i18n::zh_cn::CONTEXT_BASKET_CLEARED,
        ),
        (
            "contextBasket.changedInOtherWindow",
            rove_i18n::zh_cn::CONTEXT_BASKET_CHANGED_IN_OTHER_WINDOW,
        ),
        (
            "contextBasket.copied",
            rove_i18n::zh_cn::CONTEXT_BASKET_COPIED,
        ),
        (
            "contextBasket.copiedFallback",
            rove_i18n::zh_cn::CONTEXT_BASKET_COPIED_FALLBACK,
        ),
        (
            "contextBasket.added",
            rove_i18n::zh_cn::CONTEXT_BASKET_ADDED,
        ),
        (
            "contextBasket.addedCurrentLine",
            rove_i18n::zh_cn::CONTEXT_BASKET_ADDED_CURRENT_LINE,
        ),
    ] {
        table.register(key, Arc::from(text))?;
    }
    Ok(())
}

pub fn register_contributions(
    registry: &mut crate::contributions::ContributionRegistry,
) -> Result<()> {
    use crate::contributions::{Contribution, Placement};
    use rove_i18n::Message;

    registry.register(
        CONTAINER,
        Contribution {
            title: Message::key("contextBasket.title"),
            placement: Placement::ActivityBar,
            order: 30,
            icon: Some("inbox".into()),
            command: Some(FOCUS.into()),
            when: None,
            factory_key: crate::shell::catalog::CONTAINER_FACTORY.into(),
        },
    )?;
    registry.register(
        SECTION,
        Contribution {
            title: Message::key("contextBasket.title"),
            placement: Placement::Sidebar {
                container: CONTAINER.into(),
            },
            order: 0,
            icon: None,
            command: None,
            when: None,
            factory_key: SECTION.into(),
        },
    )
}
