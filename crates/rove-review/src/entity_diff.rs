//! F3 — Entity & Refactoring-Aware Diff (`rove-review::entity_diff`).
//!
//! Elevates line-based Git diffs to syntactic entities (Class, Struct, Interface, Enum,
//! Method, Constructor, Property, Field, Event) and conservatively detects zero-semantic
//! refactors:
//! - `FormatOnly`: comment & whitespace-stripped token streams are identical (plus C# `using` sort).
//! - `Moved`: deleted & added entities share an identical normalized AST hash (same-file or cross-file).
//! - `Renamed`: isomorphic AST subtrees with a strict bijective identifier mapping.
//!
//! Conservative invariant: whenever syntax errors, preprocessor directive changes, or
//! non-bijective token differences exist, no refactor fold is emitted so real logic
//! changes are never hidden.

use crate::model::{ChangeKind, ChangedFile, DiffHunk, LineSpan, SourceAnchor, TextKey};
use rove_base::{Cancellation, Error, Result};
use rove_syntax::SymbolKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use tree_sitter::{Node, ParseOptions, Parser, Tree};

/// Syntactic entity category extracted for review analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntityKind {
    Namespace,
    Class,
    Struct,
    Interface,
    Enum,
    Method,
    Constructor,
    Property,
    Field,
    Event,
    EnumMember,
    Section,
    Key,
    File,
    Other,
}

impl EntityKind {
    pub const fn is_container(self) -> bool {
        matches!(
            self,
            Self::Namespace | Self::Class | Self::Struct | Self::Interface | Self::Enum
        )
    }

    pub const fn is_type(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Struct | Self::Interface | Self::Enum
        )
    }
}

/// Access visibility of a syntactic declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Visibility {
    Public,
    Protected,
    Internal,
    Private,
    Unknown,
}

impl Visibility {
    pub const fn is_public_api(self) -> bool {
        matches!(self, Self::Public | Self::Protected)
    }
}

/// Classification of how an entity changed between base and target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntityChangeKind {
    Added,
    Removed,
    Modified,
    Moved,
    Renamed,
    FormatOnly,
    Unchanged,
}

impl EntityChangeKind {
    pub const fn is_pure_refactor(self) -> bool {
        matches!(self, Self::Moved | Self::Renamed | Self::FormatOnly)
    }
}

/// Zero-semantic refactoring fold category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefactorKind {
    FormatOnly,
    Moved,
    Renamed,
}

/// Single-line collapsible refactor pill rendered in `CodeView`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefactorFold {
    pub path: String,
    pub kind: RefactorKind,
    pub new_lines: LineSpan,
    pub old_lines: Option<LineSpan>,
    /// Concise single-line label, e.g. `BuildTreeNodes() 88→210` or `m_Tree → m_ResearchTree ×12`.
    pub summary: String,
    /// Detailed deterministic verification breakdown shown on hover tooltip.
    pub hover_tooltip: String,
    /// Localizable form of `summary`; `None` when the summary is language-neutral
    /// (identifiers, line numbers and arrows only).
    #[serde(default)]
    pub summary_text: Option<TextKey>,
    /// Localizable form of `hover_tooltip`.
    #[serde(default)]
    pub tooltip_text: TextKey,
    pub old_ident: Option<String>,
    pub new_ident: Option<String>,
    pub rename_occurrences: u32,
}

/// Entity-level change summary inside a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityDelta {
    pub id: String,
    pub path: String,
    pub name: String,
    pub qualified_name: String,
    pub container: Option<String>,
    pub namespace: Option<String>,
    pub kind: EntityKind,
    pub visibility: Visibility,
    pub signature: String,
    pub change: EntityChangeKind,
    pub old_lines: Option<LineSpan>,
    pub new_lines: Option<LineSpan>,
    pub selection_anchor: Option<SourceAnchor>,
    pub signature_changed: bool,
    pub is_virtual_or_override: bool,
    pub added_control_flow_branches: u32,
    pub event_callback_changes: u32,
    pub added_enum_members: Vec<String>,
    pub base_types: Vec<String>,
    pub called_identifiers: Vec<String>,
    pub normalized_ast_hash: u64,
    pub topo_order: usize,
}

/// Full entity & refactoring diff result for one changed file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityDiff {
    pub path: String,
    pub language: String,
    pub is_file_format_only: bool,
    pub is_pure_refactor: bool,
    pub entities: Vec<EntityDelta>,
    pub folds: Vec<RefactorFold>,
    pub pure_refactor_hunks: Vec<LineSpan>,
    pub logic_change_hunks: Vec<LineSpan>,
}

/// Returns `true` when every change in `diff` is deterministically verified as pure refactoring
/// (`FormatOnly`, `Moved`, or `Renamed`) with zero semantic logic edits.
pub fn is_pure_refactor_file(diff: &EntityDiff) -> bool {
    diff.is_pure_refactor
}

/// Lightweight fallback `EntityDiff` used during large-branch (>300 files) degradation.
pub fn stub_entity_diff(file: &ChangedFile) -> EntityDiff {
    let logic_change_hunks: Vec<LineSpan> = file
        .hunks
        .iter()
        .filter(|h| !h.new_lines.is_empty())
        .map(|h| h.new_lines)
        .collect();
    EntityDiff {
        path: file.path.as_str().to_owned(),
        language: file.language.to_string(),
        is_file_format_only: false,
        is_pure_refactor: false,
        entities: Vec::new(),
        folds: Vec::new(),
        pure_refactor_hunks: Vec::new(),
        logic_change_hunks,
    }
}

/// Internal extracted entity carrying AST coordinates for exact subtree checks.
#[derive(Clone, Debug)]
struct ExtractedEntity {
    name: String,
    qualified_name: String,
    container: Option<String>,
    namespace: Option<String>,
    kind: EntityKind,
    visibility: Visibility,
    signature: String,
    lines: LineSpan,
    selection_line: u32,
    selection_col: u32,
    byte_range: (usize, usize),
    is_virtual_or_override: bool,
    base_types: Vec<String>,
    enum_members: Vec<String>,
    called_identifiers: Vec<String>,
    normalized_ast_hash: u64,
    structure_hash: u64,
    control_flow_count: u32,
    event_ops: Vec<EventCallOp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EventCallOp {
    key: String,
    guarded_depth: u32,
}

/// Analyzes one `ChangedFile` and computes its `EntityDiff` and conservative `RefactorFold`s.
pub fn analyze_file(file: &ChangedFile, cancel: &Cancellation) -> Result<EntityDiff> {
    cancel.check()?;
    let path = file.path.as_str().to_owned();
    let language = file.language.to_string();

    if file.is_binary || file.coarse_diff {
        return Ok(stub_entity_diff(file));
    }

    let old_text = file.old_text.as_deref().unwrap_or_default();
    let new_text = file.new_text.as_deref().unwrap_or_default();

    if file.language.as_ref() == "csharp" {
        return analyze_csharp_file(file, old_text, new_text, cancel);
    }

    if rove_syntax::symbols::supports(&language) {
        return analyze_structured_non_csharp_file(file, &language, old_text, new_text, cancel);
    }

    // Fallback for unknown text languages: check whitespace/comment-only format changes.
    let is_format_only = file.kind == ChangeKind::Modified
        && !file.hunks.is_empty()
        && generic_tokens_equal(old_text, new_text);
    let mut folds = Vec::new();
    let mut pure_refactor_hunks = Vec::new();
    let mut logic_change_hunks = Vec::new();
    if is_format_only {
        for hunk in file.hunks.iter() {
            if !hunk.new_lines.is_empty() {
                pure_refactor_hunks.push(hunk.new_lines);
                folds.push(RefactorFold {
                    path: path.clone(),
                    kind: RefactorKind::FormatOnly,
                    new_lines: hunk.new_lines,
                    old_lines: Some(hunk.old_lines),
                    summary: "Format / comments only".to_owned(),
                    hover_tooltip: format!(
                        "Format-only change (lines {}–{}): identical non-whitespace token stream",
                        hunk.new_lines.display_start(),
                        hunk.new_lines.display_end()
                    ),
                    summary_text: Some(TextKey::new("review.fold.sum.format", &[])),
                    tooltip_text: TextKey::new(
                        "review.fold.tip.format",
                        &[
                            ("start", hunk.new_lines.display_start().to_string()),
                            ("end", hunk.new_lines.display_end().to_string()),
                        ],
                    ),
                    old_ident: None,
                    new_ident: None,
                    rename_occurrences: 0,
                });
            }
        }
    } else {
        for hunk in file.hunks.iter() {
            if !hunk.new_lines.is_empty() {
                logic_change_hunks.push(hunk.new_lines);
            }
        }
    }

    Ok(EntityDiff {
        path,
        language,
        is_file_format_only: is_format_only,
        is_pure_refactor: is_format_only
            || (file.kind == ChangeKind::Renamed && file.hunks.is_empty()),
        entities: Vec::new(),
        folds,
        pure_refactor_hunks,
        logic_change_hunks,
    })
}

/// Cross-file move pass: pairs uniquely matching `Removed` and `Added` entities across files
/// that have identical `normalized_ast_hash`.
pub fn detect_cross_file_moves(diffs: &mut [EntityDiff]) {
    // Collect unique normalized AST hashes of Removed and Added non-trivial entities.
    let mut removed_by_hash: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    let mut added_by_hash: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();

    for (fi, diff) in diffs.iter().enumerate() {
        for (ei, ent) in diff.entities.iter().enumerate() {
            if ent.normalized_ast_hash == 0 || ent.kind == EntityKind::Namespace {
                continue;
            }
            match ent.change {
                EntityChangeKind::Removed => {
                    removed_by_hash
                        .entry(ent.normalized_ast_hash)
                        .or_default()
                        .push((fi, ei));
                }
                EntityChangeKind::Added => {
                    added_by_hash
                        .entry(ent.normalized_ast_hash)
                        .or_default()
                        .push((fi, ei));
                }
                _ => {}
            }
        }
    }

    let mut pairs = Vec::new();
    for (hash, removed_list) in &removed_by_hash {
        if removed_list.len() != 1 {
            continue;
        }
        let Some(added_list) = added_by_hash.get(hash) else {
            continue;
        };
        if added_list.len() != 1 {
            continue;
        }
        let (rf, re) = removed_list[0];
        let (af, ae) = added_list[0];
        if rf == af {
            continue;
        }
        if diffs[rf].entities[re].kind == diffs[af].entities[ae].kind {
            pairs.push((rf, re, af, ae));
        }
    }

    for (rf, re, af, ae) in pairs {
        let old_path = diffs[rf].path.clone();
        let old_lines = diffs[rf].entities[re].old_lines;
        let new_path = diffs[af].path.clone();
        let new_lines = diffs[af].entities[ae].new_lines;
        let name = diffs[af].entities[ae].name.clone();

        diffs[rf].entities[re].change = EntityChangeKind::Moved;
        diffs[af].entities[ae].change = EntityChangeKind::Moved;
        diffs[af].entities[ae].old_lines = old_lines;

        if let Some(nl) = new_lines {
            let old_disp = old_lines.map_or(1, LineSpan::display_start);
            let new_disp = nl.display_start();
            let summary = format!("{name}() {old_disp}→{new_disp}");
            let tooltip = format!(
                "Moved from {old_path}:{old_disp} to {new_path}:{new_disp} (identical normalized AST)"
            );
            diffs[af].folds.push(RefactorFold {
                path: new_path.clone(),
                kind: RefactorKind::Moved,
                new_lines: nl,
                old_lines,
                summary,
                hover_tooltip: tooltip,
                summary_text: None,
                tooltip_text: TextKey::new(
                    "review.fold.tip.moveFile",
                    &[
                        ("oldPath", old_path.clone()),
                        ("oldLine", old_disp.to_string()),
                        ("newPath", new_path.clone()),
                        ("newLine", new_disp.to_string()),
                    ],
                ),
                old_ident: None,
                new_ident: None,
                rename_occurrences: 0,
            });
            diffs[af].folds.sort_by_key(|f| f.new_lines.start);
            diffs[af].pure_refactor_hunks.push(nl);
            diffs[af].logic_change_hunks.retain(|h| !nl.overlaps(*h));
        }
    }
}

fn analyze_csharp_file(
    file: &ChangedFile,
    old_text: &str,
    new_text: &str,
    cancel: &Cancellation,
) -> Result<EntityDiff> {
    let path = file.path.as_str().to_owned();
    let old_tree = if !old_text.is_empty() {
        Some(parse_csharp(old_text, cancel)?)
    } else {
        None
    };
    let new_tree = if !new_text.is_empty() {
        Some(parse_csharp(new_text, cancel)?)
    } else {
        None
    };

    let old_has_error = old_tree.as_ref().is_some_and(|t| t.root_node().has_error());
    let new_has_error = new_tree.as_ref().is_some_and(|t| t.root_node().has_error());
    let preproc_changed = match (&old_tree, &new_tree) {
        (Some(ot), Some(nt)) => {
            collect_preproc_tokens(ot.root_node(), old_text)
                != collect_preproc_tokens(nt.root_node(), new_text)
        }
        _ => false,
    };
    let safe_to_fold = !old_has_error && !new_has_error && !preproc_changed;

    let old_entities = old_tree
        .as_ref()
        .map(|t| extract_csharp_entities(t.root_node(), old_text))
        .unwrap_or_default();
    let new_entities = new_tree
        .as_ref()
        .map(|t| extract_csharp_entities(t.root_node(), new_text))
        .unwrap_or_default();

    // Check file-level FormatOnly (ignoring comments/whitespace and pure `using` reordering).
    let is_file_format_only = safe_to_fold
        && file.kind == ChangeKind::Modified
        && !file.hunks.is_empty()
        && match (&old_tree, &new_tree) {
            (Some(ot), Some(nt)) => {
                csharp_files_format_equivalent(ot.root_node(), old_text, nt.root_node(), new_text)
            }
            _ => false,
        };

    if is_file_format_only {
        let mut entities = Vec::with_capacity(new_entities.len());
        for (idx, ne) in new_entities.iter().enumerate() {
            let change = if overlaps_any_new_hunk(ne.lines, &file.hunks) {
                EntityChangeKind::FormatOnly
            } else {
                EntityChangeKind::Unchanged
            };
            entities.push(build_delta(
                &path,
                ne,
                change,
                Some(ne.lines),
                Some(ne.lines),
                false,
                0,
                0,
                Vec::new(),
                idx,
            ));
        }
        assign_topo_order(&mut entities);

        let mut folds = Vec::new();
        let mut pure_refactor_hunks = Vec::new();
        for hunk in file.hunks.iter() {
            if !hunk.new_lines.is_empty() {
                pure_refactor_hunks.push(hunk.new_lines);
                folds.push(RefactorFold {
                    path: path.clone(),
                    kind: RefactorKind::FormatOnly,
                    new_lines: hunk.new_lines,
                    old_lines: Some(hunk.old_lines),
                    summary: "Format / using order only".to_owned(),
                    hover_tooltip: format!(
                        "Verified format-only change (lines {}–{}): identical AST tokens after stripping comments/whitespace/using order",
                        hunk.new_lines.display_start(),
                        hunk.new_lines.display_end()
                    ),
                    summary_text: Some(TextKey::new("review.fold.sum.formatUsing", &[])),
                    tooltip_text: TextKey::new("review.fold.tip.formatUsing", &[("start", hunk.new_lines.display_start().to_string()), ("end", hunk.new_lines.display_end().to_string())]),
                    old_ident: None,
                    new_ident: None,
                    rename_occurrences: 0,
                });
            }
        }

        return Ok(EntityDiff {
            path,
            language: "csharp".to_owned(),
            is_file_format_only: true,
            is_pure_refactor: true,
            entities,
            folds,
            pure_refactor_hunks,
            logic_change_hunks: Vec::new(),
        });
    }

    // Match old_entities and new_entities conservatively.
    let mut old_matched = vec![false; old_entities.len()];
    let mut new_matched = vec![false; new_entities.len()];
    let mut matched_pairs: Vec<(usize, usize)> = Vec::new();

    // Pass 1: exact (container, kind, qualified_name) match.
    let mut old_by_key: HashMap<(&Option<String>, EntityKind, &str), VecDeque<usize>> =
        HashMap::new();
    for (oi, oe) in old_entities.iter().enumerate() {
        old_by_key
            .entry((&oe.container, oe.kind, oe.qualified_name.as_str()))
            .or_default()
            .push_back(oi);
    }
    for (ni, ne) in new_entities.iter().enumerate() {
        if let Some(oi) = old_by_key
            .get_mut(&(&ne.container, ne.kind, ne.qualified_name.as_str()))
            .and_then(VecDeque::pop_front)
        {
            old_matched[oi] = true;
            new_matched[ni] = true;
            matched_pairs.push((oi, ni));
        }
    }

    // Pass 2: match remaining unmatched entities by identical normalized AST hash (cross-container move).
    if safe_to_fold {
        let mut unmatched_old_hash: HashMap<(EntityKind, u64), Vec<usize>> = HashMap::new();
        for (oi, oe) in old_entities.iter().enumerate() {
            if !old_matched[oi] {
                unmatched_old_hash
                    .entry((oe.kind, oe.normalized_ast_hash))
                    .or_default()
                    .push(oi);
            }
        }
        for (ni, ne) in new_entities.iter().enumerate() {
            if new_matched[ni] {
                continue;
            }
            if let Some(list) = unmatched_old_hash.get_mut(&(ne.kind, ne.normalized_ast_hash)) {
                if list.len() == 1 {
                    let oi = list.remove(0);
                    old_matched[oi] = true;
                    new_matched[ni] = true;
                    matched_pairs.push((oi, ni));
                }
            }
        }
    }

    // Pass 3: match remaining unmatched entities with identical structure_hash (strict bijective rename!).
    let mut rename_pair_maps: HashMap<(usize, usize), BijectiveRename> = HashMap::new();
    if safe_to_fold {
        if let (Some(ot), Some(nt)) = (&old_tree, &new_tree) {
            let mut unmatched_old_struct: HashMap<(EntityKind, u64), Vec<usize>> = HashMap::new();
            for (oi, oe) in old_entities.iter().enumerate() {
                if !old_matched[oi] {
                    unmatched_old_struct
                        .entry((oe.kind, oe.structure_hash))
                        .or_default()
                        .push(oi);
                }
            }
            for (ni, ne) in new_entities.iter().enumerate() {
                if new_matched[ni] {
                    continue;
                }
                let Some(candidates) = unmatched_old_struct.get_mut(&(ne.kind, ne.structure_hash))
                else {
                    continue;
                };
                // Pick the candidate with exact bijective rename (unique match preferred).
                let mut found_pos = None;
                for (pos, &oi) in candidates.iter().enumerate() {
                    let oe = &old_entities[oi];
                    if oe.container != ne.container {
                        continue;
                    }
                    if let (Some(on), Some(nn)) = (
                        node_for_range(ot.root_node(), oe.byte_range),
                        node_for_range(nt.root_node(), ne.byte_range),
                    ) {
                        if let Some(bij) = detect_bijective_rename(on, nn, old_text, new_text) {
                            found_pos = Some((pos, oi, bij));
                            break;
                        }
                    }
                }
                if let Some((pos, oi, bij)) = found_pos {
                    candidates.remove(pos);
                    old_matched[oi] = true;
                    new_matched[ni] = true;
                    matched_pairs.push((oi, ni));
                    rename_pair_maps.insert((oi, ni), bij);
                }
            }
        }
    }

    // Track sibling ordering to detect same-file moves reliably.
    let old_sibling_index = sibling_order_map(&old_entities);
    let new_sibling_index = sibling_order_map(&new_entities);

    // Aggregate file-wide verified rename counts (`old_ident -> new_ident` -> total occurrences).
    let mut file_rename_counts: BTreeMap<(String, String), u32> = BTreeMap::new();
    let mut pair_analyses: Vec<PairAnalysis> = Vec::with_capacity(matched_pairs.len());

    for &(oi, ni) in &matched_pairs {
        let oe = &old_entities[oi];
        let ne = &new_entities[ni];
        let touches_new_hunk = overlaps_any_new_hunk(ne.lines, &file.hunks);
        let touches_old_hunk = overlaps_any_old_hunk(oe.lines, &file.hunks);
        let moved_in_diff = is_displaced_move(
            oe.lines,
            ne.lines,
            &file.hunks,
            old_sibling_index[oi],
            new_sibling_index[ni],
            oe.container != ne.container,
        );

        let mut bij = rename_pair_maps.remove(&(oi, ni));
        if bij.is_none()
            && safe_to_fold
            && !oe.kind.is_container()
            && (touches_new_hunk || touches_old_hunk)
            && oe.normalized_ast_hash != ne.normalized_ast_hash
            && oe.structure_hash == ne.structure_hash
        {
            if let (Some(ot), Some(nt)) = (&old_tree, &new_tree) {
                if let (Some(on), Some(nn)) = (
                    node_for_range(ot.root_node(), oe.byte_range),
                    node_for_range(nt.root_node(), ne.byte_range),
                ) {
                    bij = detect_bijective_rename(on, nn, old_text, new_text);
                }
            }
        }

        if let Some(b) = &bij {
            if !oe.kind.is_container() {
                for ((old_id, new_id), count) in &b.renames {
                    *file_rename_counts
                        .entry((old_id.clone(), new_id.clone()))
                        .or_default() += *count;
                }
            }
        }

        let change = if !touches_new_hunk && !touches_old_hunk {
            EntityChangeKind::Unchanged
        } else if safe_to_fold && oe.normalized_ast_hash == ne.normalized_ast_hash {
            if moved_in_diff {
                EntityChangeKind::Moved
            } else {
                EntityChangeKind::FormatOnly
            }
        } else if bij.is_some() {
            if moved_in_diff {
                EntityChangeKind::Moved
            } else {
                EntityChangeKind::Renamed
            }
        } else {
            EntityChangeKind::Modified
        };

        let signature_changed = normalize_signature(&oe.signature)
            != normalize_signature(&ne.signature)
            || oe.base_types != ne.base_types;

        let added_control_flow_branches = if change == EntityChangeKind::Modified {
            ne.control_flow_count.saturating_sub(oe.control_flow_count)
        } else {
            0
        };
        let event_callback_changes = if change == EntityChangeKind::Modified {
            count_event_callback_changes(&oe.event_ops, &ne.event_ops)
        } else {
            0
        };
        let added_enum_members = if ne.kind == EntityKind::Enum {
            let old_set: BTreeSet<&str> = oe.enum_members.iter().map(String::as_str).collect();
            ne.enum_members
                .iter()
                .filter(|m| !old_set.contains(m.as_str()))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        pair_analyses.push(PairAnalysis {
            oi,
            ni,
            change,
            signature_changed,
            added_control_flow_branches,
            event_callback_changes,
            added_enum_members,
            bij,
            moved_in_diff,
        });
    }

    // Build consistent file-wide bijection map (only unambiguous 1-to-1 renames) for hunk-level
    // rename folding inside partially modified methods.
    let verified_file_bijection = build_file_bijection(&file_rename_counts);

    // Build EntityDeltas and RefactorFolds.
    let mut entities = Vec::new();
    let mut folds = Vec::new();
    let mut has_leaf_logic_change = false;
    let mut has_container_signature_change = false;

    for pa in &pair_analyses {
        let oe = &old_entities[pa.oi];
        let ne = &new_entities[pa.ni];

        if pa.change == EntityChangeKind::Modified {
            if ne.kind.is_container() {
                if pa.signature_changed || !pa.added_enum_members.is_empty() {
                    has_container_signature_change = true;
                }
            } else {
                has_leaf_logic_change = true;
            }
        }

        entities.push(build_delta(
            &path,
            ne,
            pa.change,
            Some(oe.lines),
            Some(ne.lines),
            pa.signature_changed,
            pa.added_control_flow_branches,
            pa.event_callback_changes,
            pa.added_enum_members.clone(),
            0,
        ));

        // Emit refactor folds for non-container entities (or whole type if whole type moved/format-only).
        if pa.change.is_pure_refactor() && !ne.kind.is_container() {
            folds.push(make_entity_fold(
                &path,
                oe,
                ne,
                pa.change,
                pa.bij.as_ref(),
                pa.moved_in_diff,
                &file_rename_counts,
            ));
        }
    }

    // Unmatched newly added entities.
    for (ni, ne) in new_entities.iter().enumerate() {
        if new_matched[ni] {
            continue;
        }
        if !ne.kind.is_container()
            || ne.kind == EntityKind::Enum
            || ne.kind == EntityKind::Interface
        {
            has_leaf_logic_change = true;
        }
        let added_branches = ne.control_flow_count;
        let added_enum_members = if ne.kind == EntityKind::Enum {
            ne.enum_members.clone()
        } else {
            Vec::new()
        };
        entities.push(build_delta(
            &path,
            ne,
            EntityChangeKind::Added,
            None,
            Some(ne.lines),
            true,
            added_branches,
            0,
            added_enum_members,
            0,
        ));
    }

    // Unmatched removed entities.
    for (oi, oe) in old_entities.iter().enumerate() {
        if old_matched[oi] {
            continue;
        }
        if !oe.kind.is_container()
            || oe.kind == EntityKind::Enum
            || oe.kind == EntityKind::Interface
        {
            has_leaf_logic_change = true;
        }
        let mut delta = build_delta(
            &path,
            oe,
            EntityChangeKind::Removed,
            Some(oe.lines),
            None,
            true,
            0,
            oe.event_ops.len() as u32,
            Vec::new(),
            0,
        );
        delta.selection_anchor = Some(SourceAnchor::new(
            &path,
            oe.selection_line,
            oe.selection_col,
        ));
        entities.push(delta);
    }

    // Hunk-level check for remaining hunks not covered by entity folds:
    // - pure comment/whitespace/using-only hunks
    // - pure verified-bijection rename hunks inside otherwise modified methods!
    if safe_to_fold {
        for hunk in file.hunks.iter() {
            if hunk.new_lines.is_empty() {
                continue;
            }
            if folds.iter().any(|f| f.new_lines.overlaps(hunk.new_lines)) {
                continue;
            }
            if !verified_file_bijection.is_empty() {
                if let Some((old_id, new_id, count)) =
                    hunk_matches_bijection(&hunk.old_text, &hunk.new_text, &verified_file_bijection)
                {
                    let total = file_rename_counts
                        .get(&(old_id.clone(), new_id.clone()))
                        .copied()
                        .unwrap_or(count)
                        .max(count);
                    folds.push(RefactorFold {
                        path: path.clone(),
                        kind: RefactorKind::Renamed,
                        new_lines: hunk.new_lines,
                        old_lines: Some(hunk.old_lines),
                        summary: format!("{old_id} → {new_id} ×{total}"),
                        hover_tooltip: format!(
                            "Verified identifier rename `{old_id}` → `{new_id}` ({count} occurrence(s) in hunk, {total} in file)"
                        ),
                        summary_text: None,
                        tooltip_text: TextKey::new("review.fold.tip.rename", &[("old", old_id.clone()), ("new", new_id.clone()), ("count", count.to_string()), ("total", total.to_string())]),
                        old_ident: Some(old_id),
                        new_ident: Some(new_id),
                        rename_occurrences: total,
                    });
                    continue;
                }
            }
            if is_comment_or_whitespace_hunk(&hunk.old_text, &hunk.new_text) {
                folds.push(RefactorFold {
                    path: path.clone(),
                    kind: RefactorKind::FormatOnly,
                    new_lines: hunk.new_lines,
                    old_lines: Some(hunk.old_lines),
                    summary: "Format / comments only".to_owned(),
                    hover_tooltip: format!(
                        "Whitespace/comment-only hunk (lines {}–{})",
                        hunk.new_lines.display_start(),
                        hunk.new_lines.display_end()
                    ),
                    summary_text: Some(TextKey::new("review.fold.sum.format", &[])),
                    tooltip_text: TextKey::new(
                        "review.fold.tip.format",
                        &[
                            ("start", hunk.new_lines.display_start().to_string()),
                            ("end", hunk.new_lines.display_end().to_string()),
                        ],
                    ),
                    old_ident: None,
                    new_ident: None,
                    rename_occurrences: 0,
                });
            }
        }
    }

    // Deduplicate/remove overlapping folds deterministically.
    folds.sort_by_key(|f| (f.new_lines.start, f.new_lines.end));
    folds = remove_overlapping_folds(folds);

    let mut pure_refactor_hunks = Vec::new();
    let mut logic_change_hunks = Vec::new();
    let mut all_new_hunks_covered = true;

    for hunk in file.hunks.iter() {
        if hunk.new_lines.is_empty() {
            // Deletion-only hunk: check if covered by a moved/renamed/format-only old_lines range
            // or pure comment/whitespace deletion.
            let covered_old = folds
                .iter()
                .any(|f| f.old_lines.is_some_and(|ol| ol.overlaps(hunk.old_lines)))
                || is_comment_or_whitespace_hunk(&hunk.old_text, "");
            if !covered_old {
                all_new_hunks_covered = false;
            }
            continue;
        }
        let covered = folds.iter().any(|f| {
            f.new_lines.start <= hunk.new_lines.start && f.new_lines.end >= hunk.new_lines.end
        });
        if covered {
            pure_refactor_hunks.push(hunk.new_lines);
        } else {
            all_new_hunks_covered = false;
            logic_change_hunks.push(hunk.new_lines);
        }
    }

    let is_pure_refactor = safe_to_fold
        && !has_leaf_logic_change
        && !has_container_signature_change
        && all_new_hunks_covered
        && (!folds.is_empty() || (file.kind == ChangeKind::Renamed && file.hunks.is_empty()));

    assign_topo_order(&mut entities);

    Ok(EntityDiff {
        path,
        language: "csharp".to_owned(),
        is_file_format_only: false,
        is_pure_refactor,
        entities,
        folds,
        pure_refactor_hunks,
        logic_change_hunks,
    })
}

struct PairAnalysis {
    oi: usize,
    ni: usize,
    change: EntityChangeKind,
    signature_changed: bool,
    added_control_flow_branches: u32,
    event_callback_changes: u32,
    added_enum_members: Vec<String>,
    bij: Option<BijectiveRename>,
    moved_in_diff: bool,
}

#[allow(clippy::too_many_arguments)]
fn build_delta(
    path: &str,
    ent: &ExtractedEntity,
    change: EntityChangeKind,
    old_lines: Option<LineSpan>,
    new_lines: Option<LineSpan>,
    signature_changed: bool,
    added_control_flow_branches: u32,
    event_callback_changes: u32,
    added_enum_members: Vec<String>,
    topo_order: usize,
) -> EntityDelta {
    let id = format!("{path}::{}", ent.qualified_name);
    EntityDelta {
        id,
        path: path.to_owned(),
        name: ent.name.clone(),
        qualified_name: ent.qualified_name.clone(),
        container: ent.container.clone(),
        namespace: ent.namespace.clone(),
        kind: ent.kind,
        visibility: ent.visibility,
        signature: ent.signature.clone(),
        change,
        old_lines,
        new_lines,
        selection_anchor: Some(SourceAnchor::new(
            path,
            ent.selection_line,
            ent.selection_col,
        )),
        signature_changed,
        is_virtual_or_override: ent.is_virtual_or_override,
        added_control_flow_branches,
        event_callback_changes,
        added_enum_members,
        base_types: ent.base_types.clone(),
        called_identifiers: ent.called_identifiers.clone(),
        normalized_ast_hash: ent.normalized_ast_hash,
        topo_order,
    }
}

fn make_entity_fold(
    path: &str,
    oe: &ExtractedEntity,
    ne: &ExtractedEntity,
    change: EntityChangeKind,
    bij: Option<&BijectiveRename>,
    moved_in_diff: bool,
    file_rename_counts: &BTreeMap<(String, String), u32>,
) -> RefactorFold {
    let old_disp = oe.lines.display_start();
    let new_disp = ne.lines.display_start();
    let display_symbol = match ne.kind {
        EntityKind::Method | EntityKind::Constructor => format!("{}()", ne.name),
        _ => ne.name.clone(),
    };
    match change {
        EntityChangeKind::Moved => {
            if let Some(b) = bij {
                if let Some(((old_id, new_id), &local_count)) = b.renames.iter().next() {
                    let total = file_rename_counts
                        .get(&(old_id.clone(), new_id.clone()))
                        .copied()
                        .unwrap_or(local_count);
                    return RefactorFold {
                        path: path.to_owned(),
                        kind: RefactorKind::Moved,
                        new_lines: ne.lines,
                        old_lines: Some(oe.lines),
                        summary: format!("{display_symbol} {old_disp}→{new_disp}"),
                        hover_tooltip: format!(
                            "Moved `{display_symbol}` from line {old_disp} to {new_disp} with verified rename `{old_id}` → `{new_id}` (×{total})"
                        ),
                        summary_text: None,
                        tooltip_text: TextKey::new("review.fold.tip.moveRename", &[("symbol", display_symbol.to_string()), ("oldLine", old_disp.to_string()), ("newLine", new_disp.to_string()), ("old", old_id.clone()), ("new", new_id.clone()), ("total", total.to_string())]),
                        old_ident: Some(old_id.clone()),
                        new_ident: Some(new_id.clone()),
                        rename_occurrences: total,
                    };
                }
            }
            RefactorFold {
                path: path.to_owned(),
                kind: RefactorKind::Moved,
                new_lines: ne.lines,
                old_lines: Some(oe.lines),
                summary: format!("{display_symbol} {old_disp}→{new_disp}"),
                hover_tooltip: format!(
                    "Pure move of `{display_symbol}` from lines {}–{} to {}–{} (identical normalized AST)",
                    oe.lines.display_start(),
                    oe.lines.display_end(),
                    ne.lines.display_start(),
                    ne.lines.display_end()
                ),
                summary_text: None,
                tooltip_text: TextKey::new("review.fold.tip.move", &[("symbol", display_symbol.to_string()), ("oldStart", oe.lines.display_start().to_string()), ("oldEnd", oe.lines.display_end().to_string()), ("start", ne.lines.display_start().to_string()), ("end", ne.lines.display_end().to_string())]),
                old_ident: None,
                new_ident: None,
                rename_occurrences: 0,
            }
        }
        EntityChangeKind::Renamed => {
            if let Some(b) = bij {
                if let Some(((old_id, new_id), &local_count)) = b.renames.iter().next() {
                    let total = file_rename_counts
                        .get(&(old_id.clone(), new_id.clone()))
                        .copied()
                        .unwrap_or(local_count);
                    let move_note = if moved_in_diff {
                        format!("; moved {old_disp}→{new_disp}")
                    } else {
                        String::new()
                    };
                    return RefactorFold {
                        path: path.to_owned(),
                        kind: RefactorKind::Renamed,
                        new_lines: ne.lines,
                        old_lines: Some(oe.lines),
                        summary: format!("{old_id} → {new_id} ×{total}"),
                        hover_tooltip: format!(
                            "Bijective identifier rename `{old_id}` → `{new_id}` ({local_count} in `{display_symbol}`, {total} total in file{move_note})"
                        ),
                        summary_text: None,
                        tooltip_text: TextKey::new("review.fold.tip.rename", &[("old", old_id.clone()), ("new", new_id.clone()), ("count", local_count.to_string()), ("total", total.to_string())]),
                        old_ident: Some(old_id.clone()),
                        new_ident: Some(new_id.clone()),
                        rename_occurrences: total,
                    };
                }
            }
            RefactorFold {
                path: path.to_owned(),
                kind: RefactorKind::Renamed,
                new_lines: ne.lines,
                old_lines: Some(oe.lines),
                summary: format!("{} → {}", oe.name, ne.name),
                hover_tooltip: format!(
                    "Verified rename `{}` → `{}` with isomorphic AST",
                    oe.name, ne.name
                ),
                summary_text: None,
                tooltip_text: TextKey::new("review.fold.tip.renameAst", &[("old", oe.name.clone()), ("new", ne.name.clone())]),
                old_ident: Some(oe.name.clone()),
                new_ident: Some(ne.name.clone()),
                rename_occurrences: 1,
            }
        }
        _ => RefactorFold {
            path: path.to_owned(),
            kind: RefactorKind::FormatOnly,
            new_lines: ne.lines,
            old_lines: Some(oe.lines),
            summary: format!("{display_symbol} (format only)"),
            hover_tooltip: format!(
                "Format/comment-only edit in `{display_symbol}` (lines {}–{}): identical AST token stream",
                ne.lines.display_start(),
                ne.lines.display_end()
            ),
            summary_text: Some(TextKey::new("review.fold.sum.formatIn", &[("symbol", display_symbol.to_string())])),
            tooltip_text: TextKey::new("review.fold.tip.formatIn", &[("symbol", display_symbol.to_string()), ("start", ne.lines.display_start().to_string()), ("end", ne.lines.display_end().to_string())]),
            old_ident: None,
            new_ident: None,
            rename_occurrences: 0,
        },
    }
}

fn analyze_structured_non_csharp_file(
    file: &ChangedFile,
    language: &str,
    old_text: &str,
    new_text: &str,
    cancel: &Cancellation,
) -> Result<EntityDiff> {
    let path = file.path.as_str().to_owned();
    let old_syms = if old_text.is_empty() {
        Vec::new()
    } else {
        rove_syntax::symbols::extract(language, old_text, cancel).unwrap_or_default()
    };
    let new_syms = if new_text.is_empty() {
        Vec::new()
    } else {
        rove_syntax::symbols::extract(language, new_text, cancel).unwrap_or_default()
    };

    let is_format_only = file.kind == ChangeKind::Modified
        && !file.hunks.is_empty()
        && generic_tokens_equal(old_text, new_text);

    let mut old_flat = Vec::new();
    flatten_syntax_symbols(&old_syms, None, old_text, &mut old_flat);
    let mut new_flat = Vec::new();
    flatten_syntax_symbols(&new_syms, None, new_text, &mut new_flat);

    let mut old_by_qname: HashMap<&str, usize> = HashMap::new();
    for (i, e) in old_flat.iter().enumerate() {
        old_by_qname.insert(e.qualified_name.as_str(), i);
    }

    let mut entities = Vec::new();
    let mut folds = Vec::new();
    let mut matched_old = vec![false; old_flat.len()];

    for (idx, ne) in new_flat.iter().enumerate() {
        let (change, old_lines) = if let Some(&oi) = old_by_qname.get(ne.qualified_name.as_str()) {
            matched_old[oi] = true;
            let oe = &old_flat[oi];
            if !overlaps_any_new_hunk(ne.lines, &file.hunks) {
                (EntityChangeKind::Unchanged, Some(oe.lines))
            } else if oe.normalized_ast_hash == ne.normalized_ast_hash {
                if is_displaced_move(oe.lines, ne.lines, &file.hunks, oi, idx, false) {
                    (EntityChangeKind::Moved, Some(oe.lines))
                } else {
                    (EntityChangeKind::FormatOnly, Some(oe.lines))
                }
            } else {
                (EntityChangeKind::Modified, Some(oe.lines))
            }
        } else {
            (EntityChangeKind::Added, None)
        };

        if change == EntityChangeKind::Moved {
            let old_disp = old_lines.map_or(1, LineSpan::display_start);
            let new_disp = ne.lines.display_start();
            folds.push(RefactorFold {
                path: path.clone(),
                kind: RefactorKind::Moved,
                new_lines: ne.lines,
                old_lines,
                summary: format!("{} {old_disp}→{new_disp}", ne.name),
                hover_tooltip: format!("Moved `{}` from line {old_disp} to {new_disp}", ne.name),
                summary_text: None,
                tooltip_text: TextKey::new(
                    "review.fold.tip.moveLine",
                    &[
                        ("symbol", ne.name.clone()),
                        ("oldLine", old_disp.to_string()),
                        ("newLine", new_disp.to_string()),
                    ],
                ),
                old_ident: None,
                new_ident: None,
                rename_occurrences: 0,
            });
        }

        entities.push(build_delta(
            &path,
            ne,
            change,
            old_lines,
            Some(ne.lines),
            false,
            0,
            0,
            Vec::new(),
            idx,
        ));
    }

    for (oi, oe) in old_flat.iter().enumerate() {
        if !matched_old[oi] {
            entities.push(build_delta(
                &path,
                oe,
                EntityChangeKind::Removed,
                Some(oe.lines),
                None,
                false,
                0,
                0,
                Vec::new(),
                entities.len(),
            ));
        }
    }

    let mut pure_refactor_hunks = Vec::new();
    let mut logic_change_hunks = Vec::new();
    if is_format_only {
        folds.clear();
        for hunk in file.hunks.iter() {
            if !hunk.new_lines.is_empty() {
                pure_refactor_hunks.push(hunk.new_lines);
                folds.push(RefactorFold {
                    path: path.clone(),
                    kind: RefactorKind::FormatOnly,
                    new_lines: hunk.new_lines,
                    old_lines: Some(hunk.old_lines),
                    summary: "Format / comments only".to_owned(),
                    hover_tooltip: format!(
                        "Format-only change (lines {}–{})",
                        hunk.new_lines.display_start(),
                        hunk.new_lines.display_end()
                    ),
                    summary_text: Some(TextKey::new("review.fold.sum.format", &[])),
                    tooltip_text: TextKey::new(
                        "review.fold.tip.format",
                        &[
                            ("start", hunk.new_lines.display_start().to_string()),
                            ("end", hunk.new_lines.display_end().to_string()),
                        ],
                    ),
                    old_ident: None,
                    new_ident: None,
                    rename_occurrences: 0,
                });
            }
        }
    } else {
        for hunk in file.hunks.iter() {
            if hunk.new_lines.is_empty() {
                continue;
            }
            if folds.iter().any(|f| {
                f.new_lines.start <= hunk.new_lines.start && f.new_lines.end >= hunk.new_lines.end
            }) {
                pure_refactor_hunks.push(hunk.new_lines);
            } else {
                logic_change_hunks.push(hunk.new_lines);
            }
        }
    }

    Ok(EntityDiff {
        path,
        language: language.to_owned(),
        is_file_format_only: is_format_only,
        is_pure_refactor: is_format_only
            || (logic_change_hunks.is_empty() && !folds.is_empty())
            || (file.kind == ChangeKind::Renamed && file.hunks.is_empty()),
        entities,
        folds,
        pure_refactor_hunks,
        logic_change_hunks,
    })
}

fn flatten_syntax_symbols(
    symbols: &[rove_syntax::Symbol],
    container: Option<&str>,
    source: &str,
    out: &mut Vec<ExtractedEntity>,
) {
    let line_starts = compute_line_starts(source);
    for sym in symbols {
        let start_line = sym.range.start().line.0 as u32;
        let end_line = (sym.range.end().line.0 as u32).saturating_add(1);
        let lines = LineSpan::new(start_line, end_line);
        let slice = slice_lines(source, &line_starts, lines);
        let hash = fnv1a_tokens(slice);
        let qname = match container {
            Some(c) => format!("{c}.{}", sym.name),
            None => sym.name.to_string(),
        };
        let kind = map_syntax_kind(&sym.kind);
        out.push(ExtractedEntity {
            name: sym.name.to_string(),
            qualified_name: qname.clone(),
            container: container.map(str::to_owned),
            namespace: None,
            kind,
            visibility: Visibility::Unknown,
            signature: sym.name.to_string(),
            lines,
            selection_line: sym.selection.start().line.0 as u32,
            selection_col: sym.selection.start().column.0 as u32,
            byte_range: (0, 0),
            is_virtual_or_override: false,
            base_types: Vec::new(),
            enum_members: Vec::new(),
            called_identifiers: Vec::new(),
            normalized_ast_hash: hash,
            structure_hash: hash,
            control_flow_count: 0,
            event_ops: Vec::new(),
        });
        flatten_syntax_symbols(&sym.children, Some(&qname), source, out);
    }
}

fn map_syntax_kind(kind: &SymbolKind) -> EntityKind {
    match kind {
        SymbolKind::Namespace => EntityKind::Namespace,
        SymbolKind::Class => EntityKind::Class,
        SymbolKind::Struct => EntityKind::Struct,
        SymbolKind::Interface => EntityKind::Interface,
        SymbolKind::Enum => EntityKind::Enum,
        SymbolKind::Method | SymbolKind::Function => EntityKind::Method,
        SymbolKind::Constructor => EntityKind::Constructor,
        SymbolKind::Property => EntityKind::Property,
        SymbolKind::Field | SymbolKind::Constant | SymbolKind::Variable => EntityKind::Field,
        SymbolKind::Event => EntityKind::Event,
        SymbolKind::Module | SymbolKind::Object | SymbolKind::Array => EntityKind::Section,
        SymbolKind::Key => EntityKind::Key,
        SymbolKind::Other(name) if name.as_ref() == "enumMember" => EntityKind::EnumMember,
        _ => EntityKind::Other,
    }
}

// ------------------------------------------------------------------ C# Tree-sitter extraction

pub(crate) fn parse_csharp(source: &str, cancel: &Cancellation) -> Result<Tree> {
    cancel.check()?;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
        .map_err(|_| Error::Unsupported)?;
    let bytes = source.as_bytes();
    let mut stop = |_: &_| cancel.check().is_err();
    let opts = ParseOptions::new().progress_callback(&mut stop);
    let tree = parser.parse_with_options(
        &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
        None,
        Some(opts),
    );
    cancel.check()?;
    tree.ok_or(Error::NotReady)
}

fn extract_csharp_entities(root: Node<'_>, source: &str) -> Vec<ExtractedEntity> {
    let mut out = Vec::new();
    let mut seen_qnames: HashMap<String, u32> = HashMap::new();
    walk_csharp_container(root, source, None, None, &mut seen_qnames, &mut out);
    out
}

fn walk_csharp_container(
    container: Node<'_>,
    source: &str,
    enclosing_ns: Option<&str>,
    enclosing_type: Option<&str>,
    seen_qnames: &mut HashMap<String, u32>,
    out: &mut Vec<ExtractedEntity>,
) {
    let mut cursor = container.walk();
    let children: Vec<Node<'_>> = container.named_children(&mut cursor).collect();
    let mut active_ns = enclosing_ns.map(str::to_owned);

    for node in children {
        match node.kind() {
            "file_scoped_namespace_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    active_ns = Some(compact_text(node_text(name_node, source)));
                }
            }
            "namespace_declaration" => {
                let ns_name = node
                    .child_by_field_name("name")
                    .map(|n| compact_text(node_text(n, source)));
                let next_ns = match (&active_ns, ns_name) {
                    (Some(a), Some(b)) => Some(format!("{a}.{b}")),
                    (None, Some(b)) => Some(b),
                    (Some(a), None) => Some(a.clone()),
                    (None, None) => None,
                };
                if let Some(body) = node.child_by_field_name("body") {
                    walk_csharp_container(
                        body,
                        source,
                        next_ns.as_deref(),
                        enclosing_type,
                        seen_qnames,
                        out,
                    );
                }
            }
            "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                let kind = match node.kind() {
                    "class_declaration" => EntityKind::Class,
                    "struct_declaration" => EntityKind::Struct,
                    "interface_declaration" => EntityKind::Interface,
                    "enum_declaration" => EntityKind::Enum,
                    "record_declaration" => {
                        if has_unnamed_token(node, "struct") {
                            EntityKind::Struct
                        } else {
                            EntityKind::Class
                        }
                    }
                    _ => EntityKind::Class,
                };
                let name_node = node.child_by_field_name("name");
                let name = name_node
                    .map(|n| node_text(n, source).to_owned())
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let qname = make_unique_qname(enclosing_type, &name, seen_qnames);
                let (sel_line, sel_col) = selection_pos(name_node.unwrap_or(node));
                let visibility = parse_visibility(node, source);
                let base_types = extract_base_types(node, source);
                let enum_members = if kind == EntityKind::Enum {
                    extract_enum_members(node, source)
                } else {
                    Vec::new()
                };
                let signature = extract_declaration_signature(node, source);
                let (norm_hash, struct_hash) = compute_ast_hashes(node, source);
                let lines = node_line_span(node);

                out.push(ExtractedEntity {
                    name: name.clone(),
                    qualified_name: qname.clone(),
                    container: enclosing_type.map(str::to_owned),
                    namespace: active_ns.clone(),
                    kind,
                    visibility,
                    signature,
                    lines,
                    selection_line: sel_line,
                    selection_col: sel_col,
                    byte_range: (node.start_byte(), node.end_byte()),
                    is_virtual_or_override: has_modifier_any(
                        node,
                        source,
                        &["abstract", "virtual", "sealed"],
                    ),
                    base_types,
                    enum_members,
                    called_identifiers: Vec::new(),
                    normalized_ast_hash: norm_hash,
                    structure_hash: struct_hash,
                    control_flow_count: 0,
                    event_ops: Vec::new(),
                });

                if let Some(body) = node.child_by_field_name("body") {
                    if body.kind() == "declaration_list" {
                        walk_csharp_container(
                            body,
                            source,
                            active_ns.as_deref(),
                            Some(&name),
                            seen_qnames,
                            out,
                        );
                    }
                }
            }
            "method_declaration"
            | "constructor_declaration"
            | "property_declaration"
            | "event_declaration" => {
                let kind = match node.kind() {
                    "method_declaration" => EntityKind::Method,
                    "constructor_declaration" => EntityKind::Constructor,
                    "property_declaration" => EntityKind::Property,
                    "event_declaration" => EntityKind::Event,
                    _ => EntityKind::Method,
                };
                let name_node = node.child_by_field_name("name");
                let name = name_node
                    .map(|n| node_text(n, source).to_owned())
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let raw_qname = if matches!(kind, EntityKind::Method | EntityKind::Constructor) {
                    let params = node
                        .child_by_field_name("parameters")
                        .map(|p| compact_param_types(p, source))
                        .unwrap_or_else(|| "()".to_owned());
                    format!("{name}{params}")
                } else {
                    name.clone()
                };
                let qname = make_unique_qname(enclosing_type, &raw_qname, seen_qnames);
                let (sel_line, sel_col) = selection_pos(name_node.unwrap_or(node));
                let visibility = parse_visibility(node, source);
                let is_virtual_or_override =
                    has_modifier_any(node, source, &["virtual", "override", "abstract"]);
                let signature = extract_declaration_signature(node, source);
                let (norm_hash, struct_hash) = compute_ast_hashes(node, source);
                let called_identifiers = extract_called_identifiers(node, source);
                let control_flow_count = count_control_flow_branches(node, source);
                let event_ops = collect_event_call_ops(node, source);

                out.push(ExtractedEntity {
                    name,
                    qualified_name: qname,
                    container: enclosing_type.map(str::to_owned),
                    namespace: active_ns.clone(),
                    kind,
                    visibility,
                    signature,
                    lines: node_line_span(node),
                    selection_line: sel_line,
                    selection_col: sel_col,
                    byte_range: (node.start_byte(), node.end_byte()),
                    is_virtual_or_override,
                    base_types: Vec::new(),
                    enum_members: Vec::new(),
                    called_identifiers,
                    normalized_ast_hash: norm_hash,
                    structure_hash: struct_hash,
                    control_flow_count,
                    event_ops,
                });
            }
            "field_declaration" | "event_field_declaration" => {
                let kind = if node.kind() == "event_field_declaration" {
                    EntityKind::Event
                } else {
                    EntityKind::Field
                };
                let visibility = parse_visibility(node, source);
                let (norm_hash, struct_hash) = compute_ast_hashes(node, source);
                let signature = compact_text(node_text(node, source));
                let lines = node_line_span(node);
                if let Some(vdecl) = find_named_child(node, "variable_declaration") {
                    let mut vcur = vdecl.walk();
                    let declarators: Vec<Node<'_>> = vdecl
                        .named_children(&mut vcur)
                        .filter(|c| c.kind() == "variable_declarator")
                        .collect();
                    let single = declarators.len() == 1;
                    for decl in declarators {
                        let name_node = decl
                            .child_by_field_name("name")
                            .or_else(|| decl.named_child(0));
                        let name = name_node
                            .map(|n| node_text(n, source).to_owned())
                            .unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let qname = make_unique_qname(enclosing_type, &name, seen_qnames);
                        let (sel_line, sel_col) = selection_pos(name_node.unwrap_or(decl));
                        let (nh, sh, br, span) = if single {
                            (
                                norm_hash,
                                struct_hash,
                                (node.start_byte(), node.end_byte()),
                                lines,
                            )
                        } else {
                            let (dnh, dsh) = compute_ast_hashes(decl, source);
                            (
                                dnh,
                                dsh,
                                (decl.start_byte(), decl.end_byte()),
                                node_line_span(decl),
                            )
                        };
                        out.push(ExtractedEntity {
                            name,
                            qualified_name: qname,
                            container: enclosing_type.map(str::to_owned),
                            namespace: active_ns.clone(),
                            kind,
                            visibility,
                            signature: signature.clone(),
                            lines: span,
                            selection_line: sel_line,
                            selection_col: sel_col,
                            byte_range: br,
                            is_virtual_or_override: false,
                            base_types: Vec::new(),
                            enum_members: Vec::new(),
                            called_identifiers: Vec::new(),
                            normalized_ast_hash: nh,
                            structure_hash: sh,
                            control_flow_count: 0,
                            event_ops: Vec::new(),
                        });
                    }
                }
            }
            k if k.starts_with("preproc_") || k == "declaration_list" => {
                walk_csharp_container(
                    node,
                    source,
                    active_ns.as_deref(),
                    enclosing_type,
                    seen_qnames,
                    out,
                );
            }
            _ => {}
        }
    }
}

fn make_unique_qname(
    enclosing_type: Option<&str>,
    base: &str,
    seen: &mut HashMap<String, u32>,
) -> String {
    let key = match enclosing_type {
        Some(t) => format!("{t}.{base}"),
        None => base.to_owned(),
    };
    let count = seen.entry(key.clone()).or_default();
    let res = if *count == 0 {
        key
    } else {
        format!("{key}#{count}")
    };
    *count += 1;
    res
}

fn parse_visibility(node: Node<'_>, source: &str) -> Visibility {
    let mut cursor = node.walk();
    let mut saw_public = false;
    let mut saw_protected = false;
    let mut saw_internal = false;
    for child in node.named_children(&mut cursor) {
        if child.kind() == "modifier" {
            match node_text(child, source) {
                "public" => saw_public = true,
                "protected" => saw_protected = true,
                "internal" => saw_internal = true,
                _ => {}
            }
        }
    }
    if saw_public {
        Visibility::Public
    } else if saw_protected {
        Visibility::Protected
    } else if saw_internal {
        Visibility::Internal
    } else {
        Visibility::Private
    }
}

fn has_modifier_any(node: Node<'_>, source: &str, targets: &[&str]) -> bool {
    let mut cursor = node.walk();
    let found = node
        .named_children(&mut cursor)
        .any(|c| c.kind() == "modifier" && targets.contains(&node_text(c, source)));
    found
}

fn extract_base_types(node: Node<'_>, source: &str) -> Vec<String> {
    let Some(base_list) = find_named_child(node, "base_list") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = base_list.walk();
    for child in base_list.named_children(&mut cursor) {
        let raw = compact_text(node_text(child, source));
        let clean = raw
            .split('<')
            .next()
            .unwrap_or(&raw)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(&raw)
            .to_owned();
        if !clean.is_empty() && !out.contains(&clean) {
            out.push(clean);
        }
    }
    out
}

fn extract_enum_members(node: Node<'_>, source: &str) -> Vec<String> {
    let Some(list) = node
        .child_by_field_name("body")
        .or_else(|| find_named_child(node, "enum_member_declaration_list"))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        if child.kind() == "enum_member_declaration" {
            if let Some(name) = child.child_by_field_name("name") {
                let text = node_text(name, source).trim();
                if !text.is_empty() {
                    out.push(text.to_owned());
                }
            }
        }
    }
    out
}

fn extract_declaration_signature(node: Node<'_>, source: &str) -> String {
    let body_start = node
        .child_by_field_name("body")
        .map(|b| b.start_byte())
        .or_else(|| find_named_child(node, "arrow_expression_clause").map(|b| b.start_byte()))
        .or_else(|| find_named_child(node, "accessor_list").map(|b| b.start_byte()))
        .unwrap_or_else(|| node.end_byte());
    let slice = source
        .get(node.start_byte()..body_start.min(source.len()))
        .unwrap_or_default();
    compact_text(slice)
}

fn compact_param_types(params: Node<'_>, source: &str) -> String {
    let mut out = String::from("(");
    let mut first = true;
    let mut cursor = params.walk();
    for child in params.named_children(&mut cursor) {
        if child.kind() != "parameter" {
            continue;
        }
        if !first {
            out.push_str(", ");
        }
        first = false;
        if let Some(ty) = child.child_by_field_name("type") {
            out.push_str(&compact_text(node_text(ty, source)));
        } else if let Some(name) = child.child_by_field_name("name") {
            out.push_str(node_text(name, source));
        }
    }
    out.push(')');
    out
}

fn extract_called_identifiers(node: Node<'_>, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![node];
    while let Some(cur) = stack.pop() {
        if cur.kind() == "invocation_expression" {
            if let Some(func) = cur.child_by_field_name("function") {
                let ident = match func.kind() {
                    "member_access_expression" => func
                        .child_by_field_name("name")
                        .map(|n| node_text(n, source)),
                    "generic_name" => func.named_child(0).map(|n| node_text(n, source)),
                    "identifier" => Some(node_text(func, source)),
                    _ => None,
                };
                if let Some(name) = ident {
                    if !name.is_empty() && seen.insert(name.to_owned()) {
                        out.push(name.to_owned());
                    }
                }
            }
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    out
}

fn count_control_flow_branches(node: Node<'_>, _source: &str) -> u32 {
    fn walk(n: Node<'_>, branch_depth: u32, count: &mut u32) {
        let is_branch = matches!(
            n.kind(),
            "if_statement"
                | "switch_statement"
                | "switch_expression"
                | "catch_clause"
                | "conditional_expression"
        );
        if is_branch {
            *count = count.saturating_add(1);
        } else if n.kind() == "return_statement" && branch_depth > 0 {
            // Early return inside a conditional/switch/catch branch.
            *count = count.saturating_add(1);
        }
        let next_depth = if is_branch {
            branch_depth + 1
        } else {
            branch_depth
        };
        let mut cursor = n.walk();
        for child in n.named_children(&mut cursor) {
            walk(child, next_depth, count);
        }
    }
    let mut count = 0;
    walk(node, 0, &mut count);
    count
}

fn collect_event_call_ops(node: Node<'_>, source: &str) -> Vec<EventCallOp> {
    fn walk(n: Node<'_>, guard_depth: u32, source: &str, out: &mut Vec<EventCallOp>) {
        let is_guard = matches!(
            n.kind(),
            "if_statement" | "switch_statement" | "conditional_expression"
        );
        match n.kind() {
            "assignment_expression" => {
                let text = node_text(n, source);
                if text.contains("+=") || text.contains("-=") {
                    if let Some(left) = n.child_by_field_name("left") {
                        let left_text = compact_text(node_text(left, source));
                        let op = if text.contains("+=") { "+=" } else { "-=" };
                        // Heuristic: event subscription (`On*`, `*Event`, `*Changed`, `*Callback`, `+=`)
                        let lower = left_text.to_ascii_lowercase();
                        if lower.contains("on")
                            || lower.contains("event")
                            || lower.contains("callback")
                            || lower.contains("handler")
                            || lower.contains("listener")
                            || lower.contains("action")
                        {
                            out.push(EventCallOp {
                                key: format!("event:{op}:{left_text}"),
                                guarded_depth: guard_depth,
                            });
                        }
                    }
                }
            }
            "invocation_expression" => {
                if let Some(func) = n.child_by_field_name("function") {
                    let ftext = compact_text(node_text(func, source));
                    let leaf = ftext.rsplit('.').next().unwrap_or(&ftext);
                    let looks_like_event = leaf == "Invoke"
                        || leaf.starts_with("On")
                        || leaf.starts_with("Dispatch")
                        || leaf.starts_with("Emit")
                        || leaf.starts_with("Notify")
                        || leaf.starts_with("Broadcast")
                        || leaf.starts_with("Subscribe")
                        || leaf.starts_with("Unsubscribe")
                        || leaf.starts_with("AddListener")
                        || leaf.starts_with("RemoveListener")
                        || ftext.starts_with("base.");
                    if looks_like_event {
                        out.push(EventCallOp {
                            key: format!("call:{ftext}"),
                            guarded_depth: guard_depth,
                        });
                    }
                }
            }
            _ => {}
        }
        let next_depth = if is_guard {
            guard_depth + 1
        } else {
            guard_depth
        };
        let mut cursor = n.walk();
        for child in n.named_children(&mut cursor) {
            walk(child, next_depth, source, out);
        }
    }
    let mut out = Vec::new();
    walk(node, 0, source, &mut out);
    out
}

fn count_event_callback_changes(old_ops: &[EventCallOp], new_ops: &[EventCallOp]) -> u32 {
    let mut changes = 0u32;
    for old_op in old_ops {
        let matching_new: Vec<&EventCallOp> =
            new_ops.iter().filter(|n| n.key == old_op.key).collect();
        if matching_new.is_empty() {
            // Event/callback/base call was removed.
            changes = changes.saturating_add(1);
        } else if matching_new
            .iter()
            .all(|n| n.guarded_depth > old_op.guarded_depth)
        {
            // Previously unconditional (or less-guarded) event/callback call is now guarded.
            changes = changes.saturating_add(1);
        }
    }
    changes
}

// ------------------------------------------------------------------ AST Hashing & Bijection

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

fn fnv_write(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn compute_ast_hashes(node: Node<'_>, source: &str) -> (u64, u64) {
    fn walk(n: Node<'_>, source: &str, norm: &mut u64, struc: &mut u64) {
        if n.kind() == "comment" {
            return;
        }
        fnv_write(norm, n.kind().as_bytes());
        fnv_write(norm, b":");
        fnv_write(struc, n.kind().as_bytes());
        fnv_write(struc, b":");

        if n.child_count() == 0 {
            let text = node_text(n, source).trim();
            fnv_write(norm, text.as_bytes());
            fnv_write(norm, b";");
            if n.kind() == "identifier" {
                fnv_write(struc, b"$ID;");
            } else {
                fnv_write(struc, text.as_bytes());
                fnv_write(struc, b";");
            }
            return;
        }

        let mut cursor = n.walk();
        for child in n.children(&mut cursor) {
            walk(child, source, norm, struc);
        }
        fnv_write(norm, b"|");
        fnv_write(struc, b"|");
    }

    let mut norm = FNV_OFFSET;
    let mut struc = FNV_OFFSET;
    walk(node, source, &mut norm, &mut struc);
    (norm, struc)
}

#[derive(Clone, Debug)]
struct BijectiveRename {
    /// Non-identity identifier mappings `(old_ident, new_ident) -> occurrences`.
    renames: BTreeMap<(String, String), u32>,
}

/// Strictly verifies whether `old_node` and `new_node` have isomorphic ASTs differing ONLY
/// by a consistent bijective identifier renaming (`old_ident <-> new_ident`).
fn detect_bijective_rename(
    old_node: Node<'_>,
    new_node: Node<'_>,
    old_src: &str,
    new_src: &str,
) -> Option<BijectiveRename> {
    if old_node.has_error() || new_node.has_error() {
        return None;
    }
    let mut fwd: HashMap<String, String> = HashMap::new();
    let mut rev: HashMap<String, String> = HashMap::new();
    let mut renames: BTreeMap<(String, String), u32> = BTreeMap::new();

    fn check(
        a: Node<'_>,
        b: Node<'_>,
        old_src: &str,
        new_src: &str,
        fwd: &mut HashMap<String, String>,
        rev: &mut HashMap<String, String>,
        renames: &mut BTreeMap<(String, String), u32>,
    ) -> bool {
        if a.kind() != b.kind() {
            return false;
        }
        let a_children = non_comment_children(a);
        let b_children = non_comment_children(b);
        if a_children.len() != b_children.len() {
            return false;
        }
        if a_children.is_empty() {
            let ta = node_text(a, old_src).trim();
            let tb = node_text(b, new_src).trim();
            if a.kind() == "identifier" {
                // Record ALL identifier mappings (including identity) to guarantee a true bijection.
                if let Some(prev) = fwd.get(ta) {
                    if prev != tb {
                        return false;
                    }
                } else {
                    fwd.insert(ta.to_owned(), tb.to_owned());
                }
                if let Some(prev) = rev.get(tb) {
                    if prev != ta {
                        return false;
                    }
                } else {
                    rev.insert(tb.to_owned(), ta.to_owned());
                }
                if ta != tb {
                    *renames.entry((ta.to_owned(), tb.to_owned())).or_default() += 1;
                }
                return true;
            }
            return ta == tb;
        }
        for (ca, cb) in a_children.into_iter().zip(b_children) {
            if !check(ca, cb, old_src, new_src, fwd, rev, renames) {
                return false;
            }
        }
        true
    }

    if !check(
        old_node,
        new_node,
        old_src,
        new_src,
        &mut fwd,
        &mut rev,
        &mut renames,
    ) {
        return None;
    }
    if renames.is_empty() {
        return None;
    }
    Some(BijectiveRename { renames })
}

fn build_file_bijection(counts: &BTreeMap<(String, String), u32>) -> HashMap<String, String> {
    let mut fwd: HashMap<String, String> = HashMap::new();
    let mut rev: HashMap<String, String> = HashMap::new();
    let mut conflicted: BTreeSet<String> = BTreeSet::new();

    for (old_id, new_id) in counts.keys() {
        if let Some(existing) = fwd.get(old_id) {
            if existing != new_id {
                conflicted.insert(old_id.clone());
            }
        }
        if let Some(existing) = rev.get(new_id) {
            if existing != old_id {
                conflicted.insert(existing.clone());
                conflicted.insert(old_id.clone());
            }
        }
        fwd.insert(old_id.clone(), new_id.clone());
        rev.insert(new_id.clone(), old_id.clone());
    }
    fwd.retain(|k, _| !conflicted.contains(k));
    fwd
}

fn hunk_matches_bijection(
    old_text: &str,
    new_text: &str,
    bijection: &HashMap<String, String>,
) -> Option<(String, String, u32)> {
    let old_toks = lex_simple_tokens(old_text);
    let new_toks = lex_simple_tokens(new_text);
    if old_toks.is_empty() || old_toks.len() != new_toks.len() {
        return None;
    }
    let mut matched_pair: Option<(String, String)> = None;
    let mut count = 0u32;
    for (a, b) in old_toks.iter().zip(new_toks.iter()) {
        if a == b {
            // If an identifier in the bijection appears UNCHANGED here, stay conservative and do not fold.
            if bijection.contains_key(a.as_str()) {
                return None;
            }
            continue;
        }
        if bijection.get(a.as_str()).map(String::as_str) == Some(b.as_str()) {
            if matched_pair.is_none() {
                matched_pair = Some((a.clone(), b.clone()));
            }
            count += 1;
        } else {
            return None;
        }
    }
    let (old_id, new_id) = matched_pair?;
    Some((old_id, new_id, count))
}

fn csharp_files_format_equivalent(
    old_root: Node<'_>,
    old_src: &str,
    new_root: Node<'_>,
    new_src: &str,
) -> bool {
    let (old_usings, old_rest) = split_csharp_usings_and_tokens(old_root, old_src);
    let (new_usings, new_rest) = split_csharp_usings_and_tokens(new_root, new_src);
    if old_rest != new_rest {
        return false;
    }
    let mut ou = old_usings;
    let mut nu = new_usings;
    ou.sort();
    nu.sort();
    ou == nu
}

fn split_csharp_usings_and_tokens(
    root: Node<'_>,
    source: &str,
) -> (Vec<Vec<String>>, Vec<(String, String)>) {
    let mut usings = Vec::new();
    let mut rest = Vec::new();
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "comment" {
            continue;
        }
        if child.kind() == "using_directive" {
            let mut toks = Vec::new();
            collect_leaf_tokens(child, source, &mut |_, text| toks.push(text.to_owned()));
            usings.push(toks);
        } else {
            collect_leaf_tokens(child, source, &mut |kind, text| {
                rest.push((kind.to_owned(), text.to_owned()));
            });
        }
    }
    (usings, rest)
}

fn collect_leaf_tokens(node: Node<'_>, source: &str, sink: &mut impl FnMut(&str, &str)) {
    if node.kind() == "comment" {
        return;
    }
    if node.child_count() == 0 {
        let text = node_text(node, source).trim();
        if !text.is_empty() {
            sink(node.kind(), text);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_leaf_tokens(child, source, sink);
    }
}

fn collect_preproc_tokens(root: Node<'_>, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind().starts_with("preproc_") {
            out.push(format!(
                "{}:{}",
                node.kind(),
                compact_text(node_text(node, source))
            ));
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for ch in children.into_iter().rev() {
            stack.push(ch);
        }
    }
    out
}

fn is_comment_or_whitespace_hunk(old_text: &str, new_text: &str) -> bool {
    let old_toks = lex_simple_tokens(old_text);
    let new_toks = lex_simple_tokens(new_text);
    old_toks == new_toks
}

fn generic_tokens_equal(a: &str, b: &str) -> bool {
    lex_simple_tokens(a) == lex_simple_tokens(b)
}

/// Simple comment/whitespace-stripping tokenizer for generic format-only & hunk-level checks.
fn lex_simple_tokens(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment `//`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // String literal
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if let Some(s) = input.get(start..i) {
                out.push(s.to_owned());
            }
            continue;
        }
        // Identifier or number
        if b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80)
            {
                i += 1;
            }
            if let Some(s) = input.get(start..i) {
                out.push(s.to_owned());
            }
            continue;
        }
        // Single punctuation byte
        if let Some(s) = input.get(i..i + 1) {
            out.push(s.to_owned());
        }
        i += 1;
    }
    out
}

fn fnv1a_tokens(input: &str) -> u64 {
    let mut hash = FNV_OFFSET;
    for tok in lex_simple_tokens(input) {
        fnv_write(&mut hash, tok.as_bytes());
        fnv_write(&mut hash, b"\0");
    }
    hash
}

// ------------------------------------------------------------------ Helpers & Topological Ordering

fn assign_topo_order(entities: &mut [EntityDelta]) {
    let n = entities.len();
    if n <= 1 {
        if let Some(e) = entities.first_mut() {
            e.topo_order = 0;
        }
        return;
    }
    let mut name_to_indices: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, e) in entities.iter().enumerate() {
        name_to_indices.entry(e.name.as_str()).or_default().push(i);
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree = vec![0usize; n];
    for (i, e) in entities.iter().enumerate() {
        // Container types precede their members; callers precede intra-file callees.
        for called in &e.called_identifiers {
            if let Some(targets) = name_to_indices.get(called.as_str()) {
                for &t in targets {
                    if t != i && !adj[i].contains(&t) {
                        adj[i].push(t);
                        indegree[t] += 1;
                    }
                }
            }
        }
    }

    let line_key = |i: usize| {
        entities[i]
            .new_lines
            .or(entities[i].old_lines)
            .map_or(u32::MAX, |l| l.start)
    };

    let mut ready: BTreeSet<(u32, usize)> = BTreeSet::new();
    for (i, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            ready.insert((line_key(i), i));
        }
    }

    let mut order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    while let Some((_, u)) = ready.pop_first() {
        if visited[u] {
            continue;
        }
        visited[u] = true;
        order.push(u);
        for &v in &adj[u] {
            indegree[v] = indegree[v].saturating_sub(1);
            if indegree[v] == 0 && !visited[v] {
                ready.insert((line_key(v), v));
            }
        }
    }

    // Any nodes in cycles appended deterministically by source line order.
    let mut remaining: Vec<usize> = (0..n).filter(|&i| !visited[i]).collect();
    remaining.sort_by_key(|&i| (line_key(i), i));
    order.extend(remaining);

    for (rank, idx) in order.into_iter().enumerate() {
        entities[idx].topo_order = rank;
    }
    entities.sort_by_key(|e| e.topo_order);
}

fn sibling_order_map(entities: &[ExtractedEntity]) -> Vec<usize> {
    let mut per_container: HashMap<&Option<String>, usize> = HashMap::new();
    entities
        .iter()
        .map(|e| {
            let slot = per_container.entry(&e.container).or_default();
            let idx = *slot;
            *slot += 1;
            idx
        })
        .collect()
}

fn is_displaced_move(
    old_lines: LineSpan,
    new_lines: LineSpan,
    hunks: &[DiffHunk],
    old_sibling_idx: usize,
    new_sibling_idx: usize,
    container_changed: bool,
) -> bool {
    if container_changed {
        return true;
    }
    let old_hunk_idx = hunks.iter().position(|h| h.old_lines.overlaps(old_lines));
    let new_hunk_idx = hunks.iter().position(|h| h.new_lines.overlaps(new_lines));
    // Distinct hunks (deleted in one place, inserted in another) or sibling reordering.
    match (old_hunk_idx, new_hunk_idx) {
        (Some(oi), Some(ni)) if oi != ni => true,
        _ => old_sibling_idx != new_sibling_idx && old_lines.start != new_lines.start,
    }
}

fn overlaps_any_new_hunk(span: LineSpan, hunks: &[DiffHunk]) -> bool {
    hunks.iter().any(|h| h.new_lines.overlaps(span))
}

fn overlaps_any_old_hunk(span: LineSpan, hunks: &[DiffHunk]) -> bool {
    hunks.iter().any(|h| h.old_lines.overlaps(span))
}

fn remove_overlapping_folds(sorted: Vec<RefactorFold>) -> Vec<RefactorFold> {
    let mut out: Vec<RefactorFold> = Vec::with_capacity(sorted.len());
    for fold in sorted {
        if let Some(prev) = out.last() {
            if prev.new_lines.overlaps(fold.new_lines) {
                continue;
            }
        }
        out.push(fold);
    }
    out
}

fn node_for_range<'a>(root: Node<'a>, range: (usize, usize)) -> Option<Node<'a>> {
    let (start, end) = range;
    if start >= end {
        return None;
    }
    let mut cur = root.descendant_for_byte_range(start, end)?;
    while cur.start_byte() != start || cur.end_byte() != end {
        cur = cur.parent()?;
    }
    Some(cur)
}

fn non_comment_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect()
}

fn find_named_child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).find(|c| c.kind() == kind);
    found
}

fn has_unnamed_token(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node
        .children(&mut cursor)
        .any(|c| !c.is_named() && c.kind() == kind);
    found
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or_default()
}

fn node_line_span(node: Node<'_>) -> LineSpan {
    let start = node.start_position().row as u32;
    let end = (node.end_position().row as u32).saturating_add(1);
    LineSpan::new(start, end)
}

fn selection_pos(node: Node<'_>) -> (u32, u32) {
    let pos = node.start_position();
    (pos.row as u32, pos.column as u32)
}

fn compact_text(input: &str) -> String {
    let mut out = String::new();
    for word in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn normalize_signature(sig: &str) -> String {
    lex_simple_tokens(sig).join(" ")
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            starts.push(i + 1);
        } else if bytes[i] == b'\n' {
            starts.push(i + 1);
        }
        i += 1;
    }
    starts
}

fn slice_lines<'a>(text: &'a str, starts: &[usize], span: LineSpan) -> &'a str {
    let s = starts
        .get(span.start as usize)
        .copied()
        .unwrap_or(text.len());
    let e = starts.get(span.end as usize).copied().unwrap_or(text.len());
    text.get(s.min(text.len())..e.min(text.len()))
        .unwrap_or_default()
}
