//! F2 — Risk Heatmap Diff (`rove-review::heatmap`).
//!
//! Computes deterministic 0–100 risk heat scores per changed hunk/line and per-file peak heat:
//! - Public base class / derived types (`+30`)
//! - Added control-flow branch `if`/`switch`/`catch`/early `return` (`+25`)
//! - Added enum member with untouched Ring 2 consumers (`+25`)
//! - Removed or newly guarded event/callback call (`+20`)
//! - Zero-test gap (`+10`)
//! - Pure refactor / import / comment / asset changes hard-capped `<= 15`
//!
//! Produces sorted, non-overlapping `LineHeatSpan`s for O(log k) zero-allocation binary search
//! in `CodeView`, plus strictly validated optional AI semantic adjustments.

use crate::ai_bridge::HeatAdjustment;
use crate::blast_radius::{truncate_signpost, BlastRadiusIndex};
use crate::entity_diff::{EntityDelta, EntityDiff, EntityKind};
use crate::layers::{file_layer_map, LayerAlertKind, LayerId, VirtualLayer};
use crate::model::{ChangedFile, DiffHunk, LineSpan, TextKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Thresholds matching `TECHNICAL_DESIGN.md` §4.3.
pub const HEAT_HIGH_THRESHOLD: u8 = 80;
pub const HEAT_MID_THRESHOLD: u8 = 45;
pub const PURE_REFACTOR_HEAT_CAP: u8 = 15;

/// Three-tier visual heat classification mapped to registered `ColorRegistry` keys.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum HeatLevel {
    #[default]
    Low,
    Mid,
    High,
}

impl HeatLevel {
    pub const fn from_score(score: u8) -> Self {
        if score >= HEAT_HIGH_THRESHOLD {
            Self::High
        } else if score >= HEAT_MID_THRESHOLD {
            Self::Mid
        } else {
            Self::Low
        }
    }
}

/// Three-step filter cycle for the editor title bar `$(flame)` toggle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HeatFilter {
    #[default]
    All,
    MidAndHigh,
    HighOnly,
}

impl HeatFilter {
    pub const fn cycle(self) -> Self {
        match self {
            Self::All => Self::MidAndHigh,
            Self::MidAndHigh => Self::HighOnly,
            Self::HighOnly => Self::All,
        }
    }

    pub const fn matches(self, level: HeatLevel) -> bool {
        match self {
            Self::All => true,
            Self::MidAndHigh => matches!(level, HeatLevel::Mid | HeatLevel::High),
            Self::HighOnly => matches!(level, HeatLevel::High),
        }
    }
}

/// Deterministic or AI-augmented scoring signal contributing to a span's heat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HeatFactorKind {
    BaseLogicChange,
    PublicBaseOrDerived,
    AddedControlFlowBranch,
    AddedEnumWithUntouchedConsumers,
    EventOrCallbackGuardedOrRemoved,
    ZeroTestGap,
    PureRefactorCapped,
    AiSemanticAdjustment,
}

/// Individual structured scoring contribution shown on hover tooltip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatFactor {
    pub kind: HeatFactorKind,
    pub weight: i16,
    pub label: String,
    /// Localizable form of `label`; empty for free text (AI signposts are shown verbatim).
    #[serde(default)]
    pub text: TextKey,
}

/// Heat score for a contiguous changed line span inside a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineHeatSpan {
    pub lines: LineSpan,
    pub score: u8,
    pub level: HeatLevel,
    pub is_capped_refactor: bool,
    pub factors: Vec<HeatFactor>,
    pub tooltip: String,
}

/// Per-file heat map backed by strictly sorted, non-overlapping `LineHeatSpan`s.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHeatMap {
    pub path: String,
    pub peak_score: u8,
    pub peak_level: HeatLevel,
    /// Strictly sorted by `lines.start` and non-overlapping for O(log k) binary search.
    pub spans: Vec<LineHeatSpan>,
}

impl FileHeatMap {
    /// O(log k) zero-allocation lookup for `CodeView` line painting and gutter tooltips.
    pub fn heat_at_line(&self, line: u32) -> Option<&LineHeatSpan> {
        let pos = self.spans.partition_point(|s| s.lines.start <= line);
        if pos == 0 {
            return None;
        }
        let span = &self.spans[pos - 1];
        span.lines.contains(line).then_some(span)
    }

    /// Returns the subslice of heat spans intersecting `[start_line, end_line)` in O(log k).
    pub fn spans_in_range(&self, start_line: u32, end_line: u32) -> &[LineHeatSpan] {
        if start_line >= end_line || self.spans.is_empty() {
            return &[];
        }
        let first = self.spans.partition_point(|s| s.lines.end <= start_line);
        let last = self.spans.partition_point(|s| s.lines.start < end_line);
        if first >= last {
            &[]
        } else {
            &self.spans[first..last]
        }
    }

    pub(crate) fn recompute_peak(&mut self) {
        self.peak_score = self.spans.iter().map(|s| s.score).max().unwrap_or(0);
        self.peak_level = HeatLevel::from_score(self.peak_score);
    }
}

/// Snapshot-wide heat index keyed by workspace-relative path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatIndex {
    pub files: BTreeMap<String, FileHeatMap>,
}

impl HeatIndex {
    pub fn file(&self, path: &str) -> Option<&FileHeatMap> {
        self.files.get(path)
    }

    pub fn heat_at(&self, path: &str, line: u32) -> Option<&LineHeatSpan> {
        self.files.get(path)?.heat_at_line(line)
    }
}

/// Computes deterministic heat scores for all changed files and hunks.
pub fn compute_heatmap(
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    layers: &[VirtualLayer],
    blast_index: &BlastRadiusIndex,
) -> HeatIndex {
    let diff_by_path: HashMap<&str, &EntityDiff> =
        entity_diffs.iter().map(|d| (d.path.as_str(), d)).collect();
    let layer_by_path = file_layer_map(layers);

    let tests_layer_empty = layers
        .iter()
        .find(|l| l.id == LayerId::Tests)
        .is_none_or(|l| l.files.is_empty());
    let has_zero_test_alert = layers
        .iter()
        .find(|l| l.id == LayerId::Tests)
        .is_some_and(|l| {
            l.alerts
                .iter()
                .any(|a| a.kind == LayerAlertKind::ZeroTestCoverage)
        });

    let mut out = BTreeMap::new();

    for file in files {
        let path = file.path.as_str();
        let layer = layer_by_path
            .get(path)
            .copied()
            .unwrap_or(LayerId::CoreLogic);
        let entity_diff = diff_by_path.get(path).copied();
        let file_derived_count = blast_index
            .derived_counts_by_file
            .get(path)
            .copied()
            .unwrap_or(0);
        let file_has_untouched_tests = blast_index
            .untouched_tests_by_file
            .get(path)
            .is_some_and(|t| !t.is_empty());

        let mut spans = Vec::new();
        for hunk in file.hunks.iter() {
            if hunk.new_lines.is_empty() {
                continue;
            }
            let span = score_hunk(
                file,
                hunk,
                layer,
                entity_diff,
                file_derived_count,
                blast_index,
                tests_layer_empty && (file_has_untouched_tests || has_zero_test_alert),
            );
            spans.push(span);
        }

        let spans = normalize_non_overlapping(spans);
        let peak_score = spans.iter().map(|s| s.score).max().unwrap_or(0);
        out.insert(
            path.to_owned(),
            FileHeatMap {
                path: path.to_owned(),
                peak_score,
                peak_level: HeatLevel::from_score(peak_score),
                spans,
            },
        );
    }

    HeatIndex { files: out }
}

/// Validates and merges AI semantic heat adjustments into `heat_index`.
///
/// Strict validation (zero hallucination):
/// - `adj.path` must exist in `files` and `heat_index`
/// - `adj.lines` must be non-empty and within the file's actual line count
/// - `adj.lines` must overlap an existing changed `LineHeatSpan`
/// - Pure-refactor spans remain hard-capped at `<= 15`
///
/// Returns the number of adjustments accepted.
pub fn apply_ai_adjustments(
    heat_index: &mut HeatIndex,
    files: &[ChangedFile],
    adjustments: &[HeatAdjustment],
) -> usize {
    let line_counts: HashMap<&str, u32> = files
        .iter()
        .map(|f| (f.path.as_str(), f.new_line_count()))
        .collect();

    let mut applied = 0usize;
    for adj in adjustments {
        if adj.lines.is_empty() {
            continue;
        }
        let Some(&max_lines) = line_counts.get(adj.path.as_str()) else {
            continue;
        };
        if adj.lines.end > max_lines {
            continue;
        }
        let Some(file_map) = heat_index.files.get_mut(&adj.path) else {
            continue;
        };

        let mut matched_any = false;
        let delta = adj.delta.clamp(-40, 40);
        let signpost = truncate_signpost(&adj.reason, 60);

        for span in &mut file_map.spans {
            if !span.lines.overlaps(adj.lines) {
                continue;
            }
            matched_any = true;
            let raw = (i16::from(span.score) + delta).clamp(0, 100) as u8;
            span.score = if span.is_capped_refactor {
                raw.min(PURE_REFACTOR_HEAT_CAP)
            } else {
                raw
            };
            span.level = HeatLevel::from_score(span.score);
            if !signpost.is_empty() {
                span.factors.push(HeatFactor {
                    kind: HeatFactorKind::AiSemanticAdjustment,
                    weight: delta,
                    label: signpost.clone(),
                    text: TextKey::default(),
                });
            }
            span.tooltip = format_heat_tooltip(span.score, &span.factors);
        }

        if matched_any {
            file_map.recompute_peak();
            applied += 1;
        }
    }
    applied
}

fn score_hunk(
    file: &ChangedFile,
    hunk: &DiffHunk,
    layer: LayerId,
    entity_diff: Option<&EntityDiff>,
    file_derived_count: usize,
    blast_index: &BlastRadiusIndex,
    zero_test_gap: bool,
) -> LineHeatSpan {
    let is_folded_refactor = entity_diff.is_some_and(|d| {
        d.is_pure_refactor
            || d.folds.iter().any(|f| {
                f.new_lines.start <= hunk.new_lines.start && f.new_lines.end >= hunk.new_lines.end
            })
    });
    let is_import_or_comment = is_import_or_comment_only(&hunk.new_text);
    let is_low_noise_layer = matches!(
        layer,
        LayerId::AssetsAndMeta | LayerId::GeneratedAndRefactor
    );

    if is_folded_refactor || is_import_or_comment || is_low_noise_layer {
        let score = if is_import_or_comment { 8 } else { 12 }.min(PURE_REFACTOR_HEAT_CAP);
        let (label, key) = if is_folded_refactor {
            (
                "pure refactor (capped ≤15)",
                "review.heat.factor.cappedRefactor",
            )
        } else if is_import_or_comment {
            (
                "imports/comments only (capped ≤15)",
                "review.heat.factor.cappedImports",
            )
        } else {
            (
                "asset/generated layer (capped ≤15)",
                "review.heat.factor.cappedAsset",
            )
        };
        let factors = vec![HeatFactor {
            kind: HeatFactorKind::PureRefactorCapped,
            weight: i16::from(score),
            label: label.to_owned(),
            text: TextKey::new(key, &[]),
        }];
        return LineHeatSpan {
            lines: hunk.new_lines,
            score,
            level: HeatLevel::from_score(score),
            is_capped_refactor: true,
            tooltip: format_heat_tooltip(score, &factors),
            factors,
        };
    }

    // Substantive code/contract hunk: deterministic scoring starting at base 20.
    let mut score: i16 = 20;
    let mut factors = vec![HeatFactor {
        kind: HeatFactorKind::BaseLogicChange,
        weight: 20,
        label: "logic change".to_owned(),
        text: TextKey::new("review.heat.factor.logic", &[]),
    }];

    let overlapping_entities: Vec<&EntityDelta> = entity_diff
        .map(|d| {
            d.entities
                .iter()
                .filter(|e| e.new_lines.is_some_and(|nl| nl.overlaps(hunk.new_lines)))
                .collect()
        })
        .unwrap_or_default();

    // 1. Public base class / derived types (+30)
    let entity_derived = overlapping_entities
        .iter()
        .filter_map(|e| blast_index.derived_counts_by_entity.get(&e.id).copied())
        .max()
        .unwrap_or(0);
    let derived_count = entity_derived.max(file_derived_count);
    let is_public_base = derived_count > 0
        || overlapping_entities.iter().any(|e| {
            e.visibility.is_public_api()
                && (e.is_virtual_or_override || matches!(e.kind, EntityKind::Interface))
        });
    if is_public_base {
        score += 30;
        let (label, text) = if derived_count > 0 {
            (
                format!("public base / {derived_count} derived"),
                TextKey::new(
                    "review.heat.factor.derived",
                    &[("count", derived_count.to_string())],
                ),
            )
        } else {
            (
                "public base / virtual contract".to_owned(),
                TextKey::new("review.heat.factor.virtual", &[]),
            )
        };
        factors.push(HeatFactor {
            kind: HeatFactorKind::PublicBaseOrDerived,
            weight: 30,
            label,
            text,
        });
    }

    // 2. Added control-flow branch (`if` / `switch` / `catch` / early `return`) (+25)
    let ast_added_branches: u32 = overlapping_entities
        .iter()
        .filter(|e| !e.kind.is_container())
        .map(|e| e.added_control_flow_branches)
        .sum();
    let hunk_added_branches = count_hunk_added_branches(hunk);
    if ast_added_branches > 0 || hunk_added_branches > 0 {
        let count = ast_added_branches.max(hunk_added_branches);
        score += 25;
        factors.push(HeatFactor {
            kind: HeatFactorKind::AddedControlFlowBranch,
            weight: 25,
            label: format!("+{count} control-flow branch"),
            text: TextKey::new("review.heat.factor.branch", &[("count", count.to_string())]),
        });
    }

    // 3. Added enum member with untouched Ring 2 consumers (+25)
    let enum_hit = overlapping_entities.iter().find_map(|e| {
        if e.kind == EntityKind::Enum && !e.added_enum_members.is_empty() {
            let untouched = blast_index
                .untouched_consumers_by_enum
                .get(&e.id)
                .copied()
                .unwrap_or(0);
            if untouched > 0 {
                return Some((e.added_enum_members.len(), untouched));
            }
        }
        None
    });
    if let Some((added_members, untouched_count)) = enum_hit {
        score += 25;
        factors.push(HeatFactor {
            kind: HeatFactorKind::AddedEnumWithUntouchedConsumers,
            weight: 25,
            label: format!("+{added_members} enum value · {untouched_count} untouched consumers"),
            text: TextKey::new(
                "review.heat.factor.enum",
                &[
                    ("count", added_members.to_string()),
                    ("consumers", untouched_count.to_string()),
                ],
            ),
        });
    }

    // 4. Removed or newly guarded event/callback call (+20)
    let event_changes: u32 = overlapping_entities
        .iter()
        .filter(|e| !e.kind.is_container())
        .map(|e| e.event_callback_changes)
        .sum();
    let hunk_event_change = hunk_removed_or_guarded_event(hunk);
    if event_changes > 0 || hunk_event_change {
        score += 20;
        factors.push(HeatFactor {
            kind: HeatFactorKind::EventOrCallbackGuardedOrRemoved,
            weight: 20,
            label: "event/callback removed or guarded".to_owned(),
            text: TextKey::new("review.heat.factor.event", &[]),
        });
    }

    // 5. Zero-test gap (+10)
    if zero_test_gap && matches!(layer, LayerId::CoreLogic | LayerId::Contracts) {
        score += 10;
        factors.push(HeatFactor {
            kind: HeatFactorKind::ZeroTestGap,
            weight: 10,
            label: "0 test changes".to_owned(),
            text: TextKey::new("review.heat.factor.zeroTest", &[]),
        });
    }

    let _ = file;
    let clamped = score.clamp(0, 100) as u8;
    LineHeatSpan {
        lines: hunk.new_lines,
        score: clamped,
        level: HeatLevel::from_score(clamped),
        is_capped_refactor: false,
        tooltip: format_heat_tooltip(clamped, &factors),
        factors,
    }
}

/// Factors shown in the hover tooltip (the base "logic change" factor only when it is alone).
pub fn tooltip_factors(factors: &[HeatFactor]) -> impl Iterator<Item = &HeatFactor> {
    factors
        .iter()
        .filter(|f| f.kind != HeatFactorKind::BaseLogicChange || factors.len() == 1)
}

fn format_heat_tooltip(score: u8, factors: &[HeatFactor]) -> String {
    let parts: Vec<String> = factors
        .iter()
        .filter(|f| f.kind != HeatFactorKind::BaseLogicChange || factors.len() == 1)
        .map(|f| f.label.clone())
        .collect();
    if parts.is_empty() {
        format!("Heat {score}")
    } else {
        format!("Heat {score} · {}", parts.join(" · "))
    }
}

fn is_import_or_comment_only(text: &str) -> bool {
    let mut saw_any = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("//")
            || line.starts_with("/*")
            || line.starts_with('*')
            || line.starts_with("*/")
            || line.starts_with("#region")
            || line.starts_with("#endregion")
        {
            continue;
        }
        saw_any = true;
        if !(line.starts_with("using ") || line.starts_with("import ") || line.starts_with("use "))
        {
            return false;
        }
    }
    saw_any || !text.is_empty()
}

fn count_hunk_added_branches(hunk: &DiffHunk) -> u32 {
    let new_count = count_branch_keywords(&hunk.new_text);
    let old_count = count_branch_keywords(&hunk.old_text);
    new_count.saturating_sub(old_count)
}

fn count_branch_keywords(text: &str) -> u32 {
    let mut count = 0u32;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("//") || line.starts_with('*') || line.starts_with("/*") {
            continue;
        }
        if line.starts_with("if ")
            || line.starts_with("if(")
            || line.contains(" else if")
            || line.starts_with("switch ")
            || line.starts_with("switch(")
            || line.starts_with("catch ")
            || line.starts_with("catch(")
            || line == "catch"
            || line.starts_with("return;")
            || line.starts_with("return ")
        {
            count = count.saturating_add(1);
        }
    }
    count
}

fn hunk_removed_or_guarded_event(hunk: &DiffHunk) -> bool {
    let old_events: Vec<&str> = hunk
        .old_text
        .lines()
        .map(str::trim)
        .filter(|l| looks_like_event_line(l))
        .collect();
    if old_events.is_empty() {
        return false;
    }
    for ev in old_events {
        if !hunk.new_text.contains(ev) {
            return true;
        }
    }
    // Check if an `if` guard was introduced around an existing event call in the same hunk.
    let new_has_if = hunk.new_text.contains("if (") || hunk.new_text.contains("if(");
    let old_has_if = hunk.old_text.contains("if (") || hunk.old_text.contains("if(");
    new_has_if && !old_has_if
}

fn looks_like_event_line(line: &str) -> bool {
    line.contains(".Invoke(")
        || line.contains("+=")
        || line.contains("-=")
        || line.contains("AddListener(")
        || line.contains("RemoveListener(")
        || line.contains("Dispatch(")
        || line.contains("base.On")
}

fn normalize_non_overlapping(mut spans: Vec<LineHeatSpan>) -> Vec<LineHeatSpan> {
    spans.sort_by_key(|s| (s.lines.start, s.lines.end));
    let mut out: Vec<LineHeatSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.lines.is_empty() {
            continue;
        }
        if let Some(prev) = out.last_mut() {
            if span.lines.start < prev.lines.end {
                prev.lines.end = prev.lines.end.max(span.lines.end);
                if span.score > prev.score {
                    prev.score = span.score;
                    prev.level = span.level;
                    prev.is_capped_refactor = span.is_capped_refactor;
                    prev.factors = span.factors;
                    prev.tooltip = span.tooltip;
                }
                continue;
            }
        }
        out.push(span);
    }
    out
}
