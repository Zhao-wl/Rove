//! Core analysis engines for Rove Review Workbench (GPUI-free core crate).
//!
//! Architecture guarantees:
//! - Zero `gpui` dependency (core crate).
//! - All Git inspection is strictly read-only and respects `Workspace::rules`
//!   (`files.exclude` / `rove.files.extraExclude`) without reading `.gitignore`.
//! - Zero network calls inside `rove-review`; optional structured AI enrichment is plugged
//!   via [`ReviewAiEnricher`] (default [`NoopAiEnricher`]).
//!
//! Modules:
//! - [`model`]: Immutable review snapshot, range/target models, and Review Canvas JSON payloads.
//! - [`git_reader`]: Read-only `git2` base detection, branch commits, tree/workdir diffs & blobs.
//! - [`entity_diff`]: **F3** Entity & Refactoring-Aware Diff (`FormatOnly`, `Moved`, `Renamed`).
//! - [`layers`]: **F4** Virtual Layer Peeling (5 mutually exclusive layers + `.meta` baseline + persistence).
//! - [`heatmap`]: **F2** Deterministic 0–100 Risk Heatmap with O(log k) line lookup.
//! - [`blast_radius`]: **F5** Blast-Radius Graph (Ring 0/1/2 via `CsQueries` + `rove-search` fallback).
//! - [`canvas`]: **F1** Spatial Canvas Graph (Top-K cards, Layered DAG, clusters, focus slice, detour pull).
//! - [`sequence`]: **F6** Runtime / Behavioral Sequence Diff (`.rove-trace.json` LCS + static fallback).
//! - [`engine`]: [`ReviewEngine::analyze`] parallel orchestrator with large-branch degradation.
//! - [`ai_bridge`]: [`ReviewAiEnricher`] trait, [`NoopAiEnricher`], and [`RoveAiEnricher`].

pub mod ai_bridge;
pub mod blast_radius;
pub mod canvas;
pub mod engine;
pub mod entity_diff;
pub mod git_reader;
pub mod heatmap;
pub mod layers;
pub mod model;
pub mod sequence;

pub use ai_bridge::{
    AiBlastCandidate, AiCandidateEntity, AiFeatureFlags, BlastPrioritySuggestion,
    CanvasSelectionSuggestion, CoreSublayerSuggestion, HeatAdjustment, NoopAiEnricher,
    ReviewAiContext, ReviewAiEnhancement, ReviewAiEnricher, RoveAiEnricher, DEFAULT_AI_MAX_TOKENS,
    DEFAULT_AI_TIMEOUT_MS,
};
pub use blast_radius::{
    BlastGraph, BlastNode, BlastRadiusIndex, BlastRelation, BlastRing, BlastRiskTag,
    BlastSymbolSummary, DEFAULT_MAX_OUTER_NODES,
};
pub use canvas::{
    pull_detour_card, CanvasCard, CanvasCluster, CanvasCodeLine, CanvasEdge, CanvasEdgeKind,
    CardLineKind, DetourCardResult, SpatialGraph, DEFAULT_MAX_EXPANDED_CARDS,
};
pub use engine::{
    ReviewEngine, ReviewOptions, DEFAULT_LARGE_BRANCH_DETAILED_LIMIT,
    DEFAULT_LARGE_BRANCH_THRESHOLD,
};
pub use entity_diff::{
    is_pure_refactor_file, EntityChangeKind, EntityDelta, EntityDiff, EntityKind, RefactorFold,
    RefactorKind, Visibility,
};
pub use git_reader::{
    detect_base_commit, list_branch_commits, read_blob_at_rev, read_changes, relative_path,
    workspace_repository, CommitInfo, GitChanges, TargetSource,
};
pub use heatmap::{
    tooltip_factors, FileHeatMap, HeatFactor, HeatFactorKind, HeatFilter, HeatIndex, HeatLevel,
    LineHeatSpan, HEAT_HIGH_THRESHOLD, HEAT_MID_THRESHOLD, PURE_REFACTOR_HEAT_CAP,
};
pub use layers::{
    CoreSublayer, LayerAlert, LayerAlertKind, LayerId, RangeReviewProgress, ReviewProgressState,
    ReviewProgressStore, VirtualLayer,
};
pub use model::{
    BlastPayload, CanvasPayload, ChangeKind, ChangedFile, DiffHunk, GitRev, LineSpan, PrecisionTag,
    ReviewRange, ReviewSnapshot, ReviewTarget, SequencePayload, SourceAnchor, TextKey,
};
pub use sequence::{
    diff_recorded_trace_files, diff_recorded_traces, ActorId, RoveTrace, SequenceActor,
    SequenceDelta, SequenceDiff, SequenceEdge, SequenceSource, TraceActor, TraceCall, TracePair,
};
