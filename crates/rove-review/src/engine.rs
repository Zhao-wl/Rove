//! Unified Review Workbench orchestrator (`ReviewEngine::analyze`).
//!
//! Coordinates Git reading, F3 entity/refactor diff, F5 blast-radius graph, F4 virtual layer
//! peeling, F2 risk heatmap, optional validated AI enrichment, F1 spatial canvas graph, and
//! F6 behavioral sequence diff into a single immutable `Arc<ReviewSnapshot>`.

use crate::ai_bridge::{AiFeatureFlags, ReviewAiContext, ReviewAiEnricher};
use crate::blast_radius::{apply_ai_priorities, build_blast_radius, DEFAULT_MAX_OUTER_NODES};
use crate::canvas::{build_spatial_graph, DEFAULT_MAX_EXPANDED_CARDS};
use crate::entity_diff::{analyze_file, detect_cross_file_moves, stub_entity_diff, EntityDiff};
use crate::git_reader::{read_changes, TargetSource};
use crate::heatmap::{apply_ai_adjustments, compute_heatmap};
use crate::layers::{
    apply_core_sublayers, classify_layers, is_asset_or_meta_path, is_test_path,
    sort_core_layer_by_heat,
};
use crate::model::{ChangedFile, ReviewRange, ReviewSnapshot};
use crate::sequence::{build_sequence_diff, TracePair};
use rayon::prelude::*;
use rove_base::{Cancellation, Error, Result};
use rove_lang_cs::query::CsQueries;
use rove_workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// Default threshold above which `ReviewEngine` enters large-branch graceful degradation.
pub const DEFAULT_LARGE_BRANCH_THRESHOLD: usize = 300;
/// Number of prioritized core code files analyzed in full AST detail during large-branch degradation.
pub const DEFAULT_LARGE_BRANCH_DETAILED_LIMIT: usize = 80;

/// Configuration options for a `ReviewEngine::analyze` run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOptions {
    pub generation: u64,
    pub max_expanded_cards: usize,
    pub max_outer_nodes: usize,
    pub large_branch_threshold: usize,
    pub large_branch_detailed_limit: usize,
    pub include_untracked: bool,
    pub ai_features: AiFeatureFlags,
}

impl Default for ReviewOptions {
    fn default() -> Self {
        Self {
            generation: 1,
            max_expanded_cards: DEFAULT_MAX_EXPANDED_CARDS,
            max_outer_nodes: DEFAULT_MAX_OUTER_NODES,
            large_branch_threshold: DEFAULT_LARGE_BRANCH_THRESHOLD,
            large_branch_detailed_limit: DEFAULT_LARGE_BRANCH_DETAILED_LIMIT,
            include_untracked: true,
            ai_features: AiFeatureFlags::default(),
        }
    }
}

/// Stateless background orchestrator producing immutable `Arc<ReviewSnapshot>` instances.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReviewEngine;

impl ReviewEngine {
    /// Runs the full 6-engine branch review pipeline on a background thread.
    ///
    /// - Uses `rayon` for per-file Git diff & AST/refactoring parallelism.
    /// - Gracefully degrades on large branches (`> large_branch_threshold` files) by running
    ///   full AST analysis on the top `large_branch_detailed_limit` core code files while
    ///   still preserving 100% file coverage across layers.
    /// - Never performs network calls itself; optional structured AI enhancement is delegated to
    ///   `ai_enricher` only when `options.ai_features.any_enabled()` and strictly validated.
    #[allow(clippy::too_many_arguments)]
    pub fn analyze(
        root: &Path,
        range: &ReviewRange,
        workspace: Option<&dyn Workspace>,
        cs_queries: Option<&dyn CsQueries>,
        trace_pair: Option<&TracePair>,
        options: &ReviewOptions,
        ai_enricher: &dyn ReviewAiEnricher,
        cancel: &Cancellation,
    ) -> Result<Arc<ReviewSnapshot>> {
        cancel.check()?;

        // 1. Read Git diff (strictly filtered by Workspace::rules, never `.gitignore`).
        let git_changes = read_changes(root, range, workspace, options.include_untracked, cancel)?;
        let files = git_changes.files;
        cancel.check()?;

        // 2. Large-branch (>300 files) graceful degradation selector.
        let threshold = if options.large_branch_threshold == 0 {
            DEFAULT_LARGE_BRANCH_THRESHOLD
        } else {
            options.large_branch_threshold
        };
        let detail_limit = if options.large_branch_detailed_limit == 0 {
            DEFAULT_LARGE_BRANCH_DETAILED_LIMIT
        } else {
            options.large_branch_detailed_limit
        };
        let degraded_large_branch = files.len() > threshold;
        let detailed_indices: Option<BTreeSet<usize>> = if degraded_large_branch {
            Some(select_detailed_indices(&files, detail_limit))
        } else {
            None
        };

        // 3. F3: Per-file parallel AST entity & refactoring-aware diff via rayon.
        let mut entity_diffs: Vec<EntityDiff> = files
            .par_iter()
            .enumerate()
            .map(|(idx, file)| {
                cancel.check()?;
                if let Some(allowed) = &detailed_indices {
                    if !allowed.contains(&idx) {
                        return Ok(stub_entity_diff(file));
                    }
                }
                analyze_file(file, cancel)
            })
            .collect::<Result<Vec<_>>>()?;
        detect_cross_file_moves(&mut entity_diffs);
        cancel.check()?;

        // 4. F5: Blast-Radius Graph (Ring 0 / Ring 1 / Ring 2 + derived/enum/test signals).
        let target_source = TargetSource::for_target(root, &range.target);
        let mut blast_index = build_blast_radius(
            root,
            &target_source,
            &files,
            &entity_diffs,
            workspace,
            cs_queries,
            options.max_outer_nodes,
            cancel,
        )?;
        cancel.check()?;

        // 5. F4: Virtual Layer Peeling (100% mutually exclusive coverage + deterministic alerts).
        let mut layers = classify_layers(
            root,
            &git_changes.repo_prefix,
            &range.target,
            &files,
            &entity_diffs,
            &blast_index,
            workspace,
            cancel,
        )?;
        cancel.check()?;

        // 6. F2: Risk Heatmap Diff (deterministic 0..100 per hunk/line + file peak heat).
        let mut heat_index = compute_heatmap(&files, &entity_diffs, &layers, &blast_index);
        sort_core_layer_by_heat(&mut layers, &heat_index);
        cancel.check()?;

        // 7. Optional structured AI enrichment (zero prose, strictly validated, graceful fallback).
        let mut ai_canvas_selection = None;
        if options.ai_features.any_enabled() {
            let ai_ctx = ReviewAiContext::from_parts(
                &files,
                &entity_diffs,
                &layers,
                &heat_index,
                &blast_index,
                options.max_expanded_cards,
            );
            match ai_enricher.enrich(&ai_ctx, options.ai_features, cancel) {
                Ok(enhancement) => {
                    if options.ai_features.semantic_heat
                        && apply_ai_adjustments(
                            &mut heat_index,
                            &files,
                            &enhancement.heat_adjustments,
                        ) > 0
                    {
                        sort_core_layer_by_heat(&mut layers, &heat_index);
                    }
                    if options.ai_features.core_sublayers {
                        let _ = apply_core_sublayers(&mut layers, &enhancement.core_sublayers);
                    }
                    if options.ai_features.blast_ranking {
                        let _ =
                            apply_ai_priorities(&mut blast_index, &enhancement.blast_priorities);
                    }
                    if options.ai_features.canvas_selection {
                        ai_canvas_selection = enhancement.canvas_selection;
                    }
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => {
                    // Graceful deterministic fallback on any AI failure/timeout.
                }
            }
        }
        cancel.check()?;

        // 8. F1: Spatial Canvas Graph (Top-K cards + typed edges + Layered DAG + clusters).
        let canvas_graph = build_spatial_graph(
            &files,
            &entity_diffs,
            &layers,
            &heat_index,
            &blast_index,
            options.max_expanded_cards,
            ai_canvas_selection.as_ref(),
        );
        cancel.check()?;

        // 9. F6: Runtime / Behavioral Sequence Diff (Channel A recorded trace or Channel B static).
        let sequence_diff = build_sequence_diff(
            &files,
            &entity_diffs,
            &heat_index,
            cs_queries,
            trace_pair,
            cancel,
        )?;
        cancel.check()?;

        Ok(Arc::new(ReviewSnapshot {
            generation: options.generation,
            range: range.clone(),
            resolved_base_oid: git_changes.resolved_base_oid,
            resolved_target_key: git_changes.resolved_target_key,
            repo_prefix: git_changes.repo_prefix,
            degraded_large_branch,
            files: files.into(),
            layers: layers.into(),
            entity_diffs: entity_diffs.into(),
            heat_index: Arc::new(heat_index),
            canvas_graph: Arc::new(canvas_graph),
            blast_index: Arc::new(blast_index),
            sequence_diff: Arc::new(sequence_diff),
        }))
    }
}

fn select_detailed_indices(files: &[ChangedFile], limit: usize) -> BTreeSet<usize> {
    let mut ranked: Vec<(u32, usize)> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.is_binary)
        .map(|(idx, f)| {
            let path = f.path.as_str();
            let mut score = 0u32;
            if !is_asset_or_meta_path(path) {
                score += 1000;
            }
            if f.language.as_ref() == "csharp" {
                score += 500;
            }
            if !is_test_path(path) {
                score += 200;
            }
            score = score.saturating_add(f.added_lines.saturating_add(f.deleted_lines).min(200));
            (score, idx)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().take(limit).map(|(_, idx)| idx).collect()
}
