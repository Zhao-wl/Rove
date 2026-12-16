//! F1 — Spatial Canvas Graph (`rove-review::canvas`).
//!
//! Builds a 2D spatial graph of real code/diff cards for Review Canvas:
//! - Selects Top-K high-heat changed entities (default `max_expanded_cards = 12`, optionally
//!   curated by validated AI selection) to prevent spaghetti diagrams.
//! - Extracts deterministic typed edges (`Inherits`, `Calls`, `References`) from AST & `BlastRadiusIndex`.
//! - Computes non-overlapping Layered DAG `(x, y)` coordinates with crossing reduction.
//! - Clusters overflow entities into compact module/namespace pills.
//! - Supports 1–2 hop focus slicing (`focus_slice`) and on-demand untouched repo detour cards
//!   (`pull_detour_card`).

use crate::ai_bridge::CanvasSelectionSuggestion;
use crate::blast_radius::{BlastRadiusIndex, BlastRelation};
use crate::entity_diff::{parse_csharp, EntityChangeKind, EntityDelta, EntityDiff, EntityKind};
use crate::heatmap::{HeatIndex, HeatLevel};
use crate::layers::{contains_whole_word, file_layer_map, LayerId, VirtualLayer};
use crate::model::{CanvasPayload, ChangedFile, LineSpan, PrecisionTag, SourceAnchor};
use rove_base::{Cancellation, Error, Line, Position, Resource, Result, Utf8Column, Version};
use rove_lang_cs::query::{CsQueries, NavigationKind, QueryPoint};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::Path;

pub const DEFAULT_MAX_EXPANDED_CARDS: usize = 12;
const MAX_EXCERPT_LINES: usize = 16;
const CARD_WIDTH: f32 = 320.0;
const CARD_BASE_HEIGHT: f32 = 76.0;
const CARD_LINE_HEIGHT: f32 = 16.0;
const LAYER_X_GAP: f32 = 72.0;
const LAYER_Y_GAP: f32 = 64.0;
const CLUSTER_WIDTH: f32 = 210.0;
const CLUSTER_GAP: f32 = 24.0;

/// Directed static relationship between two Spatial Canvas cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CanvasEdgeKind {
    Inherits,
    Calls,
    References,
}

impl CanvasEdgeKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Inherits => "inherits",
            Self::Calls => "calls",
            Self::References => "references",
        }
    }
}

/// Diff line marker inside a compact Spatial Canvas code card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CardLineKind {
    Context,
    Added,
    Removed,
}

/// A single line of real source/diff code displayed inside a `CanvasCard`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasCodeLine {
    /// Zero-based logical line number in the target (or old for removed lines) file.
    pub line: u32,
    pub kind: CardLineKind,
    pub text: String,
}

/// A real code/diff card positioned on the 2D Spatial Canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasCard {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub kind: EntityKind,
    pub signature: String,
    pub anchor: SourceAnchor,
    pub lines: LineSpan,
    pub heat_score: u8,
    pub heat_level: HeatLevel,
    pub is_detour: bool,
    pub layer: LayerId,
    pub module_group: String,
    pub excerpt: Vec<CanvasCodeLine>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// A typed directed edge connecting two cards on the Spatial Canvas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: CanvasEdgeKind,
    pub label: String,
}

/// Collapsed module/namespace cluster pill representing overflow or out-of-focus entities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasCluster {
    pub id: String,
    pub title: String,
    pub module_group: String,
    pub entity_ids: Vec<String>,
    pub file_paths: Vec<String>,
    pub entity_count: usize,
    pub peak_heat: u8,
    pub x: f32,
    pub y: f32,
}

/// Complete 2D Spatial Canvas graph with Layered DAG coordinates and overflow clusters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpatialGraph {
    pub cards: Vec<CanvasCard>,
    pub edges: Vec<CanvasEdge>,
    pub clusters: Vec<CanvasCluster>,
    pub total_changed_entities: usize,
    pub expanded_cap: usize,
}

/// Result of pulling an untouched repository symbol/file onto the canvas as a detour card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetourCardResult {
    pub card: CanvasCard,
    pub edge: Option<CanvasEdge>,
    pub precision: PrecisionTag,
}

impl SpatialGraph {
    /// Returns a focused subgraph retaining only `center_card_id` and its 1–2 hop neighbors,
    /// collapsing all other cards into module cluster pills with fresh Layered DAG coordinates.
    pub fn focus_slice(&self, center_card_id: &str, max_hops: usize) -> Self {
        let hops = max_hops.clamp(1, 2);
        if !self.cards.iter().any(|c| c.id == center_card_id) {
            return self.clone();
        }

        let mut undirected: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.edges {
            undirected
                .entry(edge.from.as_str())
                .or_default()
                .push(edge.to.as_str());
            undirected
                .entry(edge.to.as_str())
                .or_default()
                .push(edge.from.as_str());
        }

        let mut keep: BTreeSet<&str> = BTreeSet::new();
        let mut queue = VecDeque::new();
        keep.insert(center_card_id);
        queue.push_back((center_card_id, 0usize));

        while let Some((cur, dist)) = queue.pop_front() {
            if dist >= hops {
                continue;
            }
            if let Some(neighbors) = undirected.get(cur) {
                for &next in neighbors {
                    if keep.insert(next) {
                        queue.push_back((next, dist + 1));
                    }
                }
            }
        }

        let mut cards = Vec::new();
        let mut collapsed_by_module: BTreeMap<String, Vec<&CanvasCard>> = BTreeMap::new();
        for card in &self.cards {
            if keep.contains(card.id.as_str()) {
                cards.push(card.clone());
            } else {
                collapsed_by_module
                    .entry(card.module_group.clone())
                    .or_default()
                    .push(card);
            }
        }

        let edges: Vec<CanvasEdge> = self
            .edges
            .iter()
            .filter(|e| keep.contains(e.from.as_str()) && keep.contains(e.to.as_str()))
            .cloned()
            .collect();

        let mut clusters = self.clusters.clone();
        for (module_group, group_cards) in collapsed_by_module {
            let mut file_paths: BTreeSet<String> = BTreeSet::new();
            let mut entity_ids = Vec::with_capacity(group_cards.len());
            let mut peak_heat = 0u8;
            for c in &group_cards {
                file_paths.insert(c.anchor.path.clone());
                entity_ids.push(c.id.clone());
                peak_heat = peak_heat.max(c.heat_score);
            }
            if let Some(existing) = clusters
                .iter_mut()
                .find(|cl| cl.module_group == module_group)
            {
                existing.entity_ids.extend(entity_ids);
                for p in file_paths {
                    if !existing.file_paths.contains(&p) {
                        existing.file_paths.push(p);
                    }
                }
                existing.entity_count = existing.entity_ids.len();
                existing.peak_heat = existing.peak_heat.max(peak_heat);
            } else {
                clusters.push(CanvasCluster {
                    id: format!("cluster::{module_group}"),
                    title: module_group.clone(),
                    module_group,
                    entity_count: entity_ids.len(),
                    entity_ids,
                    file_paths: file_paths.into_iter().collect(),
                    peak_heat,
                    x: 0.0,
                    y: 0.0,
                });
            }
        }

        layout_layered_dag(&mut cards, &edges, &mut clusters);

        Self {
            cards,
            edges,
            clusters,
            total_changed_entities: self.total_changed_entities,
            expanded_cap: self.expanded_cap,
        }
    }

    /// Converts the graph (or its focus slice) into a WebView2 `CanvasPayload`.
    pub fn to_payload(
        &self,
        generation: u64,
        focus_node_id: Option<&str>,
        focus_hops: Option<usize>,
    ) -> CanvasPayload {
        let view = match focus_node_id {
            Some(id) => self.focus_slice(id, focus_hops.unwrap_or(1)),
            None => self.clone(),
        };
        CanvasPayload {
            generation,
            mode: "canvas".to_owned(),
            cards: view.cards,
            edges: view.edges,
            clusters: view.clusters,
            focus_node_id: focus_node_id.map(str::to_owned),
            focus_hops,
            total_changed_entities: view.total_changed_entities,
            expanded_cap: view.expanded_cap,
        }
    }
}

/// Candidate record built from changed entities prior to Top-K selection.
struct Candidate<'a> {
    entity: Option<&'a EntityDelta>,
    file: &'a ChangedFile,
    id: String,
    title: String,
    kind: EntityKind,
    signature: String,
    anchor: SourceAnchor,
    lines: LineSpan,
    heat_score: u8,
    layer: LayerId,
    module_group: String,
}

/// Shared eligibility filter ensuring `build_spatial_graph` and `build_ai_context` agree
/// 1-to-1 on candidate entity IDs.
pub(crate) fn is_canvas_candidate_entity(ent: &EntityDelta, diff: &EntityDiff) -> bool {
    if !matches!(
        ent.change,
        EntityChangeKind::Added | EntityChangeKind::Modified | EntityChangeKind::Removed
    ) {
        return false;
    }
    let has_changed_member_in_container = ent.kind.is_container()
        && !matches!(ent.kind, EntityKind::Enum | EntityKind::Interface)
        && diff.entities.iter().any(|child| {
            child.container.as_deref() == Some(ent.name.as_str())
                && matches!(
                    child.change,
                    EntityChangeKind::Added
                        | EntityChangeKind::Modified
                        | EntityChangeKind::Removed
                )
        });
    !has_changed_member_in_container
}

/// Builds the initial `SpatialGraph` for a review snapshot.
#[allow(clippy::too_many_arguments)]
pub fn build_spatial_graph(
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    layers: &[VirtualLayer],
    heat_index: &HeatIndex,
    blast_index: &BlastRadiusIndex,
    max_expanded_cards: usize,
    ai_selection: Option<&CanvasSelectionSuggestion>,
) -> SpatialGraph {
    let cap = if max_expanded_cards == 0 {
        DEFAULT_MAX_EXPANDED_CARDS
    } else {
        max_expanded_cards
    };

    let layer_map = file_layer_map(layers);
    let file_by_path: HashMap<&str, &ChangedFile> =
        files.iter().map(|f| (f.path.as_str(), f)).collect();

    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    let mut covered_files: BTreeSet<&str> = BTreeSet::new();

    for diff in entity_diffs {
        let Some(&file) = file_by_path.get(diff.path.as_str()) else {
            continue;
        };
        let layer = layer_map
            .get(diff.path.as_str())
            .copied()
            .unwrap_or(LayerId::CoreLogic);
        // Skip low-noise asset & pure-refactor files from initial entity expansion when core exists.
        if matches!(
            layer,
            LayerId::AssetsAndMeta | LayerId::GeneratedAndRefactor
        ) {
            continue;
        }

        let mut added_for_file = false;
        for ent in &diff.entities {
            if !is_canvas_candidate_entity(ent, diff) {
                continue;
            }

            let lines = ent
                .new_lines
                .or(ent.old_lines)
                .unwrap_or(LineSpan::new(0, 1));
            let anchor = ent
                .selection_anchor
                .clone()
                .unwrap_or_else(|| SourceAnchor::new(&diff.path, lines.start, 0));
            let heat_score = entity_heat(heat_index, &diff.path, lines);
            let module_group = derive_module_group(&diff.path, ent.namespace.as_deref());

            candidates.push(Candidate {
                entity: Some(ent),
                file,
                id: ent.id.clone(),
                title: ent.qualified_name.clone(),
                kind: ent.kind,
                signature: ent.signature.clone(),
                anchor,
                lines,
                heat_score,
                layer,
                module_group,
            });
            added_for_file = true;
        }

        if !added_for_file && !file.is_binary && !file.hunks.is_empty() {
            let first = &file.hunks[0];
            let lines = if !first.new_lines.is_empty() {
                first.new_lines
            } else {
                LineSpan::new(0, 1)
            };
            let heat_score = heat_index.file(&diff.path).map_or(20, |fm| fm.peak_score);
            let file_name = diff
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&diff.path)
                .to_owned();
            candidates.push(Candidate {
                entity: None,
                file,
                id: format!("file::{}", diff.path),
                title: file_name,
                kind: EntityKind::File,
                signature: diff.path.clone(),
                anchor: SourceAnchor::new(&diff.path, lines.start, 0),
                lines,
                heat_score,
                layer,
                module_group: derive_module_group(&diff.path, None),
            });
        }
        covered_files.insert(diff.path.as_str());
    }

    // Fallback: if branch only had assets/refactors/stubs, include file-level cards so canvas isn't blank.
    if candidates.is_empty() {
        for file in files {
            if file.is_binary {
                continue;
            }
            let path = file.path.as_str();
            let layer = layer_map.get(path).copied().unwrap_or(LayerId::CoreLogic);
            let lines = file
                .hunks
                .first()
                .map(|h| h.new_lines)
                .filter(|l| !l.is_empty())
                .unwrap_or(LineSpan::new(0, 1));
            let heat_score = heat_index.file(path).map_or(10, |fm| fm.peak_score);
            let title = path.rsplit('/').next().unwrap_or(path).to_owned();
            candidates.push(Candidate {
                entity: None,
                file,
                id: format!("file::{path}"),
                title,
                kind: EntityKind::File,
                signature: path.to_owned(),
                anchor: SourceAnchor::new(path, lines.start, 0),
                lines,
                heat_score,
                layer,
                module_group: derive_module_group(path, None),
            });
        }
    }

    let total_changed_entities = candidates.len();

    // Deterministic ranking: highest heat -> CoreLogic/Contracts -> line churn -> id.
    candidates.sort_by(|a, b| {
        b.heat_score
            .cmp(&a.heat_score)
            .then_with(|| layer_priority(b.layer).cmp(&layer_priority(a.layer)))
            .then_with(|| b.lines.len().cmp(&a.lines.len()))
            .then_with(|| a.id.cmp(&b.id))
    });

    // Apply validated AI selection if supplied; otherwise pick deterministic Top-K.
    let mut selected_indices: Vec<usize> = Vec::new();
    let mut selected_set: BTreeSet<usize> = BTreeSet::new();

    if let Some(ai) = ai_selection {
        let id_to_idx: HashMap<&str, usize> = candidates
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.as_str(), i))
            .collect();
        for req_id in &ai.selected_card_ids {
            if selected_indices.len() >= cap {
                break;
            }
            if let Some(&idx) = id_to_idx.get(req_id.as_str()) {
                if selected_set.insert(idx) {
                    selected_indices.push(idx);
                }
            }
        }
    }

    if selected_indices.is_empty() {
        for idx in 0..candidates.len().min(cap) {
            selected_indices.push(idx);
            selected_set.insert(idx);
        }
    }

    // Build expanded cards.
    let mut cards: Vec<CanvasCard> = Vec::with_capacity(selected_indices.len());
    let mut selected_candidates: Vec<&Candidate<'_>> = Vec::with_capacity(selected_indices.len());
    for &idx in &selected_indices {
        let cand = &candidates[idx];
        let excerpt = build_code_excerpt(cand.file, cand.lines, MAX_EXCERPT_LINES);
        let height = CARD_BASE_HEIGHT + (excerpt.len() as f32) * CARD_LINE_HEIGHT;
        cards.push(CanvasCard {
            id: cand.id.clone(),
            title: cand.title.clone(),
            subtitle: cand.anchor.path.clone(),
            kind: cand.kind,
            signature: cand.signature.clone(),
            anchor: cand.anchor.clone(),
            lines: cand.lines,
            heat_score: cand.heat_score,
            heat_level: HeatLevel::from_score(cand.heat_score),
            is_detour: false,
            layer: cand.layer,
            module_group: cand.module_group.clone(),
            excerpt,
            x: 0.0,
            y: 0.0,
            width: CARD_WIDTH,
            height,
        });
        selected_candidates.push(cand);
    }

    // Group all overflow candidates into module cluster pills.
    let mut overflow_groups: BTreeMap<String, Vec<&Candidate<'_>>> = BTreeMap::new();
    for (idx, cand) in candidates.iter().enumerate() {
        if !selected_set.contains(&idx) {
            overflow_groups
                .entry(cand.module_group.clone())
                .or_default()
                .push(cand);
        }
    }

    let mut clusters = Vec::with_capacity(overflow_groups.len());
    for (module_group, group) in overflow_groups {
        let mut entity_ids = Vec::with_capacity(group.len());
        let mut file_paths = BTreeSet::new();
        let mut peak_heat = 0u8;
        for c in &group {
            entity_ids.push(c.id.clone());
            file_paths.insert(c.anchor.path.clone());
            peak_heat = peak_heat.max(c.heat_score);
        }
        let title = ai_selection
            .and_then(|ai| ai.cluster_names.get(&module_group))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(&module_group)
            .to_owned();
        clusters.push(CanvasCluster {
            id: format!("cluster::{module_group}"),
            title,
            module_group,
            entity_count: entity_ids.len(),
            entity_ids,
            file_paths: file_paths.into_iter().collect(),
            peak_heat,
            x: 0.0,
            y: 0.0,
        });
    }

    // Extract deterministic typed edges (`Inherits`, `Calls`, `References`) between expanded cards.
    let edges = extract_canvas_edges(&selected_candidates, entity_diffs, blast_index);

    // Compute clean Layered DAG coordinates.
    layout_layered_dag(&mut cards, &edges, &mut clusters);

    SpatialGraph {
        cards,
        edges,
        clusters,
        total_changed_entities,
        expanded_cap: cap,
    }
}

/// Fetches an untouched repository file/symbol card on demand ("pull detour card") and connects
/// it cleanly into the existing Spatial Canvas layout.
#[allow(clippy::too_many_arguments)]
pub fn pull_detour_card(
    root: &Path,
    anchor: &SourceAnchor,
    from_card_id: Option<&str>,
    edge_kind: CanvasEdgeKind,
    cs_queries: Option<&dyn CsQueries>,
    existing_graph: &SpatialGraph,
    context_lines: usize,
    cancel: &Cancellation,
) -> Result<DetourCardResult> {
    cancel.check()?;
    let ws_path = anchor.workspace_path()?;

    let mut target_anchor = anchor.clone();
    let mut precision = PrecisionTag::Syntax;

    // If C# semantic queries are available, try resolving exact Definition first.
    if ws_path.as_str().to_ascii_lowercase().ends_with(".cs") {
        if let Some(queries) = cs_queries {
            let point = QueryPoint {
                resource: Resource::Workspace(ws_path.clone()),
                position: Position {
                    line: Line(u64::from(anchor.line)),
                    column: Utf8Column(u64::from(anchor.col)),
                },
                version: Version(0),
            };
            match queries.navigate(NavigationKind::Definition, &point, cancel) {
                Ok(res) => {
                    precision = PrecisionTag::from(res.precision);
                    if let Some(resolved) = res
                        .value
                        .first()
                        .and_then(|t| SourceAnchor::from_target(t, Some(root)))
                    {
                        target_anchor = resolved;
                    }
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {
                    precision = PrecisionTag::Approximate;
                }
            }
        }
    }

    // Validate resolved path stays inside workspace (no `..` traversal).
    let target_ws = target_anchor.workspace_path()?;
    let disk_path = root.join(target_ws.as_str());
    let content = fs::read_to_string(&disk_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::NotFound
        } else {
            Error::from(e)
        }
    })?;
    let all_lines: Vec<&str> = content.lines().collect();
    if all_lines.is_empty() {
        return Err(Error::NotFound);
    }

    let ctx = if context_lines == 0 {
        12
    } else {
        context_lines
    };
    let center = (target_anchor.line as usize).min(all_lines.len().saturating_sub(1));
    let start = center.saturating_sub(ctx / 3);
    let end = (start + ctx).min(all_lines.len());

    let (title, signature, kind) =
        extract_detour_header(&target_anchor.path, &content, center, cancel).unwrap_or_else(|| {
            let file_name = target_anchor
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&target_anchor.path)
                .to_owned();
            let sig = all_lines
                .get(center)
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|| file_name.clone());
            (file_name, sig, EntityKind::File)
        });

    let excerpt: Vec<CanvasCodeLine> = (start..end)
        .map(|i| CanvasCodeLine {
            line: i as u32,
            kind: CardLineKind::Context,
            text: all_lines[i].to_owned(),
        })
        .collect();
    let height = CARD_BASE_HEIGHT + (excerpt.len() as f32) * CARD_LINE_HEIGHT;

    let (x, y) = place_detour_card(existing_graph, from_card_id, CARD_WIDTH, height);
    let card_id = format!("detour::{}::{}", target_anchor.path, target_anchor.line);
    let module_group = derive_module_group(&target_anchor.path, None);

    let card = CanvasCard {
        id: card_id.clone(),
        title,
        subtitle: target_anchor.path.clone(),
        kind,
        signature,
        anchor: target_anchor.clone(),
        lines: LineSpan::new(start as u32, end as u32),
        heat_score: 0,
        heat_level: HeatLevel::Low,
        is_detour: true,
        layer: LayerId::CoreLogic,
        module_group,
        excerpt,
        x,
        y,
        width: CARD_WIDTH,
        height,
    };

    let edge = from_card_id.map(|from| CanvasEdge {
        id: format!("edge::{from}->{card_id}::{}", edge_kind.label()),
        from: from.to_owned(),
        to: card_id,
        kind: edge_kind,
        label: edge_kind.label().to_owned(),
    });

    Ok(DetourCardResult {
        card,
        edge,
        precision,
    })
}

fn extract_detour_header(
    path: &str,
    content: &str,
    target_line: usize,
    cancel: &Cancellation,
) -> Option<(String, String, EntityKind)> {
    if !path.to_ascii_lowercase().ends_with(".cs") {
        return None;
    }
    let tree = parse_csharp(content, cancel).ok()?;
    let root = tree.root_node();
    let mut best: Option<(usize, String, String, EntityKind)> = None;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let kind = match node.kind() {
            "class_declaration" => Some(EntityKind::Class),
            "struct_declaration" => Some(EntityKind::Struct),
            "interface_declaration" => Some(EntityKind::Interface),
            "enum_declaration" => Some(EntityKind::Enum),
            "method_declaration" => Some(EntityKind::Method),
            "property_declaration" => Some(EntityKind::Property),
            _ => None,
        };
        if let Some(ek) = kind {
            let s = node.start_position().row;
            let e = node.end_position().row;
            if s <= target_line && target_line <= e {
                let span_len = e - s;
                let name = node
                    .child_by_field_name("name")
                    .and_then(|n| content.get(n.byte_range()))
                    .unwrap_or_default()
                    .to_owned();
                if !name.is_empty() && best.as_ref().is_none_or(|b| span_len <= b.0) {
                    let sig = content
                        .lines()
                        .nth(s)
                        .map(|l| l.trim().to_owned())
                        .unwrap_or_else(|| name.clone());
                    best = Some((span_len, name, sig, ek));
                }
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    best.map(|(_, name, sig, kind)| (name, sig, kind))
}

fn place_detour_card(
    existing: &SpatialGraph,
    from_card_id: Option<&str>,
    width: f32,
    height: f32,
) -> (f32, f32) {
    let base_x = from_card_id
        .and_then(|id| existing.cards.iter().find(|c| c.id == id))
        .map(|c| c.x + c.width + LAYER_X_GAP)
        .unwrap_or_else(|| {
            existing
                .cards
                .iter()
                .map(|c| c.x + c.width + LAYER_X_GAP)
                .fold(40.0f32, f32::max)
        });
    let mut y = from_card_id
        .and_then(|id| existing.cards.iter().find(|c| c.id == id))
        .map_or(40.0f32, |c| c.y);

    // Push downward if overlapping any existing card rectangle.
    loop {
        let collides = existing.cards.iter().any(|c| {
            let x_overlap = base_x < c.x + c.width + 16.0 && base_x + width + 16.0 > c.x;
            let y_overlap = y < c.y + c.height + 16.0 && y + height + 16.0 > c.y;
            x_overlap && y_overlap
        });
        if !collides {
            return (base_x, y);
        }
        y += height + 28.0;
    }
}

// ------------------------------------------------------------------ Typed Edge Extraction

fn extract_canvas_edges(
    selected: &[&Candidate<'_>],
    entity_diffs: &[EntityDiff],
    blast_index: &BlastRadiusIndex,
) -> Vec<CanvasEdge> {
    let mut edges: Vec<CanvasEdge> = Vec::new();
    let mut seen: BTreeSet<(String, String, CanvasEdgeKind)> = BTreeSet::new();

    fn push_edge(
        edges: &mut Vec<CanvasEdge>,
        seen: &mut BTreeSet<(String, String, CanvasEdgeKind)>,
        from: &str,
        to: &str,
        kind: CanvasEdgeKind,
        label: String,
    ) {
        if from == to {
            return;
        }
        if seen.insert((from.to_owned(), to.to_owned(), kind)) {
            edges.push(CanvasEdge {
                id: format!("edge::{from}->{to}::{}", kind.label()),
                from: from.to_owned(),
                to: to.to_owned(),
                kind,
                label,
            });
        }
    }

    // Index selected cards by simple name, type name, and path.
    let mut by_type_name: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut by_owner_type: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut by_method_name: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut by_path: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut container_bases: HashMap<(&str, &str), Vec<String>> = HashMap::new();

    for diff in entity_diffs {
        for ent in &diff.entities {
            if ent.kind.is_type() && !ent.base_types.is_empty() {
                container_bases.insert(
                    (diff.path.as_str(), ent.name.as_str()),
                    ent.base_types.clone(),
                );
            }
        }
    }

    for cand in selected {
        by_path
            .entry(cand.anchor.path.as_str())
            .or_default()
            .push(cand.id.as_str());
        if let Some(ent) = cand.entity {
            if ent.kind.is_type() {
                by_type_name
                    .entry(ent.name.as_str())
                    .or_default()
                    .push(cand.id.as_str());
                by_owner_type
                    .entry(ent.name.as_str())
                    .or_default()
                    .push(cand.id.as_str());
            } else if let Some(owner) = &ent.container {
                by_owner_type
                    .entry(owner.as_str())
                    .or_default()
                    .push(cand.id.as_str());
            }
            if matches!(ent.kind, EntityKind::Method | EntityKind::Constructor) {
                by_method_name
                    .entry(ent.name.as_str())
                    .or_default()
                    .push(cand.id.as_str());
            }
        }
    }

    // 1. AST edges: Inherits, Calls, References.
    for cand in selected {
        let Some(ent) = cand.entity else {
            continue;
        };

        // Inherits: direct base_types or enclosing class base_types.
        let bases = if !ent.base_types.is_empty() {
            ent.base_types.as_slice()
        } else if let Some(container) = &ent.container {
            container_bases
                .get(&(cand.anchor.path.as_str(), container.as_str()))
                .map_or(&[][..], Vec::as_slice)
        } else {
            &[]
        };
        for base in bases {
            if let Some(targets) = by_owner_type.get(base.as_str()) {
                for &target_id in targets {
                    push_edge(
                        &mut edges,
                        &mut seen,
                        &cand.id,
                        target_id,
                        CanvasEdgeKind::Inherits,
                        format!("inherits {base}"),
                    );
                }
            }
        }

        // Calls: called_identifiers matching another selected method card.
        for called in &ent.called_identifiers {
            if let Some(targets) = by_method_name.get(called.as_str()) {
                for &target_id in targets {
                    push_edge(
                        &mut edges,
                        &mut seen,
                        &cand.id,
                        target_id,
                        CanvasEdgeKind::Calls,
                        format!("calls {called}()"),
                    );
                }
            }
        }

        // References: body/signature references to another selected enum/type card.
        let snippet = extract_span_text(cand.file, cand.lines);
        for (&type_name, targets) in &by_type_name {
            if type_name.len() < 3 || type_name == ent.name {
                continue;
            }
            if contains_whole_word(&ent.signature, type_name)
                || contains_whole_word(&snippet, type_name)
            {
                for &target_id in targets {
                    if !seen.contains(&(
                        cand.id.clone(),
                        target_id.to_owned(),
                        CanvasEdgeKind::Inherits,
                    )) {
                        push_edge(
                            &mut edges,
                            &mut seen,
                            &cand.id,
                            target_id,
                            CanvasEdgeKind::References,
                            format!("references {type_name}"),
                        );
                    }
                }
            }
        }
    }

    // 2. Semantic edges from `BlastRadiusIndex` Ring 1 hits (from `CsQueries`).
    let selected_ids: BTreeSet<&str> = selected.iter().map(|c| c.id.as_str()).collect();
    for graph in &blast_index.graphs {
        if !selected_ids.contains(graph.symbol_id.as_str()) {
            continue;
        }
        for inner in &graph.inner_nodes {
            let Some(consumer_cards) = by_path.get(inner.path.as_str()) else {
                continue;
            };
            let edge_kind = match inner.relation {
                BlastRelation::DerivedTypes
                | BlastRelation::Implementations
                | BlastRelation::BaseTypes
                | BlastRelation::Overrides => CanvasEdgeKind::Inherits,
                BlastRelation::References => CanvasEdgeKind::References,
            };
            for &consumer_id in consumer_cards {
                push_edge(
                    &mut edges,
                    &mut seen,
                    consumer_id,
                    &graph.symbol_id,
                    edge_kind,
                    format!("{} {}", inner.relation.label(), graph.symbol_name),
                );
            }
        }
    }

    edges
}

// ------------------------------------------------------------------ Layered DAG Layout

fn layout_layered_dag(
    cards: &mut [CanvasCard],
    edges: &[CanvasEdge],
    clusters: &mut [CanvasCluster],
) {
    let n = cards.len();
    if n == 0 {
        layout_clusters(clusters, 40.0);
        return;
    }

    let id_to_idx: HashMap<&str, usize> = cards
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), i))
        .collect();

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for e in edges {
        if let (Some(&u), Some(&v)) = (id_to_idx.get(e.from.as_str()), id_to_idx.get(e.to.as_str()))
        {
            if u != v && !adj[u].contains(&v) {
                adj[u].push(v);
                indeg[v] += 1;
            }
        }
    }

    // Cycle-safe Kahn longest-path layering (rank 0 = roots).
    let mut rank = vec![0usize; n];
    let mut queue: VecDeque<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut visited = vec![false; n];
    while let Some(u) = queue.pop_front() {
        if visited[u] {
            continue;
        }
        visited[u] = true;
        for &v in &adj[u] {
            rank[v] = rank[v].max(rank[u] + 1);
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 && !visited[v] {
                queue.push_back(v);
            }
        }
    }
    // Break any cycle deterministically: assign remaining nodes to the next layer.
    let max_acyclic = rank.iter().copied().max().unwrap_or(0);
    for (i, &v) in visited.iter().enumerate() {
        if !v {
            rank[i] = max_acyclic + 1;
        }
    }

    let max_rank = rank.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_rank + 1];
    for (i, &r) in rank.iter().enumerate() {
        layers[r].push(i);
    }

    // Initial order inside each layer: descending heat score, then id.
    for layer in &mut layers {
        layer.sort_by(|&a, &b| {
            cards[b]
                .heat_score
                .cmp(&cards[a].heat_score)
                .then_with(|| cards[a].id.cmp(&cards[b].id))
        });
    }

    // One-pass barycenter sweep to reduce edge crossings.
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (u, outs) in adj.iter().enumerate() {
        for &v in outs {
            preds[v].push(u);
        }
    }
    let mut pos_in_layer = vec![0usize; n];
    for layer in &layers {
        for (p, &idx) in layer.iter().enumerate() {
            pos_in_layer[idx] = p;
        }
    }
    for layer in layers.iter_mut().skip(1) {
        layer.sort_by(|&a, &b| {
            let ba = barycenter(&preds[a], &pos_in_layer);
            let bb = barycenter(&preds[b], &pos_in_layer);
            ba.total_cmp(&bb)
                .then_with(|| cards[b].heat_score.cmp(&cards[a].heat_score))
                .then_with(|| cards[a].id.cmp(&cards[b].id))
        });
        for (p, &idx) in layer.iter().enumerate() {
            pos_in_layer[idx] = p;
        }
    }

    // Compute clean non-overlapping coordinates (rows = layers, or split wide layer into rows of 4).
    let mut current_y = 40.0f32;
    const MAX_PER_ROW: usize = 4;
    for layer in &layers {
        for chunk in layer.chunks(MAX_PER_ROW) {
            let mut max_h = 0.0f32;
            let mut current_x = 40.0f32;
            for &idx in chunk {
                cards[idx].x = current_x;
                cards[idx].y = current_y;
                current_x += cards[idx].width + LAYER_X_GAP;
                max_h = max_h.max(cards[idx].height);
            }
            current_y += max_h + LAYER_Y_GAP;
        }
    }

    layout_clusters(clusters, current_y + 16.0);
}

fn layout_clusters(clusters: &mut [CanvasCluster], start_y: f32) {
    clusters.sort_by(|a, b| {
        b.peak_heat
            .cmp(&a.peak_heat)
            .then_with(|| a.module_group.cmp(&b.module_group))
    });
    const PER_ROW: usize = 5;
    for (i, cluster) in clusters.iter_mut().enumerate() {
        let col = i % PER_ROW;
        let row = i / PER_ROW;
        cluster.x = 40.0 + (col as f32) * (CLUSTER_WIDTH + CLUSTER_GAP);
        cluster.y = start_y + (row as f32) * 56.0;
    }
}

fn barycenter(preds: &[usize], pos_in_layer: &[usize]) -> f32 {
    if preds.is_empty() {
        return f32::MAX;
    }
    let sum: usize = preds.iter().map(|&p| pos_in_layer[p]).sum();
    (sum as f32) / (preds.len() as f32)
}

// ------------------------------------------------------------------ Helpers

fn entity_heat(heat_index: &HeatIndex, path: &str, lines: LineSpan) -> u8 {
    let Some(fm) = heat_index.file(path) else {
        return 0;
    };
    let max_in_span = fm
        .spans_in_range(lines.start, lines.end)
        .iter()
        .map(|s| s.score)
        .max();
    max_in_span.unwrap_or(fm.peak_score)
}

fn layer_priority(layer: LayerId) -> u8 {
    match layer {
        LayerId::CoreLogic => 5,
        LayerId::Contracts => 4,
        LayerId::Tests => 3,
        LayerId::GeneratedAndRefactor => 2,
        LayerId::AssetsAndMeta => 1,
    }
}

pub(crate) fn derive_module_group(path: &str, namespace: Option<&str>) -> String {
    if let Some(ns) = namespace.filter(|s| !s.is_empty()) {
        return ns.to_owned();
    }
    match path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_owned(),
        _ => "root".to_owned(),
    }
}

fn build_code_excerpt(file: &ChangedFile, span: LineSpan, max_lines: usize) -> Vec<CanvasCodeLine> {
    let new_lines: Vec<&str> = file
        .new_text
        .as_deref()
        .map(|t| t.lines().collect())
        .unwrap_or_default();
    let old_lines: Vec<&str> = file
        .old_text
        .as_deref()
        .map(|t| t.lines().collect())
        .unwrap_or_default();

    let mut out = Vec::new();
    let overlapping_hunks: Vec<_> = file
        .hunks
        .iter()
        .filter(|h| h.new_lines.overlaps(span) || h.old_lines.overlaps(span))
        .collect();

    if !overlapping_hunks.is_empty() {
        // Show signature/header line first if it precedes the first hunk.
        if let Some(header_line) = new_lines.get(span.start as usize) {
            if !overlapping_hunks[0].new_lines.contains(span.start) {
                out.push(CanvasCodeLine {
                    line: span.start,
                    kind: CardLineKind::Context,
                    text: (*header_line).to_owned(),
                });
            }
        }
        for hunk in overlapping_hunks {
            for li in hunk.old_lines.start..hunk.old_lines.end {
                if out.len() >= max_lines {
                    break;
                }
                if let Some(text) = old_lines.get(li as usize) {
                    out.push(CanvasCodeLine {
                        line: li,
                        kind: CardLineKind::Removed,
                        text: (*text).to_owned(),
                    });
                }
            }
            for li in hunk.new_lines.start..hunk.new_lines.end {
                if out.len() >= max_lines {
                    break;
                }
                if let Some(text) = new_lines.get(li as usize) {
                    out.push(CanvasCodeLine {
                        line: li,
                        kind: CardLineKind::Added,
                        text: (*text).to_owned(),
                    });
                }
            }
            if out.len() >= max_lines {
                break;
            }
        }
    }

    if out.is_empty() {
        let start = span.start as usize;
        let end = (span.end as usize)
            .min(start + max_lines)
            .min(new_lines.len());
        for (i, text) in new_lines.iter().enumerate().take(end).skip(start) {
            out.push(CanvasCodeLine {
                line: i as u32,
                kind: CardLineKind::Context,
                text: (*text).to_owned(),
            });
        }
    }

    out
}

fn extract_span_text(file: &ChangedFile, span: LineSpan) -> String {
    let Some(text) = file.new_text.as_deref() else {
        return String::new();
    };
    text.lines()
        .skip(span.start as usize)
        .take(span.len() as usize)
        .collect::<Vec<_>>()
        .join("\n")
}
