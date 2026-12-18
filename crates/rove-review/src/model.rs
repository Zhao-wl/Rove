//! Core immutable data models and serializable view payloads for Rove Review Workbench.

use crate::blast_radius::{BlastGraph, BlastRadiusIndex, BlastSymbolSummary};
use crate::canvas::{CanvasCard, CanvasCluster, CanvasEdge, SpatialGraph};
use crate::entity_diff::EntityDiff;
use crate::heatmap::HeatIndex;
use crate::layers::VirtualLayer;
use crate::sequence::SequenceDiff;
use rove_base::{Error, Resource, Result, WorkspacePath};
use rove_lang_cs::query::{Precision, Target};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

/// Registered UI string key plus named arguments for user-visible text produced by the
/// engines. The UI formats it through the string registry (`rove-i18n`); the plain English
/// fields next to it stay as a fallback for logs, tests and AI prompts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextKey {
    pub key: String,
    #[serde(default)]
    pub args: Vec<(String, String)>,
}

impl TextKey {
    pub fn new(key: &str, args: &[(&str, String)]) -> Self {
        Self {
            key: key.to_owned(),
            args: args
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        }
    }

    /// `true` when there is no registered key (free text such as an AI signpost).
    pub fn is_empty(&self) -> bool {
        self.key.is_empty()
    }
}

/// Git revision identifier (commit OID, branch/ref name, or `"auto"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GitRev(pub String);

impl GitRev {
    pub fn new(rev: impl Into<String>) -> Self {
        Self(rev.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for GitRev {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for GitRev {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl AsRef<str> for GitRev {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GitRev {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Right-hand comparison target of a review range.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "oid", rename_all = "camelCase")]
pub enum ReviewTarget {
    /// Compare base commit against the current working tree (index + working directory).
    WorkingTree,
    /// Compare base commit strictly against a historical Git commit/ref blob tree (never disk).
    Commit(String),
}

impl ReviewTarget {
    pub fn commit(rev: impl Into<String>) -> Self {
        Self::Commit(rev.into())
    }

    /// Stable persistence key for progress storage.
    pub fn target_key(&self) -> String {
        match self {
            Self::WorkingTree => "working-tree".to_owned(),
            Self::Commit(oid) => format!("commit:{oid}"),
        }
    }
}

/// Comparison range for a branch review snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRange {
    pub base: GitRev,
    pub target: ReviewTarget,
}

/// High-level file change classification in a review range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl ChangeKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Added => "A",
            Self::Modified => "M",
            Self::Deleted => "D",
            Self::Renamed => "R",
        }
    }
}

/// Zero-based half-open logical line span `[start, end)`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub struct LineSpan {
    pub start: u32,
    pub end: u32,
}

impl LineSpan {
    pub const fn new(start: u32, end: u32) -> Self {
        if end < start {
            Self { start, end: start }
        } else {
            Self { start, end }
        }
    }

    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub const fn contains(self, line: u32) -> bool {
        line >= self.start && line < self.end
    }

    pub const fn overlaps(self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.start < other.end && other.start < self.end
    }

    /// 1-based start line for human-readable labels.
    pub const fn display_start(self) -> u32 {
        self.start.saturating_add(1)
    }

    /// 1-based inclusive end line for human-readable labels.
    pub const fn display_end(self) -> u32 {
        if self.end > self.start {
            self.end
        } else {
            self.start.saturating_add(1)
        }
    }
}

/// Deterministic source location anchor (zero-based logical line & UTF-8 byte column).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceAnchor {
    pub path: String,
    pub line: u32,
    pub col: u32,
}

impl SourceAnchor {
    pub fn new(path: impl Into<String>, line: u32, col: u32) -> Self {
        Self {
            path: path.into().replace('\\', "/"),
            line,
            col,
        }
    }

    /// Converts a `rove_lang_cs::Target` into a workspace-relative `SourceAnchor`.
    pub fn from_target(target: &Target, repo_root: Option<&std::path::Path>) -> Option<Self> {
        let path = match &target.resource {
            Resource::Workspace(ws) => ws.as_str().to_owned(),
            Resource::File(abs) => {
                let root = repo_root?;
                let rel = abs.strip_prefix(root).ok()?.to_str()?;
                let normalized = rel.replace('\\', "/");
                WorkspacePath::new(&normalized).ok()?;
                normalized
            }
            Resource::Virtual(_) => return None,
        };
        let pos = target.selection.start();
        Some(Self {
            path,
            line: u32::try_from(pos.line.0).unwrap_or(u32::MAX),
            col: u32::try_from(pos.column.0).unwrap_or(u32::MAX),
        })
    }

    pub fn workspace_path(&self) -> Result<WorkspacePath> {
        WorkspacePath::new(&self.path)
    }
}

/// Serializable precision tag mirroring `rove_lang_cs::Precision` without silently upgrading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrecisionTag {
    Exact,
    Approximate,
    Syntax,
}

impl PrecisionTag {
    /// Combines two precisions, keeping the weakest guarantee.
    pub fn weakest(self, other: Self) -> Self {
        match (self, other) {
            (Self::Syntax, _) | (_, Self::Syntax) => Self::Syntax,
            (Self::Approximate, _) | (_, Self::Approximate) => Self::Approximate,
            (Self::Exact, Self::Exact) => Self::Exact,
        }
    }
}

impl From<Precision> for PrecisionTag {
    fn from(value: Precision) -> Self {
        match value {
            Precision::Exact => Self::Exact,
            Precision::Approximate => Self::Approximate,
            Precision::Syntax => Self::Syntax,
        }
    }
}

impl From<PrecisionTag> for Precision {
    fn from(value: PrecisionTag) -> Self {
        match value {
            PrecisionTag::Exact => Self::Exact,
            PrecisionTag::Approximate => Self::Approximate,
            PrecisionTag::Syntax => Self::Syntax,
        }
    }
}

/// A single contiguous changed hunk between old and new versions of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub old_lines: LineSpan,
    pub new_lines: LineSpan,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub old_text: String,
    pub new_text: String,
}

/// A single workspace-relative changed file included in a review snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: WorkspacePath,
    pub old_path: Option<WorkspacePath>,
    pub kind: ChangeKind,
    pub language: Arc<str>,
    pub is_binary: bool,
    pub old_text: Option<Arc<str>>,
    pub new_text: Option<Arc<str>>,
    pub hunks: Arc<[DiffHunk]>,
    pub added_lines: u32,
    pub deleted_lines: u32,
    pub coarse_diff: bool,
}

impl ChangedFile {
    pub fn path_str(&self) -> &str {
        self.path.as_str()
    }

    pub fn new_line_count(&self) -> u32 {
        self.new_text.as_deref().map_or(0, count_lines)
    }

    pub fn old_line_count(&self) -> u32 {
        self.old_text.as_deref().map_or(0, count_lines)
    }
}

/// Counts logical lines in UTF-8 text (matching `rove-buffer` line termination semantics).
pub(crate) fn count_lines(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let bytes = text.as_bytes();
    let mut lines = 1u32;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                lines = lines.saturating_add(1);
            }
        } else if bytes[i] == b'\n' && i + 1 < bytes.len() {
            lines = lines.saturating_add(1);
        }
        i += 1;
    }
    lines
}

/// Infers language identifier from workspace path extension and optional content prefix.
pub fn detect_language(path: &str, content: Option<&str>) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .filter(|e| e.len() < path.len())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("cs") => "csharp",
        Some("json") => "json",
        Some("jsonc") => "jsonc",
        Some("yaml" | "yml" | "meta" | "unity" | "prefab" | "asset" | "mat" | "anim") => "yaml",
        Some("xml" | "csproj" | "props" | "targets" | "uxml" | "config" | "xaml" | "svg") => "xml",
        Some("md" | "markdown") => "markdown",
        Some("rs") => "rust",
        Some("ts" | "tsx") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("lua") => "lua",
        Some("hlsl" | "cginc" | "compute" | "shader") => "hlsl",
        Some("proto") => "proto",
        Some("toml") => "toml",
        _ => content
            .and_then(|text| rove_syntax::detection::detect_prefix(text, true))
            .map_or("plaintext", |d| d.language),
    }
}

/// Versioned, immutable, 100%-coverage snapshot produced by `ReviewEngine::analyze`.
#[derive(Clone, Debug)]
pub struct ReviewSnapshot {
    pub generation: u64,
    pub range: ReviewRange,
    pub resolved_base_oid: String,
    pub resolved_target_key: String,
    pub repo_prefix: PathBuf,
    pub degraded_large_branch: bool,
    pub files: Arc<[ChangedFile]>,
    pub layers: Arc<[VirtualLayer]>,
    pub entity_diffs: Arc<[EntityDiff]>,
    pub heat_index: Arc<HeatIndex>,
    pub canvas_graph: Arc<SpatialGraph>,
    pub blast_index: Arc<BlastRadiusIndex>,
    pub sequence_diff: Arc<SequenceDiff>,
}

impl ReviewSnapshot {
    pub fn changed_file(&self, path: &str) -> Option<&ChangedFile> {
        self.files.iter().find(|f| f.path.as_str() == path)
    }

    pub fn entity_diff(&self, path: &str) -> Option<&EntityDiff> {
        self.entity_diffs.iter().find(|d| d.path == path)
    }

    /// Builds a serializable `CanvasPayload` (optionally focused to 1–2 hops around a card).
    pub fn canvas_payload(
        &self,
        focus_node_id: Option<&str>,
        focus_hops: Option<usize>,
    ) -> CanvasPayload {
        self.canvas_graph
            .to_payload(self.generation, focus_node_id, focus_hops)
    }

    /// Builds a serializable `BlastPayload` for the selected (or highest-risk) changed symbol.
    pub fn blast_payload(&self, symbol_id: Option<&str>) -> BlastPayload {
        let graph = symbol_id
            .and_then(|id| self.blast_index.graph_for_symbol(id))
            .or_else(|| self.blast_index.primary_graph())
            .cloned();
        let selected_symbol_id = graph.as_ref().map(|g| g.symbol_id.clone());
        BlastPayload {
            generation: self.generation,
            mode: "blast".to_owned(),
            selected_symbol_id,
            available_symbols: self.blast_index.summaries(),
            graph,
        }
    }

    /// Builds a serializable `SequencePayload` for the Sequence Diff canvas tab.
    pub fn sequence_payload(&self) -> SequencePayload {
        SequencePayload {
            generation: self.generation,
            mode: "sequence".to_owned(),
            diff: (*self.sequence_diff).clone(),
        }
    }
}

/// Serializable JSON payload for Review Canvas F1 (Spatial Canvas).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasPayload {
    pub generation: u64,
    pub mode: String,
    pub cards: Vec<CanvasCard>,
    pub edges: Vec<CanvasEdge>,
    pub clusters: Vec<CanvasCluster>,
    pub focus_node_id: Option<String>,
    pub focus_hops: Option<usize>,
    pub total_changed_entities: usize,
    pub expanded_cap: usize,
}

/// Serializable JSON payload for Review Canvas F5 (Blast-Radius Graph).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastPayload {
    pub generation: u64,
    pub mode: String,
    pub selected_symbol_id: Option<String>,
    pub available_symbols: Vec<BlastSymbolSummary>,
    pub graph: Option<BlastGraph>,
}

/// Serializable JSON payload for Review Canvas F6 (Runtime / Behavioral Sequence Diff).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequencePayload {
    pub generation: u64,
    pub mode: String,
    pub diff: SequenceDiff,
}

/// Helper converting arbitrary error messages into `rove_base::Error::Io`.
pub(crate) fn io_other(msg: impl Into<String>) -> Error {
    Error::Io {
        kind: std::io::ErrorKind::Other,
        message: msg.into(),
    }
}
