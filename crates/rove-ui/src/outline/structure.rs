//! Outline adapter for the lazy structured-document provider.
use crate::{
    list_widget::tree::{ChildCount, Children, TreeItem, TreeSource},
    lists::ItemId,
    outline::model::{Labeler, SymbolFilter},
};
use rove_base::{Cancellation, DocumentId, Position, Resource, Result, Version};
use rove_commands::{Command, CommandRegistry};
use rove_docview::{
    structure::{ParsedStructure, SyntaxProblem},
    StructureNode, StructureNodeId,
};
use rove_i18n::StringTable;
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const SETTING_KEYS: &[&str] = &[
    "problems.visibility",
    "problems.decorations.enabled",
    "problems.autoReveal",
    "problems.sortOrder",
    "problems.defaultViewMode",
    "problems.showCurrentInStatus",
    "outline.problems.enabled",
    "outline.problems.badges",
    "outline.problems.colors",
    "editor.formatOnSave",
    "editor.formatOnSaveMode",
    "editor.formatOnPaste",
    "json.format.enable",
    "json.format.keepLines",
    "json.maxItemsComputed",
];

pub const FORMAT: &str = "editor.action.formatDocument";
pub const FORMAT_NONE: &str = "editor.action.formatDocument.none";
pub const FORMAT_SELECTION: &str = "editor.action.formatSelection";
pub const MINIFY: &str = "rove.json.minify";
pub const COPY_PATH: &str = "rove.structure.copyPath";
pub const COPY_VALUE: &str = "rove.structure.copyValue";
pub const COLLAPSE_SIBLINGS: &str = "rove.structure.collapseSiblings";
pub const NEXT: &str = "editor.action.marker.next";
pub const PREVIOUS: &str = "editor.action.marker.prev";
pub const NEXT_FILES: &str = "editor.action.marker.nextInFiles";
pub const PREVIOUS_FILES: &str = "editor.action.marker.prevInFiles";
pub const CLOSE_MARKER: &str = "closeMarkersNavigation";
pub const COPY_MESSAGE: &str = "problems.action.copyMessage";
pub const WRAP_MESSAGE: &str = "problems.action.showMultilineMessage";
pub const TRUNCATE_MESSAGE: &str = "problems.action.showSinglelineMessage";
pub const FOCUS_PANEL: &str = "workbench.action.problems.focus";
pub const SHOW_PANEL: &str = "workbench.action.showErrorsWarnings";
pub const FOCUS_VIEW: &str = "workbench.panel.markers.view.focus";
pub const RESET_CONTAINER: &str = "workbench.panel.markers.resetViewContainerLocation";
pub const RESET_VIEW: &str = "workbench.panel.markers.view.resetViewLocation";
pub const REMOVE_VIEW: &str = "workbench.panel.markers.view.removeView";
pub const TOGGLE_VIEW: &str = "workbench.panel.markers.view.toggleVisibility";

const REGISTERED_ONLY: &[(&str, &str)] = &[
    ("editor.action.formatDocument.multiple", "structure.format"),
    (
        "editor.action.formatSelection.multiple",
        "structure.formatSelection",
    ),
    ("problems.action.showQuickFixes", "structure.quickFixes"),
    (
        "problems.action.copyRelatedInformationMessage",
        "structure.copyRelatedProblem",
    ),
];

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        FORMAT,
        "structure.format",
        rove_i18n::zh_cn::STRUCTURE_FORMAT,
    ),
    (
        FORMAT_NONE,
        "structure.noFormatter",
        rove_i18n::zh_cn::STRUCTURE_NO_FORMATTER,
    ),
    (
        FORMAT_SELECTION,
        "structure.formatSelection",
        rove_i18n::zh_cn::STRUCTURE_FORMAT_SELECTION,
    ),
    (
        COLLAPSE_SIBLINGS,
        "structure.collapseSiblings",
        rove_i18n::zh_cn::STRUCTURE_COLLAPSE_SIBLINGS,
    ),
    (NEXT, "structure.next", rove_i18n::zh_cn::STRUCTURE_NEXT),
    (
        PREVIOUS,
        "structure.previous",
        rove_i18n::zh_cn::STRUCTURE_PREVIOUS,
    ),
    (
        CLOSE_MARKER,
        "structure.closeMarker",
        rove_i18n::zh_cn::STRUCTURE_CLOSE_MARKER,
    ),
    (
        NEXT_FILES,
        "structure.nextAcrossFiles",
        rove_i18n::zh_cn::STRUCTURE_NEXT_ACROSS_FILES,
    ),
    (
        PREVIOUS_FILES,
        "structure.previousAcrossFiles",
        rove_i18n::zh_cn::STRUCTURE_PREVIOUS_ACROSS_FILES,
    ),
    (
        "problems.action.clearFilterText",
        "structure.clearProblemsFilter",
        rove_i18n::zh_cn::STRUCTURE_CLEAR_PROBLEMS_FILTER,
    ),
    (
        "problems.action.copy",
        "structure.copyProblem",
        rove_i18n::zh_cn::STRUCTURE_COPY_PROBLEM,
    ),
    (
        "problems.action.focusFilter",
        "structure.focusProblemsFilter",
        rove_i18n::zh_cn::STRUCTURE_FOCUS_PROBLEMS_FILTER,
    ),
    (
        "problems.action.focusProblemsFromFilter",
        "structure.focusProblems",
        rove_i18n::zh_cn::STRUCTURE_FOCUS_PROBLEMS,
    ),
    (
        "problems.action.open",
        "structure.openProblem",
        rove_i18n::zh_cn::STRUCTURE_OPEN_PROBLEM,
    ),
    (
        "problems.action.openToSide",
        "structure.openProblemBeside",
        rove_i18n::zh_cn::STRUCTURE_OPEN_PROBLEM_BESIDE,
    ),
    (
        COPY_MESSAGE,
        "structure.copyProblemMessage",
        rove_i18n::zh_cn::STRUCTURE_COPY_PROBLEM_MESSAGE,
    ),
    (
        WRAP_MESSAGE,
        "structure.wrapProblemMessage",
        rove_i18n::zh_cn::STRUCTURE_WRAP_PROBLEM_MESSAGE,
    ),
    (
        TRUNCATE_MESSAGE,
        "structure.truncateProblemMessage",
        rove_i18n::zh_cn::STRUCTURE_TRUNCATE_PROBLEM_MESSAGE,
    ),
    (
        FOCUS_PANEL,
        "structure.focusProblemPanel",
        rove_i18n::zh_cn::STRUCTURE_FOCUS_PROBLEM_PANEL,
    ),
    (
        SHOW_PANEL,
        "structure.showProblemPanel",
        rove_i18n::zh_cn::STRUCTURE_SHOW_PROBLEM_PANEL,
    ),
    (
        FOCUS_VIEW,
        "structure.focusProblemView",
        rove_i18n::zh_cn::STRUCTURE_FOCUS_PROBLEM_VIEW,
    ),
    (
        RESET_CONTAINER,
        "structure.resetProblemPanel",
        rove_i18n::zh_cn::STRUCTURE_RESET_PROBLEM_PANEL,
    ),
    (
        RESET_VIEW,
        "structure.resetProblemView",
        rove_i18n::zh_cn::STRUCTURE_RESET_PROBLEM_VIEW,
    ),
    (
        REMOVE_VIEW,
        "structure.hideProblemView",
        rove_i18n::zh_cn::STRUCTURE_HIDE_PROBLEM_VIEW,
    ),
    (
        TOGGLE_VIEW,
        "structure.toggleProblemView",
        rove_i18n::zh_cn::STRUCTURE_TOGGLE_PROBLEM_VIEW,
    ),
];
const STRINGS: &[(&str, &str)] = &[
    (
        "structure.formatting",
        rove_i18n::zh_cn::STRUCTURE_FORMATTING,
    ),
    (
        "structure.markerTitle",
        rove_i18n::zh_cn::STRUCTURE_MARKER_TITLE,
    ),
    (
        "structure.problemsFilter",
        rove_i18n::zh_cn::STRUCTURE_PROBLEMS_FILTER,
    ),
    (
        "structure.quickFixes",
        rove_i18n::zh_cn::STRUCTURE_QUICK_FIXES,
    ),
    (
        "structure.copyRelatedProblem",
        rove_i18n::zh_cn::STRUCTURE_COPY_RELATED_PROBLEM,
    ),
    (
        "structure.settingsProblem",
        rove_i18n::zh_cn::STRUCTURE_SETTINGS_PROBLEM,
    ),
    (
        "structure.settingsWarning",
        rove_i18n::zh_cn::STRUCTURE_SETTINGS_WARNING,
    ),
    (
        "structure.formatInvalid",
        rove_i18n::zh_cn::STRUCTURE_FORMAT_INVALID,
    ),
    (
        "structure.unexpectedSyntax",
        rove_i18n::zh_cn::STRUCTURE_UNEXPECTED_SYNTAX,
    ),
    (
        "structure.missingSyntax",
        rove_i18n::zh_cn::STRUCTURE_MISSING_SYNTAX,
    ),
    (
        "structure.jsonComment",
        rove_i18n::zh_cn::STRUCTURE_JSON_COMMENT,
    ),
    ("structure.jsonRoot", rove_i18n::zh_cn::STRUCTURE_JSON_ROOT),
    (
        "structure.mismatchedXmlTag",
        rove_i18n::zh_cn::STRUCTURE_MISMATCHED_XML_TAG,
    ),
    (
        "structure.duplicateXmlAttribute",
        rove_i18n::zh_cn::STRUCTURE_DUPLICATE_XML_ATTRIBUTE,
    ),
];

pub fn register_commands(registry: &mut CommandRegistry) -> Result<()> {
    for (id, key, _) in COMMANDS {
        registry.register(
            *id,
            Command {
                title_key: (*key).into(),
                category_key: None,
            },
        )?;
    }
    for (id, key) in REGISTERED_ONLY {
        registry.register(
            *id,
            Command {
                title_key: (*key).into(),
                category_key: None,
            },
        )?;
    }
    Ok(())
}

pub fn register_strings(table: &mut StringTable) -> Result<()> {
    for (key, label) in STRINGS
        .iter()
        .copied()
        .chain(COMMANDS.iter().map(|(_, k, s)| (*k, *s)))
    {
        table.register(key, Arc::from(label))?;
    }
    Ok(())
}

pub fn commands() -> impl Iterator<Item = &'static str> {
    COMMANDS
        .iter()
        .map(|(id, _, _)| *id)
        .chain([MINIFY, COPY_PATH, COPY_VALUE])
}

pub struct StructureTree {
    roots: Arc<[TreeItem]>,
}

impl StructureTree {
    pub fn new(roots: Arc<[TreeItem]>) -> Self {
        Self { roots }
    }
}

impl TreeSource for StructureTree {
    fn children(&self, parent: Option<&ItemId>) -> Children {
        if parent.is_some() {
            Children::Pending
        } else {
            Children::Ready(self.roots.clone())
        }
    }
}

pub fn item_id(node: StructureNodeId) -> ItemId {
    ItemId(format!("structured:{}", node.0).into())
}

pub fn node_id(item: &ItemId) -> Option<StructureNodeId> {
    item.0
        .strip_prefix("structured:")?
        .parse()
        .ok()
        .map(StructureNodeId)
}

pub fn items(nodes: &[StructureNode], filter: &SymbolFilter, labeler: &Labeler) -> Arc<[TreeItem]> {
    nodes
        .iter()
        .filter(|node| filter.shows(&node.symbol.kind))
        .map(|node| TreeItem {
            id: item_id(node.id),
            label: labeler(&node.symbol),
            detail: (!node.value_preview.is_empty()).then(|| node.value_preview.clone()),
            children: match node.children.as_deref() {
                None => ChildCount::Unknown,
                Some([]) => ChildCount::None,
                Some(children) => ChildCount::Known(children.len()),
            },
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct RowsStyle {
    pub symbols: BTreeMap<u64, rove_syntax::Symbol>,
    pub problems: Arc<[SyntaxProblem]>,
    pub badges: bool,
    pub colors: bool,
}

impl RowsStyle {
    pub fn count(&self, symbol: &rove_syntax::Symbol) -> usize {
        let start = self
            .problems
            .partition_point(|p| p.range.start() < symbol.range.start());
        let end = self
            .problems
            .partition_point(|p| p.range.start() < symbol.range.end());
        end.saturating_sub(start)
    }
}

pub struct Entry {
    pub snapshot: ParsedStructure,
    pub limit: usize,
    pub resource: Resource,
    pub problems: Vec<SyntaxProblem>,
}

pub struct Marker {
    pub document: DocumentId,
    pub version: Version,
    pub position: Position,
    pub kind: rove_docview::structure::ProblemKind,
    pub code: gpui::Entity<crate::code_view::CodeView>,
}

#[derive(Default)]
pub struct State {
    pub current: Option<(DocumentId, Version)>,
    pub failed: Option<(DocumentId, Version)>,
    pub pending: Option<(DocumentId, Version, Cancellation)>,
    pub replacement_parses: BTreeMap<DocumentId, (Version, Cancellation)>,
    pub documents: BTreeMap<DocumentId, Entry>,
    pub diagnostics: BTreeMap<DocumentId, (Version, Cancellation)>,
    pub nodes: BTreeMap<u64, StructureNode>,
    pub expansions: BTreeMap<u64, Cancellation>,
    pub expanded_paths: BTreeMap<DocumentId, std::collections::BTreeSet<Arc<str>>>,
    pub path: Option<(DocumentId, Version, Position, Arc<str>)>,
    pub path_request: Option<(DocumentId, Version, Position)>,
    pub path_cancel: Option<Cancellation>,
    pub edits: BTreeMap<DocumentId, rove_base::TextEdit>,
    pub context_menu: Option<StructureNodeId>,
    pub pending_marker: Option<(Resource, Position, rove_docview::structure::ProblemKind)>,
    pub marker: Option<Marker>,
    pub format: Option<Cancellation>,
    pub format_generation: u64,
    pub save_format_generation: u64,
    pub save_formats: BTreeMap<DocumentId, (u64, Cancellation)>,
}
