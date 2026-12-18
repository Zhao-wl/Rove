//! Review Workbench registrations across all 5 Rove registries (AGENTS.md §5.2):
//! - Commands (`rove.review.*`) + GPUI `ReviewAction` + default keybindings (`EXTRA_DEFAULTS`)
//! - Settings (`rove.review.*` and `rove.ai.*`)
//! - Theme colors (all Review UI semantic tokens; zero hardcoded raw colors in views)
//! - Localized strings (Chinese source in `rove_i18n::zh_cn`, English in `en.json`)
//! - Workbench contributions (`ActivityBar`, `Sidebar`, `StatusLeft`, `EditorTitle`)

use crate::contributions::{Contribution, ContributionRegistry, Placement};
use gpui::Action;
use rove_base::{Error, Result};
use rove_commands::{Command, CommandRegistry};
use rove_config::{Key, SettingRegistry};
use rove_i18n::{Message, StringTable};
use rove_theme::ColorRegistry;
use std::sync::Arc;

// ------------------------------------------------------------------ Commands

pub const OPEN: &str = "rove.review.open";
pub const REFRESH: &str = "rove.review.refresh";
pub const SELECT_BASE: &str = "rove.review.selectBase";
pub const OPEN_CANVAS: &str = "rove.review.openCanvas";
pub const OPEN_BLAST_RADIUS: &str = "rove.review.openBlastRadius";
pub const OPEN_SEQUENCE_DIFF: &str = "rove.review.openSequenceDiff";
pub const CYCLE_HEAT_FILTER: &str = "rove.review.cycleHeatFilter";
pub const TOGGLE_REFACTOR_FOLD: &str = "rove.review.toggleRefactorFold";
pub const IMPORT_TRACE: &str = "rove.review.importTrace";
pub const OPEN_AI_CONFIG: &str = "rove.review.openAiConfig";
pub const TEST_AI_CONNECTION: &str = "rove.review.testAiConnection";
pub const RETURN_TO_ANCHOR: &str = "rove.review.returnToAnchor";

pub const CATEGORY_KEY: &str = "review.category";

/// `(command_id, title_key, zh_cn_text)`.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    (
        OPEN,
        "review.command.open",
        rove_i18n::zh_cn::REVIEW_COMMAND_OPEN,
    ),
    (
        REFRESH,
        "review.command.refresh",
        rove_i18n::zh_cn::REVIEW_COMMAND_REFRESH,
    ),
    (
        SELECT_BASE,
        "review.command.selectBase",
        rove_i18n::zh_cn::REVIEW_COMMAND_SELECT_BASE,
    ),
    (
        OPEN_CANVAS,
        "review.command.openCanvas",
        rove_i18n::zh_cn::REVIEW_COMMAND_OPEN_CANVAS,
    ),
    (
        OPEN_BLAST_RADIUS,
        "review.command.openBlastRadius",
        rove_i18n::zh_cn::REVIEW_COMMAND_OPEN_BLAST_RADIUS,
    ),
    (
        OPEN_SEQUENCE_DIFF,
        "review.command.openSequenceDiff",
        rove_i18n::zh_cn::REVIEW_COMMAND_OPEN_SEQUENCE_DIFF,
    ),
    (
        CYCLE_HEAT_FILTER,
        "review.command.cycleHeatFilter",
        rove_i18n::zh_cn::REVIEW_COMMAND_CYCLE_HEAT_FILTER,
    ),
    (
        TOGGLE_REFACTOR_FOLD,
        "review.command.toggleRefactorFold",
        rove_i18n::zh_cn::REVIEW_COMMAND_TOGGLE_REFACTOR_FOLD,
    ),
    (
        IMPORT_TRACE,
        "review.command.importTrace",
        rove_i18n::zh_cn::REVIEW_COMMAND_IMPORT_TRACE,
    ),
    (
        OPEN_AI_CONFIG,
        "review.command.openAiConfig",
        rove_i18n::zh_cn::REVIEW_COMMAND_OPEN_AI_CONFIG,
    ),
    (
        TEST_AI_CONNECTION,
        "review.command.testAiConnection",
        rove_i18n::zh_cn::REVIEW_COMMAND_TEST_AI_CONNECTION,
    ),
    (
        RETURN_TO_ANCHOR,
        "review.command.returnToAnchor",
        rove_i18n::zh_cn::REVIEW_COMMAND_RETURN_TO_ANCHOR,
    ),
];

/// Context keys published by Review Workbench for `when` clauses.
pub mod context {
    pub const REVIEW_MODE: &str = "reviewModeActive";
    pub const DETOUR_ACTIVE: &str = "reviewDetourActive";
    pub const ACTIVE_CANVAS: &str = "reviewCanvasFocused";
}

/// Default keybindings contributed on top of the VS Code table (user `keybindings.json` can override).
pub const EXTRA_DEFAULTS: &[(&str, &str, &str)] = &[
    ("ctrl+shift+g", OPEN, ""),
    (
        "alt+h",
        CYCLE_HEAT_FILTER,
        "reviewModeActive && !inQuickOpen",
    ),
    (
        "alt+r",
        TOGGLE_REFACTOR_FOLD,
        "reviewModeActive && !findWidgetVisible && !findInputFocussed && !searchViewletFocus && !inQuickOpen",
    ),
    (
        "alt+left",
        RETURN_TO_ANCHOR,
        "reviewDetourActive && !inQuickOpen",
    ),
];

// ------------------------------------------------------------------ Contributions & Virtual Editor

pub const CONTAINER: &str = "rove.view.review";
pub const LAYERS_VIEW: &str = "rove.review.layersView";
pub const STATUS_ITEM: &str = "rove.status.review";

/// Virtual editor resource & editor type ID for the Review Canvas visual stage tab.
pub const CANVAS_EDITOR_ID: &str = "rove.review.canvas";
pub const CANVAS_RESOURCE: &str = "rove-review://canvas";

/// EditorTitle contribution factory key for Review code-editor & canvas controls.
pub const TITLE_FACTORY: &str = "rove.review.editorTitle";
pub const TITLE_HEAT_FILTER: &str = "rove.review.editorTitle.heatFilter";
pub const TITLE_REFACTOR_FOLD: &str = "rove.review.editorTitle.refactorFold";

// ------------------------------------------------------------------ Settings

pub const DEFAULT_BASE: Key<String> = Key::new("rove.review.defaultBase");
pub const HEATMAP_ENABLED: Key<bool> = Key::new("rove.review.heatmap.enabled");
pub const REFACTOR_FOLD_ENABLED: Key<bool> = Key::new("rove.review.refactorFold.enabled");
pub const CANVAS_MAX_EXPANDED_CARDS: Key<f64> = Key::new("rove.review.canvas.maxExpandedCards");
pub const BLAST_MAX_OUTER_NODES: Key<f64> = Key::new("rove.review.blastRadius.maxOuterNodes");

pub const REVIEW_SETTING_KEYS: &[&str] = &[
    DEFAULT_BASE.id,
    HEATMAP_ENABLED.id,
    REFACTOR_FOLD_ENABLED.id,
    CANVAS_MAX_EXPANDED_CARDS.id,
    BLAST_MAX_OUTER_NODES.id,
];

// ------------------------------------------------------------------ Theme Colors

/// Standard VS Code semantic color keys consumed by the Review Sidebar, AI Modal, and Canvas tab.
/// Custom `review.*` colors are registered in `crate::code_view::colors::REVIEW_COLORS`.
pub const COLORS: &[&str] = &[
    "menu.background",
    "menu.foreground",
    "menu.border",
    "sideBar.background",
    "sideBar.foreground",
    "sideBar.border",
    "sideBarSectionHeader.background",
    "sideBarSectionHeader.foreground",
    "sideBarSectionHeader.border",
    "editor.background",
    "editor.foreground",
    "editorWidget.background",
    "editorWidget.foreground",
    "editorWidget.border",
    "editorHoverWidget.background",
    "editorHoverWidget.foreground",
    "editorHoverWidget.border",
    "descriptionForeground",
    "disabledForeground",
    "errorForeground",
    "focusBorder",
    "tab.activeBorderTop",
    "tab.activeForeground",
    "tab.inactiveForeground",
    "tab.hoverBackground",
    "list.hoverBackground",
    "list.activeSelectionBackground",
    "list.activeSelectionForeground",
    "toolbar.hoverBackground",
    "toolbar.activeBackground",
    "input.background",
    "input.foreground",
    "input.border",
    "input.placeholderForeground",
    "button.background",
    "button.foreground",
    "button.hoverBackground",
    "button.secondaryBackground",
    "button.secondaryForeground",
    "button.secondaryHoverBackground",
    "checkbox.background",
    "checkbox.foreground",
    "checkbox.border",
    "badge.background",
    "badge.foreground",
    "progressBar.background",
    "testing.iconPassed",
    "editorWarning.foreground",
    "editorError.foreground",
    "gitDecoration.addedResourceForeground",
    "gitDecoration.modifiedResourceForeground",
    "gitDecoration.deletedResourceForeground",
    "gitDecoration.untrackedResourceForeground",
];

// ------------------------------------------------------------------ Localized Strings

pub const STRINGS: &[(&str, &str)] = &[
    (CATEGORY_KEY, rove_i18n::zh_cn::REVIEW_CATEGORY),
    ("review.title", rove_i18n::zh_cn::REVIEW_TITLE),
    (
        "review.section.layers",
        rove_i18n::zh_cn::REVIEW_SECTION_LAYERS,
    ),
    (
        "review.section.files",
        rove_i18n::zh_cn::REVIEW_SECTION_FILES,
    ),
    (
        "review.section.layersCount",
        rove_i18n::zh_cn::REVIEW_SECTION_LAYERS_COUNT,
    ),
    (
        "review.section.peeledCount",
        rove_i18n::zh_cn::REVIEW_SECTION_PEELED_COUNT,
    ),
    ("review.status.name", rove_i18n::zh_cn::REVIEW_STATUS_NAME),
    (
        "review.status.tooltip",
        rove_i18n::zh_cn::REVIEW_STATUS_TOOLTIP,
    ),
    (
        "review.status.idleTooltip",
        rove_i18n::zh_cn::REVIEW_STATUS_IDLE_TOOLTIP,
    ),
    (
        "review.refChip.tooltip",
        rove_i18n::zh_cn::REVIEW_REF_CHIP_TOOLTIP,
    ),
    (
        "review.toolbar.layers.on",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_LAYERS_ON,
    ),
    (
        "review.toolbar.layers.off",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_LAYERS_OFF,
    ),
    (
        "review.toolbar.heat.all",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_HEAT_ALL,
    ),
    (
        "review.toolbar.heat.mid",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_HEAT_MID,
    ),
    (
        "review.toolbar.heat.high",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_HEAT_HIGH,
    ),
    (
        "review.toolbar.canvas",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_CANVAS,
    ),
    (
        "review.toolbar.refresh",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_REFRESH,
    ),
    (
        "review.toolbar.sort.heat",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_SORT_HEAT,
    ),
    (
        "review.toolbar.sort.entity",
        rove_i18n::zh_cn::REVIEW_TOOLBAR_SORT_ENTITY,
    ),
    (
        "review.empty.noRepo",
        rove_i18n::zh_cn::REVIEW_EMPTY_NO_REPO,
    ),
    (
        "review.empty.noChanges",
        rove_i18n::zh_cn::REVIEW_EMPTY_NO_CHANGES,
    ),
    (
        "review.empty.allPeeled",
        rove_i18n::zh_cn::REVIEW_EMPTY_ALL_PEELED,
    ),
    ("review.loading", rove_i18n::zh_cn::REVIEW_LOADING),
    ("review.error", rove_i18n::zh_cn::REVIEW_ERROR),
    ("review.layer.assets", rove_i18n::zh_cn::REVIEW_LAYER_ASSETS),
    (
        "review.layer.assets.full",
        rove_i18n::zh_cn::REVIEW_LAYER_ASSETS_FULL,
    ),
    (
        "review.layer.refactor",
        rove_i18n::zh_cn::REVIEW_LAYER_REFACTOR,
    ),
    (
        "review.layer.refactor.full",
        rove_i18n::zh_cn::REVIEW_LAYER_REFACTOR_FULL,
    ),
    (
        "review.layer.contracts",
        rove_i18n::zh_cn::REVIEW_LAYER_CONTRACTS,
    ),
    (
        "review.layer.contracts.full",
        rove_i18n::zh_cn::REVIEW_LAYER_CONTRACTS_FULL,
    ),
    ("review.layer.core", rove_i18n::zh_cn::REVIEW_LAYER_CORE),
    (
        "review.layer.core.full",
        rove_i18n::zh_cn::REVIEW_LAYER_CORE_FULL,
    ),
    ("review.layer.tests", rove_i18n::zh_cn::REVIEW_LAYER_TESTS),
    (
        "review.layer.tests.full",
        rove_i18n::zh_cn::REVIEW_LAYER_TESTS_FULL,
    ),
    (
        "review.layer.alert.metaPlatform",
        rove_i18n::zh_cn::REVIEW_LAYER_ALERT_META_PLATFORM,
    ),
    (
        "review.layer.alert.zeroTest",
        rove_i18n::zh_cn::REVIEW_LAYER_ALERT_ZERO_TEST,
    ),
    (
        "review.layer.alert.zeroTestMore",
        rove_i18n::zh_cn::REVIEW_LAYER_ALERT_ZERO_TEST_MORE,
    ),
    (
        "review.layer.tooltip",
        rove_i18n::zh_cn::REVIEW_LAYER_TOOLTIP,
    ),
    (
        "review.layer.tooltipNoExtra",
        rove_i18n::zh_cn::REVIEW_LAYER_TOOLTIP_NO_EXTRA,
    ),
    ("review.file.tooltip", rove_i18n::zh_cn::REVIEW_FILE_TOOLTIP),
    (
        "review.file.refactorCount",
        rove_i18n::zh_cn::REVIEW_FILE_REFACTOR_COUNT,
    ),
    (
        "review.editor.fold.on",
        rove_i18n::zh_cn::REVIEW_EDITOR_FOLD_ON,
    ),
    (
        "review.editor.fold.off",
        rove_i18n::zh_cn::REVIEW_EDITOR_FOLD_OFF,
    ),
    (
        "review.detour.return",
        rove_i18n::zh_cn::REVIEW_DETOUR_RETURN,
    ),
    (
        "review.detour.returnTooltip",
        rove_i18n::zh_cn::REVIEW_DETOUR_RETURN_TOOLTIP,
    ),
    (
        "review.canvas.tab.canvas",
        rove_i18n::zh_cn::REVIEW_CANVAS_TAB_CANVAS,
    ),
    (
        "review.canvas.tab.blast",
        rove_i18n::zh_cn::REVIEW_CANVAS_TAB_BLAST,
    ),
    (
        "review.canvas.tab.sequence",
        rove_i18n::zh_cn::REVIEW_CANVAS_TAB_SEQUENCE,
    ),
    (
        "review.canvas.mode.canvas",
        rove_i18n::zh_cn::REVIEW_CANVAS_MODE_CANVAS,
    ),
    (
        "review.canvas.mode.blast",
        rove_i18n::zh_cn::REVIEW_CANVAS_MODE_BLAST,
    ),
    (
        "review.canvas.mode.sequence",
        rove_i18n::zh_cn::REVIEW_CANVAS_MODE_SEQUENCE,
    ),
    (
        "review.canvas.focus.on",
        rove_i18n::zh_cn::REVIEW_CANVAS_FOCUS_ON,
    ),
    (
        "review.canvas.focus.off",
        rove_i18n::zh_cn::REVIEW_CANVAS_FOCUS_OFF,
    ),
    (
        "review.canvas.importTrace",
        rove_i18n::zh_cn::REVIEW_CANVAS_IMPORT_TRACE,
    ),
    (
        "review.canvas.source.recorded",
        rove_i18n::zh_cn::REVIEW_CANVAS_SOURCE_RECORDED,
    ),
    (
        "review.canvas.source.static",
        rove_i18n::zh_cn::REVIEW_CANVAS_SOURCE_STATIC,
    ),
    (
        "review.precision.exact",
        rove_i18n::zh_cn::REVIEW_PRECISION_EXACT,
    ),
    (
        "review.precision.approximate",
        rove_i18n::zh_cn::REVIEW_PRECISION_APPROXIMATE,
    ),
    (
        "review.precision.syntax",
        rove_i18n::zh_cn::REVIEW_PRECISION_SYNTAX,
    ),
    ("review.heat.tooltip", rove_i18n::zh_cn::REVIEW_HEAT_TOOLTIP),
    (
        "review.heat.factor.logic",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_LOGIC,
    ),
    (
        "review.heat.factor.derived",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_DERIVED,
    ),
    (
        "review.heat.factor.virtual",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_VIRTUAL,
    ),
    (
        "review.heat.factor.branch",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_BRANCH,
    ),
    (
        "review.heat.factor.enum",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_ENUM,
    ),
    (
        "review.heat.factor.event",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_EVENT,
    ),
    (
        "review.heat.factor.zeroTest",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_ZERO_TEST,
    ),
    (
        "review.heat.factor.cappedRefactor",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_CAPPED_REFACTOR,
    ),
    (
        "review.heat.factor.cappedImports",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_CAPPED_IMPORTS,
    ),
    (
        "review.heat.factor.cappedAsset",
        rove_i18n::zh_cn::REVIEW_HEAT_FACTOR_CAPPED_ASSET,
    ),
    (
        "review.fold.sum.format",
        rove_i18n::zh_cn::REVIEW_FOLD_SUM_FORMAT,
    ),
    (
        "review.fold.sum.formatUsing",
        rove_i18n::zh_cn::REVIEW_FOLD_SUM_FORMAT_USING,
    ),
    (
        "review.fold.sum.formatIn",
        rove_i18n::zh_cn::REVIEW_FOLD_SUM_FORMAT_IN,
    ),
    (
        "review.fold.tip.format",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_FORMAT,
    ),
    (
        "review.fold.tip.formatUsing",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_FORMAT_USING,
    ),
    (
        "review.fold.tip.formatIn",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_FORMAT_IN,
    ),
    (
        "review.fold.tip.rename",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_RENAME,
    ),
    (
        "review.fold.tip.renameAst",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_RENAME_AST,
    ),
    (
        "review.fold.tip.moveRename",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_MOVE_RENAME,
    ),
    (
        "review.fold.tip.move",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_MOVE,
    ),
    (
        "review.fold.tip.moveFile",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_MOVE_FILE,
    ),
    (
        "review.fold.tip.moveLine",
        rove_i18n::zh_cn::REVIEW_FOLD_TIP_MOVE_LINE,
    ),
    (
        "review.ai.proto.openaiCompatible",
        rove_i18n::zh_cn::REVIEW_AI_PROTO_OPENAI_COMPATIBLE,
    ),
    (
        "review.canvas.unavailable",
        rove_i18n::zh_cn::REVIEW_CANVAS_UNAVAILABLE,
    ),
    (
        "review.canvas.loading",
        rove_i18n::zh_cn::REVIEW_CANVAS_LOADING,
    ),
    (
        "review.trace.imported",
        rove_i18n::zh_cn::REVIEW_TRACE_IMPORTED,
    ),
    ("review.trace.failed", rove_i18n::zh_cn::REVIEW_TRACE_FAILED),
    (
        "review.base.placeholder",
        rove_i18n::zh_cn::REVIEW_BASE_PLACEHOLDER,
    ),
    ("review.base.auto", rove_i18n::zh_cn::REVIEW_BASE_AUTO),
    (
        "review.base.commitDetail",
        rove_i18n::zh_cn::REVIEW_BASE_COMMIT_DETAIL,
    ),
    (
        "review.base.rangeDetail",
        rove_i18n::zh_cn::REVIEW_BASE_RANGE_DETAIL,
    ),
    ("review.ai.title", rove_i18n::zh_cn::REVIEW_AI_TITLE),
    ("review.ai.offline", rove_i18n::zh_cn::REVIEW_AI_OFFLINE),
    (
        "review.ai.modeOffline",
        rove_i18n::zh_cn::REVIEW_AI_MODE_OFFLINE,
    ),
    (
        "review.ai.modeBoost",
        rove_i18n::zh_cn::REVIEW_AI_MODE_BOOST,
    ),
    (
        "review.ai.masterTooltip",
        rove_i18n::zh_cn::REVIEW_AI_MASTER_TOOLTIP,
    ),
    (
        "review.ai.closeTooltip",
        rove_i18n::zh_cn::REVIEW_AI_CLOSE_TOOLTIP,
    ),
    ("review.ai.done", rove_i18n::zh_cn::REVIEW_AI_DONE),
    (
        "review.ai.provider.claude",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_CLAUDE,
    ),
    (
        "review.ai.provider.codex",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_CODEX,
    ),
    (
        "review.ai.provider.agy",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_AGY,
    ),
    (
        "review.ai.provider.api",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_API,
    ),
    (
        "review.ai.provider.claudeTip",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_CLAUDE_TIP,
    ),
    (
        "review.ai.provider.codexTip",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_CODEX_TIP,
    ),
    (
        "review.ai.provider.agyTip",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_AGY_TIP,
    ),
    (
        "review.ai.provider.apiTip",
        rove_i18n::zh_cn::REVIEW_AI_PROVIDER_API_TIP,
    ),
    ("review.ai.sub.cli", rove_i18n::zh_cn::REVIEW_AI_SUB_CLI),
    (
        "review.ai.sub.autoDetect",
        rove_i18n::zh_cn::REVIEW_AI_SUB_AUTO_DETECT,
    ),
    (
        "review.ai.field.cliPath",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_CLI_PATH,
    ),
    (
        "review.ai.field.cliPathPlaceholder",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_CLI_PATH_PLACEHOLDER,
    ),
    (
        "review.ai.field.modelOverride",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_MODEL_OVERRIDE,
    ),
    (
        "review.ai.field.modelOverridePlaceholder",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_MODEL_OVERRIDE_PLACEHOLDER,
    ),
    (
        "review.ai.field.protocol",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_PROTOCOL,
    ),
    (
        "review.ai.field.baseUrl",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_BASE_URL,
    ),
    (
        "review.ai.field.apiKey",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_API_KEY,
    ),
    (
        "review.ai.field.apiKeyPlaceholder",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_API_KEY_PLACEHOLDER,
    ),
    (
        "review.ai.field.apiKeySavedPlaceholder",
        rove_i18n::zh_cn::REVIEW_AI_FIELD_API_KEY_SAVED_PLACEHOLDER,
    ),
    (
        "review.ai.autoDetectTooltip",
        rove_i18n::zh_cn::REVIEW_AI_AUTO_DETECT_TOOLTIP,
    ),
    (
        "review.ai.dpapiTooltip",
        rove_i18n::zh_cn::REVIEW_AI_DPAPI_TOOLTIP,
    ),
    (
        "review.ai.testButton",
        rove_i18n::zh_cn::REVIEW_AI_TEST_BUTTON,
    ),
    (
        "review.ai.testTooltip",
        rove_i18n::zh_cn::REVIEW_AI_TEST_TOOLTIP,
    ),
    (
        "review.ai.status.idle",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_IDLE,
    ),
    (
        "review.ai.status.idleTooltip",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_IDLE_TOOLTIP,
    ),
    (
        "review.ai.status.testing",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_TESTING,
    ),
    ("review.ai.status.ok", rove_i18n::zh_cn::REVIEW_AI_STATUS_OK),
    (
        "review.ai.status.okTooltip",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_OK_TOOLTIP,
    ),
    (
        "review.ai.status.err",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_ERR,
    ),
    (
        "review.ai.status.errTooltip",
        rove_i18n::zh_cn::REVIEW_AI_STATUS_ERR_TOOLTIP,
    ),
    (
        "review.ai.badge.offline",
        rove_i18n::zh_cn::REVIEW_AI_BADGE_OFFLINE,
    ),
    ("review.ai.badge.ok", rove_i18n::zh_cn::REVIEW_AI_BADGE_OK),
    (
        "review.ai.badge.ready",
        rove_i18n::zh_cn::REVIEW_AI_BADGE_READY,
    ),
    ("review.ai.badge.err", rove_i18n::zh_cn::REVIEW_AI_BADGE_ERR),
    (
        "review.ai.scope.canvas",
        rove_i18n::zh_cn::REVIEW_AI_SCOPE_CANVAS,
    ),
    (
        "review.ai.scope.heat",
        rove_i18n::zh_cn::REVIEW_AI_SCOPE_HEAT,
    ),
    (
        "review.ai.scope.sublayers",
        rove_i18n::zh_cn::REVIEW_AI_SCOPE_SUBLAYERS,
    ),
    (
        "review.ai.scope.blast",
        rove_i18n::zh_cn::REVIEW_AI_SCOPE_BLAST,
    ),
    ("review.ai.state.on", rove_i18n::zh_cn::REVIEW_AI_STATE_ON),
    ("review.ai.state.off", rove_i18n::zh_cn::REVIEW_AI_STATE_OFF),
];

// ------------------------------------------------------------------ GPUI Action

#[derive(Clone, PartialEq, Action)]
#[action(namespace = rove_review, no_json)]
pub struct ReviewAction(pub &'static str);

pub fn action_for(id: &str) -> Option<Box<dyn Action>> {
    COMMANDS
        .iter()
        .find(|(cmd, _, _)| *cmd == id)
        .map(|(cmd, _, _)| Box::new(ReviewAction(cmd)) as Box<dyn Action>)
}

pub fn is_review_command(id: &str) -> bool {
    COMMANDS.iter().any(|(cmd, _, _)| *cmd == id)
}

// ------------------------------------------------------------------ Registration Entry Points

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, title, _) in COMMANDS {
        match registry.register(
            *id,
            Command {
                title_key: (*title).into(),
                category_key: Some(CATEGORY_KEY.into()),
            },
        ) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

pub fn register_settings(registry: &mut SettingRegistry) -> Result<()> {
    let catalog = rove_config::catalog::catalog();
    for key in REVIEW_SETTING_KEYS {
        let entry = catalog.get(key).ok_or(Error::NotFound)?;
        if registry.get(key).is_none() {
            registry.register(*key, entry.setting.clone())?;
        }
    }
    rove_ai::AiConfig::register_settings(registry)?;
    Ok(())
}

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    for (key, text) in COMMANDS
        .iter()
        .map(|(_, key, text)| (*key, *text))
        .chain(STRINGS.iter().copied())
    {
        match table.register(key, Arc::from(text)) {
            Ok(()) | Err(Error::Duplicate(_)) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

pub fn register_colors(registry: &mut ColorRegistry) -> Result<()> {
    let missing: Vec<&str> = COLORS
        .iter()
        .copied()
        .filter(|key| registry.get(key).is_none())
        .filter(|key| rove_theme::defaults::static_defaults(key).is_some())
        .collect();
    rove_theme::defaults::register_vscode_colors(registry, &missing)
}

pub fn register_contributions(registry: &mut ContributionRegistry) -> Result<()> {
    registry.register(
        CONTAINER,
        Contribution {
            title: Message::key("review.title"),
            placement: Placement::ActivityBar,
            order: 20,
            icon: Some("git-compare".into()),
            command: Some(OPEN.into()),
            when: None,
            factory_key: crate::shell::catalog::CONTAINER_FACTORY.into(),
        },
    )?;
    registry.register(
        LAYERS_VIEW,
        Contribution {
            title: Message::key("review.section.layers"),
            placement: Placement::Sidebar {
                container: CONTAINER.into(),
            },
            order: 0,
            icon: None,
            command: None,
            when: None,
            factory_key: LAYERS_VIEW.into(),
        },
    )?;
    registry.register(
        STATUS_ITEM,
        Contribution {
            title: Message::key("review.status.name"),
            placement: Placement::StatusLeft,
            order: 35,
            icon: Some("git-branch".into()),
            command: Some(OPEN.into()),
            when: None,
            factory_key: crate::shell::catalog::STATUS_FACTORY.into(),
        },
    )?;
    registry.register(
        TITLE_HEAT_FILTER,
        Contribution {
            title: Message::key("review.command.cycleHeatFilter"),
            placement: Placement::EditorTitle,
            order: 10,
            icon: Some("flame".into()),
            command: Some(CYCLE_HEAT_FILTER.into()),
            when: Some(rove_commands::When(context::REVIEW_MODE.into())),
            factory_key: TITLE_FACTORY.into(),
        },
    )?;
    registry.register(
        TITLE_REFACTOR_FOLD,
        Contribution {
            title: Message::key("review.command.toggleRefactorFold"),
            placement: Placement::EditorTitle,
            order: 20,
            icon: Some("fold".into()),
            command: Some(TOGGLE_REFACTOR_FOLD.into()),
            when: Some(rove_commands::When(context::REVIEW_MODE.into())),
            factory_key: TITLE_FACTORY.into(),
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_i18n::Strings;

    #[test]
    fn all_review_commands_strings_settings_colors_and_contributions_register() {
        let mut commands = CommandRegistry::default();
        register_commands(&mut commands).unwrap();
        let mut strings = StringTable::default();
        register_strings(&mut strings).unwrap();
        let english = crate::skeleton::locale::english_entries();

        for (id, title_key, _) in COMMANDS {
            let cmd = commands.get(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(cmd.title_key.as_ref(), *title_key);
            assert!(
                strings.text(&Message::key(*title_key)).is_ok(),
                "{title_key}"
            );
            assert!(
                english.contains_key(*title_key),
                "missing en.json key: {title_key}"
            );
            assert!(action_for(id).is_some(), "missing action for {id}");
        }
        let placeholders = |text: &str| -> std::collections::BTreeSet<String> {
            text.split('{')
                .skip(1)
                .filter_map(|rest| rest.split_once('}').map(|(name, _)| name.to_owned()))
                .collect()
        };
        for (key, zh) in STRINGS {
            assert!(strings.get(key).is_some(), "missing string {key}");
            let en = english
                .get(*key)
                .unwrap_or_else(|| panic!("missing en.json key: {key}"));
            // Both languages must take the same arguments, or one of them renders the raw key.
            assert_eq!(
                placeholders(zh),
                placeholders(en),
                "zh/en placeholders differ for {key}"
            );
        }

        let mut settings = SettingRegistry::default();
        register_settings(&mut settings).unwrap();
        for key in REVIEW_SETTING_KEYS.iter().copied().chain([
            rove_ai::SETTING_ENABLED,
            rove_ai::SETTING_ACTIVE_PROFILE,
            rove_ai::SETTING_PROFILES,
            rove_ai::SETTING_REVIEW_FEATURES,
        ]) {
            assert!(settings.get(key).is_some(), "missing setting {key}");
            assert!(
                rove_config::catalog::catalog().get(key).is_some(),
                "missing settings-catalog entry {key}"
            );
        }

        let mut colors = crate::code_view::colors::theme_registry();
        register_colors(&mut colors).unwrap();
        for key in COLORS {
            if rove_theme::defaults::static_defaults(key).is_some() {
                assert!(colors.get(key).is_some(), "missing color {key}");
            }
        }

        let mut contributions = ContributionRegistry::default();
        register_contributions(&mut contributions).unwrap();
        let container = contributions.get(CONTAINER).unwrap();
        assert_eq!(container.order, 20);
        assert_eq!(container.icon.as_deref(), Some("git-compare"));
        assert_eq!(container.command.as_deref(), Some(OPEN));
        assert!(contributions.get(LAYERS_VIEW).is_some());
        assert!(contributions.get(STATUS_ITEM).is_some());
    }
}
