//! #38 查询路由：决定一次 C# 导航查询该问 L2 / L1 / L0 中的哪一层，并把结果翻译回用户当前看到的坐标。
//!
//! 规则（`LANGUAGE_INTELLIGENCE` §3.2）：
//!
//! ```text
//! 请求（文件, 位置）
//!   ├─ 有 L2 快照，且文件在索引里？
//!   │     ├─ 文件与索引时一致 → 查 L2 → 精确
//!   │     ├─ 有编辑记录（缓冲区基线 = 索引版本）→ 位置映射：
//!   │     │      ├─ 映射成功且所在行未修改 → 查 L2 → 精确（结果再反向映射）
//!   │     │      └─ 否则 → 回退
//!   │     └─ 无法映射（磁盘内容与索引不同且没有编辑记录）→ 回退，并通知生命周期重建该文件
//!   └─ 没有 L2 快照（构建中 / 未安装 / 已禁用 / 失败）→ 回退，原因写在结果里
//! 回退：L0（当前文件语法树上的局部变量、参数、局部函数、lambda 参数，标为“语法”）
//!     → L1（类型名解析、同名成员候选，标为“近似”）→ 空结果（标为“近似”并带原因）
//! ```
//!
//! **精确度是逐条的**：[`CsRouter::navigate_detailed`] 给每个结果单独标记（引用列表里落在已修改行上
//! 的结果是近似，其余仍是精确）。冻结契约 [`CsQueries::navigate`] 只有一个批级精确度，按契约取所有
//! 结果中最弱的一个，不会把近似结果标成精确。
//!
//! 空结果的含义：精确度为 `Exact` 时表示“确实没有”；否则表示“不能确定”，`reason` 说明原因
//! （`IndexNotReady` 时界面从 [`CsRouter::semantic_status`] 取“构建中 xx%”）。
//!
//! 线程：全部方法同步执行，必须在后台线程调用（mmap 可能缺页，L0 回退会解析整个文件）。
pub mod buffers;
pub mod l0;
pub mod mapping;
mod metadata;
mod semantic_tokens;
#[doc(hidden)]
pub mod testing;
#[cfg(test)]
mod tests;

pub use buffers::{hash_bytes, BufferState, BufferStates};
pub use mapping::{EditMap, LineEdit, Mapped};

use crate::index::{
    CsIndex, Occurrence, Role, REL_BASE_TYPE, REL_DECLARED_TYPE, REL_IMPLEMENTS, REL_OVERRIDES,
};
use crate::l1::L1Index;
use crate::lifecycle::{IndexLifecycle, IndexSnapshot, IndexState, SourceChange};
use crate::overlay::L2View;
use crate::query::{
    ApproximationReason, CsQueries, Hover, NavigationKind, Precision, QueryPoint, QueryResult,
    SemanticToken, Target, WorkspaceSymbol,
};
use l0::{L0File, LocalKind};
use rove_base::{
    Cancellation, Error, Line, Position, Resource, Result, Span, TextRange, Utf8Column, Version,
    WorkspacePath,
};
use rove_syntax::Symbol;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

/// 外部符号（没有源码位置）的元数据视图资源：`rove-cs-metadata:<符号键>`，符号键为
/// `程序集|文档注释 ID`。#42 用 [`metadata_symbol_key`] 取回符号键并打开 #34 生成的视图。
pub const METADATA_SCHEME: &str = "rove-cs-metadata:";

/// 元数据视图资源里的符号键。
pub fn metadata_symbol_key(resource: &Resource) -> Option<&str> {
    match resource {
        Resource::Virtual(uri) => uri.strip_prefix(METADATA_SCHEME),
        _ => None,
    }
}

/// L1 回退结果的原因（与 #37 的约定一致）。
const L1_REASON: &str = "l1-declaration-index";
/// 查询点在 `#if` 不生效的区域里（L2 没有信息），回退结果的原因。
pub const INACTIVE_REASON: &str = "inactive-preprocessor-region";
/// 工作区符号最多返回多少个符号（partial 类型可能展开成多条）。
const WORKSPACE_SYMBOL_LIMIT: usize = 256;

/// 语义索引（L2）的可用状态，供界面显示“语义索引构建中 xx%”。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticStatus {
    Ready,
    Building { percent: Option<u8> },
    NotInstalled,
    Disabled,
    Failed,
    NoCSharp,
}

impl SemanticStatus {
    /// 没有可查询的 L2 快照时，结果里写的原因。
    pub fn reason(self) -> ApproximationReason {
        match self {
            Self::Ready | Self::Building { .. } => ApproximationReason::IndexNotReady,
            Self::NotInstalled => ApproximationReason::ComponentUnavailable,
            Self::Disabled => ApproximationReason::IndexDisabled,
            Self::Failed => ApproximationReason::Other("index-failed".into()),
            Self::NoCSharp => ApproximationReason::Other("no-csharp-project".into()),
        }
    }
}

/// 持有一份打开的 L2 索引（生命周期的快照，或测试/基准直接打开的索引）。
pub trait IndexHolder: Send + Sync {
    fn index(&self) -> &CsIndex;
    /// 查询用的视图：基础索引 + 覆盖层（#35）。没有覆盖层的持有者就是基础索引本身。
    fn view(&self) -> L2View<'_> {
        L2View::new(self.index(), None)
    }
}

impl IndexHolder for IndexSnapshot {
    fn index(&self) -> &CsIndex {
        IndexSnapshot::index(self)
    }
    fn view(&self) -> L2View<'_> {
        IndexSnapshot::view(self)
    }
}

impl IndexHolder for CsIndex {
    fn index(&self) -> &CsIndex {
        self
    }
}

/// 一次查询期间使用的 L2 快照；持有它就保证底层映射不被替换掉。
#[derive(Clone)]
pub struct L2Snapshot {
    pub holder: Arc<dyn IndexHolder>,
    pub generation: u64,
    /// false：索引已知与项目对不上（配置变化等），正在重建，所有 L2 结果按近似处理。
    pub trusted: bool,
}

/// 路由向 #36 取的数据：当前快照、状态、过期文件，以及“请重建这个文件”。
pub trait SemanticSource: Send + Sync {
    fn snapshot(&self) -> Option<L2Snapshot>;
    fn status(&self) -> SemanticStatus;
    /// 文件在磁盘上被修改过、索引还没更新。
    fn is_stale(&self, path: &str) -> bool;
    /// 有没有任何过期文件（每次查询调用一次，让无过期文件时不必逐文件查询）。
    fn has_stale(&self) -> bool {
        true
    }
    /// 文件的磁盘内容与索引不一致：请求增量重建（#35：转发给常驻索引进程，没有常驻进程时由 #36 标记过期）。
    fn request_update(&self, path: &str);
}

impl SemanticSource for IndexLifecycle {
    fn snapshot(&self) -> Option<L2Snapshot> {
        IndexLifecycle::snapshot(self).map(|s| L2Snapshot {
            generation: s.generation,
            trusted: s.trusted,
            holder: s,
        })
    }
    fn status(&self) -> SemanticStatus {
        match self.status().state {
            IndexState::Ready | IndexState::Updating { .. } => SemanticStatus::Ready,
            IndexState::Checking => SemanticStatus::Building { percent: None },
            IndexState::Building { progress, .. } => SemanticStatus::Building {
                percent: Some(progress.percent),
            },
            // 组件版本不兼容对查询来说和没有组件一样：近似结果，原因 ComponentUnavailable（#43）
            IndexState::NotInstalled | IndexState::Incompatible(_) => SemanticStatus::NotInstalled,
            IndexState::Disabled => SemanticStatus::Disabled,
            IndexState::Failed(_) | IndexState::MissingProjectFiles => SemanticStatus::Failed,
            IndexState::NoCSharp => SemanticStatus::NoCSharp,
        }
    }
    fn is_stale(&self, path: &str) -> bool {
        IndexLifecycle::is_stale(self, path)
    }
    fn has_stale(&self) -> bool {
        self.status().info.stale_files > 0
    }
    fn request_update(&self, path: &str) {
        self.files_changed(&[SourceChange::Changed(path.to_owned())]);
    }
}

/// 手动控制的语义来源：一份固定的索引（或没有），状态、过期文件与重建请求都由调用方设置/读取。
/// 用于测试、基准与 `nav_check`。
pub struct ManualSemantic {
    state: Mutex<(Option<L2Snapshot>, SemanticStatus)>,
    stale: Mutex<HashSet<String>>,
    requested: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ManualSemantic {
    /// 就绪的固定索引（世代 1）。
    pub fn ready(index: Arc<dyn IndexHolder>) -> Self {
        let snapshot = L2Snapshot {
            holder: index,
            generation: 1,
            trusted: true,
        };
        Self::with(Some(snapshot), SemanticStatus::Ready)
    }
    /// 没有索引，状态为 `status`。
    pub fn unavailable(status: SemanticStatus) -> Self {
        Self::with(None, status)
    }
    fn with(snapshot: Option<L2Snapshot>, status: SemanticStatus) -> Self {
        Self {
            state: Mutex::new((snapshot, status)),
            stale: Mutex::default(),
            requested: Mutex::default(),
        }
    }
    pub fn set(&self, snapshot: Option<L2Snapshot>, status: SemanticStatus) {
        *lock(&self.state) = (snapshot, status);
    }
    pub fn mark_stale(&self, path: &str) {
        lock(&self.stale).insert(path.to_owned());
    }
    /// 至今收到的重建请求（按顺序）。
    pub fn requested(&self) -> Vec<String> {
        lock(&self.requested).clone()
    }
}

impl SemanticSource for ManualSemantic {
    fn snapshot(&self) -> Option<L2Snapshot> {
        lock(&self.state).0.clone()
    }
    fn status(&self) -> SemanticStatus {
        lock(&self.state).1
    }
    fn is_stale(&self, path: &str) -> bool {
        lock(&self.stale).contains(path)
    }
    fn has_stale(&self) -> bool {
        !lock(&self.stale).is_empty()
    }
    fn request_update(&self, path: &str) {
        lock(&self.requested).push(path.to_owned());
    }
}

/// 结果在目标处扮演的角色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetRole {
    /// 符号的定义（声明）处。
    Definition,
    /// 引用处（索引的 role 只区分定义与引用）。
    Reference,
    /// L1 给出的同名候选。
    Candidate,
    /// 外部符号的元数据视图（[`METADATA_SCHEME`]）。
    Metadata,
}

/// 带逐条精确度的导航结果。
#[derive(Clone, Debug)]
pub struct RoutedTarget {
    pub target: Target,
    pub precision: Precision,
    pub reason: Option<ApproximationReason>,
    pub role: TargetRole,
}

/// 精确度强弱：精确 > 近似 > 语法。
fn rank(p: Precision) -> u8 {
    match p {
        Precision::Exact => 0,
        Precision::Approximate => 1,
        Precision::Syntax => 2,
    }
}

/// 一个文件相对索引版本的状态。
#[derive(Clone)]
enum FileState {
    Clean,
    Mapped(Arc<EditMap>),
    /// 内容与索引不同且没有可用的编辑记录：位置无法映射。
    Diverged,
}

/// 查询点定位到 L2 的结果。
enum Located {
    Symbol {
        snap: L2Snapshot,
        occurrence: Occurrence,
        /// 查询侧的精确度上限（索引不可信时为近似）。
        cap: Cap,
        query_state: FileState,
    },
    Nothing {
        generation: u64,
        cap: Cap,
    },
    Fallback {
        reason: ApproximationReason,
        generation: u64,
    },
}

#[derive(Clone)]
struct Cap {
    precision: Precision,
    reason: Option<ApproximationReason>,
}

impl Cap {
    fn of(snap: &L2Snapshot) -> Self {
        if snap.trusted {
            Self {
                precision: Precision::Exact,
                reason: None,
            }
        } else {
            Self {
                precision: Precision::Approximate,
                reason: Some(ApproximationReason::IndexNotReady),
            }
        }
    }
}

/// 一条 C# 类型或成员声明的引用数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclarationReferenceCount {
    pub declaration: Position,
    pub symbol: Arc<str>,
    pub count: usize,
    /// 有引用落在未保存改动区域、无法映射到当前文本时为真：计数按索引旧位置统计，仅供参考。
    pub approximate: bool,
}

/// 统一的 C# 查询入口（实现 #1 的 [`CsQueries`]）。
pub struct CsRouter {
    semantic: Arc<dyn SemanticSource>,
    buffers: Arc<BufferStates>,
    l1: Option<Arc<L1Index>>,
    root: Option<PathBuf>,
    /// #42：元数据视图的内容来源（视图内的查询点由它翻译）；没有时视图内的查询 `Unsupported`。
    views: Option<Arc<crate::metadata_view::MetadataViews>>,
    /// 最近一次 L0 解析（按路径与版本）。
    l0_cache: Mutex<Option<(String, Version, Arc<L0File>)>>,
    /// #59：最近一次声明细节提取（按路径与版本），与 `l0_cache` 共用同一次解析。
    facts_cache: Mutex<Option<(String, Version, Arc<crate::semantic::syntax::FileFacts>)>>,
    /// 已经请求过重建的（文件, 当前内容哈希），避免每次查询都请求。
    requested: Mutex<HashSet<(String, u64)>>,
}

impl CsRouter {
    pub fn new(semantic: Arc<dyn SemanticSource>, buffers: Arc<BufferStates>) -> Self {
        Self {
            semantic,
            buffers,
            l1: None,
            root: None,
            views: None,
            l0_cache: Mutex::default(),
            facts_cache: Mutex::default(),
            requested: Mutex::default(),
        }
    }

    /// L1 快速声明索引（#37）；没有时回退只到 L0。
    pub fn with_l1(mut self, l1: Arc<L1Index>) -> Self {
        self.l1 = Some(l1);
        self
    }

    /// 项目根目录：把 `Resource::File` 换成项目相对路径，并在文件未打开时读盘做 L0 回退。
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// 元数据视图（#42）：视图文档内的位置 → 符号。路由重建时沿用同一个实例（`showDocs` 状态在里面）。
    pub fn with_metadata(mut self, views: Arc<crate::metadata_view::MetadataViews>) -> Self {
        self.views = Some(views);
        self
    }

    pub fn metadata_views(&self) -> Option<&Arc<crate::metadata_view::MetadataViews>> {
        self.views.as_ref()
    }

    pub fn buffers(&self) -> &Arc<BufferStates> {
        &self.buffers
    }

    /// Classify only the exact source spans from this query generation.
    pub fn reference_usages(
        &self,
        generation: u64,
        resource: &Resource,
        ranges: impl Iterator<Item = TextRange>,
        output: &mut [crate::relations::Usage],
    ) {
        use crate::relations::Usage;
        output.fill(Usage::Unknown);
        let Some(snap) = self
            .semantic
            .snapshot()
            .filter(|s| s.trusted && s.generation == generation)
        else {
            return;
        };
        let index = snap.holder.view();
        let Some(rel) = self.rel_path(resource) else {
            return;
        };
        let Some(file) = index.file_id(&rel) else {
            return;
        };
        let doc = self.buffers.get(&rel);
        let state = self.file_state(index, file, &rel, doc.as_ref(), self.semantic.has_stale());
        for (slot, range) in output.iter_mut().zip(ranges) {
            let pos = range.start();
            let old = match &state {
                FileState::Clean => pos,
                FileState::Mapped(map) => match map.new_to_old_clean(pos) {
                    Mapped::At(p) => p,
                    Mapped::Modified => continue,
                },
                FileState::Diverged => return,
            };
            let Ok(line) = u32::try_from(old.line.0) else {
                continue;
            };
            let Some((site, record)) = index.usage_at(file, line, old.column) else {
                continue;
            };
            if site.col == old.column && shifted(pos, site.len) == range.end() {
                if let Some(bound) = record.bind(&site, index.symbol_count()) {
                    *slot = bound.usage();
                }
            }
        }
    }

    /// L2 的状态（界面显示“语义索引构建中 xx%”）。
    pub fn semantic_status(&self) -> SemanticStatus {
        self.semantic.status()
    }

    /// 导航，逐条标记精确度。
    pub fn navigate_detailed(
        &self,
        kind: NavigationKind,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[RoutedTarget]>>> {
        cancel.check()?;
        if crate::metadata_view::view_key(&point.resource).is_some() {
            return self.metadata_navigate(kind, point, cancel);
        }
        let (rel, doc) = self.open_point(point)?;
        match self.locate(&rel, doc.as_ref(), point.position) {
            Located::Symbol {
                snap,
                occurrence,
                cap,
                ..
            } => self.l2_navigate(kind, &snap, occurrence, cap, point.version, cancel),
            Located::Nothing { generation, cap } => Ok(QueryResult {
                value: Arc::from([]),
                precision: cap.precision,
                reason: cap.reason,
                version: Some(point.version),
                index_generation: generation,
            }),
            Located::Fallback { reason, generation } => {
                self.fallback_navigate(kind, &rel, doc.as_ref(), point, reason, generation, cancel)
            }
        }
    }

    /// 按文档收集类型及成员声明的精确引用数。只访问语义索引，不读取引用片段。
    pub fn declaration_reference_counts(
        &self,
        resource: &Resource,
        version: Version,
        cancel: &Cancellation,
    ) -> Result<Option<(u64, Vec<DeclarationReferenceCount>)>> {
        cancel.check()?;
        if self.semantic_status() != SemanticStatus::Ready {
            return Ok(None);
        }
        let Some(snap) = self.semantic.snapshot() else {
            return Ok(None);
        };
        let cap = Cap::of(&snap);
        let index = snap.holder.view();
        let rel = self.rel_path(resource).ok_or(Error::Unsupported)?;
        let doc = self.buffers.get(&rel);
        if doc.as_ref().is_some_and(|doc| doc.version != version) {
            return Err(Error::Stale);
        }
        let Some(file) = index.file_id(&rel) else {
            return Ok(None);
        };
        let state = self.file_state(index, file, &rel, doc.as_ref(), self.semantic.has_stale());
        if cap.precision != Precision::Exact || matches!(state, FileState::Diverged) {
            return Ok(None);
        }

        let mut mapper = ResultMapper::new(self, index, cap);
        let mut by_symbol = HashMap::new();
        let mut declarations = Vec::new();
        for (i, occurrence) in index.file_occurrences(file).into_iter().enumerate() {
            if i % 1024 == 0 {
                cancel.check()?;
            }
            if !Role(occurrence.role).is_def()
                || !Self::has_reference_count(index, occurrence.symbol)
            {
                continue;
            }
            let at = position(occurrence.line, occurrence.col.0);
            let Some(declaration) = map_position(&state, at, true) else {
                continue;
            };
            let count = match by_symbol.entry(occurrence.symbol) {
                std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::hash_map::Entry::Vacant(entry) => *entry.insert(
                    Self::count_references(&mut mapper, occurrence.symbol, cancel)?,
                ),
            };
            if let Some(symbol) = index.display(occurrence.symbol) {
                declarations.push(DeclarationReferenceCount {
                    declaration,
                    symbol: symbol.into(),
                    count: count.0,
                    approximate: count.1,
                });
            }
        }
        declarations.sort_unstable_by_key(|row| row.declaration);
        declarations.dedup_by_key(|row| row.declaration);
        Ok(Some((snap.generation, declarations)))
    }

    fn has_reference_count(index: L2View<'_>, symbol: u32) -> bool {
        match index.kind(symbol) {
            Some(KIND_NAMED_TYPE | KIND_EVENT | KIND_FIELD | KIND_PROPERTY) => true,
            // 局部函数用局部键。索引把构造调用记到所属类型，无法按构造函数重载计数。
            Some(KIND_METHOD) => index.global_key(symbol).is_some_and(|key| {
                key.contains("|M:") && !key.contains(".#ctor") && !key.contains(".#cctor")
            }),
            _ => false,
        }
    }

    fn count_references(
        mapper: &mut ResultMapper<'_>,
        symbol: u32,
        cancel: &Cancellation,
    ) -> Result<(usize, bool)> {
        let index = mapper.index;

        let mut locations = HashSet::new();
        let mut approximate = false;
        for (i, occurrence) in index.occurrences(symbol).into_iter().enumerate() {
            if i % 1024 == 0 {
                cancel.check()?;
            }
            let Some((resource, state)) = mapper.file(occurrence.file) else {
                continue;
            };
            let old = position(occurrence.line, occurrence.col.0);
            if Role(occurrence.role).is_def() {
                continue;
            }
            // 落在改动区域的引用无法映射：按索引旧位置计入，并把整条计数标为近似。
            let (mapped, at) = match map_position(state, old, true) {
                Some(at) => (true, at),
                None => {
                    approximate = true;
                    (false, old)
                }
            };
            let end = shifted(at, occurrence.len);
            locations.insert((
                resource.clone(),
                mapped,
                at.line.0,
                at.column.0,
                end.column.0,
            ));
        }
        Ok((locations.len(), approximate))
    }

    fn rel_path(&self, resource: &Resource) -> Option<String> {
        match resource {
            Resource::Workspace(p) => Some(p.as_str().to_owned()),
            Resource::File(abs) => {
                let rel = abs.strip_prefix(self.root.as_ref()?).ok()?;
                let rel = rel.to_str()?.replace('\\', "/");
                WorkspacePath::new(&rel).ok().map(|_| rel)
            }
            Resource::Virtual(_) => None,
        }
    }

    /// 查询点的项目相对路径与缓冲区状态；缓冲区版本与请求不一致时返回 `Stale`。
    fn open_point(&self, point: &QueryPoint) -> Result<(String, Option<BufferState>)> {
        let rel = self.rel_path(&point.resource).ok_or(Error::Unsupported)?;
        let doc = self.buffers.get(&rel);
        if doc.as_ref().is_some_and(|d| d.version != point.version) {
            return Err(Error::Stale);
        }
        Ok((rel, doc))
    }

    fn file_state(
        &self,
        index: L2View<'_>,
        file: u32,
        rel: &str,
        doc: Option<&BufferState>,
        has_stale: bool,
    ) -> FileState {
        // 文件在索引中的版本：覆盖层重绑过的文件取覆盖层里的哈希（#35 向 #38 暴露的“索引版本”）。
        let indexed = index.file_hash(file).unwrap_or(0);
        match doc {
            Some(d) => {
                // 基线哈希对得上：编辑记录就是索引版本到当前内容的差异。对不上时看索引是不是
                // 换代到了某个磁盘版本检查点（#216）：是就把基线推进到那一版、只保留换代之后
                // 的编辑——换代那一刻缓冲区干净就直接回到 `Clean`，换代后又输入过也只有新敲的
                // 那几行降级，而不是整份文件。
                let edits = if d.base_hash == indexed {
                    Some(d.edits.clone())
                } else {
                    self.buffers.rebase(rel, d.version, indexed)
                };
                // 磁盘内容（保存或外部修改后重新载入）与索引不同：请求重建。未保存的编辑不
                // 请求——索引进程只读磁盘，重建也得不到缓冲区里的内容。
                if let Some(hash) = d.current_hash.filter(|&h| h != indexed) {
                    self.request_update(rel, hash);
                }
                match edits {
                    Some(map) if map.is_empty() => FileState::Clean,
                    Some(map) => FileState::Mapped(map),
                    None => FileState::Diverged,
                }
            }
            None if has_stale && self.semantic.is_stale(rel) => FileState::Diverged,
            None => FileState::Clean,
        }
    }

    fn request_update(&self, rel: &str, hash: u64) {
        if lock(&self.requested).insert((rel.to_owned(), hash)) {
            self.semantic.request_update(rel);
        }
    }

    fn locate(&self, rel: &str, doc: Option<&BufferState>, position: Position) -> Located {
        let Some(snap) = self.semantic.snapshot() else {
            return Located::Fallback {
                reason: self.semantic.status().reason(),
                generation: 0,
            };
        };
        let generation = snap.generation;
        let index = snap.holder.view();
        let Some(file) = index.file_id(rel) else {
            return Located::Fallback {
                reason: ApproximationReason::Other("file-not-indexed".into()),
                generation,
            };
        };
        let has_stale = doc.is_none() && self.semantic.has_stale();
        let state = self.file_state(index, file, rel, doc, has_stale);
        let old = match &state {
            FileState::Clean => position,
            FileState::Mapped(map) => match map.new_to_old_clean(position) {
                Mapped::At(p) => p,
                Mapped::Modified => {
                    return Located::Fallback {
                        reason: ApproximationReason::ModifiedRegion,
                        generation,
                    }
                }
            },
            FileState::Diverged => {
                return Located::Fallback {
                    reason: ApproximationReason::ModifiedRegion,
                    generation,
                }
            }
        };
        // `#if` 不生效的代码不参与编译，L2 在这里没有信息：“没有结果”不能当成精确的答案。
        let inactive = index.inactive_lines(file);
        let i = inactive.partition_point(|r| u64::from(r.end) <= old.line.0);
        if inactive
            .get(i)
            .is_some_and(|r| u64::from(r.start) <= old.line.0)
        {
            return Located::Fallback {
                reason: ApproximationReason::Other(INACTIVE_REASON.into()),
                generation,
            };
        }
        let cap = Cap::of(&snap);
        let found = u32::try_from(old.line.0)
            .ok()
            .and_then(|line| index.occurrence_at(file, line, old.column));
        match found {
            Some(occurrence) => Located::Symbol {
                snap,
                occurrence,
                cap,
                query_state: state,
            },
            None => Located::Nothing { generation, cap },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn l2_navigate(
        &self,
        kind: NavigationKind,
        snap: &L2Snapshot,
        at: Occurrence,
        mut cap: Cap,
        version: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[RoutedTarget]>>> {
        let index = snap.holder.view();
        let symbol = at.symbol;
        let symbols: Vec<u32> = match kind {
            NavigationKind::Definition => vec![symbol],
            NavigationKind::TypeDefinition => {
                // 类型名导航到自身。其他符号从索引读取声明类型或返回类型。
                if matches!(
                    index.kind(symbol),
                    Some(KIND_NAMED_TYPE | KIND_TYPE_PARAMETER)
                ) {
                    vec![symbol]
                } else {
                    self.declared_types(index, symbol, &mut cap, cancel)?
                }
            }
            NavigationKind::References => Vec::new(),
            NavigationKind::Implementations => {
                let is_type = index.kind(symbol) == Some(KIND_NAMED_TYPE);
                closure(symbol, cancel, |s| {
                    index
                        .implementations(s)
                        .into_iter()
                        .filter(|r| {
                            if is_type {
                                r.kind == REL_BASE_TYPE
                            } else {
                                matches!(r.kind, REL_IMPLEMENTS | REL_OVERRIDES)
                            }
                        })
                        .map(|r| r.from)
                        .collect()
                })?
            }
            NavigationKind::DerivedTypes => closure(symbol, cancel, |s| {
                index
                    .implementations(s)
                    .into_iter()
                    .filter(|r| r.kind == REL_BASE_TYPE)
                    .map(|r| r.from)
                    .collect()
            })?,
            NavigationKind::BaseTypes => closure(symbol, cancel, |s| {
                index
                    .bases(s)
                    .into_iter()
                    .filter(|r| r.kind == REL_BASE_TYPE)
                    .map(|r| r.to)
                    .collect()
            })?,
            NavigationKind::Overrides => closure(symbol, cancel, |s| {
                index
                    .bases(s)
                    .into_iter()
                    .filter(|r| matches!(r.kind, REL_IMPLEMENTS | REL_OVERRIDES))
                    .map(|r| r.to)
                    .collect()
            })?,
        };
        let mut mapper = ResultMapper::new(self, index, cap.clone());
        let mut out = Vec::new();
        if matches!(kind, NavigationKind::References) {
            for (n, o) in index.occurrences(symbol).into_iter().enumerate() {
                if n % 1024 == 1023 {
                    cancel.check()?;
                }
                let role = if Role(o.role).is_def() {
                    TargetRole::Definition
                } else {
                    TargetRole::Reference
                };
                if let Some(t) = mapper.map(&o, role) {
                    out.push(t);
                }
            }
        } else {
            for s in symbols {
                cancel.check()?;
                let before = out.len();
                for o in index.definitions(s) {
                    if let Some(t) = mapper.map(&o, TargetRole::Definition) {
                        out.push(t);
                    }
                }
                if out.len() == before {
                    // 没有源码位置：外部符号指向元数据视图。
                    if let Some(key) = index.global_key(s) {
                        out.push(RoutedTarget {
                            target: Target {
                                resource: Resource::Virtual(
                                    format!("{METADATA_SCHEME}{key}").into(),
                                ),
                                range: empty_range(Position::default()),
                                selection: empty_range(Position::default()),
                            },
                            precision: cap.precision,
                            reason: cap.reason.clone(),
                            role: TargetRole::Metadata,
                        });
                    }
                }
            }
        }
        Ok(batch(out, cap, version, snap.generation))
    }

    /// #60 转到类型定义：一个非类型符号（变量、字段、属性、参数、方法……）的声明类型。
    ///
    /// 声明与索引一致时使用 Roslyn 关系，支持通过调用等表达式推断出的 `var`。
    /// 声明文件有待索引的编辑时，从当前声明读类型名并映射回已绑定的出现位置。
    fn declared_types(
        &self,
        index: L2View<'_>,
        symbol: u32,
        cap: &mut Cap,
        cancel: &Cancellation,
    ) -> Result<Vec<u32>> {
        cancel.check()?;
        let definitions = index.definitions(symbol);
        let related: Vec<_> = index
            .bases(symbol)
            .into_iter()
            .filter(|rel| rel.kind == REL_DECLARED_TYPE)
            .map(|rel| rel.to)
            .collect();
        if !definitions.is_empty() {
            let has_stale = self.semantic.has_stale();
            if definitions
                .iter()
                .all(|definition| self.declared_type_is_current(index, definition, has_stale))
            {
                if !related.is_empty() {
                    return Ok(related);
                }
            } else if cap.precision == Precision::Exact {
                cap.precision = Precision::Approximate;
                cap.reason = Some(ApproximationReason::ModifiedRegion);
            }
        }

        let mut out = Vec::new();
        for decl in definitions {
            cancel.check()?;
            let Some((file, state)) = self.indexed_file(index, decl.file) else {
                continue;
            };
            let at = Position {
                line: Line(u64::from(decl.line)),
                column: decl.col,
            };
            // 声明处在索引坐标里，文本在当前坐标里：两边各映射一次。
            let Some(at) = map_position(&state, at, true) else {
                continue;
            };
            let Some(name) = file
                .offset(at)
                .and_then(|offset| file.declared_type_name(offset))
            else {
                continue;
            };
            let Some(name) = map_position(&state, file.position(name.start), false) else {
                continue;
            };
            let Some(line) = u32::try_from(name.line.0).ok() else {
                continue;
            };
            match index.occurrence_at(decl.file, line, name.column) {
                Some(o)
                    if o.symbol != symbol
                        && matches!(
                            index.kind(o.symbol),
                            Some(KIND_NAMED_TYPE | KIND_TYPE_PARAMETER)
                        )
                        && !out.contains(&o.symbol) =>
                {
                    out.push(o.symbol);
                }
                _ => {}
            }
        }
        Ok(out)
    }

    fn declared_type_is_current(
        &self,
        index: L2View<'_>,
        definition: &Occurrence,
        has_stale: bool,
    ) -> bool {
        let Some(rel) = index.file_path(definition.file) else {
            return false;
        };
        let doc = self.buffers.get(rel);
        let state = self.file_state(index, definition.file, rel, doc.as_ref(), has_stale);
        let FileState::Mapped(map) = state else {
            return matches!(state, FileState::Clean);
        };
        let at = Position {
            line: Line(u64::from(definition.line)),
            column: definition.col,
        };
        let Mapped::At(name) = map.old_to_new_clean(at) else {
            return false;
        };
        let Some(doc) = doc.as_ref() else {
            return false;
        };
        let extent = self.l0_file(rel, Some(doc), doc.version).and_then(|file| {
            file.offset(name)
                .and_then(|offset| file.declared_type_extent(offset))
        });
        let Some((start, end)) = extent else {
            return false;
        };
        let (Mapped::At(old_start), Mapped::At(old_end)) =
            (map.new_to_old_clean(start), map.new_to_old_clean(end))
        else {
            return false;
        };
        // Both sides matter: a deletion may leave no changed lines in the current buffer.
        !(start.line.0..=end.line.0).any(|line| map.line_modified_new(line))
            && !(old_start.line.0..=old_end.line.0).any(|line| map.line_modified_old(line))
    }

    /// 某个索引内文件的当前文本，以及它相对索引版本的状态（位置要按它映射）。内容与索引
    /// 对不上又没有编辑记录时返回 `None`：那时候索引里的位置落在哪儿都说不准。
    fn indexed_file(&self, index: L2View<'_>, file: u32) -> Option<(Arc<L0File>, FileState)> {
        let rel = index.file_path(file)?;
        let doc = self.buffers.get(rel);
        let has_stale = doc.is_none() && self.semantic.has_stale();
        let state = self.file_state(index, file, rel, doc.as_ref(), has_stale);
        if matches!(state, FileState::Diverged) {
            return None;
        }
        let version = doc.as_ref().map_or_else(Version::default, |d| d.version);
        let file = self.l0_file(rel, doc.as_ref(), version)?;
        Some((file, state))
    }

    #[allow(clippy::too_many_arguments)]
    fn fallback_navigate(
        &self,
        kind: NavigationKind,
        rel: &str,
        doc: Option<&BufferState>,
        point: &QueryPoint,
        reason: ApproximationReason,
        generation: u64,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[RoutedTarget]>>> {
        let empty = |precision| QueryResult {
            value: Arc::from([]),
            precision,
            reason: Some(reason.clone()),
            version: Some(point.version),
            index_generation: generation,
        };
        let Some(file) = self.l0_file(rel, doc, point.version) else {
            return Ok(empty(Precision::Approximate));
        };
        cancel.check()?;
        let offset = file.offset(point.position);
        // #60 转到类型定义问的是“声明的类型”，不是声明本身：把查询点挪到声明处写出的类型名上，
        // 再按类型名解析（光标在局部变量 / 参数的用处上时，先经 L0 找到它的声明）。光标本来就在
        // 类型名上、或者读不出类型名时保持原样。
        let (offset, position) = match matches!(kind, NavigationKind::TypeDefinition)
            .then(|| {
                let decl = offset.and_then(|o| file.resolve(o)).map(|d| d.name.start);
                decl.or(offset).and_then(|o| file.declared_type_name(o))
            })
            .flatten()
        {
            Some(name) => (Some(name.start), file.position(name.start)),
            None => (offset, point.position),
        };
        // L0：局部变量与参数（转到类型定义要的是类型名，不在这一层回答）。
        if let Some(decl) = offset
            .filter(|_| !matches!(kind, NavigationKind::TypeDefinition))
            .and_then(|o| file.resolve(o))
        {
            let resource = point.resource.clone();
            let syntax = |range: &std::ops::Range<usize>, role| {
                let r = file.range(range);
                RoutedTarget {
                    target: Target {
                        resource: resource.clone(),
                        range: r.clone(),
                        selection: r,
                    },
                    precision: Precision::Syntax,
                    reason: Some(reason.clone()),
                    role,
                }
            };
            let value: Vec<RoutedTarget> = match kind {
                NavigationKind::Definition => vec![syntax(&decl.name, TargetRole::Definition)],
                NavigationKind::References => file
                    .references(&decl)
                    .iter()
                    .map(|r| {
                        let role = if *r == decl.name {
                            TargetRole::Definition
                        } else {
                            TargetRole::Reference
                        };
                        syntax(r, role)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            return Ok(QueryResult {
                value: value.into(),
                precision: Precision::Syntax,
                reason: Some(reason),
                version: Some(point.version),
                index_generation: generation,
            });
        }
        // L1：类型名解析，再退到同名成员候选。
        let (Some(l1), Some(offset)) = (&self.l1, offset) else {
            return Ok(empty(Precision::Approximate));
        };
        if !matches!(
            kind,
            NavigationKind::Definition | NavigationKind::TypeDefinition
        ) {
            return Ok(empty(Precision::Approximate));
        }
        let Some((ident, type_text)) = identifier_at(&file.text, offset) else {
            return Ok(empty(Precision::Approximate));
        };
        let path = WorkspacePath::new(rel)?;
        let mut candidates = match l1.resolve_type(&path, position, &type_text, cancel) {
            Ok(r) => r.value.to_vec(),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => Vec::new(),
        };
        if candidates.is_empty() && matches!(kind, NavigationKind::Definition) {
            candidates = l1.member_candidates(ident, cancel)?.value.to_vec();
        }
        let value: Vec<RoutedTarget> = candidates
            .iter()
            .flat_map(|s| s.locations.iter())
            .map(|target| RoutedTarget {
                target: target.clone(),
                precision: Precision::Approximate,
                reason: Some(reason.clone()),
                role: TargetRole::Candidate,
            })
            .collect();
        Ok(QueryResult {
            value: value.into(),
            precision: Precision::Approximate,
            reason: Some(reason),
            version: Some(point.version),
            index_generation: generation,
        })
    }

    /// 当前文本的语法树：打开的缓冲区按版本缓存，未打开的文件读盘（需要 `with_root`）。
    fn l0_file(
        &self,
        rel: &str,
        doc: Option<&BufferState>,
        version: Version,
    ) -> Option<Arc<L0File>> {
        if let Some((path, v, file)) = &*lock(&self.l0_cache) {
            if doc.is_some() && path == rel && *v == version {
                return Some(file.clone());
            }
        }
        let text = match doc {
            Some(d) => buffers::read_all(&*d.text).ok()?,
            None => {
                let bytes = std::fs::read(self.root.as_ref()?.join(rel)).ok()?;
                let text = String::from_utf8_lossy(&bytes);
                text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
            }
        };
        let file = Arc::new(L0File::parse(text)?);
        if doc.is_some() {
            *lock(&self.l0_cache) = Some((rel.to_owned(), version, file.clone()));
        }
        Some(file)
    }

    /// 悬停：签名 + 文档注释。
    pub fn hover_detailed(
        &self,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Option<Hover>>> {
        self.hover_with_parameters(point, cancel, true)
    }

    /// 普通鼠标悬停省略参数的签名提示。
    pub fn mouse_hover(
        &self,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Option<Hover>>> {
        self.hover_with_parameters(point, cancel, false)
    }

    fn hover_with_parameters(
        &self,
        point: &QueryPoint,
        cancel: &Cancellation,
        include_parameters: bool,
    ) -> Result<QueryResult<Option<Hover>>> {
        cancel.check()?;
        let (rel, doc) = self.open_point(point)?;
        let result = |value, precision, reason, generation| QueryResult {
            value,
            precision,
            reason,
            version: Some(point.version),
            index_generation: generation,
        };
        match self.locate(&rel, doc.as_ref(), point.position) {
            Located::Symbol {
                snap,
                occurrence: o,
                cap,
                query_state,
            } => {
                let view = snap.holder.view();
                if !include_parameters && view.kind(o.symbol) == Some(KIND_PARAMETER) {
                    return Ok(result(None, cap.precision, cap.reason, snap.generation));
                }
                let display = view.display(o.symbol).unwrap_or_default().to_owned();
                let signature = view.signature(o.symbol).map_or(display, str::to_owned);
                // 走 `xml_doc`：生产索引不写段 12，文档只在元数据视图正文里（#34）。
                let documentation = view.xml_doc(o.symbol).unwrap_or_default();
                let start = position(o.line, o.col.0);
                let start = match &query_state {
                    FileState::Mapped(map) => map.old_to_new_nearest(start),
                    _ => start,
                };
                let range = Span::new(start, shifted(start, o.len))?;
                let hover = Hover {
                    signature: signature.into(),
                    documentation: documentation.into(),
                    range,
                };
                Ok(result(
                    Some(hover),
                    cap.precision,
                    cap.reason,
                    snap.generation,
                ))
            }
            Located::Nothing { generation, cap } => {
                Ok(result(None, cap.precision, cap.reason, generation))
            }
            Located::Fallback { reason, generation } => {
                let none = Ok(result(
                    None,
                    Precision::Approximate,
                    Some(reason.clone()),
                    generation,
                ));
                let Some(file) = self.l0_file(&rel, doc.as_ref(), point.version) else {
                    return none;
                };
                let Some(offset) = file.offset(point.position) else {
                    return none;
                };
                if let Some(decl) = file.resolve(offset) {
                    if !include_parameters
                        && matches!(decl.kind, LocalKind::Parameter | LocalKind::LambdaParameter)
                    {
                        return Ok(result(None, Precision::Syntax, Some(reason), generation));
                    }
                    let ident = identifier_range(&file.text, offset).unwrap_or(offset..offset);
                    let hover = Hover {
                        signature: decl.signature.into(),
                        documentation: "".into(),
                        range: file.range(&ident),
                    };
                    return Ok(result(
                        Some(hover),
                        Precision::Syntax,
                        Some(reason),
                        generation,
                    ));
                }
                let (Some(l1), Some((_, type_text))) =
                    (&self.l1, identifier_at(&file.text, offset))
                else {
                    return none;
                };
                let path = WorkspacePath::new(&rel)?;
                let Ok(found) = l1.resolve_type(&path, point.position, &type_text, cancel) else {
                    return none;
                };
                let [symbol] = &*found.value else {
                    return none;
                };
                let ident = identifier_range(&file.text, offset).unwrap_or(offset..offset);
                let signature = if symbol.container.is_empty() {
                    symbol.name.to_string()
                } else {
                    format!("{}.{}", symbol.container, symbol.name)
                };
                let hover = Hover {
                    signature: signature.into(),
                    documentation: "".into(),
                    range: file.range(&ident),
                };
                Ok(result(
                    Some(hover),
                    Precision::Approximate,
                    Some(reason),
                    generation,
                ))
            }
        }
    }

    fn current_version_text(
        &self,
        file: &Resource,
        version: Version,
    ) -> Result<(String, Arc<L0File>)> {
        let rel = self.rel_path(file).ok_or(Error::Unsupported)?;
        let doc = self.buffers.get(&rel);
        if doc.as_ref().is_some_and(|d| d.version != version) {
            return Err(Error::Stale);
        }
        let parsed = self
            .l0_file(&rel, doc.as_ref(), version)
            .ok_or(Error::NotReady)?;
        Ok((rel, parsed))
    }
}

const KIND_EVENT: u8 = 5;
const KIND_FIELD: u8 = 6;
const KIND_METHOD: u8 = 9;
const KIND_NAMED_TYPE: u8 = 11;
const KIND_PARAMETER: u8 = 13;
const KIND_PROPERTY: u8 = 15;
/// Roslyn `SymbolKind.TypeParameter`：`Box<T>` 里的 `T`，转到类型定义时也算类型。
const KIND_TYPE_PARAMETER: u8 = 17;

/// 沿关系做传递闭包（不含起点），按发现顺序。
fn closure(start: u32, cancel: &Cancellation, next: impl Fn(u32) -> Vec<u32>) -> Result<Vec<u32>> {
    let mut seen = HashSet::from([start]);
    let mut out = Vec::new();
    let mut queue = vec![start];
    while let Some(s) = queue.pop() {
        cancel.check()?;
        for n in next(s) {
            if seen.insert(n) {
                out.push(n);
                queue.push(n);
            }
        }
    }
    Ok(out)
}

fn position(line: u32, col: u64) -> Position {
    Position {
        line: Line(u64::from(line)),
        column: Utf8Column(col),
    }
}

fn shifted(p: Position, len: u32) -> Position {
    Position {
        line: p.line,
        column: Utf8Column(p.column.0 + u64::from(len)),
    }
}

fn empty_range(p: Position) -> TextRange {
    Span::new(p, p).expect("empty range")
}

/// 索引坐标与当前文本坐标之间的换算（`to_text` 为真时索引 → 文本）。位置落在改过的行上
/// 就没有答案：那一行的内容两边不一样。
fn map_position(state: &FileState, p: Position, to_text: bool) -> Option<Position> {
    let mapped = match state {
        FileState::Clean => return Some(p),
        FileState::Diverged => return None,
        FileState::Mapped(map) if to_text => map.old_to_new_clean(p),
        FileState::Mapped(map) => map.new_to_old_clean(p),
    };
    match mapped {
        Mapped::At(p) => Some(p),
        Mapped::Modified => None,
    }
}

/// 逐条结果合成批级结果：批级精确度取最弱。
fn batch(
    out: Vec<RoutedTarget>,
    cap: Cap,
    version: Version,
    generation: u64,
) -> QueryResult<Arc<[RoutedTarget]>> {
    let weakest = out
        .iter()
        .max_by_key(|t| rank(t.precision))
        .map(|t| (t.precision, t.reason.clone()));
    let (precision, reason) = match weakest {
        Some((p, r)) if rank(p) > rank(cap.precision) => (p, r),
        _ => (cap.precision, cap.reason),
    };
    QueryResult {
        value: out.into(),
        precision,
        reason,
        version: Some(version),
        index_generation: generation,
    }
}

/// 把 L2 的位置翻译成当前坐标；每个文件的状态在一次查询内只算一次。
struct ResultMapper<'a> {
    router: &'a CsRouter,
    index: L2View<'a>,
    cap: Cap,
    has_stale: bool,
    files: HashMap<u32, Option<(Resource, FileState)>>,
    last: Option<(u32, Option<(Resource, FileState)>)>,
}

impl<'a> ResultMapper<'a> {
    fn new(router: &'a CsRouter, index: L2View<'a>, cap: Cap) -> Self {
        Self {
            router,
            index,
            cap,
            has_stale: router.semantic.has_stale(),
            files: HashMap::new(),
            last: None,
        }
    }

    fn file(&mut self, file: u32) -> Option<&(Resource, FileState)> {
        // 结果按文件连续排列：先看上一条的文件，命中时不查表。
        if self.last.as_ref().is_none_or(|(f, _)| *f != file) {
            let (router, index, has_stale) = (self.router, self.index, self.has_stale);
            let entry = self
                .files
                .entry(file)
                .or_insert_with(|| {
                    let path = index.file_path(file)?;
                    let resource = resource_for(path);
                    let doc = router.buffers.get(path);
                    let state = router.file_state(index, file, path, doc.as_ref(), has_stale);
                    Some((resource, state))
                })
                .clone();
            self.last = Some((file, entry));
        }
        self.last.as_ref().and_then(|(_, e)| e.as_ref())
    }

    fn map(&mut self, o: &Occurrence, role: TargetRole) -> Option<RoutedTarget> {
        let (precision_cap, reason_cap) = (self.cap.precision, self.cap.reason.clone());
        let (resource, state) = self.file(o.file)?;
        let old = position(o.line, o.col.0);
        let (start, precision, reason) = match state {
            FileState::Clean => (old, precision_cap, reason_cap),
            FileState::Mapped(map) => match map.old_to_new_clean(old) {
                Mapped::At(p) => (p, precision_cap, reason_cap),
                Mapped::Modified => (
                    map.old_to_new_nearest(old),
                    Precision::Approximate,
                    Some(ApproximationReason::ModifiedRegion),
                ),
            },
            FileState::Diverged => (
                old,
                Precision::Approximate,
                Some(ApproximationReason::ModifiedRegion),
            ),
        };
        let range = Span::new(start, shifted(start, o.len)).ok()?;
        Some(RoutedTarget {
            target: Target {
                resource: resource.clone(),
                range: range.clone(),
                selection: range,
            },
            precision,
            reason,
            role,
        })
    }
}

/// 索引里的路径 → 资源：项目相对路径；跨卷的绝对路径；生成代码的虚拟路径。
fn resource_for(path: &str) -> Resource {
    if let Ok(p) = WorkspacePath::new(path) {
        Resource::Workspace(p)
    } else if path.contains("://") {
        Resource::Virtual(path.into())
    } else {
        Resource::File(PathBuf::from(path))
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// 偏移处标识符的字节区间（不含 `@` 前缀）。
fn identifier_range(text: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    let b = text.as_bytes();
    if offset >= b.len() || !is_ident_byte(b[offset]) {
        return None;
    }
    let mut start = offset;
    while start > 0 && is_ident_byte(b[start - 1]) {
        start -= 1;
    }
    let mut end = offset;
    while end < b.len() && is_ident_byte(b[end]) {
        end += 1;
    }
    Some(start..end)
}

/// 偏移处的标识符，以及引用处写出的类型文本：左侧的限定（`A.B.`、`global::`）+ 标识符 +
/// 右侧泛型实参个数（写成 `Name<,>`）。只看同一行。
fn identifier_at(text: &str, offset: usize) -> Option<(&str, String)> {
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = &text[line_start..line_end];
    let b = line.as_bytes();
    let range = identifier_range(line, offset - line_start)?;
    let ident = &text[line_start + range.start..line_start + range.end];
    let (start, end) = (range.start, range.end);
    let mut left = start;
    loop {
        if left > 0 && b[left - 1] == b'@' {
            left -= 1;
        }
        let sep = if left >= 2 && &b[left - 2..left] == b"::" {
            2
        } else if left >= 1 && b[left - 1] == b'.' {
            1
        } else {
            break;
        };
        let mut s = left - sep;
        while s > 0 && is_ident_byte(b[s - 1]) {
            s -= 1;
        }
        if s == left - sep {
            break;
        }
        left = s;
        if sep == 2 {
            break;
        }
    }
    let mut type_text = line[left..end].replace('@', "");
    let mut i = end;
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    if i < b.len() && b[i] == b'<' {
        let (mut depth, mut commas, mut closed) = (0i32, 0usize, false);
        for &c in &b[i..] {
            match c {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        closed = c == b'>';
                        break;
                    }
                }
                b',' if depth == 1 => commas += 1,
                b';' | b'{' | b'=' => break,
                _ => {}
            }
        }
        if closed {
            type_text.push('<');
            type_text.push_str(&",".repeat(commas));
            type_text.push('>');
        }
    }
    Some((ident.strip_prefix('@').unwrap_or(ident), type_text))
}

impl CsQueries for CsRouter {
    fn navigate(
        &self,
        kind: NavigationKind,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[Target]>>> {
        let detailed = self.navigate_detailed(kind, point, cancel)?;
        Ok(QueryResult {
            value: detailed.value.iter().map(|t| t.target.clone()).collect(),
            precision: detailed.precision,
            reason: detailed.reason,
            version: detailed.version,
            index_generation: detailed.index_generation,
        })
    }

    fn hover(
        &self,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Option<Hover>>> {
        self.hover_detailed(point, cancel)
    }

    /// 文件内符号：当前文本上的语法级大纲（#26 的提取），精确度为“语法”。
    fn file_symbols(
        &self,
        file: &Resource,
        version: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[Symbol]>>> {
        cancel.check()?;
        let (_, parsed) = self.current_version_text(file, version)?;
        let symbols = rove_syntax::symbols::extract("csharp", &parsed.text, cancel)?;
        Ok(QueryResult {
            value: symbols.into(),
            precision: Precision::Syntax,
            reason: Some(ApproximationReason::Other("l0-syntax".into())),
            version: Some(version),
            index_generation: self.semantic.snapshot().map_or(0, |s| s.generation),
        })
    }

    /// 工作区符号：L1 声明索引的模糊搜索（精确度“语法”）。没有 L1 时 `NotReady`。
    fn workspace_symbols(
        &self,
        query: &str,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[WorkspaceSymbol]>>> {
        let l1 = self.l1.as_ref().ok_or(Error::NotReady)?;
        let found = l1.workspace_symbols(query, WORKSPACE_SYMBOL_LIMIT, cancel)?;
        Ok(QueryResult {
            value: found
                .value
                .iter()
                .flat_map(|s| s.to_workspace_symbols())
                .collect(),
            precision: found.precision,
            reason: found
                .reason
                .or(Some(ApproximationReason::Other(L1_REASON.into()))),
            version: None,
            index_generation: found.index_generation,
        })
    }

    /// #59：按文件取语义 token。只有 C# 有（D2），实现见 `router::semantic_tokens`。
    fn semantic_tokens(
        &self,
        file: &Resource,
        version: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[SemanticToken]>>> {
        self.semantic_tokens_impl(file, version, cancel)
    }

    /// 不生效的预处理区域（L2 的行区间，整行），映射到当前坐标；文件改过时标为近似。
    fn inactive_regions(
        &self,
        file: &Resource,
        version: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[TextRange]>>> {
        cancel.check()?;
        let rel = self.rel_path(file).ok_or(Error::Unsupported)?;
        let doc = self.buffers.get(&rel);
        if doc.as_ref().is_some_and(|d| d.version != version) {
            return Err(Error::Stale);
        }
        let snap = self.semantic.snapshot().ok_or(Error::NotReady)?;
        let index = snap.holder.view();
        let cap = Cap::of(&snap);
        let result = |value: Vec<TextRange>, precision, reason| QueryResult {
            value: value.into(),
            precision,
            reason,
            version: Some(version),
            index_generation: snap.generation,
        };
        if cap.precision != Precision::Exact {
            return Ok(result(Vec::new(), cap.precision, cap.reason));
        }
        let Some(id) = index.file_id(&rel) else {
            return Ok(result(
                Vec::new(),
                Precision::Approximate,
                Some(ApproximationReason::Other("file-not-indexed".into())),
            ));
        };
        let has_stale = doc.is_none() && self.semantic.has_stale();
        let state = self.file_state(index, id, &rel, doc.as_ref(), has_stale);
        let lines = index.inactive_lines(id);
        let line_start = |line| Position {
            line: Line(line),
            column: Utf8Column(0),
        };
        let (ranges, precision, reason) = match &state {
            FileState::Clean => (
                lines
                    .iter()
                    .filter_map(|r| {
                        Span::new(line_start(u64::from(r.start)), line_start(u64::from(r.end))).ok()
                    })
                    .collect(),
                cap.precision,
                cap.reason,
            ),
            FileState::Mapped(map) => (
                lines
                    .iter()
                    .flat_map(|r| map.map_clean_old_lines(u64::from(r.start)..u64::from(r.end)))
                    .filter_map(|range| {
                        Span::new(line_start(range.start), line_start(range.end)).ok()
                    })
                    .collect(),
                Precision::Approximate,
                Some(ApproximationReason::ModifiedRegion),
            ),
            FileState::Diverged => (
                Vec::new(),
                Precision::Approximate,
                Some(ApproximationReason::ModifiedRegion),
            ),
        };
        Ok(result(ranges, precision, reason))
    }
}

pub mod hierarchy;
