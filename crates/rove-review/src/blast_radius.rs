//! F5 — Blast-Radius Graph (`rove-review::blast_radius`).
//!
//! Computes concentric impact rings around changed symbols extracted by F3:
//! - Ring 0 (`Center`): the changed symbol (enum, class, interface, method, etc.).
//! - Ring 1 (`Inner`): changed files in the current review range that reference/implement it.
//! - Ring 2 (`Outer`): untouched repository files and untouched existing tests affected by it.
//!
//! Queries `CsQueries::navigate` (`References`, `Implementations`, `DerivedTypes`, `BaseTypes`,
//! `Overrides`) with cooperative `Cancellation`, preserving `QueryResult::precision` without
//! silent upgrades. Falls back to `rove_search::search` (strictly respecting `Workspace::rules`,
//! never `.gitignore`) with `PrecisionTag::Approximate` when `CsQueries` is unavailable or for
//! non-C# files.

use crate::ai_bridge::BlastPrioritySuggestion;
use crate::entity_diff::{EntityChangeKind, EntityDelta, EntityDiff, EntityKind};
use crate::git_reader::{is_path_excluded, TargetSource};
use crate::layers::{has_test_attribute, is_test_path};
use crate::model::{ChangedFile, PrecisionTag, SourceAnchor};
use rove_base::{Cancellation, Error, Line, Position, Resource, Result, Utf8Column, Version};
use rove_lang_cs::query::{ApproximationReason, CsQueries, NavigationKind, QueryPoint};
use rove_search::{SearchConfig, SearchQuery};
use rove_workspace::{Workspace, WorkspaceConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

/// Default maximum Ring 2 (outer) nodes exposed per symbol before pagination overflow.
pub const DEFAULT_MAX_OUTER_NODES: usize = 60;
const MAX_CANDIDATE_SYMBOLS: usize = 32;

/// Concentric ring position in the Blast-Radius graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlastRing {
    Center,
    Inner,
    Outer,
}

/// Static relationship between the center symbol and a consumer/derived node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlastRelation {
    References,
    Implementations,
    DerivedTypes,
    BaseTypes,
    Overrides,
}

impl BlastRelation {
    pub const fn label(self) -> &'static str {
        match self {
            Self::References => "references",
            Self::Implementations => "implements",
            Self::DerivedTypes => "derives from",
            Self::BaseTypes => "base type",
            Self::Overrides => "overrides",
        }
    }
}

/// Deterministic risk feature detected inside an untouched Ring 2 consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlastRiskTag {
    SwitchMissingEnumCase,
    HardPrecondition,
    NullReturnGuard,
    UntouchedTest,
    DerivedTypeOverride,
    AiElevatedRisk,
}

/// A single consumer/implementor/test node in Ring 1 or Ring 2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastNode {
    pub id: String,
    pub path: String,
    pub display_name: String,
    pub ring: BlastRing,
    pub relation: BlastRelation,
    pub anchor: SourceAnchor,
    pub is_test_file: bool,
    pub risk_score: u8,
    pub risk_tags: Vec<BlastRiskTag>,
    pub snippet: String,
    pub tooltip: String,
}

/// Blast-Radius graph centered on one changed symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastGraph {
    pub symbol_id: String,
    pub symbol_name: String,
    pub symbol_kind: EntityKind,
    pub center_anchor: SourceAnchor,
    pub derived_type_count: usize,
    pub inner_nodes: Vec<BlastNode>,
    pub outer_nodes: Vec<BlastNode>,
    pub total_outer_count: usize,
    pub overflow_outer_count: usize,
    pub untouched_test_paths: Vec<String>,
    pub precision: PrecisionTag,
    pub approximation_reason: Option<String>,
}

/// Compact summary item for switching between changed symbols in the Blast-Radius view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastSymbolSummary {
    pub symbol_id: String,
    pub symbol_name: String,
    pub path: String,
    pub inner_count: usize,
    pub outer_count: usize,
    pub untouched_test_count: usize,
    pub max_outer_risk: u8,
    pub precision: PrecisionTag,
}

/// Aggregated blast-radius index across all high-priority changed symbols in a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRadiusIndex {
    pub graphs: Vec<BlastGraph>,
    pub by_symbol: BTreeMap<String, usize>,
    pub derived_counts_by_file: BTreeMap<String, usize>,
    pub derived_counts_by_entity: BTreeMap<String, usize>,
    pub untouched_consumers_by_enum: BTreeMap<String, usize>,
    pub untouched_tests_by_file: BTreeMap<String, Vec<String>>,
}

impl BlastRadiusIndex {
    pub fn graph_for_symbol(&self, symbol_id: &str) -> Option<&BlastGraph> {
        self.by_symbol
            .get(symbol_id)
            .and_then(|&idx| self.graphs.get(idx))
    }

    pub fn primary_graph(&self) -> Option<&BlastGraph> {
        self.graphs.first()
    }

    pub fn summaries(&self) -> Vec<BlastSymbolSummary> {
        self.graphs
            .iter()
            .map(|g| BlastSymbolSummary {
                symbol_id: g.symbol_id.clone(),
                symbol_name: g.symbol_name.clone(),
                path: g.center_anchor.path.clone(),
                inner_count: g.inner_nodes.len(),
                outer_count: g.total_outer_count,
                untouched_test_count: g.untouched_test_paths.len(),
                max_outer_risk: g.outer_nodes.first().map_or(0, |n| n.risk_score),
                precision: g.precision,
            })
            .collect()
    }
}

struct RawHit {
    anchor: SourceAnchor,
    relation: BlastRelation,
}

/// Builds the full `BlastRadiusIndex` for changed symbols extracted by F3.
#[allow(clippy::too_many_arguments)]
pub fn build_blast_radius(
    root: &Path,
    source: &TargetSource,
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    workspace: Option<&dyn Workspace>,
    cs_queries: Option<&dyn CsQueries>,
    max_outer_nodes: usize,
    cancel: &Cancellation,
) -> Result<BlastRadiusIndex> {
    cancel.check()?;
    let cap = if max_outer_nodes == 0 {
        DEFAULT_MAX_OUTER_NODES
    } else {
        max_outer_nodes
    };

    let changed_paths: BTreeSet<&str> = files.iter().map(ChangedFile::path_str).collect();
    let lang_by_path: HashMap<&str, &str> = files
        .iter()
        .map(|f| (f.path.as_str(), f.language.as_ref()))
        .collect();
    let fallback_exclude = WorkspaceConfig::default().exclude;
    let search_config =
        SearchConfig::from_settings(Arc::new(rove_search::settings::default_settings()));

    // Pick prioritized changed symbols (enums, interfaces, classes, methods, properties, events).
    let mut candidates: Vec<&EntityDelta> = entity_diffs
        .iter()
        .flat_map(|d| d.entities.iter())
        .filter(|e| is_blast_candidate(e))
        .collect();
    candidates.sort_by(|a, b| {
        candidate_priority(b)
            .cmp(&candidate_priority(a))
            .then_with(|| a.id.cmp(&b.id))
    });
    candidates.truncate(MAX_CANDIDATE_SYMBOLS);

    let mut file_lines_cache: HashMap<String, Vec<String>> = HashMap::new();
    let mut graphs = Vec::new();
    let mut derived_counts_by_file: BTreeMap<String, usize> = BTreeMap::new();
    let mut derived_counts_by_entity: BTreeMap<String, usize> = BTreeMap::new();
    let mut untouched_consumers_by_enum: BTreeMap<String, usize> = BTreeMap::new();
    let mut untouched_tests_sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for sym in candidates {
        cancel.check()?;
        let Some(center_anchor) = sym.selection_anchor.clone() else {
            continue;
        };
        let is_csharp = lang_by_path
            .get(sym.path.as_str())
            .is_some_and(|l| *l == "csharp");

        let (raw_hits, precision, approx_reason) = query_symbol_hits(
            root,
            sym,
            &center_anchor,
            is_csharp,
            workspace,
            &fallback_exclude,
            &search_config,
            cs_queries,
            cancel,
        )?;

        let mut derived_count = 0usize;
        let mut inner_dedup: BTreeMap<(String, u32), BlastNode> = BTreeMap::new();
        let mut outer_dedup: BTreeMap<(String, u32), BlastNode> = BTreeMap::new();
        let mut untouched_test_paths = BTreeSet::new();

        for hit in raw_hits {
            cancel.check()?;
            // Skip self-declaration line inside the symbol's own span.
            if hit.anchor.path == sym.path {
                if let Some(span) = sym.new_lines {
                    if span.contains(hit.anchor.line) && hit.relation == BlastRelation::References {
                        continue;
                    }
                }
            }

            if matches!(
                hit.relation,
                BlastRelation::DerivedTypes
                    | BlastRelation::Implementations
                    | BlastRelation::Overrides
            ) {
                derived_count = derived_count.saturating_add(1);
            }

            let is_changed = changed_paths.contains(hit.anchor.path.as_str());
            let ring = if is_changed {
                BlastRing::Inner
            } else {
                BlastRing::Outer
            };

            let lines = load_file_lines(source, &hit.anchor.path, files, &mut file_lines_cache);
            let line_idx = hit.anchor.line as usize;
            let snippet = lines
                .get(line_idx)
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();

            let surrounding = surrounding_window(lines, line_idx, 7, 15);
            let is_test =
                is_test_path(&hit.anchor.path) || has_test_attribute(&surrounding, "csharp");

            let (risk_score, risk_tags, tooltip) = if ring == BlastRing::Outer {
                score_outer_consumer(
                    sym,
                    &hit.anchor,
                    hit.relation,
                    is_test,
                    &surrounding,
                    &snippet,
                )
            } else {
                let tip = format!(
                    "Ring 1 (changed) · {} · {}:{}",
                    hit.relation.label(),
                    hit.anchor.path,
                    hit.anchor.line + 1
                );
                (20, Vec::new(), tip)
            };

            if ring == BlastRing::Outer && is_test {
                untouched_test_paths.insert(hit.anchor.path.clone());
                untouched_tests_sets
                    .entry(sym.path.clone())
                    .or_default()
                    .insert(hit.anchor.path.clone());
            }

            let display_name = hit
                .anchor
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&hit.anchor.path)
                .to_owned();
            let node = BlastNode {
                id: format!(
                    "{}::{}:{}:{}",
                    sym.id,
                    hit.anchor.path,
                    hit.anchor.line,
                    hit.relation.label()
                ),
                path: hit.anchor.path.clone(),
                display_name,
                ring,
                relation: hit.relation,
                anchor: hit.anchor.clone(),
                is_test_file: is_test,
                risk_score,
                risk_tags,
                snippet,
                tooltip,
            };

            let key = (hit.anchor.path, hit.anchor.line);
            let target_map = if ring == BlastRing::Inner {
                &mut inner_dedup
            } else {
                &mut outer_dedup
            };
            match target_map.get(&key) {
                Some(existing) if existing.risk_score >= node.risk_score => {}
                _ => {
                    target_map.insert(key, node);
                }
            }
        }

        let inner_nodes: Vec<BlastNode> = inner_dedup.into_values().collect();
        let mut all_outer: Vec<BlastNode> = outer_dedup.into_values().collect();
        all_outer.sort_by(|a, b| {
            b.risk_score
                .cmp(&a.risk_score)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.anchor.line.cmp(&b.anchor.line))
        });

        let total_outer_count = all_outer.len();
        let overflow_outer_count = total_outer_count.saturating_sub(cap);
        all_outer.truncate(cap);

        if derived_count > 0 {
            let entry = derived_counts_by_file.entry(sym.path.clone()).or_default();
            *entry = (*entry).max(derived_count);
            derived_counts_by_entity.insert(sym.id.clone(), derived_count);
        }
        if sym.kind == EntityKind::Enum && total_outer_count > 0 {
            untouched_consumers_by_enum.insert(sym.id.clone(), total_outer_count);
        }

        graphs.push(BlastGraph {
            symbol_id: sym.id.clone(),
            symbol_name: sym.qualified_name.clone(),
            symbol_kind: sym.kind,
            center_anchor,
            derived_type_count: derived_count,
            inner_nodes,
            outer_nodes: all_outer,
            total_outer_count,
            overflow_outer_count,
            untouched_test_paths: untouched_test_paths.into_iter().collect(),
            precision,
            approximation_reason: approx_reason,
        });
    }

    // Sort graphs so the highest-risk / highest-fan-out symbol is primary.
    graphs.sort_by(|a, b| {
        let ra = a.outer_nodes.first().map_or(0, |n| n.risk_score);
        let rb = b.outer_nodes.first().map_or(0, |n| n.risk_score);
        rb.cmp(&ra)
            .then_with(|| b.total_outer_count.cmp(&a.total_outer_count))
            .then_with(|| b.derived_type_count.cmp(&a.derived_type_count))
            .then_with(|| a.symbol_id.cmp(&b.symbol_id))
    });

    let mut by_symbol = BTreeMap::new();
    for (idx, g) in graphs.iter().enumerate() {
        by_symbol.insert(g.symbol_id.clone(), idx);
    }

    let untouched_tests_by_file = untouched_tests_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    Ok(BlastRadiusIndex {
        graphs,
        by_symbol,
        derived_counts_by_file,
        derived_counts_by_entity,
        untouched_consumers_by_enum,
        untouched_tests_by_file,
    })
}

/// Validates and merges AI Ring 2 priority boosts into existing Ring 2 nodes.
///
/// Only suggestions matching an existing `(symbol_id, path, line)` in `outer_nodes` are accepted;
/// hallucinated paths or line numbers are silently dropped.
pub fn apply_ai_priorities(
    index: &mut BlastRadiusIndex,
    suggestions: &[BlastPrioritySuggestion],
) -> usize {
    let mut applied = 0usize;
    for s in suggestions {
        let Some(&idx) = index.by_symbol.get(&s.symbol_id) else {
            continue;
        };
        let Some(graph) = index.graphs.get_mut(idx) else {
            continue;
        };
        if let Some(node) = graph
            .outer_nodes
            .iter_mut()
            .find(|n| n.path == s.path && n.anchor.line == s.line)
        {
            let delta = s.priority_boost.clamp(-30, 35);
            let next = (i16::from(node.risk_score) + delta).clamp(0, 100) as u8;
            node.risk_score = next;
            if delta > 0 && !node.risk_tags.contains(&BlastRiskTag::AiElevatedRisk) {
                node.risk_tags.push(BlastRiskTag::AiElevatedRisk);
            }
            let clean_reason = truncate_signpost(&s.reason, 64);
            if !clean_reason.is_empty() {
                node.tooltip = format!("{} · {}", node.tooltip, clean_reason);
            }
            applied += 1;
        }
    }

    if applied > 0 {
        for graph in &mut index.graphs {
            graph.outer_nodes.sort_by(|a, b| {
                b.risk_score
                    .cmp(&a.risk_score)
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.anchor.line.cmp(&b.anchor.line))
            });
        }
    }
    applied
}

#[allow(clippy::too_many_arguments)]
fn query_symbol_hits(
    root: &Path,
    sym: &EntityDelta,
    center_anchor: &SourceAnchor,
    is_csharp: bool,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &rove_workspace::RuleSet,
    search_config: &SearchConfig,
    cs_queries: Option<&dyn CsQueries>,
    cancel: &Cancellation,
) -> Result<(Vec<RawHit>, PrecisionTag, Option<String>)> {
    if is_csharp {
        if let Some(queries) = cs_queries {
            if let Ok(ws_path) = center_anchor.workspace_path() {
                let point = QueryPoint {
                    resource: Resource::Workspace(ws_path),
                    position: Position {
                        line: Line(u64::from(center_anchor.line)),
                        column: Utf8Column(u64::from(center_anchor.col)),
                    },
                    version: Version(0),
                };

                let mut kinds = vec![NavigationKind::References];
                if sym.kind.is_type() {
                    kinds.push(NavigationKind::Implementations);
                    kinds.push(NavigationKind::DerivedTypes);
                    kinds.push(NavigationKind::BaseTypes);
                } else if matches!(
                    sym.kind,
                    EntityKind::Method | EntityKind::Property | EntityKind::Event
                ) {
                    kinds.push(NavigationKind::Overrides);
                    kinds.push(NavigationKind::Implementations);
                }

                let mut hits = Vec::new();
                let mut any_succeeded = false;
                let mut precision = PrecisionTag::Exact;
                let mut reason: Option<String> = None;

                for kind in kinds {
                    cancel.check()?;
                    match queries.navigate(kind, &point, cancel) {
                        Ok(res) => {
                            any_succeeded = true;
                            let p = PrecisionTag::from(res.precision);
                            precision = precision.weakest(p);
                            if p != PrecisionTag::Exact && reason.is_none() {
                                reason = res.reason.map(format_approx_reason);
                            }
                            let rel = map_nav_kind(kind);
                            for target in res.value.iter() {
                                if let Some(anchor) = SourceAnchor::from_target(target, Some(root))
                                {
                                    if let Ok(wp) = anchor.workspace_path() {
                                        if is_path_excluded(&wp, workspace, fallback_exclude) {
                                            continue;
                                        }
                                    }
                                    hits.push(RawHit {
                                        anchor,
                                        relation: rel,
                                    });
                                }
                            }
                        }
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        Err(
                            Error::NotReady | Error::Unsupported | Error::NotFound | Error::Stale,
                        ) => {}
                        Err(other) => return Err(other),
                    }
                }

                if any_succeeded && (!hits.is_empty() || precision == PrecisionTag::Exact) {
                    return Ok((hits, precision, reason));
                }
            }
        }
    }

    // Fallback: whole-word workspace search via `rove-search` (never reads `.gitignore`).
    let hits = fallback_text_scan(
        root,
        sym,
        workspace,
        fallback_exclude,
        search_config,
        cancel,
    )?;
    let approx = if is_csharp {
        "Approximate impact: C# semantic index not ready"
    } else {
        "Approximate impact: text-based reference scan"
    };
    Ok((hits, PrecisionTag::Approximate, Some(approx.to_owned())))
}

fn fallback_text_scan(
    root: &Path,
    sym: &EntityDelta,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &rove_workspace::RuleSet,
    search_config: &SearchConfig,
    cancel: &Cancellation,
) -> Result<Vec<RawHit>> {
    if sym.name.len() < 2 {
        return Ok(Vec::new());
    }
    let query = SearchQuery {
        pattern: sym.name.clone(),
        is_regex: false,
        case_sensitive: true,
        whole_word: true,
        includes: String::new(),
        excludes: String::new(),
        use_exclude_settings: true,
    };

    let mut hits = Vec::new();
    let _ = rove_search::search(root, &query, search_config, cancel, |batch| {
        for fm in batch {
            if is_path_excluded(&fm.path, workspace, fallback_exclude) {
                continue;
            }
            for lm in fm.lines {
                let col = lm.ranges.first().map_or(0, |r| r.start);
                let relation = infer_relation_from_line(&lm.preview, sym);
                hits.push(RawHit {
                    anchor: SourceAnchor::new(fm.path.as_str(), lm.line as u32, col),
                    relation,
                });
            }
        }
    })?;
    Ok(hits)
}

fn infer_relation_from_line(line: &str, sym: &EntityDelta) -> BlastRelation {
    let trimmed = line.trim();
    if sym.kind.is_type() {
        if let Some((_, rhs)) = trimmed.split_once(':') {
            if (trimmed.contains("class ")
                || trimmed.contains("struct ")
                || trimmed.contains("interface ")
                || trimmed.contains("record "))
                && rhs.contains(&sym.name)
            {
                return if sym.kind == EntityKind::Interface {
                    BlastRelation::Implementations
                } else {
                    BlastRelation::DerivedTypes
                };
            }
        }
    } else if matches!(sym.kind, EntityKind::Method | EntityKind::Property)
        && trimmed.contains("override ")
        && trimmed.contains(&sym.name)
    {
        return BlastRelation::Overrides;
    }
    BlastRelation::References
}

fn score_outer_consumer(
    sym: &EntityDelta,
    anchor: &SourceAnchor,
    relation: BlastRelation,
    is_test: bool,
    surrounding: &str,
    snippet: &str,
) -> (u8, Vec<BlastRiskTag>, String) {
    let mut score: u16 = 20;
    let mut tags = Vec::new();
    let mut reasons = Vec::new();

    // 1. Enum consumer with `switch` missing one or more newly added enum members.
    if sym.kind == EntityKind::Enum && !sym.added_enum_members.is_empty() {
        let looks_like_switch = surrounding.contains("switch")
            || surrounding.contains(&format!("case {}.", sym.name))
            || surrounding.contains("=>");
        if looks_like_switch {
            let missing: Vec<&str> = sym
                .added_enum_members
                .iter()
                .map(String::as_str)
                .filter(|m| !surrounding.contains(*m))
                .collect();
            if !missing.is_empty() {
                score += 45;
                tags.push(BlastRiskTag::SwitchMissingEnumCase);
                reasons.push(format!("switch missing {}", missing.join("/")));
            }
        }
    }

    // 2. Hard preconditions (`Count != 1`, `Assert`, `Single()`, etc.).
    if has_hard_precondition(surrounding) {
        score += 25;
        tags.push(BlastRiskTag::HardPrecondition);
        reasons.push("hard precondition".to_owned());
    }

    // 3. `return null` / `return default` guard.
    if surrounding.contains("return null") || surrounding.contains("return default") {
        score += 15;
        tags.push(BlastRiskTag::NullReturnGuard);
        reasons.push("null/default return".to_owned());
    }

    // 4. Derived type / implementation / override.
    if matches!(
        relation,
        BlastRelation::DerivedTypes | BlastRelation::Implementations | BlastRelation::Overrides
    ) {
        score += 25;
        tags.push(BlastRiskTag::DerivedTypeOverride);
        reasons.push(relation.label().to_owned());
    }

    // 5. Untouched existing test.
    if is_test {
        score += 20;
        tags.push(BlastRiskTag::UntouchedTest);
        reasons.push("untouched test".to_owned());
    }

    let final_score = score.min(100) as u8;
    let tooltip = if reasons.is_empty() {
        format!(
            "Risk {} · {} · {}:{} · {}",
            final_score,
            relation.label(),
            anchor.path,
            anchor.line + 1,
            truncate_signpost(snippet, 48)
        )
    } else {
        format!(
            "Risk {} · {} · {}:{}",
            final_score,
            reasons.join(" · "),
            anchor.path,
            anchor.line + 1
        )
    };
    (final_score, tags, tooltip)
}

fn has_hard_precondition(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "Count != 1",
        "Count!=1",
        "Length != 1",
        "Length!=1",
        "Count == 1",
        "Length == 1",
        ".Single(",
        "Debug.Assert",
        "Assert.",
        "Contract.Requires",
        "ArgumentOutOfRangeException",
        "InvalidOperationException",
    ];
    PATTERNS.iter().any(|p| text.contains(p))
}

fn is_blast_candidate(e: &EntityDelta) -> bool {
    if !matches!(
        e.change,
        EntityChangeKind::Added | EntityChangeKind::Modified | EntityChangeKind::Removed
    ) {
        return false;
    }
    matches!(
        e.kind,
        EntityKind::Enum
            | EntityKind::Interface
            | EntityKind::Class
            | EntityKind::Struct
            | EntityKind::Method
            | EntityKind::Property
            | EntityKind::Event
            | EntityKind::Constructor
    )
}

fn candidate_priority(e: &EntityDelta) -> u32 {
    let mut p = 0u32;
    p += match e.kind {
        EntityKind::Enum => 100,
        EntityKind::Interface => 90,
        EntityKind::Class | EntityKind::Struct => 80,
        EntityKind::Method | EntityKind::Event => 70,
        EntityKind::Property | EntityKind::Constructor => 55,
        _ => 10,
    };
    if e.visibility.is_public_api() {
        p += 30;
    }
    if e.signature_changed {
        p += 25;
    }
    if !e.added_enum_members.is_empty() {
        p += 40;
    }
    if e.is_virtual_or_override {
        p += 20;
    }
    p + e.added_control_flow_branches.saturating_mul(5)
}

fn map_nav_kind(kind: NavigationKind) -> BlastRelation {
    match kind {
        NavigationKind::References => BlastRelation::References,
        NavigationKind::Implementations => BlastRelation::Implementations,
        NavigationKind::DerivedTypes => BlastRelation::DerivedTypes,
        NavigationKind::BaseTypes => BlastRelation::BaseTypes,
        NavigationKind::Overrides => BlastRelation::Overrides,
        NavigationKind::Definition | NavigationKind::TypeDefinition => BlastRelation::References,
    }
}

fn format_approx_reason(reason: ApproximationReason) -> String {
    match reason {
        ApproximationReason::IndexNotReady => "C# semantic index not ready".to_owned(),
        ApproximationReason::ModifiedRegion => "Modified region uses approximate lookup".to_owned(),
        ApproximationReason::ComponentUnavailable => "C# indexer component unavailable".to_owned(),
        ApproximationReason::IndexDisabled => "C# semantic index disabled".to_owned(),
        ApproximationReason::Other(s) => s.to_string(),
    }
}

fn load_file_lines<'a>(
    source: &TargetSource,
    rel_path: &str,
    changed_files: &[ChangedFile],
    cache: &'a mut HashMap<String, Vec<String>>,
) -> &'a [String] {
    if !cache.contains_key(rel_path) {
        let lines = if let Some(cf) = changed_files.iter().find(|f| f.path.as_str() == rel_path) {
            cf.new_text
                .as_deref()
                .or(cf.old_text.as_deref())
                .map(|t| t.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        } else {
            // Untouched files are read at the review target (commit tree or working disk).
            source
                .read_to_string(rel_path)
                .map(|t| t.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        };
        cache.insert(rel_path.to_owned(), lines);
    }
    cache.get(rel_path).map_or(&[], Vec::as_slice)
}

fn surrounding_window(lines: &[String], center: usize, before: usize, after: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let start = center
        .saturating_sub(before)
        .min(lines.len().saturating_sub(1));
    let end = center.saturating_add(after + 1).min(lines.len());
    lines[start..end].join("\n")
}

pub(crate) fn truncate_signpost(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
