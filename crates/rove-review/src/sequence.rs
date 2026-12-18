//! F6 — Runtime / Behavioral Sequence Diff (`rove-review::sequence`).
//!
//! Dual-channel unified IR with explicit provenance (never disguises static inference as
//! recorded runtime execution):
//! - **Channel A (`SequenceSource::RecordedTrace`)**: parses before & after `.rove-trace.json`
//!   files (`actors`, `calls[{ seq, caller, callee, method, file, line, argsSummary }]`) and
//!   computes an exact LCS call-sequence diff (`Unchanged`, `Added`, `RemovedOrShortCircuited`).
//! - **Channel B (`SequenceSource::StaticInferred`)**: when no trace files exist, extracts ordered
//!   method calls inside changed high-heat methods before & after via Tree-sitter C# AST
//!   (optionally refined with `CsQueries`), diffs via the exact same LCS engine, and explicitly
//!   marks `StaticInferred`.

use crate::entity_diff::{parse_csharp, EntityChangeKind, EntityDelta, EntityDiff, EntityKind};
use crate::heatmap::HeatIndex;
use crate::model::{io_other, ChangedFile, LineSpan, PrecisionTag, SourceAnchor};
use rove_base::{Cancellation, Error, Line, Position, Resource, Result, Utf8Column, Version};
use rove_lang_cs::query::{CsQueries, Precision, QueryPoint};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

const MAX_EXACT_LCS_CELLS: usize = 4_000_000;

/// Pair of recorded `.rove-trace.json` files (before & after) for Channel A.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracePair {
    pub before_path: PathBuf,
    pub after_path: PathBuf,
}

/// Actor definition inside a `.rove-trace.json` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceActor {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
}

/// Single recorded call event inside a `.rove-trace.json` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceCall {
    #[serde(default)]
    pub seq: u32,
    #[serde(default)]
    pub ts: Option<u64>,
    pub caller: String,
    pub callee: String,
    pub method: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub args_summary: Option<String>,
}

/// Public `.rove-trace.json` file schema.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoveTrace {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub actors: Vec<TraceActor>,
    #[serde(default)]
    pub calls: Vec<TraceCall>,
}

/// Swimlane actor identifier in `SequenceDiff`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ActorId(pub String);

/// Swimlane participant in a `SequenceDiff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceActor {
    pub id: ActorId,
    pub name: String,
    pub path: Option<String>,
}

/// Explicit provenance of a `SequenceDiff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SequenceSource {
    RecordedTrace {
        before_path: PathBuf,
        after_path: PathBuf,
    },
    StaticInferred {
        precision: PrecisionTag,
    },
}

/// Change classification of a single call edge in the sequence diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SequenceDelta {
    Unchanged,
    Added,
    RemovedOrShortCircuited,
}

/// Single directed call arrow in the sequence diagram.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceEdge {
    pub seq: u32,
    pub from: ActorId,
    pub to: ActorId,
    pub label: String,
    pub kind: SequenceDelta,
    pub location: Option<SourceAnchor>,
    pub detail_tooltip: String,
}

/// Unified sequence diff IR for Review Canvas F6.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceDiff {
    pub source: SequenceSource,
    pub entry_label: String,
    pub actors: Vec<SequenceActor>,
    pub edges: Vec<SequenceEdge>,
    pub added_count: usize,
    pub removed_count: usize,
    pub unchanged_count: usize,
}

impl Default for SequenceDiff {
    fn default() -> Self {
        Self {
            source: SequenceSource::StaticInferred {
                precision: PrecisionTag::Syntax,
            },
            entry_label: String::new(),
            actors: Vec::new(),
            edges: Vec::new(),
            added_count: 0,
            removed_count: 0,
            unchanged_count: 0,
        }
    }
}

/// Internal normalized call item fed into the shared LCS diff algorithm.
#[derive(Clone, Debug)]
struct NormalizedCall {
    caller_id: String,
    caller_name: String,
    callee_id: String,
    callee_name: String,
    method: String,
    location: Option<SourceAnchor>,
    args_summary: Option<String>,
    orig_seq: u32,
}

impl NormalizedCall {
    fn match_key(&self) -> (&str, &str, &str) {
        (&self.caller_id, &self.callee_id, &self.method)
    }
}

/// Builds a `SequenceDiff` using Channel A (`TracePair`) when supplied, or falling back to
/// Channel B (static AST + optional `CsQueries` call-sequence inference).
pub fn build_sequence_diff(
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    heat_index: &HeatIndex,
    cs_queries: Option<&dyn CsQueries>,
    trace_pair: Option<&TracePair>,
    cancel: &Cancellation,
) -> Result<SequenceDiff> {
    cancel.check()?;
    if let Some(pair) = trace_pair {
        return diff_recorded_trace_files(&pair.before_path, &pair.after_path, cancel);
    }
    infer_static_sequence(files, entity_diffs, heat_index, cs_queries, cancel)
}

/// Upper bound for a user-selected `.rove-trace.json` (guards against reading a huge file
/// fully into memory).
pub const MAX_TRACE_BYTES: u64 = 64 * 1024 * 1024;

fn read_trace_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    let mut raw = String::new();
    // Read at most one byte past the cap so an oversize file is detected without loading it.
    file.take(MAX_TRACE_BYTES + 1).read_to_string(&mut raw)?;
    if raw.len() as u64 > MAX_TRACE_BYTES {
        return Err(io_other(format!(
            "trace file exceeds {} MiB: {}",
            MAX_TRACE_BYTES / (1024 * 1024),
            path.display()
        )));
    }
    Ok(raw)
}

/// Channel A: loads and diffs before & after `.rove-trace.json` files from disk.
pub fn diff_recorded_trace_files(
    before_path: &Path,
    after_path: &Path,
    cancel: &Cancellation,
) -> Result<SequenceDiff> {
    cancel.check()?;
    let before_raw = read_trace_file(before_path)?;
    cancel.check()?;
    let after_raw = read_trace_file(after_path)?;
    let before: RoveTrace =
        serde_json::from_str(&before_raw).map_err(|e| io_other(format!("before trace: {e}")))?;
    let after: RoveTrace =
        serde_json::from_str(&after_raw).map_err(|e| io_other(format!("after trace: {e}")))?;
    Ok(diff_recorded_traces(
        &before,
        &after,
        before_path.to_path_buf(),
        after_path.to_path_buf(),
    ))
}

/// Channel A: diffs two parsed `RoveTrace` structs via LCS.
pub fn diff_recorded_traces(
    before: &RoveTrace,
    after: &RoveTrace,
    before_path: PathBuf,
    after_path: PathBuf,
) -> SequenceDiff {
    let mut actor_names: BTreeMap<String, String> = BTreeMap::new();
    let mut actor_order: Vec<String> = Vec::new();
    let mut register_actor = |id: &str, name: &str| {
        if !actor_names.contains_key(id) {
            actor_order.push(id.to_owned());
            actor_names.insert(id.to_owned(), name.to_owned());
        }
    };

    for a in &before.actors {
        register_actor(&a.id, &a.name);
    }
    for a in &after.actors {
        register_actor(&a.id, &a.name);
    }

    let to_norm = |calls: &[TraceCall],
                   names: &mut BTreeMap<String, String>,
                   order: &mut Vec<String>|
     -> Vec<NormalizedCall> {
        let mut sorted: Vec<(usize, &TraceCall)> = calls.iter().enumerate().collect();
        sorted.sort_by_key(|(idx, c)| (c.seq, c.ts.unwrap_or(0), *idx));
        sorted
            .into_iter()
            .enumerate()
            .map(|(i, (_, c))| {
                if !names.contains_key(&c.caller) {
                    order.push(c.caller.clone());
                    names.insert(c.caller.clone(), c.caller.clone());
                }
                if !names.contains_key(&c.callee) {
                    order.push(c.callee.clone());
                    names.insert(c.callee.clone(), c.callee.clone());
                }
                let caller_name = names
                    .get(&c.caller)
                    .cloned()
                    .unwrap_or_else(|| c.caller.clone());
                let callee_name = names
                    .get(&c.callee)
                    .cloned()
                    .unwrap_or_else(|| c.callee.clone());
                let location = c
                    .file
                    .as_ref()
                    .map(|f| SourceAnchor::new(f, c.line.unwrap_or(0), 0));
                NormalizedCall {
                    caller_id: c.caller.clone(),
                    caller_name,
                    callee_id: c.callee.clone(),
                    callee_name,
                    method: c.method.clone(),
                    location,
                    args_summary: c.args_summary.clone(),
                    orig_seq: if c.seq > 0 { c.seq } else { (i + 1) as u32 },
                }
            })
            .collect()
    };

    let before_calls = to_norm(&before.calls, &mut actor_names, &mut actor_order);
    let after_calls = to_norm(&after.calls, &mut actor_names, &mut actor_order);

    let entry_label = after
        .label
        .clone()
        .or_else(|| before.label.clone())
        .unwrap_or_else(|| "Recorded Trace Diff".to_owned());

    let actors: Vec<SequenceActor> = actor_order
        .into_iter()
        .map(|id| {
            let name = actor_names.get(&id).cloned().unwrap_or_else(|| id.clone());
            SequenceActor {
                id: ActorId(id),
                name,
                path: None,
            }
        })
        .collect();

    assemble_sequence_diff(
        SequenceSource::RecordedTrace {
            before_path,
            after_path,
        },
        entry_label,
        actors,
        &before_calls,
        &after_calls,
        false,
    )
}

/// Channel B: statically extracts ordered call sequences inside the highest-heat changed method
/// before & after via Tree-sitter C# AST and computes an LCS diff.
pub fn infer_static_sequence(
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    heat_index: &HeatIndex,
    cs_queries: Option<&dyn CsQueries>,
    cancel: &Cancellation,
) -> Result<SequenceDiff> {
    cancel.check()?;
    let file_by_path: HashMap<&str, &ChangedFile> =
        files.iter().map(|f| (f.path.as_str(), f)).collect();

    // Rank modified C# methods/constructors by heat score descending.
    let mut candidates: Vec<(&EntityDelta, &ChangedFile, u8)> = Vec::new();
    for diff in entity_diffs {
        let Some(&file) = file_by_path.get(diff.path.as_str()) else {
            continue;
        };
        if file.language.as_ref() != "csharp" {
            continue;
        }
        for ent in &diff.entities {
            if !matches!(ent.kind, EntityKind::Method | EntityKind::Constructor) {
                continue;
            }
            if !matches!(
                ent.change,
                EntityChangeKind::Modified | EntityChangeKind::Added
            ) {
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
            candidates.push((ent, file, heat));
        }
    }

    candidates.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| b.0.event_callback_changes.cmp(&a.0.event_callback_changes))
            .then_with(|| {
                b.0.added_control_flow_branches
                    .cmp(&a.0.added_control_flow_branches)
            })
            .then_with(|| a.0.id.cmp(&b.0.id))
    });

    // Pick the highest-heat candidate that actually yields call edges (or the top candidate).
    for (ent, file, _) in candidates {
        cancel.check()?;
        let old_text = file.old_text.as_deref().unwrap_or_default();
        let new_text = file.new_text.as_deref().unwrap_or_default();
        let caller_name = ent
            .container
            .clone()
            .unwrap_or_else(|| file_stem(file.path.as_str()));

        let base_type = find_container_base_type(entity_diffs, file.path.as_str(), &caller_name);

        let before_calls = if let (Some(ol), false) = (ent.old_lines, old_text.is_empty()) {
            extract_csharp_method_calls(
                file.path.as_str(),
                old_text,
                ol,
                &caller_name,
                base_type.as_deref(),
                None,
                cancel,
            )?
            .0
        } else {
            Vec::new()
        };

        let (after_calls, resolved_exact) =
            if let (Some(nl), false) = (ent.new_lines, new_text.is_empty()) {
                extract_csharp_method_calls(
                    file.path.as_str(),
                    new_text,
                    nl,
                    &caller_name,
                    base_type.as_deref(),
                    cs_queries,
                    cancel,
                )?
            } else {
                (Vec::new(), false)
            };

        if before_calls.is_empty() && after_calls.is_empty() {
            continue;
        }

        let precision = if resolved_exact {
            PrecisionTag::Exact
        } else {
            PrecisionTag::Syntax
        };

        let mut actor_order: Vec<String> = Vec::new();
        let mut actor_seen: BTreeMap<String, String> = BTreeMap::new();
        let mut push_actor = |id: &str, name: &str| {
            if !actor_seen.contains_key(id) {
                actor_order.push(id.to_owned());
                actor_seen.insert(id.to_owned(), name.to_owned());
            }
        };
        push_actor(&caller_name, &caller_name);
        for c in before_calls.iter().chain(after_calls.iter()) {
            push_actor(&c.caller_id, &c.caller_name);
            push_actor(&c.callee_id, &c.callee_name);
        }

        let actors = actor_order
            .into_iter()
            .map(|id| {
                let path = if id == caller_name {
                    Some(file.path.as_str().to_owned())
                } else {
                    None
                };
                let name = actor_seen.get(&id).cloned().unwrap_or_else(|| id.clone());
                SequenceActor {
                    id: ActorId(id),
                    name,
                    path,
                }
            })
            .collect();

        return Ok(assemble_sequence_diff(
            SequenceSource::StaticInferred { precision },
            ent.qualified_name.clone(),
            actors,
            &before_calls,
            &after_calls,
            true,
        ));
    }

    Ok(SequenceDiff::default())
}

// ------------------------------------------------------------------ Shared LCS Sequence Diff

fn assemble_sequence_diff(
    source: SequenceSource,
    entry_label: String,
    actors: Vec<SequenceActor>,
    before: &[NormalizedCall],
    after: &[NormalizedCall],
    is_static: bool,
) -> SequenceDiff {
    let ops = lcs_diff(before, after);
    let mut edges = Vec::with_capacity(ops.len());
    let mut added_count = 0usize;
    let mut removed_count = 0usize;
    let mut unchanged_count = 0usize;

    let provenance_note = if is_static {
        " [Static call-graph inference; import .rove-trace.json for recorded runtime diff]"
    } else {
        " [Recorded runtime trace]"
    };

    for (idx, op) in ops.into_iter().enumerate() {
        let seq = (idx + 1) as u32;
        match op {
            DiffOp::Unchanged(bi, ai) => {
                unchanged_count += 1;
                let c = &after[ai];
                let b = &before[bi];
                let args = c
                    .args_summary
                    .as_deref()
                    .map(|a| format!(" ({a})"))
                    .unwrap_or_default();
                let tip = format!(
                    "Unchanged call #{}: {}.{}(){args} (before #{}, after #{}){provenance_note}",
                    seq, c.callee_name, c.method, b.orig_seq, c.orig_seq
                );
                edges.push(SequenceEdge {
                    seq,
                    from: ActorId(c.caller_id.clone()),
                    to: ActorId(c.callee_id.clone()),
                    label: format!("{}()", c.method),
                    kind: SequenceDelta::Unchanged,
                    location: c.location.clone().or_else(|| b.location.clone()),
                    detail_tooltip: tip,
                });
            }
            DiffOp::Removed(bi) => {
                removed_count += 1;
                let b = &before[bi];
                let args = b
                    .args_summary
                    .as_deref()
                    .map(|a| format!(" ({a})"))
                    .unwrap_or_default();
                let tip = format!(
                    "- Removed / short-circuited call: {}.{}(){args} (was before #{}){provenance_note}",
                    b.callee_name, b.method, b.orig_seq
                );
                edges.push(SequenceEdge {
                    seq,
                    from: ActorId(b.caller_id.clone()),
                    to: ActorId(b.callee_id.clone()),
                    label: format!("{}()", b.method),
                    kind: SequenceDelta::RemovedOrShortCircuited,
                    location: b.location.clone(),
                    detail_tooltip: tip,
                });
            }
            DiffOp::Added(ai) => {
                added_count += 1;
                let a = &after[ai];
                let args = a
                    .args_summary
                    .as_deref()
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                let tip = format!(
                    "+ Added call: {}.{}(){args} (after #{}){provenance_note}",
                    a.callee_name, a.method, a.orig_seq
                );
                edges.push(SequenceEdge {
                    seq,
                    from: ActorId(a.caller_id.clone()),
                    to: ActorId(a.callee_id.clone()),
                    label: format!("{}()", a.method),
                    kind: SequenceDelta::Added,
                    location: a.location.clone(),
                    detail_tooltip: tip,
                });
            }
        }
    }

    SequenceDiff {
        source,
        entry_label,
        actors,
        edges,
        added_count,
        removed_count,
        unchanged_count,
    }
}

#[derive(Clone, Copy, Debug)]
enum DiffOp {
    Unchanged(usize, usize),
    Removed(usize),
    Added(usize),
}

fn lcs_diff(before: &[NormalizedCall], after: &[NormalizedCall]) -> Vec<DiffOp> {
    let m = before.len();
    let n = after.len();
    if m == 0 {
        return (0..n).map(DiffOp::Added).collect();
    }
    if n == 0 {
        return (0..m).map(DiffOp::Removed).collect();
    }

    // Fallback for huge traces to avoid unbounded memory allocation.
    if m.saturating_mul(n) > MAX_EXACT_LCS_CELLS {
        return greedy_diff(before, after);
    }

    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * cols + j] = if before[i].match_key() == after[j].match_key() {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let mut out = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if before[i].match_key() == after[j].match_key() {
            out.push(DiffOp::Unchanged(i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            out.push(DiffOp::Removed(i));
            i += 1;
        } else {
            out.push(DiffOp::Added(j));
            j += 1;
        }
    }
    while i < m {
        out.push(DiffOp::Removed(i));
        i += 1;
    }
    while j < n {
        out.push(DiffOp::Added(j));
        j += 1;
    }
    out
}

fn greedy_diff(before: &[NormalizedCall], after: &[NormalizedCall]) -> Vec<DiffOp> {
    let mut out = Vec::with_capacity(before.len() + after.len());
    let (mut i, mut j) = (0, 0);
    while i < before.len() && j < after.len() {
        if before[i].match_key() == after[j].match_key() {
            out.push(DiffOp::Unchanged(i, j));
            i += 1;
            j += 1;
        } else if let Some(off) = after[j..]
            .iter()
            .take(32)
            .position(|a| a.match_key() == before[i].match_key())
        {
            for k in 0..off {
                out.push(DiffOp::Added(j + k));
            }
            out.push(DiffOp::Unchanged(i, j + off));
            i += 1;
            j += off + 1;
        } else {
            out.push(DiffOp::Removed(i));
            i += 1;
        }
    }
    while i < before.len() {
        out.push(DiffOp::Removed(i));
        i += 1;
    }
    while j < after.len() {
        out.push(DiffOp::Added(j));
        j += 1;
    }
    out
}

// ------------------------------------------------------------------ C# Static Call Extraction

fn extract_csharp_method_calls(
    path: &str,
    source: &str,
    method_span: LineSpan,
    caller_name: &str,
    base_type: Option<&str>,
    cs_queries: Option<&dyn CsQueries>,
    cancel: &Cancellation,
) -> Result<(Vec<NormalizedCall>, bool)> {
    let tree = parse_csharp(source, cancel)?;
    let root = tree.root_node();

    // Build simple local/field identifier -> declared type map for cleaner callee actor names.
    let mut type_env = collect_csharp_declared_types(root, source);

    let Some(method_node) = find_method_node_at_span(root, method_span) else {
        return Ok((Vec::new(), false));
    };
    collect_method_param_types(method_node, source, &mut type_env);

    let mut calls = Vec::new();
    let mut any_exact = false;
    let mut seq = 0u32;

    walk_method_calls(
        method_node,
        path,
        source,
        caller_name,
        base_type,
        &type_env,
        cs_queries,
        cancel,
        &mut seq,
        &mut any_exact,
        &mut calls,
    )?;

    Ok((calls, any_exact))
}

#[allow(clippy::too_many_arguments)]
fn walk_method_calls(
    node: Node<'_>,
    path: &str,
    source: &str,
    caller_name: &str,
    base_type: Option<&str>,
    type_env: &HashMap<String, String>,
    cs_queries: Option<&dyn CsQueries>,
    cancel: &Cancellation,
    seq: &mut u32,
    any_exact: &mut bool,
    out: &mut Vec<NormalizedCall>,
) -> Result<()> {
    cancel.check()?;
    match node.kind() {
        "invocation_expression" => {
            if let Some(func) = node.child_by_field_name("function") {
                let (mut callee, method, focus_node) = match func.kind() {
                    "member_access_expression" => {
                        let recv = func
                            .child_by_field_name("expression")
                            .and_then(|e| source.get(e.byte_range()))
                            .unwrap_or("this")
                            .trim();
                        let name_node = func.child_by_field_name("name").unwrap_or(func);
                        let method = source
                            .get(name_node.byte_range())
                            .unwrap_or_default()
                            .trim()
                            .to_owned();
                        let callee = resolve_receiver_actor(recv, caller_name, base_type, type_env);
                        (callee, method, name_node)
                    }
                    "generic_name" => {
                        let name_node = func.named_child(0).unwrap_or(func);
                        let method = source
                            .get(name_node.byte_range())
                            .unwrap_or_default()
                            .trim()
                            .to_owned();
                        (caller_name.to_owned(), method, name_node)
                    }
                    "identifier" => {
                        let method = source
                            .get(func.byte_range())
                            .unwrap_or_default()
                            .trim()
                            .to_owned();
                        (caller_name.to_owned(), method, func)
                    }
                    _ => (caller_name.to_owned(), String::new(), func),
                };

                if !method.is_empty() {
                    let pos = focus_node.start_position();
                    let line = pos.row as u32;
                    let col = pos.column as u32;

                    // Optional semantic refinement via `CsQueries::hover`.
                    if let Some(queries) = cs_queries {
                        if let Ok(ws_path) = rove_base::WorkspacePath::new(path) {
                            let point = QueryPoint {
                                resource: Resource::Workspace(ws_path),
                                position: Position {
                                    line: Line(u64::from(line)),
                                    column: Utf8Column(u64::from(col)),
                                },
                                version: Version(0),
                            };
                            match queries.hover(&point, cancel) {
                                Ok(res) => {
                                    if res.precision == Precision::Exact {
                                        *any_exact = true;
                                    }
                                    if let Some(hover) = res.value {
                                        if let Some(owner) =
                                            parse_owner_from_hover_sig(&hover.signature, &method)
                                        {
                                            callee = owner;
                                        }
                                    }
                                }
                                Err(Error::Cancelled) => return Err(Error::Cancelled),
                                Err(_) => {}
                            }
                        }
                    }

                    let args_summary = node
                        .child_by_field_name("arguments")
                        .and_then(|a| source.get(a.byte_range()))
                        .map(|s| compact_args(s, 48))
                        .filter(|s| !s.is_empty());

                    *seq += 1;
                    out.push(NormalizedCall {
                        caller_id: caller_name.to_owned(),
                        caller_name: caller_name.to_owned(),
                        callee_id: callee.clone(),
                        callee_name: callee,
                        method,
                        location: Some(SourceAnchor::new(path, line, col)),
                        args_summary,
                        orig_seq: *seq,
                    });
                }
            }
        }
        "assignment_expression" => {
            let text = source.get(node.byte_range()).unwrap_or_default();
            if text.contains("+=") || text.contains("-=") {
                if let Some(left) = node.child_by_field_name("left") {
                    let left_str = source.get(left.byte_range()).unwrap_or_default().trim();
                    let op = if text.contains("+=") { "+=" } else { "-=" };
                    let (callee, ev_name) = match left_str.rsplit_once('.') {
                        Some((recv, ev)) => (
                            resolve_receiver_actor(recv, caller_name, base_type, type_env),
                            format!("{op} {ev}"),
                        ),
                        None => (caller_name.to_owned(), format!("{op} {left_str}")),
                    };
                    let pos = left.start_position();
                    *seq += 1;
                    out.push(NormalizedCall {
                        caller_id: caller_name.to_owned(),
                        caller_name: caller_name.to_owned(),
                        callee_id: callee.clone(),
                        callee_name: callee,
                        method: ev_name,
                        location: Some(SourceAnchor::new(path, pos.row as u32, pos.column as u32)),
                        args_summary: node
                            .child_by_field_name("right")
                            .and_then(|r| source.get(r.byte_range()))
                            .map(|s| s.trim().to_owned()),
                        orig_seq: *seq,
                    });
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_method_calls(
            child,
            path,
            source,
            caller_name,
            base_type,
            type_env,
            cs_queries,
            cancel,
            seq,
            any_exact,
            out,
        )?;
    }
    Ok(())
}

fn resolve_receiver_actor(
    recv: &str,
    caller_name: &str,
    base_type: Option<&str>,
    type_env: &HashMap<String, String>,
) -> String {
    let clean = recv.trim().trim_end_matches('?');
    if clean.is_empty() || clean == "this" {
        return caller_name.to_owned();
    }
    if clean == "base" {
        return base_type.unwrap_or("base").to_owned();
    }
    let leaf = clean.rsplit('.').next().unwrap_or(clean);
    if let Some(ty) = type_env.get(leaf) {
        return ty.clone();
    }
    leaf.to_owned()
}

fn find_method_node_at_span<'a>(root: Node<'a>, span: LineSpan) -> Option<Node<'a>> {
    let mut best: Option<(u32, Node<'a>)> = None;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            "method_declaration" | "constructor_declaration"
        ) {
            let s = node.start_position().row as u32;
            let e = (node.end_position().row as u32).saturating_add(1);
            let node_span = LineSpan::new(s, e);
            if node_span.overlaps(span) {
                let dist = s.abs_diff(span.start);
                if best.as_ref().is_none_or(|b| dist < b.0) {
                    best = Some((dist, node));
                }
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    best.map(|(_, n)| n)
}

fn collect_csharp_declared_types(root: Node<'_>, source: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "variable_declaration" {
            if let Some(ty) = node.child_by_field_name("type") {
                let ty_text = clean_type_name(source.get(ty.byte_range()).unwrap_or_default());
                if !ty_text.is_empty() && ty_text != "var" {
                    let mut c = node.walk();
                    for ch in node.named_children(&mut c) {
                        if ch.kind() == "variable_declarator" {
                            if let Some(name) =
                                ch.child_by_field_name("name").or_else(|| ch.named_child(0))
                            {
                                if let Some(n) = source.get(name.byte_range()) {
                                    map.insert(n.trim().to_owned(), ty_text.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            stack.push(ch);
        }
    }
    map
}

fn collect_method_param_types(
    method_node: Node<'_>,
    source: &str,
    map: &mut HashMap<String, String>,
) {
    let Some(params) = method_node.child_by_field_name("parameters") else {
        return;
    };
    let mut c = params.walk();
    for ch in params.named_children(&mut c) {
        if ch.kind() == "parameter" {
            if let (Some(ty), Some(name)) = (
                ch.child_by_field_name("type"),
                ch.child_by_field_name("name"),
            ) {
                let ty_text = clean_type_name(source.get(ty.byte_range()).unwrap_or_default());
                let name_text = source.get(name.byte_range()).unwrap_or_default().trim();
                if !ty_text.is_empty() && !name_text.is_empty() {
                    map.insert(name_text.to_owned(), ty_text);
                }
            }
        }
    }
}

fn clean_type_name(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('?');
    let without_generic = s.split('<').next().unwrap_or(s);
    without_generic
        .rsplit('.')
        .next()
        .unwrap_or(without_generic)
        .trim()
        .to_owned()
}

fn parse_owner_from_hover_sig(signature: &str, method: &str) -> Option<String> {
    // Handles signatures like `void ResearchService.ApplyNode(int id)`.
    let needle = format!(".{method}");
    let pos = signature.find(&needle)?;
    let prefix = &signature[..pos];
    let owner = prefix
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ',' | '<'))
        .next_back()?
        .trim();
    let clean = owner.rsplit('.').next().unwrap_or(owner);
    (!clean.is_empty()).then(|| clean.to_owned())
}

fn find_container_base_type(
    entity_diffs: &[EntityDiff],
    path: &str,
    container: &str,
) -> Option<String> {
    entity_diffs
        .iter()
        .find(|d| d.path == path)?
        .entities
        .iter()
        .find(|e| e.kind.is_type() && e.name == container)
        .and_then(|e| e.base_types.first().cloned())
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(s, _)| s).to_owned()
}

fn compact_args(raw: &str, max_len: usize) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if trimmed.chars().count() <= max_len {
        trimmed
    } else {
        let mut s: String = trimmed.chars().take(max_len.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}
