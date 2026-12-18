//! Optional structured AI enrichment bridge for `rove-review`.
//!
//! Strict invariant (PRD §1.2 & TECHNICAL_DESIGN §4.7.1):
//! - AI produces ONLY lightweight structured signals (`heat_adjustments`, `canvas_selection`,
//!   `core_sublayers`, `blast_priority`) — zero prose reports.
//! - Every returned path, entity ID, symbol ID, and line span is validated deterministically
//!   against the actual snapshot facts before merging; hallucinated or invalid entries are
//!   silently dropped.
//! - `NoopAiEnricher` guarantees 100% offline deterministic execution by default;
//!   `RoveAiEnricher` delegates to `rove_ai::AiService` only when explicitly enabled and
//!   silently falls back to the deterministic baseline on any provider error or offline state.

use crate::blast_radius::BlastRadiusIndex;
use crate::canvas::{derive_module_group, is_canvas_candidate_entity, DEFAULT_MAX_EXPANDED_CARDS};
use crate::entity_diff::EntityDiff;
use crate::heatmap::HeatIndex;
use crate::layers::{file_layer_map, LayerId, VirtualLayer};
use crate::model::{ChangedFile, LineSpan, ReviewSnapshot};
use rove_ai::{AiProvider, AiService, ReviewAiFeatures, StructuredRequest};
use rove_base::{Cancellation, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// Default maximum completion tokens for compact structured Review Workbench signals.
pub const DEFAULT_AI_MAX_TOKENS: u32 = 1024;
/// Default provider timeout (milliseconds) for structured Review Workbench enrichment.
pub const DEFAULT_AI_TIMEOUT_MS: u64 = 20_000;

const MAX_HEAT_ADJUSTMENTS: usize = 64;
const MAX_BLAST_PRIORITIES: usize = 64;
const MAX_REASON_WORDS: usize = 15;
const MAX_HEAT_REASON_CHARS: usize = 60;
const MAX_BLAST_REASON_CHARS: usize = 64;
const MAX_SUBLAYER_TITLE_WORDS: usize = 6;
const MAX_SUBLAYER_TITLE_CHARS: usize = 40;
const MAX_CLUSTER_NAME_WORDS: usize = 5;
const MAX_CLUSTER_NAME_CHARS: usize = 32;
const MAX_PROMPT_SIGNATURE_CHARS: usize = 120;
const MAX_PROMPT_SNIPPET_CHARS: usize = 120;

const SYSTEM_PROMPT: &str = "\
You are a code-review signal engine for Rove Review Workbench. \
Return ONLY a single compact JSON object matching the requested keys—never output prose, markdown, or reports. \
STRICT GROUNDING RULES:\n\
1. Every path, entity id, module_group, symbol_id, line, and [start, end) line span MUST match the provided input facts verbatim; never invent paths, symbols, or line numbers.\n\
2. heat_adjustments: [{\"path\":string,\"lines\":{\"start\":int,\"end\":int},\"delta\":int(-40..40),\"reason\":string}] where lines is contained within a provided candidate_entities span.\n\
3. canvas_selection: {\"selected_card_ids\":[string],\"cluster_names\":{module_group:string}} with at most max_expanded_cards ids from candidate_entities.\n\
4. core_sublayers: [{\"id\":string,\"title\":string,\"files\":[string]}] with >=2 disjoint groups covering 100% of core_logic_files.\n\
5. blast_priority: [{\"symbol_id\":string,\"path\":string,\"line\":int,\"priority_boost\":int(-30..35),\"reason\":string}] matching exact (symbol_id,path,line) entries in blast_candidates.\n\
6. Keep every reason concise (<=15 words, single line, hover tooltip style) and every title/cluster name <=4 words.";

/// Per-feature opt-in flags matching `rove.ai.reviewFeatures`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiFeatureFlags {
    pub canvas_selection: bool,
    pub semantic_heat: bool,
    pub core_sublayers: bool,
    pub blast_ranking: bool,
}

impl AiFeatureFlags {
    pub const fn all() -> Self {
        Self {
            canvas_selection: true,
            semantic_heat: true,
            core_sublayers: true,
            blast_ranking: true,
        }
    }

    pub const fn any_enabled(self) -> bool {
        self.canvas_selection || self.semantic_heat || self.core_sublayers || self.blast_ranking
    }

    /// Returns flags enabled in both `self` and `other`.
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            canvas_selection: self.canvas_selection && other.canvas_selection,
            semantic_heat: self.semantic_heat && other.semantic_heat,
            core_sublayers: self.core_sublayers && other.core_sublayers,
            blast_ranking: self.blast_ranking && other.blast_ranking,
        }
    }
}

impl From<ReviewAiFeatures> for AiFeatureFlags {
    fn from(value: ReviewAiFeatures) -> Self {
        Self {
            canvas_selection: value.canvas_selection,
            semantic_heat: value.semantic_heat,
            core_sublayers: value.core_sublayers,
            blast_ranking: value.blast_ranking,
        }
    }
}

impl From<AiFeatureFlags> for ReviewAiFeatures {
    fn from(value: AiFeatureFlags) -> Self {
        Self {
            canvas_selection: value.canvas_selection,
            semantic_heat: value.semantic_heat,
            core_sublayers: value.core_sublayers,
            blast_ranking: value.blast_ranking,
        }
    }
}

/// Candidate entity metadata passed to the AI enricher (never full prose).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCandidateEntity {
    pub id: String,
    pub path: String,
    pub name: String,
    pub signature: String,
    pub lines: LineSpan,
    pub deterministic_heat: u8,
    pub module_group: String,
}

/// Candidate Ring 2 consumer metadata passed to the AI enricher.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiBlastCandidate {
    pub symbol_id: String,
    pub path: String,
    pub line: u32,
    pub deterministic_risk: u8,
    pub snippet: String,
}

/// Read-only structured snapshot summary supplied to `ReviewAiEnricher::enrich`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewAiContext {
    pub changed_files: Vec<String>,
    pub core_logic_files: Vec<String>,
    pub candidate_entities: Vec<AiCandidateEntity>,
    pub blast_candidates: Vec<AiBlastCandidate>,
    pub max_expanded_cards: usize,
}

impl ReviewAiContext {
    /// Extracts compact deterministic review facts from an immutable [`ReviewSnapshot`].
    pub fn from_snapshot(snapshot: &ReviewSnapshot, max_expanded_cards: usize) -> Self {
        Self::from_parts(
            &snapshot.files,
            &snapshot.entity_diffs,
            &snapshot.layers,
            &snapshot.heat_index,
            &snapshot.blast_index,
            max_expanded_cards,
        )
    }

    pub(crate) fn from_parts(
        files: &[ChangedFile],
        entity_diffs: &[EntityDiff],
        layers: &[VirtualLayer],
        heat_index: &HeatIndex,
        blast_index: &BlastRadiusIndex,
        max_expanded_cards: usize,
    ) -> Self {
        let changed_files: Vec<String> = files.iter().map(|f| f.path.as_str().to_owned()).collect();
        let core_logic_files = layers
            .iter()
            .find(|l| l.id == LayerId::CoreLogic)
            .map(|l| l.files.clone())
            .unwrap_or_default();
        let layer_by_path = file_layer_map(layers);

        let mut candidate_entities = Vec::new();
        for diff in entity_diffs {
            let layer = layer_by_path
                .get(diff.path.as_str())
                .copied()
                .unwrap_or(LayerId::CoreLogic);
            if matches!(
                layer,
                LayerId::AssetsAndMeta | LayerId::GeneratedAndRefactor
            ) {
                continue;
            }
            for ent in &diff.entities {
                if !is_canvas_candidate_entity(ent, diff) {
                    continue;
                }
                let lines = ent
                    .new_lines
                    .or(ent.old_lines)
                    .unwrap_or(LineSpan::new(0, 1));
                let heat = heat_index
                    .file(&diff.path)
                    .map(|fm| {
                        fm.spans_in_range(lines.start, lines.end)
                            .iter()
                            .map(|s| s.score)
                            .max()
                            .unwrap_or(fm.peak_score)
                    })
                    .unwrap_or(0);
                let module_group = derive_module_group(&diff.path, ent.namespace.as_deref());
                candidate_entities.push(AiCandidateEntity {
                    id: ent.id.clone(),
                    path: diff.path.clone(),
                    name: ent.qualified_name.clone(),
                    signature: ent.signature.clone(),
                    lines,
                    deterministic_heat: heat,
                    module_group,
                });
            }
        }
        candidate_entities.sort_by(|a, b| {
            b.deterministic_heat
                .cmp(&a.deterministic_heat)
                .then_with(|| a.id.cmp(&b.id))
        });
        candidate_entities.truncate(64);

        let mut blast_candidates = Vec::new();
        for graph in blast_index.graphs.iter().take(6) {
            for node in graph.outer_nodes.iter().take(15) {
                blast_candidates.push(AiBlastCandidate {
                    symbol_id: graph.symbol_id.clone(),
                    path: node.path.clone(),
                    line: node.anchor.line,
                    deterministic_risk: node.risk_score,
                    snippet: node.snippet.clone(),
                });
            }
        }

        Self {
            changed_files,
            core_logic_files,
            candidate_entities,
            blast_candidates,
            max_expanded_cards: if max_expanded_cards == 0 {
                DEFAULT_MAX_EXPANDED_CARDS
            } else {
                max_expanded_cards
            },
        }
    }
}

/// Structured heat score adjustment for a specific changed line span (F2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatAdjustment {
    pub path: String,
    pub lines: LineSpan,
    /// Signed score adjustment (clamped during validation).
    pub delta: i16,
    /// Concise hover tooltip signpost (<= 15 words / short phrase, no prose).
    pub reason: String,
}

/// Structured architecture-backbone card curation for Spatial Canvas (F1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSelectionSuggestion {
    pub selected_card_ids: Vec<String>,
    /// Optional human-friendly cluster display names keyed by deterministic `module_group`.
    #[serde(default)]
    pub cluster_names: BTreeMap<String, String>,
}

/// Structured business sublayer subdivision when CoreLogic > 10 files (F4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreSublayerSuggestion {
    pub id: String,
    pub title: String,
    pub files: Vec<String>,
}

/// Structured risk boost for an untouched Ring 2 consumer (F5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastPrioritySuggestion {
    pub symbol_id: String,
    pub path: String,
    pub line: u32,
    pub priority_boost: i16,
    pub reason: String,
}

/// Combined structured output returned by an AI enricher.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewAiEnhancement {
    #[serde(default)]
    pub heat_adjustments: Vec<HeatAdjustment>,
    #[serde(default)]
    pub canvas_selection: Option<CanvasSelectionSuggestion>,
    #[serde(default)]
    pub core_sublayers: Vec<CoreSublayerSuggestion>,
    #[serde(default)]
    pub blast_priorities: Vec<BlastPrioritySuggestion>,
}

/// Pluggable AI enrichment trait. Wired to `rove-ai` via [`RoveAiEnricher`].
pub trait ReviewAiEnricher: Send + Sync {
    fn enrich(
        &self,
        context: &ReviewAiContext,
        features: AiFeatureFlags,
        cancel: &Cancellation,
    ) -> Result<ReviewAiEnhancement>;
}

/// Default offline enricher that performs no network/CLI calls and returns no overrides.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopAiEnricher;

impl ReviewAiEnricher for NoopAiEnricher {
    fn enrich(
        &self,
        _context: &ReviewAiContext,
        _features: AiFeatureFlags,
        cancel: &Cancellation,
    ) -> Result<ReviewAiEnhancement> {
        cancel.check()?;
        Ok(ReviewAiEnhancement::default())
    }
}

/// Concrete [`ReviewAiEnricher`] backed by [`rove_ai::AiService`].
///
/// Builds a compact JSON prompt strictly from deterministic review snapshot facts, parses and
/// validates `heat_adjustments`, `canvas_selection`, `core_sublayers`, and `blast_priority`,
/// rejects any hallucinated path/line/symbol, and silently falls back to an empty enhancement
/// when AI is disabled, offline, or returns an error/invalid payload.
#[derive(Clone)]
pub struct RoveAiEnricher {
    service: Arc<AiService>,
    max_tokens: u32,
    timeout_ms: u64,
}

impl fmt::Debug for RoveAiEnricher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoveAiEnricher")
            .field("enabled", &self.service.is_enabled())
            .field("active_profile", &self.service.config().active_profile)
            .field("max_tokens", &self.max_tokens)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl RoveAiEnricher {
    /// Creates an enricher backed by the provided [`AiService`].
    pub fn new(service: impl Into<Arc<AiService>>) -> Self {
        Self {
            service: service.into(),
            max_tokens: DEFAULT_AI_MAX_TOKENS,
            timeout_ms: DEFAULT_AI_TIMEOUT_MS,
        }
    }

    /// Creates an enricher using default `%APPDATA%\Rove\` AI configuration and DPAPI secret store.
    pub fn from_default_paths() -> Self {
        Self::new(AiService::from_default_paths())
    }

    /// Overrides the completion token and timeout budgets.
    pub fn with_limits(mut self, max_tokens: u32, timeout_ms: u64) -> Self {
        if max_tokens > 0 {
            self.max_tokens = max_tokens;
        }
        if timeout_ms > 0 {
            self.timeout_ms = timeout_ms;
        }
        self
    }

    /// Returns a reference to the underlying [`AiService`].
    pub fn service(&self) -> &AiService {
        &self.service
    }

    /// Convenience helper that extracts deterministic facts from `snapshot` and runs [`Self::enrich`].
    pub fn enrich_snapshot(
        &self,
        snapshot: &ReviewSnapshot,
        features: AiFeatureFlags,
        max_expanded_cards: usize,
        cancel: &Cancellation,
    ) -> Result<ReviewAiEnhancement> {
        let context = ReviewAiContext::from_snapshot(snapshot, max_expanded_cards);
        self.enrich(&context, features, cancel)
    }

    /// Builds the compact JSON-only [`StructuredRequest`] from deterministic review facts.
    pub fn build_request(
        context: &ReviewAiContext,
        features: AiFeatureFlags,
        max_tokens: u32,
        timeout_ms: u64,
    ) -> StructuredRequest {
        let effective = active_features(context, features);
        let mut requested = Vec::new();
        if effective.semantic_heat {
            requested.push(Value::String("heat_adjustments".to_owned()));
        }
        if effective.canvas_selection {
            requested.push(Value::String("canvas_selection".to_owned()));
        }
        if effective.core_sublayers {
            requested.push(Value::String("core_sublayers".to_owned()));
        }
        if effective.blast_ranking {
            requested.push(Value::String("blast_priority".to_owned()));
        }

        let max_cards = effective_max_cards(context);
        let mut payload = Map::new();
        payload.insert("requested".to_owned(), Value::Array(requested));
        payload.insert("max_expanded_cards".to_owned(), Value::from(max_cards));

        if effective.semantic_heat || effective.canvas_selection {
            let entities: Vec<Value> = context
                .candidate_entities
                .iter()
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "path": e.path,
                        "name": e.name,
                        "signature": truncate_single_line(&e.signature, MAX_PROMPT_SIGNATURE_CHARS),
                        "lines": { "start": e.lines.start, "end": e.lines.end },
                        "deterministic_heat": e.deterministic_heat,
                        "module_group": e.module_group,
                    })
                })
                .collect();
            payload.insert("candidate_entities".to_owned(), Value::Array(entities));
        }

        if effective.core_sublayers {
            let core_files: Vec<Value> = context
                .core_logic_files
                .iter()
                .cloned()
                .map(Value::String)
                .collect();
            payload.insert("core_logic_files".to_owned(), Value::Array(core_files));
        }

        if effective.blast_ranking {
            let blasts: Vec<Value> = context
                .blast_candidates
                .iter()
                .map(|b| {
                    serde_json::json!({
                        "symbol_id": b.symbol_id,
                        "path": b.path,
                        "line": b.line,
                        "deterministic_risk": b.deterministic_risk,
                        "snippet": truncate_single_line(&b.snippet, MAX_PROMPT_SNIPPET_CHARS),
                    })
                })
                .collect();
            payload.insert("blast_candidates".to_owned(), Value::Array(blasts));
        }

        let user_prompt = Value::Object(payload).to_string();
        StructuredRequest {
            system_prompt: SYSTEM_PROMPT.to_owned(),
            user_prompt,
            max_tokens: if max_tokens == 0 {
                DEFAULT_AI_MAX_TOKENS
            } else {
                max_tokens
            },
            timeout_ms: if timeout_ms == 0 {
                DEFAULT_AI_TIMEOUT_MS
            } else {
                timeout_ms
            },
        }
    }

    /// Parses raw model JSON and strictly validates every path, line span, entity ID, module
    /// group, and Ring 2 symbol target against `context`, silently dropping hallucinated entries.
    pub fn parse_and_validate(
        raw: &Value,
        context: &ReviewAiContext,
        features: AiFeatureFlags,
    ) -> ReviewAiEnhancement {
        let effective = active_features(context, features);
        if !effective.any_enabled() {
            return ReviewAiEnhancement::default();
        }

        let unwrapped;
        let root_obj = match raw {
            Value::Object(map) => map,
            Value::String(text) => match rove_ai::extract_json_value(text) {
                Ok(Value::Object(map)) => {
                    unwrapped = map;
                    &unwrapped
                }
                _ => return ReviewAiEnhancement::default(),
            },
            _ => return ReviewAiEnhancement::default(),
        };

        let heat_adjustments = if effective.semantic_heat {
            validate_heat_adjustments(root_obj, context)
        } else {
            Vec::new()
        };

        let canvas_selection = if effective.canvas_selection {
            validate_canvas_selection(root_obj, context)
        } else {
            None
        };

        let core_sublayers = if effective.core_sublayers {
            validate_core_sublayers(root_obj, context)
        } else {
            Vec::new()
        };

        let blast_priorities = if effective.blast_ranking {
            validate_blast_priorities(root_obj, context)
        } else {
            Vec::new()
        };

        ReviewAiEnhancement {
            heat_adjustments,
            canvas_selection,
            core_sublayers,
            blast_priorities,
        }
    }
}

impl ReviewAiEnricher for RoveAiEnricher {
    fn enrich(
        &self,
        context: &ReviewAiContext,
        features: AiFeatureFlags,
        cancel: &Cancellation,
    ) -> Result<ReviewAiEnhancement> {
        cancel.check()?;
        if !self.service.is_enabled() {
            return Ok(ReviewAiEnhancement::default());
        }

        let service_features = AiFeatureFlags::from(*self.service.features());
        let effective = active_features(context, features.intersect(service_features));
        if !effective.any_enabled() {
            return Ok(ReviewAiEnhancement::default());
        }

        let req = Self::build_request(context, effective, self.max_tokens, self.timeout_ms);
        match self.service.complete_json(&req, cancel) {
            Ok(raw) => Ok(Self::parse_and_validate(&raw, context, effective)),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(_) => {
                // Silent deterministic fallback when provider is offline, disabled, timed out,
                // or emits invalid output.
                Ok(ReviewAiEnhancement::default())
            }
        }
    }
}

// ------------------------------------------------------------------ Deterministic Validators

fn active_features(context: &ReviewAiContext, requested: AiFeatureFlags) -> AiFeatureFlags {
    AiFeatureFlags {
        canvas_selection: requested.canvas_selection && !context.candidate_entities.is_empty(),
        semantic_heat: requested.semantic_heat && !context.candidate_entities.is_empty(),
        core_sublayers: requested.core_sublayers && context.core_logic_files.len() > 10,
        blast_ranking: requested.blast_ranking && !context.blast_candidates.is_empty(),
    }
}

fn effective_max_cards(context: &ReviewAiContext) -> usize {
    if context.max_expanded_cards == 0 {
        DEFAULT_MAX_EXPANDED_CARDS
    } else {
        context.max_expanded_cards
    }
}

fn validate_heat_adjustments(
    root: &Map<String, Value>,
    context: &ReviewAiContext,
) -> Vec<HeatAdjustment> {
    let Some(items) = get_array(root, &["heat_adjustments", "heatAdjustments"]) else {
        return Vec::new();
    };

    let changed_files: HashMap<String, String> = context
        .changed_files
        .iter()
        .map(|p| (normalize_rel_path(p), p.clone()))
        .collect();
    let mut entity_spans_by_path: HashMap<String, Vec<LineSpan>> = HashMap::new();
    for ent in &context.candidate_entities {
        if !ent.lines.is_empty() {
            entity_spans_by_path
                .entry(normalize_rel_path(&ent.path))
                .or_default()
                .push(ent.lines);
        }
    }

    let mut seen: HashSet<(String, u32, u32)> = HashSet::new();
    let mut out = Vec::new();

    for item in items {
        if out.len() >= MAX_HEAT_ADJUSTMENTS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(raw_path) = get_str(obj, &["path"]) else {
            continue;
        };
        let norm_path = normalize_rel_path(raw_path);
        let Some(canonical_path) = changed_files.get(&norm_path) else {
            continue;
        };
        let Some(lines) = parse_line_span(obj) else {
            continue;
        };
        let Some(valid_spans) = entity_spans_by_path.get(&norm_path) else {
            continue;
        };
        // Reject any line span not grounded inside an actual candidate entity span.
        if !valid_spans
            .iter()
            .any(|ent_span| lines.start >= ent_span.start && lines.end <= ent_span.end)
        {
            continue;
        }
        let Some(raw_delta) = get_i64(obj, &["delta", "score_delta", "scoreDelta", "adjustment"])
        else {
            continue;
        };
        let delta = raw_delta.clamp(-40, 40) as i16;
        if delta == 0 {
            continue;
        }
        if !seen.insert((canonical_path.clone(), lines.start, lines.end)) {
            continue;
        }
        let reason = get_str(obj, &["reason"])
            .map(|s| sanitize_signpost(s, MAX_REASON_WORDS, MAX_HEAT_REASON_CHARS))
            .unwrap_or_default();

        out.push(HeatAdjustment {
            path: canonical_path.clone(),
            lines,
            delta,
            reason,
        });
    }

    out
}

fn validate_canvas_selection(
    root: &Map<String, Value>,
    context: &ReviewAiContext,
) -> Option<CanvasSelectionSuggestion> {
    let obj = get_object(root, &["canvas_selection", "canvasSelection"])?;

    let valid_ids: HashSet<&str> = context
        .candidate_entities
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    let valid_groups: HashSet<&str> = context
        .candidate_entities
        .iter()
        .map(|e| e.module_group.as_str())
        .collect();
    let max_cards = effective_max_cards(context);

    let mut selected_card_ids = Vec::new();
    let mut seen_ids: HashSet<&str> = HashSet::new();
    if let Some(arr) = get_array(obj, &["selected_card_ids", "selectedCardIds"]) {
        for item in arr {
            if selected_card_ids.len() >= max_cards {
                break;
            }
            let Some(id) = item.as_str().map(str::trim) else {
                continue;
            };
            if valid_ids.contains(id) && seen_ids.insert(id) {
                selected_card_ids.push(id.to_owned());
            }
        }
    }

    let mut cluster_names = BTreeMap::new();
    if let Some(names_obj) = get_object(obj, &["cluster_names", "clusterNames"]) {
        for (group, label_val) in names_obj {
            if !valid_groups.contains(group.as_str()) {
                continue;
            }
            let Some(raw_label) = label_val.as_str() else {
                continue;
            };
            let clean =
                sanitize_signpost(raw_label, MAX_CLUSTER_NAME_WORDS, MAX_CLUSTER_NAME_CHARS);
            if !clean.is_empty() {
                cluster_names.insert(group.clone(), clean);
            }
        }
    }

    if selected_card_ids.is_empty() && cluster_names.is_empty() {
        None
    } else {
        Some(CanvasSelectionSuggestion {
            selected_card_ids,
            cluster_names,
        })
    }
}

fn validate_core_sublayers(
    root: &Map<String, Value>,
    context: &ReviewAiContext,
) -> Vec<CoreSublayerSuggestion> {
    if context.core_logic_files.len() <= 10 {
        return Vec::new();
    }
    let Some(items) = get_array(root, &["core_sublayers", "coreSublayers"]) else {
        return Vec::new();
    };
    if items.len() < 2 {
        return Vec::new();
    }

    let expected: HashMap<String, String> = context
        .core_logic_files
        .iter()
        .map(|p| (normalize_rel_path(p), p.clone()))
        .collect();
    let mut covered: BTreeSet<String> = BTreeSet::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut validated = Vec::with_capacity(items.len());

    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Vec::new();
        };
        let Some(raw_title) = get_str(obj, &["title", "name"]) else {
            return Vec::new();
        };
        let title = sanitize_signpost(
            raw_title,
            MAX_SUBLAYER_TITLE_WORDS,
            MAX_SUBLAYER_TITLE_CHARS,
        );
        if title.is_empty() {
            return Vec::new();
        }
        let Some(file_vals) = get_array(obj, &["files"]) else {
            return Vec::new();
        };
        if file_vals.is_empty() {
            return Vec::new();
        }

        let mut files = Vec::with_capacity(file_vals.len());
        for fv in file_vals {
            let Some(raw_path) = fv.as_str() else {
                return Vec::new();
            };
            let norm = normalize_rel_path(raw_path);
            let Some(canonical) = expected.get(&norm) else {
                return Vec::new();
            };
            if !covered.insert(canonical.clone()) {
                return Vec::new();
            }
            files.push(canonical.clone());
        }

        let candidate_id = get_str(obj, &["id"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let id = match candidate_id {
            Some(id) if used_ids.insert(id.clone()) => id,
            _ => {
                let mut seq = idx + 1;
                loop {
                    let generated = format!("core-sublayer-{seq}");
                    if used_ids.insert(generated.clone()) {
                        break generated;
                    }
                    seq += 1;
                }
            }
        };

        validated.push(CoreSublayerSuggestion { id, title, files });
    }

    if covered.len() != expected.len() {
        return Vec::new();
    }

    validated
}

fn validate_blast_priorities(
    root: &Map<String, Value>,
    context: &ReviewAiContext,
) -> Vec<BlastPrioritySuggestion> {
    let Some(items) = get_array(
        root,
        &[
            "blast_priority",
            "blastPriority",
            "blast_priorities",
            "blastPriorities",
        ],
    ) else {
        return Vec::new();
    };

    let valid_targets: HashMap<(String, String, u32), (String, String)> = context
        .blast_candidates
        .iter()
        .map(|b| {
            (
                (b.symbol_id.clone(), normalize_rel_path(&b.path), b.line),
                (b.symbol_id.clone(), b.path.clone()),
            )
        })
        .collect();

    let mut seen: HashSet<(String, String, u32)> = HashSet::new();
    let mut out = Vec::new();

    for item in items {
        if out.len() >= MAX_BLAST_PRIORITIES {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(raw_symbol_id) = get_str(obj, &["symbol_id", "symbolId"]) else {
            continue;
        };
        let Some(raw_path) = get_str(obj, &["path"]) else {
            continue;
        };
        let Some(line) = get_u32(obj, &["line"]) else {
            continue;
        };
        let key = (
            raw_symbol_id.trim().to_owned(),
            normalize_rel_path(raw_path),
            line,
        );
        let Some((canonical_symbol_id, canonical_path)) = valid_targets.get(&key) else {
            continue;
        };
        let Some(raw_boost) = get_i64(obj, &["priority_boost", "priorityBoost", "boost", "delta"])
        else {
            continue;
        };
        let priority_boost = raw_boost.clamp(-30, 35) as i16;
        if priority_boost == 0 {
            continue;
        }
        if !seen.insert((canonical_symbol_id.clone(), canonical_path.clone(), line)) {
            continue;
        }
        let reason = get_str(obj, &["reason"])
            .map(|s| sanitize_signpost(s, MAX_REASON_WORDS, MAX_BLAST_REASON_CHARS))
            .unwrap_or_default();

        out.push(BlastPrioritySuggestion {
            symbol_id: canonical_symbol_id.clone(),
            path: canonical_path.clone(),
            line,
            priority_boost,
            reason,
        });
    }

    out
}

// ------------------------------------------------------------------ Parsing & Sanitization Helpers

fn get_field<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| map.get(*k))
}

fn get_str<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    get_field(map, keys)?.as_str()
}

fn get_array<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Vec<Value>> {
    get_field(map, keys)?.as_array()
}

fn get_object<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    get_field(map, keys)?.as_object()
}

fn get_i64(map: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    get_field(map, keys)?.as_i64()
}

fn get_u32(map: &Map<String, Value>, keys: &[&str]) -> Option<u32> {
    let v = get_field(map, keys)?.as_u64()?;
    u32::try_from(v).ok()
}

fn parse_line_span(obj: &Map<String, Value>) -> Option<LineSpan> {
    let val = get_field(obj, &["lines", "line_range", "lineRange"])?;
    let (start, end) = match val {
        Value::Object(m) => {
            let s = get_u32(m, &["start", "startLine", "start_line"])?;
            let e = get_u32(m, &["end", "endLine", "end_line"])?;
            (s, e)
        }
        Value::Array(arr) if arr.len() == 2 => {
            let s = u32::try_from(arr[0].as_u64()?).ok()?;
            let e = u32::try_from(arr[1].as_u64()?).ok()?;
            (s, e)
        }
        _ => return None,
    };
    if start >= end {
        return None;
    }
    Some(LineSpan::new(start, end))
}

fn normalize_rel_path(raw: &str) -> String {
    let mut normalized = raw.trim().replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_owned();
    }
    normalized
}

fn truncate_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

fn sanitize_signpost(raw: &str, max_words: usize, max_chars: usize) -> String {
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.is_empty() || max_words == 0 || max_chars == 0 {
        return String::new();
    }
    let truncated_by_words = words.len() > max_words;
    let joined = words[..words.len().min(max_words)].join(" ");
    let char_count = joined.chars().count();
    if char_count <= max_chars && !truncated_by_words {
        return joined;
    }
    let keep = if char_count >= max_chars {
        max_chars.saturating_sub(1)
    } else {
        char_count
    };
    let mut out: String = joined.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    if max_chars > 0 {
        out.push('…');
    }
    out
}

// ------------------------------------------------------------------ Unit Tests

#[cfg(test)]
mod tests {
    use super::*;
    use rove_ai::{AiConfig, MockAiProvider, ProbeReport};
    use serde_json::json;
    use std::sync::Mutex;

    fn ok_probe() -> ProbeReport {
        ProbeReport {
            ok: true,
            latency_ms: 12,
            resolved_path_or_url: "mock://ai".into(),
            detected_model: Some("mock-review".into()),
            auth_summary: "mock".into(),
            diagnostic: None,
        }
    }

    fn enabled_service(provider: Arc<dyn AiProvider>) -> AiService {
        let cfg = AiConfig {
            enabled: true,
            ..AiConfig::default()
        };
        AiService::with_provider(cfg, provider)
    }

    fn rich_context(core_count: usize) -> ReviewAiContext {
        let core_logic_files: Vec<String> = (0..core_count)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let mut changed_files = core_logic_files.clone();
        changed_files.push("Assets/Scripts/ResearchTab.cs".to_owned());

        ReviewAiContext {
            changed_files,
            core_logic_files,
            candidate_entities: vec![
                AiCandidateEntity {
                    id: "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply".into(),
                    path: "Assets/Scripts/Core0.cs".into(),
                    name: "Core0.Apply".into(),
                    signature: "public void Apply(int delta)".into(),
                    lines: LineSpan::new(10, 28),
                    deterministic_heat: 75,
                    module_group: "Game.Core".into(),
                },
                AiCandidateEntity {
                    id: "Assets/Scripts/Core1.cs::Game.Core.Core1.Sync".into(),
                    path: "Assets/Scripts/Core1.cs".into(),
                    name: "Core1.Sync".into(),
                    signature: "public void Sync()".into(),
                    lines: LineSpan::new(5, 18),
                    deterministic_heat: 60,
                    module_group: "Game.Core".into(),
                },
                AiCandidateEntity {
                    id: "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab".into(),
                    path: "Assets/Scripts/ResearchTab.cs".into(),
                    name: "ResearchTab".into(),
                    signature: "public enum ResearchTab".into(),
                    lines: LineSpan::new(1, 8),
                    deterministic_heat: 85,
                    module_group: "Game.Contracts".into(),
                },
            ],
            blast_candidates: vec![
                AiBlastCandidate {
                    symbol_id: "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab".into(),
                    path: "Assets/UI/TabRenderer.cs".into(),
                    line: 42,
                    deterministic_risk: 65,
                    snippet: "switch (tab) { case ResearchTab.Tech: break; }".into(),
                },
                AiBlastCandidate {
                    symbol_id: "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply".into(),
                    path: "Assets/Battle/TurnLoop.cs".into(),
                    line: 19,
                    deterministic_risk: 45,
                    snippet: "core.Apply(damage);".into(),
                },
            ],
            max_expanded_cards: 2,
        }
    }

    #[test]
    fn rove_ai_enricher_builds_compact_prompt_and_validates_all_four_signals() {
        let ctx = rich_context(12);
        let captured = Arc::new(Mutex::new(None::<StructuredRequest>));
        let captured_clone = captured.clone();

        let group_a: Vec<String> = (0..6)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let group_b: Vec<String> = (6..12)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();

        let mock = Arc::new(MockAiProvider::with_handler(Ok(ok_probe()), move |req| {
            *captured_clone.lock().unwrap() = Some(req.clone());
            Ok(json!({
                "heat_adjustments": [
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 12, "end": 20 },
                        "delta": 20,
                        "reason": "unbounded state mutation under retry"
                    }
                ],
                "canvas_selection": {
                    "selected_card_ids": [
                        "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab",
                        "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply"
                    ],
                    "cluster_names": {
                        "Game.Core": "Core State"
                    }
                },
                "core_sublayers": [
                    { "id": "state", "title": "State Engine", "files": group_a },
                    { "id": "sync", "title": "Sync Pipeline", "files": group_b }
                ],
                "blast_priority": [
                    {
                        "symbol_id": "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab",
                        "path": "Assets/UI/TabRenderer.cs",
                        "line": 42,
                        "priority_boost": 25,
                        "reason": "switch omits new enum case"
                    }
                ]
            }))
        }));

        let enricher = RoveAiEnricher::new(enabled_service(mock.clone())).with_limits(512, 8_000);
        let cancel = Cancellation::default();
        let result = enricher
            .enrich(&ctx, AiFeatureFlags::all(), &cancel)
            .unwrap();

        assert_eq!(mock.complete_calls(), 1);

        // Verify compact JSON prompt structure and limits.
        let req = captured.lock().unwrap().clone().expect("request captured");
        assert_eq!(req.max_tokens, 512);
        assert_eq!(req.timeout_ms, 8_000);
        assert!(req
            .system_prompt
            .contains("ONLY a single compact JSON object"));
        let prompt_json: Value = serde_json::from_str(&req.user_prompt).expect("valid JSON prompt");
        assert_eq!(prompt_json["max_expanded_cards"], 2);
        assert_eq!(prompt_json["requested"].as_array().unwrap().len(), 4);
        assert_eq!(
            prompt_json["candidate_entities"].as_array().unwrap().len(),
            3
        );
        assert_eq!(
            prompt_json["core_logic_files"].as_array().unwrap().len(),
            12
        );
        assert_eq!(prompt_json["blast_candidates"].as_array().unwrap().len(), 2);

        // Verify all 4 validated signals.
        assert_eq!(result.heat_adjustments.len(), 1);
        assert_eq!(result.heat_adjustments[0].path, "Assets/Scripts/Core0.cs");
        assert_eq!(result.heat_adjustments[0].lines, LineSpan::new(12, 20));
        assert_eq!(result.heat_adjustments[0].delta, 20);
        assert_eq!(
            result.heat_adjustments[0].reason,
            "unbounded state mutation under retry"
        );

        let canvas = result.canvas_selection.expect("canvas_selection");
        assert_eq!(
            canvas.selected_card_ids,
            vec![
                "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab",
                "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply"
            ]
        );
        assert_eq!(
            canvas.cluster_names.get("Game.Core").map(String::as_str),
            Some("Core State")
        );

        assert_eq!(result.core_sublayers.len(), 2);
        assert_eq!(result.core_sublayers[0].id, "state");
        assert_eq!(result.core_sublayers[0].files.len(), 6);
        assert_eq!(result.core_sublayers[1].id, "sync");
        assert_eq!(result.core_sublayers[1].files.len(), 6);

        assert_eq!(result.blast_priorities.len(), 1);
        assert_eq!(result.blast_priorities[0].path, "Assets/UI/TabRenderer.cs");
        assert_eq!(result.blast_priorities[0].line, 42);
        assert_eq!(result.blast_priorities[0].priority_boost, 25);
        assert_eq!(
            result.blast_priorities[0].reason,
            "switch omits new enum case"
        );
    }

    #[test]
    fn rove_ai_enricher_rejects_hallucinated_paths_lines_symbols_and_clamps_values() {
        let ctx = rich_context(12);
        let partial_group_a: Vec<String> = (0..5)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let hallucinated_group_b = vec![
            "Assets/Scripts/Core5.cs".to_owned(),
            "Assets/Scripts/Core6.cs".to_owned(),
            "Assets/Scripts/HallucinatedCore.cs".to_owned(),
        ];

        let mock = Arc::new(MockAiProvider::new(
            Ok(ok_probe()),
            Ok(json!({
                "heat_adjustments": [
                    // Valid, but oversized delta and prose reason -> clamped & sanitized.
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 10, "end": 18 },
                        "delta": 250,
                        "reason": "This is a verbose multi-line prose paragraph\nexplaining twenty unnecessary words that must be trimmed into a concise hover tooltip signpost immediately"
                    },
                    // Duplicate of the valid span above -> deduplicated.
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 10, "end": 18 },
                        "delta": 15,
                        "reason": "duplicate"
                    },
                    // Hallucinated file path -> rejected.
                    {
                        "path": "Assets/Scripts/DoesNotExist.cs",
                        "lines": { "start": 0, "end": 5 },
                        "delta": 30,
                        "reason": "fabricated file"
                    },
                    // Real file, hallucinated out-of-range lines -> rejected.
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 500, "end": 510 },
                        "delta": 30,
                        "reason": "line 500 does not exist"
                    },
                    // Real file, partially extends past entity end (28) -> rejected.
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 12, "end": 99 },
                        "delta": 20,
                        "reason": "overshoots entity"
                    },
                    // Real file, inverted span -> rejected.
                    {
                        "path": "Assets/Scripts/Core0.cs",
                        "lines": { "start": 20, "end": 12 },
                        "delta": 20,
                        "reason": "inverted"
                    },
                    // Real file, zero delta -> ignored.
                    {
                        "path": "Assets/Scripts/Core1.cs",
                        "lines": { "start": 5, "end": 10 },
                        "delta": 0,
                        "reason": "no-op"
                    }
                ],
                "canvas_selection": {
                    "selected_card_ids": [
                        "Assets/Scripts/Ghost.cs::Ghost.Method",
                        "Assets/Scripts/Core1.cs::Game.Core.Core1.Sync",
                        "Assets/Scripts/Core1.cs::Game.Core.Core1.Sync",
                        "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "Assets/Scripts/ResearchTab.cs::Game.Contracts.ResearchTab"
                    ],
                    "cluster_names": {
                        "Game.Hallucinated": "Ghost Module",
                        "Game.Core": "   Core   Engine   "
                    }
                },
                "core_sublayers": [
                    { "id": "a", "title": "Group A", "files": partial_group_a },
                    { "id": "b", "title": "Group B", "files": hallucinated_group_b }
                ],
                "blast_priority": [
                    // Valid -> kept with boost clamped to 35.
                    {
                        "symbol_id": "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "path": "Assets/Battle/TurnLoop.cs",
                        "line": 19,
                        "priority_boost": 120,
                        "reason": "hot frame loop caller"
                    },
                    // Duplicate -> dropped.
                    {
                        "symbol_id": "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "path": "Assets/Battle/TurnLoop.cs",
                        "line": 19,
                        "priority_boost": 10,
                        "reason": "duplicate"
                    },
                    // Hallucinated symbol ID -> rejected.
                    {
                        "symbol_id": "Assets/Scripts/Fake.cs::Fake",
                        "path": "Assets/Battle/TurnLoop.cs",
                        "line": 19,
                        "priority_boost": 20,
                        "reason": "wrong symbol"
                    },
                    // Hallucinated path -> rejected.
                    {
                        "symbol_id": "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "path": "Assets/Battle/Hallucinated.cs",
                        "line": 19,
                        "priority_boost": 20,
                        "reason": "wrong path"
                    },
                    // Wrong line number on real symbol + path -> rejected.
                    {
                        "symbol_id": "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "path": "Assets/Battle/TurnLoop.cs",
                        "line": 20,
                        "priority_boost": 20,
                        "reason": "off-by-one line"
                    }
                ]
            })),
        ));

        let enricher = RoveAiEnricher::new(enabled_service(mock));
        let result = enricher
            .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
            .unwrap();

        // Only 1 valid heat adjustment survived; delta clamped to 40; reason <= 60 chars & single line.
        assert_eq!(result.heat_adjustments.len(), 1);
        assert_eq!(result.heat_adjustments[0].delta, 40);
        assert!(!result.heat_adjustments[0].reason.contains('\n'));
        assert!(result.heat_adjustments[0].reason.chars().count() <= MAX_HEAT_REASON_CHARS);
        assert!(result.heat_adjustments[0].reason.split_whitespace().count() <= MAX_REASON_WORDS);

        // Canvas selection dropped hallucinated ID, deduplicated, and capped at max_expanded_cards (2).
        let canvas = result.canvas_selection.expect("valid canvas selection");
        assert_eq!(
            canvas.selected_card_ids,
            vec![
                "Assets/Scripts/Core1.cs::Game.Core.Core1.Sync",
                "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply"
            ]
        );
        assert_eq!(canvas.cluster_names.len(), 1);
        assert_eq!(
            canvas.cluster_names.get("Game.Core").map(String::as_str),
            Some("Core Engine")
        );

        // Sublayers rejected completely because of hallucinated path / incomplete coverage.
        assert!(result.core_sublayers.is_empty());

        // Only the single valid blast target survived, with priority_boost clamped to 35.
        assert_eq!(result.blast_priorities.len(), 1);
        assert_eq!(result.blast_priorities[0].path, "Assets/Battle/TurnLoop.cs");
        assert_eq!(result.blast_priorities[0].line, 19);
        assert_eq!(result.blast_priorities[0].priority_boost, 35);
    }

    #[test]
    fn core_sublayers_rejects_missing_duplicate_or_small_core_layer() {
        let ctx_12 = rich_context(12);
        let first_six: Vec<String> = (0..6)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let last_five: Vec<String> = (6..11)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        // Missing Core11.cs -> rejected.
        let missing_raw = json!({
            "core_sublayers": [
                { "id": "g1", "title": "First", "files": first_six },
                { "id": "g2", "title": "Second", "files": last_five }
            ]
        });
        assert!(
            RoveAiEnricher::parse_and_validate(&missing_raw, &ctx_12, AiFeatureFlags::all())
                .core_sublayers
                .is_empty()
        );

        // Duplicate Core5.cs across groups -> rejected.
        let dup_second: Vec<String> = (5..12)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let dup_raw = json!({
            "core_sublayers": [
                { "id": "g1", "title": "First", "files": first_six },
                { "id": "g2", "title": "Second", "files": dup_second }
            ]
        });
        assert!(
            RoveAiEnricher::parse_and_validate(&dup_raw, &ctx_12, AiFeatureFlags::all())
                .core_sublayers
                .is_empty()
        );

        // CoreLogic <= 10 files -> rejected even when partition is exact.
        let ctx_10 = rich_context(10);
        let a5: Vec<String> = (0..5)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let b5: Vec<String> = (5..10)
            .map(|i| format!("Assets/Scripts/Core{i}.cs"))
            .collect();
        let small_raw = json!({
            "core_sublayers": [
                { "id": "g1", "title": "First", "files": a5 },
                { "id": "g2", "title": "Second", "files": b5 }
            ]
        });
        assert!(
            RoveAiEnricher::parse_and_validate(&small_raw, &ctx_10, AiFeatureFlags::all())
                .core_sublayers
                .is_empty()
        );
    }

    #[test]
    fn rove_ai_enricher_falls_back_silently_when_disabled_offline_or_malformed_and_propagates_cancel(
    ) {
        let ctx = rich_context(4);

        // 1. Disabled config makes zero provider calls and returns empty enhancement.
        let mock_disabled = Arc::new(MockAiProvider::new(
            Ok(ok_probe()),
            Ok(json!({ "heat_adjustments": [] })),
        ));
        let disabled_service = AiService::with_provider(AiConfig::default(), mock_disabled.clone());
        let disabled_enricher = RoveAiEnricher::new(disabled_service);
        let out = disabled_enricher
            .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
            .unwrap();
        assert_eq!(out, ReviewAiEnhancement::default());
        assert_eq!(mock_disabled.complete_calls(), 0);

        // 2. Offline / I/O error silently falls back.
        let mock_offline = Arc::new(MockAiProvider::new(
            Ok(ok_probe()),
            Err(Error::Io {
                kind: std::io::ErrorKind::NotConnected,
                message: "offline".into(),
            }),
        ));
        let offline_enricher = RoveAiEnricher::new(enabled_service(mock_offline.clone()));
        let out = offline_enricher
            .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
            .unwrap();
        assert_eq!(out, ReviewAiEnhancement::default());
        assert_eq!(mock_offline.complete_calls(), 1);

        // 3. Non-object / malformed JSON payload silently falls back.
        let mock_bad_json = Arc::new(MockAiProvider::new(
            Ok(ok_probe()),
            Ok(json!("this is not valid json at all")),
        ));
        let bad_enricher = RoveAiEnricher::new(enabled_service(mock_bad_json));
        let out = bad_enricher
            .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
            .unwrap();
        assert_eq!(out, ReviewAiEnhancement::default());

        // 4. Cancellation is propagated (both pre-cancelled and provider-returned).
        let mock_cancel = Arc::new(MockAiProvider::new(Ok(ok_probe()), Err(Error::Cancelled)));
        let cancel_enricher = RoveAiEnricher::new(enabled_service(mock_cancel.clone()));
        let pre_cancelled = Cancellation::default();
        pre_cancelled.cancel();
        assert_eq!(
            cancel_enricher
                .enrich(&ctx, AiFeatureFlags::all(), &pre_cancelled)
                .unwrap_err(),
            Error::Cancelled
        );
        assert_eq!(mock_cancel.complete_calls(), 0);
        assert_eq!(
            cancel_enricher
                .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
                .unwrap_err(),
            Error::Cancelled
        );
        assert_eq!(mock_cancel.complete_calls(), 1);
    }

    #[test]
    fn rove_ai_enricher_intersects_feature_flags_and_accepts_camel_case_wire_aliases() {
        let ctx = rich_context(4);
        let mock = Arc::new(MockAiProvider::new(
            Ok(ok_probe()),
            Ok(json!({
                "heatAdjustments": [
                    {
                        "path": "Assets\\Scripts\\Core0.cs",
                        "lineRange": [10, 15],
                        "delta": 18,
                        "reason": "missing bounds check"
                    }
                ],
                "canvasSelection": {
                    "selectedCardIds": ["Assets/Scripts/Core0.cs::Game.Core.Core0.Apply"]
                },
                "blastPriorities": [
                    {
                        "symbolId": "Assets/Scripts/Core0.cs::Game.Core.Core0.Apply",
                        "path": "Assets\\Battle\\TurnLoop.cs",
                        "line": 19,
                        "priorityBoost": 15,
                        "reason": "called every frame"
                    }
                ]
            })),
        ));

        // Disable `canvas_selection` in AiConfig while requesting all flags at call site.
        let mut cfg = AiConfig {
            enabled: true,
            ..AiConfig::default()
        };
        cfg.features.canvas_selection = false;
        let service = AiService::with_provider(cfg, mock);
        let enricher = RoveAiEnricher::new(service);

        let result = enricher
            .enrich(&ctx, AiFeatureFlags::all(), &Cancellation::default())
            .unwrap();

        // `canvas_selection` was disabled in AiConfig -> dropped even though returned by model.
        assert!(result.canvas_selection.is_none());
        // `heatAdjustments` & `blastPriorities` with Windows backslashes & array lineRange normalized.
        assert_eq!(result.heat_adjustments.len(), 1);
        assert_eq!(result.heat_adjustments[0].path, "Assets/Scripts/Core0.cs");
        assert_eq!(result.heat_adjustments[0].lines, LineSpan::new(10, 15));
        assert_eq!(result.blast_priorities.len(), 1);
        assert_eq!(result.blast_priorities[0].path, "Assets/Battle/TurnLoop.cs");
    }
}
