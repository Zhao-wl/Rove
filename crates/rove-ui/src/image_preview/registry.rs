use crate::contributions::{Contribution, ContributionRegistry, Placement};
use rove_base::Result;
use rove_commands::{Command, CommandRegistry};
use rove_i18n::{Message, StringTable};
use std::sync::Arc;

pub(crate) const EDITOR_ID: &str = "vscode.imagePreview";
pub(crate) const LABEL: &str = "imagePreview.title";
pub(crate) const SIZE: &str = "rove.status.imagePreview.size";
pub(crate) const ZOOM: &str = "rove.status.imagePreview.zoom";
pub(crate) const TOGGLE_ZOOM: &str = "rove.imagePreview.toggleFit";
pub(crate) const ASSOCIATIONS: &[&str] = &["*.png", "*.jpg", "*.jpeg", "*.gif", "*.svg", "*.tga"];

pub(crate) fn register_strings(table: &mut StringTable) -> Result<()> {
    for (key, text) in [
        (LABEL, rove_i18n::zh_cn::IMAGE_PREVIEW_TITLE),
        (
            "imagePreview.invalid",
            rove_i18n::zh_cn::IMAGE_PREVIEW_INVALID,
        ),
        (
            "imagePreview.unavailable",
            rove_i18n::zh_cn::IMAGE_PREVIEW_UNAVAILABLE,
        ),
        (
            "imagePreview.rendering",
            rove_i18n::zh_cn::IMAGE_PREVIEW_RENDERING,
        ),
        (
            "imagePreview.tooLarge",
            rove_i18n::zh_cn::IMAGE_PREVIEW_TOO_LARGE,
        ),
        (
            "imagePreview.blocked",
            rove_i18n::zh_cn::IMAGE_PREVIEW_BLOCKED,
        ),
        ("imagePreview.size", rove_i18n::zh_cn::IMAGE_PREVIEW_SIZE),
        ("imagePreview.fit", rove_i18n::zh_cn::IMAGE_PREVIEW_FIT),
        ("imagePreview.zoom", rove_i18n::zh_cn::IMAGE_PREVIEW_ZOOM),
    ] {
        table.register(key, Arc::from(text))?;
    }
    Ok(())
}

pub(crate) fn register_contributions(registry: &mut ContributionRegistry) -> Result<()> {
    for (id, key, order, command) in [
        (SIZE, "imagePreview.size", 100, None),
        (ZOOM, "imagePreview.zoom", 90, Some(TOGGLE_ZOOM.into())),
    ] {
        registry.register(
            id,
            Contribution {
                title: Message::key(key),
                placement: Placement::StatusRight,
                order,
                icon: None,
                command,
                when: None,
                factory_key: crate::shell::catalog::STATUS_FACTORY.into(),
            },
        )?;
    }
    Ok(())
}

pub(crate) fn register_command(registry: &mut CommandRegistry) -> Result<()> {
    registry.register(
        TOGGLE_ZOOM,
        Command {
            title_key: "imagePreview.zoom".into(),
            category_key: None,
        },
    )
}
