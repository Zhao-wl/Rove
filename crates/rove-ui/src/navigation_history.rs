//! Registration for the navigation history panel. Back/Forward keep their existing bindings.
use crate::contributions::{Contribution, ContributionRegistry, Placement};
use gpui::Action;
use rove_base::Result;
use rove_commands::{Command, CommandRegistry};
use rove_i18n::{Message, StringTable};
use std::sync::Arc;

pub(crate) const VIEW: &str = "rove.navigationHistory";
#[derive(Clone, PartialEq, Action)]
#[action(namespace=rove,no_json)]
pub(crate) struct ShowNavigationHistory;

pub(crate) fn register_commands(r: &mut CommandRegistry) -> Result<()> {
    r.register(
        VIEW,
        Command {
            title_key: "navigationHistory.show".into(),
            category_key: Some("category.view".into()),
        },
    )
}
pub(crate) fn register_strings(t: &mut StringTable) -> Result<()> {
    for (k, v) in [
        (
            "navigationHistory.show",
            rove_i18n::zh_cn::V11_NAVIGATIONHISTORY_SHOW,
        ),
        (
            "navigationHistory.title",
            rove_i18n::zh_cn::V11_NAVIGATIONHISTORY_TITLE,
        ),
        (
            "navigationHistory.empty",
            rove_i18n::zh_cn::V11_NAVIGATIONHISTORY_EMPTY,
        ),
        (
            "navigationHistory.hint",
            rove_i18n::zh_cn::V11_NAVIGATIONHISTORY_HINT,
        ),
    ] {
        t.register(k, Arc::from(v))?;
    }
    Ok(())
}
pub(crate) fn register_contributions(r: &mut ContributionRegistry) -> Result<()> {
    r.register(
        VIEW,
        Contribution {
            title: Message::key("navigationHistory.title"),
            placement: Placement::Panel,
            order: 50,
            icon: None,
            command: Some(VIEW.into()),
            when: None,
            factory_key: VIEW.into(),
        },
    )
}
